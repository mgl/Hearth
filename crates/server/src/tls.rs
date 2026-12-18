use anyhow::{Context, Result};
use hearth_proto::ALPN;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Load the persisted self-signed Ed25519 TLS identity or create one.
/// Clients pin its fingerprint (trust on first use).
pub fn load_or_create(dir: Option<&Path>) -> Result<(Vec<u8>, Vec<u8>)> {
    if let Some(dir) = dir {
        let (c, k) = (dir.join("tls.cert.der"), dir.join("tls.key.der"));
        if c.exists() && k.exists() {
            return Ok((std::fs::read(c)?, std::fs::read(k)?));
        }
    }
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)?;
    let params = rcgen::CertificateParams::new(vec!["hearth".to_string()])?;
    let cert = params.self_signed(&key)?;
    let (cert_der, key_der) = (cert.der().to_vec(), key.serialize_der());
    if let Some(dir) = dir {
        std::fs::create_dir_all(dir)?;
        crate::store::write_private(&dir.join("tls.key.der"), &key_der)?;
        std::fs::write(dir.join("tls.cert.der"), &cert_der)?;
    }
    Ok((cert_der, key_der))
}

pub fn cert_fingerprint(der: &[u8]) -> String {
    let d = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, der);
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn server_config(cert: Vec<u8>, key: Vec<u8>) -> Result<quinn::ServerConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
        )
        .context("tls cert")?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.max_early_data_size = 0; // no 0-RTT: nothing replayable
    let qsc = quinn::crypto::rustls::QuicServerConfig::try_from(tls)?;
    let mut sc = quinn::ServerConfig::with_crypto(Arc::new(qsc));
    sc.transport_config(Arc::new(transport()));
    sc.migration(true); // survive client NAT rebinding / network switches
    Ok(sc)
}

pub fn transport() -> quinn::TransportConfig {
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(Duration::from_secs(30).try_into().unwrap()))
        .keep_alive_interval(Some(Duration::from_secs(10)))
        .max_concurrent_bidi_streams(1u32.into())
        .max_concurrent_uni_streams(0u32.into())
        .datagram_receive_buffer_size(Some(256 * 1024))
        .datagram_send_buffer_size(64 * 1024)
        .congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
    t
}
