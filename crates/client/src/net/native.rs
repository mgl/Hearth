//! Desktop transport: raw QUIC (quinn), or TLS over TCP when the network
//! blocks UDP, with the relay's certificate pinned (trust on first use),
//! authenticated by a signature bound to the TLS session.

use super::link::{NativeLink, NativeRecv, NativeSend};
use super::proxy::Route;
use super::{Connected, NetConfig, Pins};
use crate::api::ProxyMode;
use anyhow::{Context, Result, anyhow};
use hearth_proto::*;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpStream;

/// Room for outgoing datagrams; what is actually queued is bounded in time by
/// the media path (see `congestion::Tuning::max_queued`).
pub const DATAGRAM_SEND_BUFFER: usize = 256 * 1024;
use std::time::Duration;
use web_transport_quinn::Session;

/// How long QUIC has alone before TCP joins the race (happy eyeballs).
const TCP_DELAY: Duration = Duration::from_millis(1500);
/// How long QUIC has again once TCP won where QUIC worked before.
const QUIC_AGAIN: Duration = Duration::from_secs(1);
/// Without a record from the relay this long, a TCP session is gone (we
/// ping every 15 s; during calls, every second).
const TCP_IDLE: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Connector {
    /// By whether the relay has IPv6, and whether the connection is signed in.
    endpoints: HashMap<(bool, bool), quinn::Endpoint>,
    /// Whether QUIC worked last time, or TCP because it did not.
    udp: Option<bool>,
    addresses: Addresses,
}

/// Which address to try, when the relay's name has several: those of the
/// relays that make one service. Each attempt goes to the next one, from any
/// to start with: the clients of a relay that stops spread over the others.
struct Addresses {
    turn: usize,
    /// Attempts since the last that worked.
    failed: usize,
}

impl Default for Addresses {
    fn default() -> Self {
        Self {
            turn: u16::from_be_bytes(hearth_crypto::prims::random()).into(),
            failed: 0,
        }
    }
}

impl Addresses {
    /// The system puts first the kind of address (IPv4 or IPv6) that works
    /// best here: the other kind has its turn once all of these failed.
    fn next(&mut self, all: impl Iterator<Item = SocketAddr>) -> Option<SocketAddr> {
        let mut all = all.peekable();
        let v6 = all.peek()?.is_ipv6();
        let (mut some, mut others): (Vec<_>, Vec<_>) = all.partition(|a| a.is_ipv6() == v6);
        if !others.is_empty() && (self.failed / some.len()) % 2 == 1 {
            std::mem::swap(&mut some, &mut others);
        }
        // in an order that lasts: name servers change it with each answer
        some.sort_unstable();
        let addr = some[self.turn % some.len()];
        self.turn = self.turn.wrapping_add(1);
        self.failed += 1;
        Some(addr)
    }
}

/// A session with its control stream, and the TLS exporter value the hello
/// signature is bound to.
type Opened = (NativeLink, NativeSend, NativeRecv, [u8; 32]);

/// The host of `server`: its name goes in clear, as for a web site.
fn host(server: &str) -> &str {
    let host = server.rsplit_once(':').map_or(server, |(host, _)| host);
    host.trim_matches(['[', ']'])
}

/// Why neither QUIC nor TCP worked.
fn both(quic: &anyhow::Error, tcp: &anyhow::Error) -> anyhow::Error {
    use quinn::ConnectionError::ConnectionClosed;
    use quinn::TransportErrorCode;
    let refused = |e: &(dyn std::error::Error + 'static)| {
        let Some(ConnectionClosed(c)) = e.downcast_ref() else {
            return false;
        };
        c.error_code == TransportErrorCode::CONNECTION_REFUSED
    };
    match quic.chain().any(refused) {
        true => anyhow!(super::CROWDED),
        false => anyhow!("quic: {quic:#}; tcp: {tcp:#}"),
    }
}

impl Connector {
    pub async fn connect(&mut self, cfg: &NetConfig) -> Result<Connected<NativeLink>> {
        let (session, send, recv, binding) = self.open(cfg).await?;
        self.addresses.failed = 0;

        let hello = match &cfg.identity {
            Some(id) => ClientMsg::Hello {
                version: PROTOCOL_VERSION,
                key: Box::new(id.key().clone()),
                sig: Box::new(id.sign(&[AUTH_SIGN_CONTEXT, &binding].concat())),
            },
            None => cfg.anonymous(),
        };
        super::greet(session, send, recv, &hello, &mut Vec::new()).await
    }

    /// QUIC, and TLS/TCP once QUIC has had [`TCP_DELAY`] or failed: the
    /// first session up wins. A network that blocks UDP costs that delay
    /// once; the next attempts start both at once. TCP goes through the
    /// HTTP proxy the environment or the system names, if any, which also
    /// resolves the relay's name when we cannot. Through a proxy that the user
    /// chose, there is nothing else: neither UDP nor the relay's name leaves
    /// by another way.
    async fn open(&mut self, cfg: &NetConfig) -> Result<Opened> {
        let NetConfig {
            server,
            pins,
            proxy,
            ..
        } = cfg;
        if proxy.mode == ProxyMode::Manual {
            let routes = Route::find(proxy, server).await;
            let stream = dial(&routes, server, None).await?;
            return open_tcp(stream, server, pins.clone()).await;
        }
        // At once, not when TCP starts: the system may have to fetch and run
        // a script first.
        let routes = tokio::spawn({
            let (proxy, server) = (proxy.clone(), server.clone());
            async move { Route::find(&proxy, &server).await }
        });
        let addr = tokio::net::lookup_host(server)
            .await
            .with_context(|| format!("resolve {server}"))
            .and_then(|all| {
                let addr = self.addresses.next(all);
                addr.ok_or_else(|| anyhow!("no address for {server}"))
            });
        let addr = match addr {
            Ok(addr) => addr,
            Err(e) => {
                let mut routes = routes.await?;
                routes.retain(|r| *r != Route::Direct);
                if routes.is_empty() {
                    return Err(e);
                }
                tracing::info!("net: {e:#}, trying through the proxy");
                let stream = dial(&routes, server, None).await?;
                return open_tcp(stream, server, pins.clone()).await;
            }
        };
        let small = cfg.identity.is_some();
        let quic = self.open_quic(addr, server, pins.clone(), small);
        let tcp = async {
            let stream = dial(&routes.await?, server, Some(addr)).await?;
            open_tcp(stream, server, pins.clone()).await
        };
        tokio::pin!(quic, tcp);
        let delay = match self.udp {
            Some(false) => Duration::ZERO,
            _ => TCP_DELAY,
        };
        let first = tokio::select! {
            r = &mut quic => Some(r),
            _ = tokio::time::sleep(delay) => None,
        };
        let mut opened = match first {
            Some(Ok(o)) => o,
            Some(Err(qe)) => tcp.await.map_err(|te| both(&qe, &te))?,
            None => tokio::select! {
                r = &mut quic => match r {
                    Ok(o) => o,
                    Err(qe) => tcp.await.map_err(|te| both(&qe, &te))?,
                },
                r = &mut tcp => match r {
                    Ok(o) => o,
                    Err(te) => quic.await.map_err(|qe| both(&qe, &te))?,
                },
            },
        };
        let over_tcp = |o: &Opened| matches!(o.0, NativeLink::Tcp(_));
        // When a network comes back, whichever knocks again first wins. TCP
        // would then carry the calls for as long as the session lasts.
        if over_tcp(&opened) && self.udp == Some(true) {
            let quic = self.open_quic(addr, server, pins.clone(), small);
            if let Ok(Ok(o)) = tokio::time::timeout(QUIC_AGAIN, quic).await {
                opened = o;
            }
        }
        let udp = !over_tcp(&opened);
        self.log_udp(udp);
        self.udp = Some(udp);
        Ok(opened)
    }

    /// Says once that UDP does not pass.
    fn log_udp(&self, udp: bool) {
        if !udp && self.udp != Some(false) {
            tracing::info!("net: no answer over UDP, connected over TCP");
        }
    }

    /// `small`: a connection that carries no files, which has no use for
    /// packets larger than the smallest of QUIC. Neither end looks for how
    /// large they may be: we do not, and tell the relay that we take no more.
    fn open_quic(
        &mut self,
        addr: SocketAddr,
        server: &str,
        pins: Pins,
        small: bool,
    ) -> impl Future<Output = Result<Opened>> + use<> {
        let kind = (addr.is_ipv6(), small);
        let endpoint = match self.endpoints.get(&kind) {
            Some(e) => Ok(e.clone()),
            None => endpoint(addr.is_ipv6(), small).inspect(|e| {
                self.endpoints.insert(kind, e.clone());
            }),
        };
        let config = quic_config(pins, small);
        let host = host(server).to_owned();
        async move {
            let conn = endpoint?
                .connect_with(config?, addr, &host)?
                .await
                .context("connect")?;
            let mut binding = [0u8; 32];
            conn.export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, b"")
                .map_err(|_| anyhow!("exporter"))?;
            let session = Session::raw(conn);
            let (send, recv) = session.open_bi().await?;
            Ok((
                NativeLink::Quic(Box::new(session)),
                NativeSend::Quic(send),
                NativeRecv::Quic(recv),
                binding,
            ))
        }
    }
}

/// Where the QUIC connections of one kind leave from.
fn endpoint(v6: bool, small: bool) -> std::io::Result<quinn::Endpoint> {
    let bind: SocketAddr = match v6 {
        true => "[::]:0".parse().unwrap(),
        false => "0.0.0.0:0".parse().unwrap(),
    };
    let mut config = quinn::EndpointConfig::default();
    if small {
        config
            .max_udp_payload_size(SMALLEST_PACKETS)
            .expect("the smallest that QUIC takes");
    }
    let socket = std::net::UdpSocket::bind(bind)?;
    let runtime = Arc::new(quinn::TokioRuntime);
    quinn::Endpoint::new(config, None, socket, runtime)
}

/// A TCP stream to the relay by the first of `routes` that works: straight
/// to `addr`, or through a proxy to the name `server`.
async fn dial(routes: &[Route], server: &str, addr: Option<SocketAddr>) -> Result<TcpStream> {
    let mut error = anyhow!("no way to the relay");
    for route in routes {
        let r = match (route, addr) {
            (Route::Proxy(p), _) => p.tunnel(server).await,
            (Route::Direct, Some(addr)) => TcpStream::connect(addr).await.context("tcp connect"),
            (Route::Direct, None) => continue,
        };
        match r {
            Ok(s) => return Ok(s),
            Err(e) => {
                tracing::debug!("net: {e:#}");
                error = e;
            }
        }
    }
    Err(error)
}

async fn open_tcp(stream: TcpStream, server: &str, pins: Pins) -> Result<Opened> {
    hearth_proto::tcp::tune(&stream);
    let mut config = tls_config(pins)?;
    config.alpn_protocols = TCP_ALPN.map(<[u8]>::to_vec).into();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let tls = connector
        .connect(ServerName::try_from(host(server))?.to_owned(), stream)
        .await
        .context("tls")?;
    let mut binding = [0u8; 32];
    tls.get_ref()
        .1
        .export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, Some(b""))
        .map_err(|_| anyhow!("exporter"))?;
    let (session, send, recv) = hearth_proto::tcp::start(tls, DATAGRAM_SEND_BUFFER, TCP_IDLE);
    Ok((
        NativeLink::Tcp(session),
        NativeSend::Tcp(send),
        NativeRecv::Tcp(recv),
        binding,
    ))
}

/// TLS 1.3 with the relay's certificate pinned (trust on first use).
fn tls_config(pins: Pins) -> Result<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(PinVerifier {
        pins,
        provider: provider.clone(),
    });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.enable_early_data = false;
    Ok(tls)
}

fn quic_config(pins: Pins, small: bool) -> Result<quinn::ClientConfig> {
    let qc = quinn::crypto::rustls::QuicClientConfig::try_from(tls_config(pins)?)?;
    let mut cc = quinn::ClientConfig::new(Arc::new(qc));
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(Duration::from_secs(IDLE_SECS).try_into().unwrap()))
        .keep_alive_interval(Some(Duration::from_secs(KEEP_ALIVE_SECS)))
        .mtu_discovery_config((!small).then(hearth_proto::quic::mtu_discovery))
        .datagram_receive_buffer_size(Some(256 * 1024))
        .datagram_send_buffer_size(DATAGRAM_SEND_BUFFER)
        .congestion_controller_factory(Arc::new(hearth_proto::quic::ProbedFactory(Arc::new(
            quinn::congestion::BbrConfig::default(),
        ))));
    cc.transport_config(Arc::new(t));
    Ok(cc)
}

#[derive(Debug)]
struct PinVerifier {
    /// Learned on first use, enforced afterwards.
    pins: Pins,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = hearth_crypto::prims::sha256(&[end_entity.as_ref()]);
        let mut pins = self.pins.lock();
        if pins.is_empty() {
            // trust on first use
            pins.push(fp);
            return Ok(ServerCertVerified::assertion());
        }
        if pins.contains(&fp) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "server certificate does not match the pinned fingerprint".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _m: &[u8],
        _c: &CertificateDer<'_>,
        _d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 not supported".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    fn next(a: &mut Addresses, all: &[&str]) -> String {
        let all = all.iter().map(|a| a.parse().unwrap());
        a.next(all).unwrap().to_string()
    }

    #[test]
    fn a_relay_that_refuses_is_told_from_one_out_of_reach() {
        use quinn::{ConnectionClose, TransportErrorCode};
        let closed = |error_code| {
            let close = ConnectionClose {
                error_code,
                frame_type: None,
                reason: Default::default(),
            };
            anyhow::Error::from(quinn::ConnectionError::ConnectionClosed(close)).context("quic")
        };
        let tcp = anyhow!("closed");
        let refused = both(&closed(TransportErrorCode::CONNECTION_REFUSED), &tcp);
        assert_eq!(refused.to_string(), crate::net::CROWDED);
        for other in [closed(TransportErrorCode::INTERNAL_ERROR), anyhow!("lost")] {
            let said = both(&other, &tcp).to_string();
            assert!(said.ends_with("tcp: closed"), "{said}");
        }
    }

    #[test]
    fn each_attempt_goes_to_the_next_address() {
        let mut a = Addresses { turn: 5, failed: 0 };
        let (x, y, z) = ("10.0.0.1:1", "10.0.0.2:1", "10.0.0.3:1");
        assert_eq!(next(&mut a, &[x, y, z]), z);
        // whatever the order of the answer
        assert_eq!(next(&mut a, &[z, x, y]), x);
        a.failed = 0;
        assert_eq!(next(&mut a, &[y, z, x]), y);
        assert_eq!(next(&mut a, &[x]), x);
        assert_eq!(a.next(std::iter::empty()), None);
        a.turn = usize::MAX;
        next(&mut a, &[x]);
        assert_eq!(a.turn, 0);
    }

    #[test]
    fn the_other_kind_of_address_comes_once_the_first_failed() {
        let mut a = Addresses { turn: 0, failed: 0 };
        let all = ["[::1]:1", "10.0.0.1:1", "[::2]:1"];
        let tried: Vec<_> = (0..5).map(|_| next(&mut a, &all)).collect();
        let v4 = "10.0.0.1:1";
        assert_eq!(tried, ["[::1]:1", "[::2]:1", v4, v4, "[::1]:1"]);
        // one that works is not left for the other kind
        a.failed = 0;
        assert_eq!(next(&mut a, &all), "[::2]:1");
    }

    #[test]
    fn clients_start_anywhere() {
        let turns = (0..20).map(|_| Addresses::default().turn);
        let distinct: std::collections::HashSet<_> = turns.collect();
        assert!(distinct.len() > 1);
    }

    #[test]
    fn transport_settings() {
        let of = |small| format!("{:?}", quic_config(Pins::default(), small).unwrap());
        for field in [
            "max_idle_timeout: Some(30000)",
            "keep_alive_interval: Some(15s)",
            "datagram_receive_buffer_size: Some(262144)",
            "datagram_send_buffer_size: 262144",
        ] {
            for config in [of(false), of(true)] {
                assert!(config.contains(field), "{field} not in {config}");
            }
        }
        let looks = "upper_bound: 1452, minimum_change: 127";
        assert!(of(false).contains(looks), "{}", of(false));
        assert!(
            of(true).contains("mtu_discovery_config: None"),
            "{}",
            of(true)
        );
    }

    /// A way to `relay` which passes UDP once it is `open`, and TCP always.
    async fn way(relay: SocketAddr, open: impl Fn() -> bool + Send + 'static) -> NetConfig {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = tcp.local_addr().unwrap();
        let udp = tokio::net::UdpSocket::bind(at).await.unwrap();
        tokio::spawn(async move {
            while let Ok((mut from, _)) = tcp.accept().await {
                tokio::spawn(async move {
                    let mut to = TcpStream::connect(relay).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut from, &mut to).await;
                });
            }
        });
        tokio::spawn(async move {
            let (mut client, mut packet) = (relay, [0; 2048]);
            while let Ok((n, from)) = udp.recv_from(&mut packet).await {
                let to = if from == relay { client } else { relay };
                if to == relay {
                    client = from;
                }
                if open() {
                    let _ = udp.send_to(&packet[..n], to).await;
                }
            }
        });
        NetConfig {
            server: at.to_string(),
            identity: None,
            entries: None,
            pins: Pins::default(),
            proxy: Default::default(),
        }
    }

    async fn relay() -> hearth_server::ServerHandle {
        let listen = "127.0.0.1:0".parse().unwrap();
        let config = hearth_server::Config {
            listen,
            ..Default::default()
        };
        hearth_server::start(config).await.unwrap()
    }

    /// What anyone on the way can read of a connection.
    #[tokio::test]
    async fn nothing_in_clear_names_the_app() {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("localhost:{}", tcp.local_addr().unwrap().port());
        let stream = TcpStream::connect(tcp.local_addr().unwrap()).await.unwrap();
        let client = tokio::spawn(async move { open_tcp(stream, &server, Pins::default()).await });
        let (mut from, _) = tcp.accept().await.unwrap();
        let mut hello = vec![0; 4096];
        let n = from.read(&mut hello).await.unwrap();
        let holds = |what: &[u8]| hello[..n].windows(what.len()).any(|w| w == what);
        assert!(holds(b"localhost"), "the name of the relay");
        assert!(holds(b"\x02h2\x08http/1.1"), "as browsers");
        assert!(!holds(b"hearth"));
        client.abort();

        assert_eq!(tls_config(Pins::default()).unwrap().alpn_protocols, [b"h3"]);
        for (server, name) in [
            ("relay.example:443", "relay.example"),
            ("[::1]:7443", "::1"),
            ("10.0.0.1:7443", "10.0.0.1"),
        ] {
            assert_eq!(host(server), name);
        }
    }

    /// A network that blocks UDP costs QUIC's head start once.
    #[tokio::test]
    async fn blocked_udp_is_remembered() {
        let relay = relay().await;
        let cfg = way(relay.addr, || false).await;
        let mut connector = Connector::default();
        let opened = connector.open(&cfg).await.unwrap();
        assert!(matches!(opened.0, NativeLink::Tcp(_)));
        assert_eq!(connector.udp, Some(false));
        let start = std::time::Instant::now();
        connector.open(&cfg).await.unwrap();
        let took = start.elapsed();
        assert!(
            took < TCP_DELAY.min(QUIC_AGAIN),
            "TCP starts at once: {took:?}"
        );
        relay.shutdown().await;
    }

    /// The network passes UDP again just as TCP wins, or still blocks it.
    #[tokio::test]
    async fn quic_has_another_chance_where_it_worked() {
        let relay = relay().await;
        // QUIC knocks at the start, a second later, then three
        let start = std::time::Instant::now();
        let back = way(relay.addr, move || start.elapsed() > TCP_DELAY).await;
        let blocked = way(relay.addr, || false).await;
        let open = async |cfg| {
            let mut connector = Connector {
                udp: Some(true),
                ..Default::default()
            };
            let opened = connector.open(cfg).await.unwrap();
            let quic = matches!(opened.0, NativeLink::Quic(_));
            assert_eq!(connector.udp, Some(quic));
            // QUIC measures its path, TCP hides it
            let rtt = crate::net::link::Link::path(&opened.0).rtt_ms;
            assert_eq!(rtt.is_some(), quic);
            quic
        };
        assert_eq!(tokio::join!(open(&back), open(&blocked)), (true, false));
        relay.shutdown().await;
    }

    /// With a proxy of their choice, the user does not expect the relay to be
    /// reached around it, even when it does not work.
    #[tokio::test]
    async fn nothing_goes_around_a_chosen_proxy() {
        let relay = hearth_server::start(hearth_server::Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
        let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = nobody.local_addr().unwrap().to_string();
        drop(nobody);
        let mut cfg = NetConfig {
            server: relay.addr.to_string(),
            identity: None,
            entries: None,
            pins: Pins::default(),
            proxy: crate::ProxySettings {
                mode: ProxyMode::Manual,
                address: address.clone(),
                ..Default::default()
            },
        };
        let mut connector = Connector::default();
        let e = connector.open(&cfg).await.err().expect("no proxy there");
        assert!(format!("{e:#}").contains(&address), "{e:#}");
        cfg.proxy.mode = ProxyMode::Off;
        assert!(connector.open(&cfg).await.is_ok());
        relay.shutdown().await;
    }
}
