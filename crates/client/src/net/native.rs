//! Desktop transport: raw QUIC (quinn) with the relay's certificate pinned
//! (trust on first use), authenticated by a signature bound to the TLS session.

use super::{Connected, NetConfig, NetEvent, read_msg, write_msg};
use anyhow::{Context, Result, anyhow, bail};
use hearth_proto::*;
use parking_lot::Mutex;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

/// Room for outgoing datagrams; what is actually queued is bounded in time by
/// the media path (see `congestion::Tuning::max_queued`).
pub const DATAGRAM_SEND_BUFFER: usize = 64 * 1024;
use std::time::Duration;
use tokio::sync::mpsc;
use web_transport_quinn::Session;

pub struct Connector {
    /// Shared with the TLS verifier: learned on first use, enforced afterwards.
    pins: Arc<Mutex<Vec<[u8; 32]>>>,
    endpoints: HashMap<bool, quinn::Endpoint>,
}

impl Connector {
    pub fn new(cfg: &NetConfig) -> Self {
        Self {
            pins: Arc::new(Mutex::new(cfg.pins.clone())),
            endpoints: HashMap::new(),
        }
    }

    pub async fn connect(
        &mut self,
        cfg: &NetConfig,
        events: &mpsc::UnboundedSender<NetEvent>,
    ) -> Result<Connected<Session>> {
        let addr: SocketAddr = tokio::net::lookup_host(&cfg.server)
            .await
            .with_context(|| format!("resolve {}", cfg.server))?
            .next()
            .ok_or_else(|| anyhow!("no address for {}", cfg.server))?;
        let endpoint = match self.endpoints.get(&addr.is_ipv6()) {
            Some(e) => e.clone(),
            None => {
                let bind: SocketAddr = if addr.is_ipv6() {
                    "[::]:0".parse()?
                } else {
                    "0.0.0.0:0".parse()?
                };
                let e = quinn::Endpoint::client(bind)?;
                self.endpoints.insert(addr.is_ipv6(), e.clone());
                e
            }
        };
        let had_pin = !self.pins.lock().is_empty();
        let conn = endpoint
            .connect_with(client_config(self.pins.clone())?, addr, "hearth")?
            .await
            .context("connect")?;
        if !had_pin {
            let pins = self.pins.lock().clone();
            let _ = events.send(NetEvent::Pins(pins));
        }

        let mut binding = [0u8; 32];
        conn.export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, b"")
            .map_err(|_| anyhow!("exporter"))?;
        let session = Session::raw(conn);
        let (mut send, mut recv) = session.open_bi().await?;
        let sig = cfg.identity.sign(&[AUTH_SIGN_CONTEXT, &binding].concat());
        let mut buf = Vec::new();
        write_msg(
            &mut send,
            &ClientMsg::Hello {
                version: PROTOCOL_VERSION,
                identity: cfg.identity.public,
                sig,
            },
            &mut buf,
        )
        .await?;
        match read_msg::<_, ServerMsg>(&mut recv, &mut buf).await? {
            Some(ServerMsg::Welcome {
                one_time_remaining,
                has_bundle,
            }) => Ok(Connected {
                session,
                send,
                recv,
                one_time_remaining,
                has_bundle,
            }),
            Some(ServerMsg::Error { code, .. }) => bail!("server refused: {code:?}"),
            other => bail!("unexpected greeting {other:?}"),
        }
    }
}

fn client_config(pins: Arc<Mutex<Vec<[u8; 32]>>>) -> Result<quinn::ClientConfig> {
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
    let qc = quinn::crypto::rustls::QuicClientConfig::try_from(tls)?;
    let mut cc = quinn::ClientConfig::new(Arc::new(qc));
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(Duration::from_secs(30).try_into().unwrap()))
        .keep_alive_interval(Some(Duration::from_secs(5)))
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
    pins: Arc<Mutex<Vec<[u8; 32]>>>,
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
