//! Clients for the relay tests: QUIC and TLS/TCP, with the native protocol
//! name and no certificate check (the tests are about the relay, not about
//! pinning).

#![allow(dead_code)]

pub mod metrics;
pub mod s3;

use std::net::SocketAddr;
use std::sync::Arc;

#[derive(Debug)]
struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

pub fn tls(alpn: &[u8]) -> rustls::ClientConfig {
    tls_with(rustls::crypto::aws_lc_rs::default_provider(), alpn)
}

/// The cryptography of a browser, which takes no Ed25519 signature.
pub fn browser() -> rustls::crypto::CryptoProvider {
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    let algorithms = &mut provider.signature_verification_algorithms;
    let ed25519 = |s: &rustls::SignatureScheme| *s == rustls::SignatureScheme::ED25519;
    let others = algorithms.mapping.iter().filter(|(s, _)| !ed25519(s));
    algorithms.mapping = others.copied().collect::<Vec<_>>().leak();
    provider
}

fn tls_with(provider: rustls::crypto::CryptoProvider, alpn: &[u8]) -> rustls::ClientConfig {
    let provider = Arc::new(provider);
    let mut c = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCert(provider)))
        .with_no_client_auth();
    c.alpn_protocols = vec![alpn.to_vec()];
    c
}

/// Of everyone in these tests who has a bundle.
pub const PASS: hearth_proto::Pass = [0x5A; 16];

/// `who`, as those who know them write to them.
pub fn known(who: hearth_proto::IdentityKey) -> hearth_proto::Recipient {
    let pass = Some(PASS);
    hearth_proto::Recipient { pass, ..who.into() }
}

/// What the relay wakes devices with.
pub fn wake_key(p: &Peer) -> Option<hearth_proto::WakeKey> {
    match p.welcome {
        hearth_proto::ServerMsg::Welcome { wake_key, .. } => wake_key,
        _ => None,
    }
}

/// A QUIC connection to the relay, or why there is none.
pub async fn quic(addr: SocketAddr) -> Result<quinn::Connection, quinn::ConnectionError> {
    let mut ep = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    let crypto =
        quinn::crypto::rustls::QuicClientConfig::try_from(tls(hearth_proto::ALPN)).unwrap();
    ep.set_default_client_config(quinn::ClientConfig::new(Arc::new(crypto)));
    ep.connect(addr, "localhost").unwrap().await
}

/// A TLS/TCP connection to the relay.
pub async fn tcp(
    addr: SocketAddr,
) -> std::io::Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
    let tcp = tokio::net::TcpStream::connect(addr).await?;
    tokio_rustls::TlsConnector::from(Arc::new(tls(hearth_proto::TCP_ALPN[0])))
        .connect("localhost".try_into().unwrap(), tcp)
        .await
}

/// The certificate a browser gets over TCP.
pub async fn browser_certificate(
    addr: SocketAddr,
) -> Option<rustls::pki_types::CertificateDer<'static>> {
    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(tls_with(browser(), b"http/1.1")))
        .connect("relay.example".try_into().unwrap(), tcp)
        .await
        .ok()?;
    Some(tls.get_ref().1.peer_certificates()?[0].clone().into_owned())
}

/// An authenticated client over TLS/TCP, speaking the control protocol.
pub struct Peer {
    pub id: hearth_crypto::identity::Identity,
    pub welcome: hearth_proto::ServerMsg,
    send: hearth_proto::tcp::ControlSend,
    recv: hearth_proto::tcp::ControlRecv,
    scratch: Vec<u8>,
    pub session: hearth_proto::tcp::TcpSession,
}

impl Peer {
    /// Signs in with a new identity.
    pub async fn new(addr: SocketAddr) -> Self {
        Self::with(addr, hearth_crypto::identity::Identity::generate()).await
    }

    /// Signs in with `id`.
    pub async fn with(addr: SocketAddr, id: hearth_crypto::identity::Identity) -> Self {
        Self::greet(addr, id, true).await.welcomed()
    }

    /// The same at a relay that may not let it in: `welcome` says.
    pub async fn knock(addr: SocketAddr, id: hearth_crypto::identity::Identity) -> Self {
        Self::greet(addr, id, true).await
    }

    /// An anonymous connection that the relay may not let in.
    pub async fn knock_anonymously(addr: SocketAddr) -> Self {
        Self::greet(addr, hearth_crypto::identity::Identity::generate(), false).await
    }

    /// An anonymous connection; its `id` is one the relay never learns.
    pub async fn anonymous(addr: SocketAddr) -> Self {
        Self::knock_anonymously(addr).await.welcomed()
    }

    fn welcomed(self) -> Self {
        let w = &self.welcome;
        assert!(
            matches!(w, hearth_proto::ServerMsg::Welcome { .. }),
            "{w:?}"
        );
        self
    }

    async fn greet(addr: SocketAddr, id: hearth_crypto::identity::Identity, sign_in: bool) -> Self {
        use hearth_proto::*;
        let tls = tokio::time::timeout(std::time::Duration::from_secs(10), tcp(addr))
            .await
            .expect("no answer from the relay")
            .expect("TLS/TCP");
        let mut binding = [0u8; 32];
        tls.get_ref()
            .1
            .export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, Some(b""))
            .unwrap();
        let (session, send, recv) = tcp::start(tls, 1 << 20, std::time::Duration::from_secs(60));
        let hello = if sign_in {
            ClientMsg::Hello {
                version: PROTOCOL_VERSION,
                key: Box::new(id.key().clone()),
                sig: Box::new(id.sign(&[AUTH_SIGN_CONTEXT, &binding].concat())),
            }
        } else {
            ClientMsg::Anonymous {
                version: PROTOCOL_VERSION,
                entry: None,
            }
        };
        let mut p = Self {
            welcome: ServerMsg::Replaced,
            id,
            send,
            recv,
            scratch: Vec::new(),
            session,
        };
        p.send(&hello).await;
        p.welcome = p.next().await;
        p
    }

    /// Publishes a new bundle.
    pub async fn publish(&mut self) {
        let prekeys = hearth_crypto::x3dh::PrekeyStore::new(hearth_proto::now_millis());
        self.send(&hearth_proto::ClientMsg::PublishBundle {
            key: Box::new(self.id.key().clone()),
            signed_prekey: Box::new(prekeys.signed_prekey(&self.id)),
            pass: PASS,
            wake: None,
        })
        .await;
        assert_eq!(self.sync().await, []);
    }

    /// Disconnects, keeping the identity to sign in with again.
    pub fn into_identity(self) -> hearth_crypto::identity::Identity {
        self.id
    }

    pub async fn send(&mut self, m: &hearth_proto::ClientMsg) {
        hearth_proto::frame::write_frame(&mut self.send, m)
            .await
            .unwrap();
    }

    /// The next message from the relay (within 10 s).
    pub async fn next(&mut self) -> hearth_proto::ServerMsg {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            hearth_proto::frame::read_frame(&mut self.recv, &mut self.scratch),
        )
        .await
        .expect("no message from the relay")
        .unwrap()
        .expect("the relay closed the stream")
    }

    /// Whether the relay ends the stream within 10 s (skipping what it
    /// sends before).
    pub async fn closed(&mut self) -> bool {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while let Ok(Some(_)) = hearth_proto::frame::read_frame::<_, hearth_proto::ServerMsg>(
                &mut self.recv,
                &mut self.scratch,
            )
            .await
            {}
        })
        .await
        .is_ok()
    }

    /// Everything the relay sent before it answers a ping: what earlier
    /// messages caused, in order.
    pub async fn sync(&mut self) -> Vec<hearth_proto::ServerMsg> {
        self.send(&hearth_proto::ClientMsg::Ping { t: 7 }).await;
        let mut before = Vec::new();
        loop {
            match self.next().await {
                hearth_proto::ServerMsg::Pong { t: 7 } => return before,
                m => before.push(m),
            }
        }
    }
}

/// A new certificate for `host`, as `cert.pem` and `key.pem` in `dir`.
pub fn certificate(
    dir: &std::path::Path,
    host: &str,
) -> (
    hearth_server::config::Browsers,
    rustls::pki_types::CertificateDer<'static>,
) {
    std::fs::create_dir_all(dir).unwrap();
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let cert = rcgen::CertificateParams::new(vec![host.into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    std::fs::write(dir.join("cert.pem"), cert.pem()).unwrap();
    std::fs::write(dir.join("key.pem"), key.serialize_pem()).unwrap();
    let browsers = hearth_server::config::Browsers {
        certificate: Some(dir.join("cert.pem")),
        key: Some(dir.join("key.pem")),
        hosts: vec![host.into()],
    };
    (browsers, cert.der().clone())
}

/// Upload tokens granted to `peer`: `count`, or fewer if that is all it may
/// have.
pub async fn tokens(peer: &mut Peer, anon: &mut Peer, count: usize) -> Vec<hearth_proto::Token> {
    use hearth_crypto::token::{Grant, Request};
    use hearth_proto::{ClientMsg, ServerMsg};
    anon.send(&ClientMsg::GetTokenKey { req: 1 }).await;
    let ServerMsg::TokenKey { req: 1, key } = anon.next().await else {
        panic!("no key");
    };
    let request = Request::new(count).unwrap();
    let blinded = request.blinded.clone();
    peer.send(&ClientMsg::GetTokens { req: 1, blinded }).await;
    let mut m = peer.next().await;
    // the relay that holds its prekeys may take a while to say it has none
    while matches!(m, ServerMsg::OneTimeLow { .. }) {
        m = peer.next().await;
    }
    let ServerMsg::Tokens {
        evaluated, proof, ..
    } = m
    else {
        panic!("{m:?}");
    };
    request.finish(&key, &Grant { evaluated, proof }).unwrap()
}
