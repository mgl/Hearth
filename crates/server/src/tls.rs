//! TLS identities of the relay.
//!
//! One UDP port, two kinds of clients, told apart by ALPN in the ClientHello:
//!
//! * `hearth/1` (native apps): a long-lived self-signed Ed25519 certificate that
//!   clients pin on first use.
//! * `h3` (browsers, WebTransport): either a CA-issued certificate given by the
//!   operator, or — without one — short-lived ECDSA P-256 certificates that
//!   browsers accept through `serverCertificateHashes` (the Web platform caps
//!   their validity at 14 days). They rotate on fixed slots and the hashes of the
//!   current and next one are handed to connected browsers, so a browser that
//!   comes back at least every ~12 days never loses its pin.

use anyhow::{Context, Result};
use hearth_proto::{ALPN, WEB_ALPN, WebBinding};
use parking_lot::RwLock;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Rotation period of the browser certificates.
const SLOT_SECS: i64 = 6 * 86_400;
/// Validity of one browser certificate (≤ 14 days, the Web platform limit).
const VALIDITY_SECS: i64 = 13 * 86_400;
/// Backdating against client clock skew.
const SKEW_SECS: i64 = 3_600;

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

pub fn sha256(der: &[u8]) -> [u8; 32] {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, der)
        .as_ref()
        .try_into()
        .unwrap()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn cert_fingerprint(der: &[u8]) -> String {
    hex(&sha256(der))
}

/// Room for outgoing datagrams; what is actually queued is bounded in time
/// per member (see `rooms::Pace`).
pub const DATAGRAM_SEND_BUFFER: usize = 64 * 1024;

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn certified(
    provider: &CryptoProvider,
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<Arc<CertifiedKey>> {
    let key = provider
        .key_provider
        .load_private_key(key)
        .context("tls private key")?;
    Ok(Arc::new(CertifiedKey::new(chain, key)))
}

/// Operator-provided certificate for browsers (Web PKI).
#[derive(Debug, Clone)]
pub struct WebPki {
    pub cert_pem: PathBuf,
    pub key_pem: PathBuf,
    /// Host names browsers use to reach this relay (bound into their auth).
    pub names: Vec<String>,
}

enum WebMode {
    Pki { names: Vec<String> },
    Auto { dir: Option<PathBuf> },
}

struct AutoState {
    slot: i64,
    serving: Arc<CertifiedKey>,
    /// Hashes advertised to browsers: current and next slot.
    advertised: Vec<[u8; 32]>,
    /// Hashes a valid binding may name: previous, current and next slot.
    accepted: Vec<[u8; 32]>,
    /// Memory-only mode keeps generated slots here.
    mem: BTreeMap<i64, (Vec<u8>, Vec<u8>)>,
}

/// Certificates of the relay and the ALPN-based choice between them.
pub struct Certs {
    provider: Arc<CryptoProvider>,
    native: Arc<CertifiedKey>,
    pub native_der: Vec<u8>,
    web_pki: Option<Arc<CertifiedKey>>,
    mode: WebMode,
    auto: RwLock<Option<AutoState>>,
}

impl std::fmt::Debug for Certs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Certs")
    }
}

fn now_secs() -> i64 {
    (hearth_proto::now_millis() / 1000) as i64
}

impl Certs {
    pub fn new(data_dir: Option<&Path>, web: Option<&WebPki>) -> Result<Arc<Self>> {
        let provider = provider();
        let (cert_der, key_der) = load_or_create(data_dir)?;
        let native = certified(
            &provider,
            vec![CertificateDer::from(cert_der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der)),
        )?;
        let (web_pki, mode) = match web {
            Some(w) => {
                let chain = CertificateDer::pem_file_iter(&w.cert_pem)
                    .context("open web certificate")?
                    .collect::<Result<Vec<_>, _>>()
                    .context("parse web certificate")?;
                anyhow::ensure!(
                    !chain.is_empty(),
                    "no certificate in {}",
                    w.cert_pem.display()
                );
                let key = PrivateKeyDer::from_pem_file(&w.key_pem).context("web private key")?;
                anyhow::ensure!(
                    !w.names.is_empty(),
                    "a CA certificate needs at least one --web-name"
                );
                let names = w.names.iter().map(|n| n.to_ascii_lowercase()).collect();
                (
                    Some(certified(&provider, chain, key)?),
                    WebMode::Pki { names },
                )
            }
            None => (
                None,
                WebMode::Auto {
                    dir: data_dir.map(|d| d.join("webtransport")),
                },
            ),
        };
        let certs = Arc::new(Self {
            provider,
            native,
            native_der: cert_der,
            web_pki,
            mode,
            auto: RwLock::new(None),
        });
        certs.rotate()?;
        Ok(certs)
    }

    /// Move to the current slot if it changed. Cheap when nothing to do.
    pub fn rotate(&self) -> Result<()> {
        let WebMode::Auto { dir } = &self.mode else {
            return Ok(());
        };
        let slot = now_secs().div_euclid(SLOT_SECS);
        if self.auto.read().as_ref().is_some_and(|a| a.slot == slot) {
            return Ok(());
        }
        let mut guard = self.auto.write();
        let mut mem = guard.take().map(|a| a.mem).unwrap_or_default();
        let mut get =
            |k: i64| -> Result<(Vec<u8>, Vec<u8>)> { slot_cert(dir.as_deref(), &mut mem, k) };
        let (prev, cur, next) = (get(slot - 1)?, get(slot)?, get(slot + 1)?);
        let serving = certified(
            &self.provider,
            vec![CertificateDer::from(cur.0.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cur.1.clone())),
        )?;
        let (hp, hc, hn) = (sha256(&prev.0), sha256(&cur.0), sha256(&next.0));
        mem.retain(|k, _| *k >= slot - 1);
        if let Some(dir) = dir {
            prune_slots(dir, slot - 1);
        }
        tracing::info!("browser certificate slot {slot}: {}", hex(&hc));
        *guard = Some(AutoState {
            slot,
            serving,
            advertised: vec![hc, hn],
            accepted: vec![hp, hc, hn],
            mem,
        });
        Ok(())
    }

    /// Hashes browsers should pin (empty with a CA certificate).
    pub fn web_hashes(&self) -> Vec<[u8; 32]> {
        self.auto
            .read()
            .as_ref()
            .map(|a| a.advertised.clone())
            .unwrap_or_default()
    }

    /// Does a browser's binding designate this relay?
    pub fn binding_ok(&self, binding: &WebBinding) -> bool {
        match (&self.mode, binding) {
            (WebMode::Auto { .. }, WebBinding::CertHashes(list)) => {
                let auto = self.auto.read();
                let Some(a) = auto.as_ref() else { return false };
                list.len() <= 16 && list.iter().any(|h| a.accepted.contains(h))
            }
            (WebMode::Pki { names }, WebBinding::Host(h)) => {
                names.iter().any(|n| n.eq_ignore_ascii_case(h))
            }
            _ => false,
        }
    }
}

impl ResolvesServerCert for Certs {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let mut native = false;
        let mut web = false;
        for p in hello.alpn().into_iter().flatten() {
            native |= p == ALPN;
            web |= p == WEB_ALPN;
        }
        if web && !native {
            if let Some(k) = &self.web_pki {
                return Some(k.clone());
            }
            return self.auto.read().as_ref().map(|a| a.serving.clone());
        }
        Some(self.native.clone())
    }
}

fn slot_cert(
    dir: Option<&Path>,
    mem: &mut BTreeMap<i64, (Vec<u8>, Vec<u8>)>,
    k: i64,
) -> Result<(Vec<u8>, Vec<u8>)> {
    if let Some(c) = mem.get(&k) {
        return Ok(c.clone());
    }
    let paths = dir.map(|d| {
        (
            d.join(format!("{k}.cert.der")),
            d.join(format!("{k}.key.der")),
        )
    });
    if let Some((c, kp)) = &paths
        && let (Ok(c), Ok(kd)) = (std::fs::read(c), std::fs::read(kp))
    {
        mem.insert(k, (c.clone(), kd.clone()));
        return Ok((c, kd));
    }
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
    let mut params =
        rcgen::CertificateParams::new(vec!["localhost".to_string(), "hearth".to_string()])?;
    let start = k * SLOT_SECS - SKEW_SECS;
    params.not_before = time::OffsetDateTime::from_unix_timestamp(start)?;
    params.not_after = time::OffsetDateTime::from_unix_timestamp(start + VALIDITY_SECS)?;
    let cert = params.self_signed(&key)?;
    let pair = (cert.der().to_vec(), key.serialize_der());
    if let Some((c, kp)) = &paths {
        std::fs::create_dir_all(c.parent().unwrap())?;
        crate::store::write_private(kp, &pair.1)?;
        std::fs::write(c, &pair.0)?;
    }
    mem.insert(k, pair.clone());
    Ok(pair)
}

fn prune_slots(dir: &Path, keep_from: i64) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(slot) = name
            .to_str()
            .and_then(|n| n.split('.').next())
            .and_then(|s| s.parse::<i64>().ok())
        else {
            continue;
        };
        if slot < keep_from {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

pub fn server_config(certs: Arc<Certs>) -> Result<quinn::ServerConfig> {
    let mut tls = rustls::ServerConfig::builder_with_provider(certs.provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(certs);
    tls.alpn_protocols = vec![ALPN.to_vec(), WEB_ALPN.to_vec()];
    tls.max_early_data_size = 0; // no 0-RTT: nothing replayable
    let qsc = quinn::crypto::rustls::QuicServerConfig::try_from(tls)?;
    let mut sc = quinn::ServerConfig::with_crypto(Arc::new(qsc));
    sc.transport_config(Arc::new(transport()));
    sc.migration(true); // survive client NAT rebinding / network switches
    Ok(sc)
}

/// TLS over TCP for native clients whose network blocks UDP: same
/// certificate (the one they pin), same protocol name.
pub fn tcp_config(certs: Arc<Certs>) -> Result<rustls::ServerConfig> {
    let mut tls = rustls::ServerConfig::builder_with_provider(certs.provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(certs);
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.max_early_data_size = 0;
    Ok(tls)
}

pub fn transport() -> quinn::TransportConfig {
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(Duration::from_secs(30).try_into().unwrap()))
        .keep_alive_interval(Some(Duration::from_secs(10)))
        // native: 1 control stream; HTTP/3: CONNECT + control, plus the
        // peer's H3 control and QPACK unidirectional streams
        .max_concurrent_bidi_streams(4u32.into())
        .max_concurrent_uni_streams(4u32.into())
        .datagram_receive_buffer_size(Some(256 * 1024))
        .datagram_send_buffer_size(DATAGRAM_SEND_BUFFER)
        .congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_certs_respect_the_web_limit_and_rotate() {
        let dir = std::env::temp_dir().join(format!("hearth-tls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let certs = Certs::new(Some(&dir), None).unwrap();
        let h = certs.web_hashes();
        assert_eq!(h.len(), 2);
        assert_ne!(h[0], h[1]);
        assert!(certs.binding_ok(&WebBinding::CertHashes(vec![h[1]])));
        assert!(!certs.binding_ok(&WebBinding::CertHashes(vec![[7; 32]])));
        assert!(!certs.binding_ok(&WebBinding::Host("localhost".into())));
        // persisted: a restart serves the same certificates
        let again = Certs::new(Some(&dir), None).unwrap();
        assert_eq!(again.web_hashes(), h);
        let _ = std::fs::remove_dir_all(&dir);
        const _: () = assert!(VALIDITY_SECS <= 14 * 86_400);
        // the next slot is still valid when advertised
        const _: () = assert!(SLOT_SECS * 2 <= VALIDITY_SECS);
    }
}
