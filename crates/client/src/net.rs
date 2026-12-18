//! Connection supervisor: QUIC to the relay, identity authentication, TOFU
//! certificate pinning, automatic reconnection with exponential backoff and
//! jitter, request/response correlation and media datagram I/O.

use anyhow::{Context, Result, anyhow, bail};
use bytes::Bytes;
use hearth_crypto::Identity;
use hearth_proto::frame::{read_frame, write_frame};
use hearth_proto::*;
use parking_lot::{Mutex, RwLock};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const PING_EVERY: Duration = Duration::from_secs(10);
const MAX_BACKOFF_MS: u64 = 30_000;

#[derive(Debug)]
pub enum NetEvent {
    Connecting {
        attempt: u32,
    },
    Connected {
        one_time_remaining: u32,
        has_bundle: bool,
    },
    Offline {
        retry_in_ms: u64,
        reason: String,
    },
    Rtt(u32),
    PinLearned([u8; 32]),
    Msg(ServerMsg),
}

pub type DatagramSink = Arc<dyn Fn(Bytes) + Send + Sync>;

#[derive(Default)]
pub struct Net {
    out: Mutex<Option<mpsc::UnboundedSender<ClientMsg>>>,
    conn: RwLock<Option<quinn::Connection>>,
    pending: Mutex<HashMap<u32, oneshot::Sender<ServerMsg>>>,
    wake: tokio::sync::Notify,
    stopped: std::sync::atomic::AtomicBool,
}

impl Net {
    /// Queue a control message on the live connection. Returns false when offline.
    pub fn send(&self, m: ClientMsg) -> bool {
        self.out
            .lock()
            .as_ref()
            .is_some_and(|tx| tx.send(m).is_ok())
    }

    /// Stop the supervisor for good and close the live connection.
    pub fn shutdown(&self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(c) = self.conn.read().as_ref() {
            c.close(0u32.into(), b"shutdown");
        }
        self.wake.notify_one();
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Current QUIC connection (cheap clone) for datagrams.
    pub fn connection(&self) -> Option<quinn::Connection> {
        self.conn.read().clone()
    }

    /// Send a request and wait for the correlated response.
    pub async fn request(&self, req: u32, m: ClientMsg, timeout: Duration) -> Option<ServerMsg> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(req, tx);
        if !self.send(m) {
            self.pending.lock().remove(&req);
            return None;
        }
        let r = tokio::time::timeout(timeout, rx)
            .await
            .ok()
            .and_then(|r| r.ok());
        self.pending.lock().remove(&req);
        r
    }

    /// Skip the current backoff (e.g. user pressed "reconnect" / network came back).
    pub fn reconnect_now(&self) {
        self.wake.notify_one();
    }
}

pub struct NetConfig {
    pub server: String,
    pub identity: Arc<Identity>,
    pub pin: Option<[u8; 32]>,
}

/// Parse `host:port[#fingerprint]`.
pub fn parse_server(s: &str) -> Result<(String, Option<[u8; 32]>)> {
    let (addr, fp) = match s.split_once('#') {
        Some((a, f)) => (a.trim(), Some(f.trim())),
        None => (s.trim(), None),
    };
    let pin = match fp {
        Some(f) => {
            let v: Vec<u8> = (0..f.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(f.get(i..i + 2).unwrap_or("zz"), 16))
                .collect::<Result<_, _>>()
                .context("bad fingerprint")?;
            Some(
                v.try_into()
                    .map_err(|_| anyhow!("fingerprint must be 32 bytes hex"))?,
            )
        }
        None => None,
    };
    Ok((addr.to_string(), pin))
}

pub fn spawn(
    net: Arc<Net>,
    cfg: NetConfig,
    events: mpsc::UnboundedSender<NetEvent>,
    dgram: DatagramSink,
) {
    tokio::spawn(async move {
        // Shared with the TLS verifier: learned on first use, enforced afterwards.
        let pin: Arc<Mutex<Option<[u8; 32]>>> = Arc::new(Mutex::new(cfg.pin));
        let mut attempt: u32 = 0;
        let mut endpoints: HashMap<bool, quinn::Endpoint> = HashMap::new();
        loop {
            if net.is_stopped() {
                return;
            }
            let _ = events.send(NetEvent::Connecting { attempt });
            let started = Instant::now();
            let reason = match session(&net, &cfg, &pin, &events, &dgram, &mut endpoints).await {
                Ok(r) => r,
                Err(e) => format!("{e:#}"),
            };
            *net.out.lock() = None;
            *net.conn.write() = None;
            net.pending.lock().clear();
            if started.elapsed() > Duration::from_secs(20) {
                attempt = 0;
            }
            let base = (500u64 << attempt.min(6)).min(MAX_BACKOFF_MS);
            let jitter =
                u64::from(u16::from_be_bytes(hearth_crypto::prims::random::<2>())) % (base / 2 + 1);
            let wait = base / 2 + jitter;
            let _ = events.send(NetEvent::Offline {
                retry_in_ms: wait,
                reason,
            });
            attempt = attempt.saturating_add(1);
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(wait)) => {}
                _ = net.wake.notified() => { attempt = 0; }
            }
            if events.is_closed() || net.is_stopped() {
                return;
            }
        }
    });
}

fn client_config(pin: Arc<Mutex<Option<[u8; 32]>>>) -> Result<quinn::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(PinVerifier {
        pin,
        provider: provider.clone(),
    });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.enable_early_data = false;
    let qc = quinn::crypto::rustls::QuicClientConfig::try_from(tls)?;
    let mut cc = quinn::ClientConfig::new(Arc::new(qc));
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(Duration::from_secs(30).try_into().unwrap()))
        .keep_alive_interval(Some(Duration::from_secs(5)))
        .datagram_receive_buffer_size(Some(256 * 1024))
        .datagram_send_buffer_size(64 * 1024)
        .congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
    cc.transport_config(Arc::new(t));
    Ok(cc)
}

async fn session(
    net: &Arc<Net>,
    cfg: &NetConfig,
    pin: &Arc<Mutex<Option<[u8; 32]>>>,
    events: &mpsc::UnboundedSender<NetEvent>,
    dgram: &DatagramSink,
    endpoints: &mut HashMap<bool, quinn::Endpoint>,
) -> Result<String> {
    let addr: SocketAddr = tokio::net::lookup_host(&cfg.server)
        .await
        .with_context(|| format!("resolve {}", cfg.server))?
        .next()
        .ok_or_else(|| anyhow!("no address for {}", cfg.server))?;
    let endpoint = match endpoints.get(&addr.is_ipv6()) {
        Some(e) => e.clone(),
        None => {
            let bind: SocketAddr = if addr.is_ipv6() {
                "[::]:0".parse()?
            } else {
                "0.0.0.0:0".parse()?
            };
            let e = quinn::Endpoint::client(bind)?;
            endpoints.insert(addr.is_ipv6(), e.clone());
            e
        }
    };
    let had_pin = pin.lock().is_some();
    let conn = tokio::time::timeout(
        CONNECT_TIMEOUT,
        endpoint.connect_with(client_config(pin.clone())?, addr, "hearth")?,
    )
    .await
    .context("connect timeout")?
    .context("connect")?;
    if !had_pin {
        if let Some(fp) = *pin.lock() {
            let _ = events.send(NetEvent::PinLearned(fp));
        }
    }

    let (mut send, mut recv) = conn.open_bi().await?;
    let mut binding = [0u8; 32];
    conn.export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, b"")
        .map_err(|_| anyhow!("exporter"))?;
    let sig = cfg.identity.sign(&[AUTH_SIGN_CONTEXT, &binding].concat());
    write_frame(
        &mut send,
        &ClientMsg::Hello {
            version: PROTOCOL_VERSION,
            identity: cfg.identity.public,
            sig,
        },
    )
    .await?;

    let mut scratch = Vec::with_capacity(8192);
    let welcome: Option<ServerMsg> =
        tokio::time::timeout(CONNECT_TIMEOUT, read_frame(&mut recv, &mut scratch))
            .await
            .context("auth timeout")??;
    let (otk, has_bundle) = match welcome {
        Some(ServerMsg::Welcome {
            one_time_remaining,
            has_bundle,
        }) => (one_time_remaining, has_bundle),
        Some(ServerMsg::Error { code, .. }) => bail!("server refused: {code:?}"),
        other => bail!("unexpected greeting {other:?}"),
    };

    // writer
    let (tx, mut rx) = mpsc::unbounded_channel::<ClientMsg>();
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if write_frame(&mut send, &m).await.is_err() {
                break;
            }
        }
    });
    // datagrams
    let dgram_task = {
        let conn = conn.clone();
        let dgram = dgram.clone();
        tokio::spawn(async move {
            while let Ok(d) = conn.read_datagram().await {
                dgram(d);
            }
        })
    };
    // pings for RTT
    let ping_task = {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut i = tokio::time::interval(PING_EVERY);
            loop {
                i.tick().await;
                if tx.send(ClientMsg::Ping { t: now_millis() }).is_err() {
                    break;
                }
            }
        })
    };

    *net.conn.write() = Some(conn.clone());
    *net.out.lock() = Some(tx);
    let _ = events.send(NetEvent::Connected {
        one_time_remaining: otk,
        has_bundle,
    });
    let _ = events.send(NetEvent::Rtt(conn.rtt().as_millis() as u32));

    let reason = loop {
        match read_frame::<_, ServerMsg>(&mut recv, &mut scratch).await {
            Ok(Some(m)) => match m {
                ServerMsg::Pong { t } => {
                    let _ = events.send(NetEvent::Rtt(now_millis().saturating_sub(t) as u32));
                }
                ServerMsg::Bundle { req, .. } | ServerMsg::Error { req, .. }
                    if net.pending.lock().contains_key(&req) =>
                {
                    if let Some(tx) = net.pending.lock().remove(&req) {
                        let _ = tx.send(m);
                    }
                }
                ServerMsg::Replaced => {
                    break "this identity connected from another device".to_string();
                }
                other => {
                    let _ = events.send(NetEvent::Msg(other));
                }
            },
            Ok(None) => break "server closed the stream".into(),
            Err(e) => break format!("{e}"),
        }
    };
    *net.out.lock() = None;
    *net.conn.write() = None;
    writer.abort();
    dgram_task.abort();
    ping_task.abort();
    conn.close(0u32.into(), b"bye");
    Ok(reason)
}

#[derive(Debug)]
struct PinVerifier {
    pin: Arc<Mutex<Option<[u8; 32]>>>,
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
        let mut pin = self.pin.lock();
        match *pin {
            Some(p) if p == fp => Ok(ServerCertVerified::assertion()),
            Some(_) => Err(rustls::Error::General(
                "server certificate does not match the pinned fingerprint".into(),
            )),
            None => {
                *pin = Some(fp);
                Ok(ServerCertVerified::assertion())
            }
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
