//! TLS identities of the relay.
//!
//! Two kinds of clients, which both say that they speak what browsers do, so
//! that nothing in clear names the app. What tells them apart is that apps take
//! Ed25519 signatures, and browsers do not:
//!
//! * Native apps get a long-lived self-signed Ed25519 certificate that they pin
//!   on first use.
//! * Browsers get either a CA-issued certificate given by the operator, or,
//!   without one, short-lived ECDSA P-256 certificates that they accept through
//!   `serverCertificateHashes` (the Web platform caps their validity at 14 days).
//!   They rotate on fixed slots and the hashes of the current and next one are
//!   handed to connected browsers, so a browser that comes back at least every
//!   ~12 days never loses its pin.
//!
//! The relays of a cluster derive both from their secret: a client may reach
//! any of them, and pins them as one.

use crate::cluster::Secret;
use crate::config::Browsers;
use crate::cut;
use crate::ids::Ids;
use crate::store::replace;
use anyhow::{Context, Result, ensure};
use hearth_crypto::prims::hkdf;
use hearth_proto::{ALPN, IDLE_SECS, RELAY_KEEP_ALIVE_SECS, TCP_ALPN, WebBinding, hex};
use parking_lot::RwLock;
use rustls::SignatureScheme;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::LazyConfigAcceptor;
use tokio_rustls::server::TlsStream;
use x509_parser::prelude::{FromDer, X509Certificate};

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
    let params = rcgen::CertificateParams::new(vec!["localhost".to_string()])?;
    let cert = params.self_signed(&key)?;
    let (cert_der, key_der) = (cert.der().to_vec(), key.serialize_der());
    if let Some(dir) = dir {
        save_pair(dir, "tls", &cert_der, &key_der)?;
    }
    Ok((cert_der, key_der))
}

/// Save `<name>.cert.der` and `<name>.key.der`. Whatever stops it, both are
/// there only if they go together.
fn save_pair(dir: &Path, name: &str, cert: &[u8], key: &[u8]) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let cert_file = format!("{name}.cert.der");
    cut::step()?;
    if dir.join(&cert_file).exists() {
        std::fs::remove_file(dir.join(&cert_file))?;
    }
    replace(dir, &format!("{name}.key.der"), key)?;
    Ok(replace(dir, &cert_file, cert)?)
}

/// The same for a relay of a cluster: every one makes the same.
fn shared_native(secret: &Secret) -> Result<(Vec<u8>, Vec<u8>)> {
    let seed = secret.key("native certificate", 0);
    let key = aws_lc_rs::signature::Ed25519KeyPair::from_seed_unchecked(&seed)?.to_pkcs8()?;
    let key = rcgen::KeyPair::try_from(key.as_ref())?;
    let params = rcgen::CertificateParams::new(vec!["localhost".to_string()])?;
    let cert = params.self_signed(&key)?;
    Ok((cert.der().to_vec(), key.serialize_der()))
}

/// A P-256 key that signs the same bytes the same way each time (RFC 6979).
struct SharedKey {
    key: p256::ecdsa::SigningKey,
    public: Vec<u8>,
}

impl SharedKey {
    fn new(secret: &Secret, slot: i64) -> Result<Self> {
        let key = secret.key("browser certificate", slot);
        let key = p256::ecdsa::SigningKey::from_slice(&key)?;
        let public = key.verifying_key().to_sec1_point(false).as_bytes().to_vec();
        Ok(Self { key, public })
    }
}

impl rcgen::PublicKeyData for SharedKey {
    fn der_bytes(&self) -> &[u8] {
        &self.public
    }
    fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
        &rcgen::PKCS_ECDSA_P256_SHA256
    }
}

impl rcgen::SigningKey for SharedKey {
    fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        use p256::ecdsa::signature::Signer;
        let sig: p256::ecdsa::DerSignature = self.key.sign(msg);
        Ok(sig.as_bytes().to_vec())
    }
}

pub fn sha256(der: &[u8]) -> [u8; 32] {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, der)
        .as_ref()
        .try_into()
        .unwrap()
}

pub fn cert_fingerprint(der: &[u8]) -> String {
    hex(&sha256(der))
}

/// Room for outgoing datagrams; what is actually queued is bounded in time
/// per member (see `rooms::Pace`).
pub const DATAGRAM_SEND_BUFFER: usize = 256 * 1024;

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn certified(
    provider: &CryptoProvider,
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<Arc<CertifiedKey>> {
    let cert =
        CertifiedKey::from_der(chain, key, provider).context("tls certificate and private key")?;
    Ok(Arc::new(cert))
}

/// What browsers are served.
enum Web {
    /// The operator's certificate, and the host names it is reached by.
    Pki {
        cert: Arc<CertifiedKey>,
        hosts: Vec<String>,
        /// As a Unix time.
        expires: Option<u64>,
    },
    Auto(AutoState),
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

/// Certificates of the relay and the choice between them.
pub struct Certs {
    provider: Arc<CryptoProvider>,
    native: Arc<CertifiedKey>,
    pub native_der: Vec<u8>,
    /// What [`Certs::endpoint_config`] derives its keys from.
    seed: [u8; 32],
    source: Source,
    web: RwLock<Web>,
}

/// Where the browsers' certificates come from, without the operator's.
enum Source {
    /// Made here, and kept in this folder.
    Own(Option<PathBuf>),
    Cluster(Secret),
}

impl Source {
    fn dir(&self) -> Option<&Path> {
        match self {
            Self::Own(dir) => dir.as_deref(),
            Self::Cluster(_) => None,
        }
    }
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
    pub fn new(
        data_dir: Option<&Path>,
        browsers: &Browsers,
        secret: Option<Secret>,
    ) -> Result<Arc<Self>> {
        let provider = provider();
        let (cert_der, key_der) = match &secret {
            Some(secret) => shared_native(secret)?,
            None => load_or_create(data_dir)?,
        };
        let mut seed = [0; 32];
        hkdf(&[], &key_der, b"hearth-quic-endpoint-v1", &mut seed);
        let native = certified(
            &provider,
            vec![CertificateDer::from(cert_der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der)),
        )?;
        let source = match secret {
            Some(secret) => Source::Cluster(secret),
            None => Source::Own(data_dir.map(|d| d.join("webtransport"))),
        };
        let web = match pki(&provider, browsers)? {
            Some(w) => w,
            None => Web::Auto(auto(&provider, &source, now_secs(), BTreeMap::new())?),
        };
        Ok(Arc::new(Self {
            provider,
            native,
            native_der: cert_der,
            seed,
            source,
            web: RwLock::new(web),
        }))
    }

    /// The same keys at each start, so that the relay recognises the
    /// connections of the one that crashed, and ends them at the clients'
    /// next packet: they would otherwise wait 30 s for an answer. They differ
    /// from those of any other `node` of a cluster, which could otherwise be
    /// made to end the connections of this one.
    pub fn endpoint_config(&self, node: &str) -> quinn::EndpointConfig {
        let (reset, ids) = self.endpoint_keys(node);
        let reset = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &reset);
        let mut config = quinn::EndpointConfig::new(Arc::new(reset));
        // all the clients come at once after a crash; what ends a connection
        // is smaller than the packet it answers
        config.min_reset_interval(Duration::from_millis(1));
        config.cid_generator(move || Box::new(Ids::new(&ids)));
        config
    }

    /// What the relay signs with when it asks a push service to wake a
    /// device: the same at each start, and on every relay of a cluster.
    pub fn wake_key(&self) -> [u8; 32] {
        let mut key = [0; 32];
        hkdf(&[], &self.seed, b"hearth-wake-v1", &mut key);
        key
    }

    /// For the stateless resets, and for the connection ids.
    fn endpoint_keys(&self, node: &str) -> ([u8; 32], [u8; 32]) {
        let mut keys = ([0; 32], [0; 32]);
        let salt = node.as_bytes();
        hkdf(salt, &self.seed, b"stateless reset", &mut keys.0);
        hkdf(salt, &self.seed, b"connection ids", &mut keys.1);
        keys
    }

    /// Serve browsers what the settings and the certificate files now say.
    /// Returns whether that changed.
    pub fn set_browsers(&self, browsers: &Browsers) -> Result<bool> {
        let new = pki(&self.provider, browsers)?;
        let mut web = self.web.write();
        *web = match (&*web, new) {
            (Web::Auto(_), None) => return Ok(false),
            (
                Web::Pki { cert, hosts, .. },
                Some(Web::Pki {
                    cert: c, hosts: h, ..
                }),
            ) if cert.cert == c.cert && *hosts == h => {
                return Ok(false);
            }
            (_, Some(new)) => new,
            (_, None) => Web::Auto(auto(
                &self.provider,
                &self.source,
                now_secs(),
                BTreeMap::new(),
            )?),
        };
        Ok(true)
    }

    /// Move to the current slot if it changed. Cheap when nothing to do.
    pub fn rotate(&self) -> Result<()> {
        self.rotate_at(now_secs())
    }

    fn rotate_at(&self, now: i64) -> Result<()> {
        let current = |w: &Web| !matches!(w, Web::Auto(a) if a.slot != now.div_euclid(SLOT_SECS));
        if current(&self.web.read()) {
            return Ok(());
        }
        let mut web = self.web.write();
        if let Web::Auto(a) = &mut *web {
            let mem = std::mem::take(&mut a.mem);
            *a = auto(&self.provider, &self.source, now, mem)?;
        }
        Ok(())
    }

    /// Hashes browsers should pin (empty with a CA certificate).
    pub fn web_hashes(&self) -> Vec<[u8; 32]> {
        match &*self.web.read() {
            Web::Auto(a) => a.advertised.clone(),
            Web::Pki { .. } => Vec::new(),
        }
    }

    /// When the operator's certificate expires, as a Unix time. The relay's own
    /// are always good.
    pub fn expires(&self) -> Option<u64> {
        match &*self.web.read() {
            Web::Auto(_) => None,
            Web::Pki { expires, .. } => *expires,
        }
    }

    /// Does a browser's binding designate this relay?
    pub fn binding_ok(&self, binding: &WebBinding) -> bool {
        match (&*self.web.read(), binding) {
            (Web::Auto(a), WebBinding::CertHashes(list)) => {
                // every one: a list that also names another server's certificate
                // was signed for a connection that may not end here
                (1..=16).contains(&list.len()) && list.iter().all(|h| a.accepted.contains(h))
            }
            (Web::Pki { hosts, .. }, WebBinding::Host(h)) => {
                hosts.iter().any(|n| n.eq_ignore_ascii_case(h))
            }
            _ => false,
        }
    }
}

/// The operator's certificate, if the settings name one.
fn pki(provider: &CryptoProvider, browsers: &Browsers) -> Result<Option<Web>> {
    let (Some(cert), Some(key)) = (&browsers.certificate, &browsers.key) else {
        return Ok(None);
    };
    let chain = CertificateDer::pem_file_iter(cert)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .with_context(|| format!("browsers.certificate {}", cert.display()))?;
    ensure!(!chain.is_empty(), "no certificate in {}", cert.display());
    let key = PrivateKeyDer::from_pem_file(key)
        .with_context(|| format!("browsers.key {}", key.display()))?;
    let expires = X509Certificate::from_der(&chain[0]).ok();
    let expires = expires.and_then(|(_, c)| c.validity().not_after.timestamp().try_into().ok());
    Ok(Some(Web::Pki {
        expires,
        cert: certified(provider, chain, key)?,
        hosts: browsers.hosts.clone(),
    }))
}

/// The relay's own certificates at `now`. `mem` holds those already made.
fn auto(
    provider: &CryptoProvider,
    source: &Source,
    now: i64,
    mut mem: BTreeMap<i64, (Vec<u8>, Vec<u8>)>,
) -> Result<AutoState> {
    let slot = now.div_euclid(SLOT_SECS);
    let mut get = |k| slot_cert(source, &mut mem, k);
    let (prev, cur, next) = (get(slot - 1)?, get(slot)?, get(slot + 1)?);
    let serving = certified(
        provider,
        vec![CertificateDer::from(cur.0.clone())],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cur.1)),
    )?;
    let (hp, hc, hn) = (sha256(&prev.0), sha256(&cur.0), sha256(&next.0));
    mem.retain(|k, _| *k >= slot - 1);
    if let Some(dir) = source.dir() {
        prune_slots(dir, slot - 1);
    }
    tracing::info!("browser certificate slot {slot}: {}", hex(&hc));
    Ok(AutoState {
        slot,
        serving,
        advertised: vec![hc, hn],
        accepted: vec![hp, hc, hn],
        mem,
    })
}

fn is_app(hello: &ClientHello<'_>) -> bool {
    let schemes = hello.signature_schemes();
    schemes.contains(&SignatureScheme::ED25519)
}

impl ResolvesServerCert for Certs {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        if is_app(&hello) {
            return Some(self.native.clone());
        }
        match &*self.web.read() {
            Web::Pki { cert, .. } => Some(cert.clone()),
            Web::Auto(a) => Some(a.serving.clone()),
        }
    }
}

fn slot_cert(
    source: &Source,
    mem: &mut BTreeMap<i64, (Vec<u8>, Vec<u8>)>,
    k: i64,
) -> Result<(Vec<u8>, Vec<u8>)> {
    if let Some(c) = mem.get(&k) {
        return Ok(c.clone());
    }
    let paths = source.dir().map(|d| {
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
    let mut params = rcgen::CertificateParams::new(vec!["localhost".to_string()])?;
    let start = k * SLOT_SECS - SKEW_SECS;
    params.not_before = time::OffsetDateTime::from_unix_timestamp(start)?;
    params.not_after = time::OffsetDateTime::from_unix_timestamp(start + VALIDITY_SECS)?;
    let pair = match source {
        Source::Own(_) => {
            let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
            let cert = params.self_signed(&key)?;
            (cert.der().to_vec(), key.serialize_der())
        }
        Source::Cluster(secret) => {
            use p256::pkcs8::EncodePrivateKey;
            let key = SharedKey::new(secret, k)?;
            let cert = params.self_signed(&key)?;
            let pkcs8 = key.key.to_pkcs8_der().map_err(|e| anyhow::anyhow!("{e}"))?;
            (cert.der().to_vec(), pkcs8.as_bytes().to_vec())
        }
    };
    if let Some(dir) = source.dir() {
        save_pair(dir, &k.to_string(), &pair.0, &pair.1)?;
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

pub fn server_config(certs: Arc<Certs>, cluster: bool) -> Result<quinn::ServerConfig> {
    let mut tls = rustls::ServerConfig::builder_with_provider(certs.provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(certs);
    tls.alpn_protocols = vec![ALPN.to_vec()];
    if cluster {
        tls.alpn_protocols.push(crate::cluster::ALPN.to_vec());
    }
    tls.max_early_data_size = 0; // no 0-RTT: nothing replayable
    let qsc = quinn::crypto::rustls::QuicServerConfig::try_from(tls)?;
    let mut sc = quinn::ServerConfig::with_crypto(Arc::new(qsc));
    sc.transport_config(Arc::new(transport()));
    sc.migration(true); // survive client NAT rebinding / network switches
    Ok(sc)
}

/// TLS over TCP for clients whose network blocks UDP. Browsers only trust it
/// with a CA certificate configured.
#[derive(Clone)]
pub struct Tcp {
    app: Arc<rustls::ServerConfig>,
    browser: Arc<rustls::ServerConfig>,
}

impl Tcp {
    pub fn new(certs: &Arc<Certs>) -> Result<Self> {
        Ok(Self {
            app: Arc::new(tcp_config(certs.clone(), &TCP_ALPN)?),
            // Firefox offers HTTP/2 for a WebSocket too, which we do not speak
            browser: Arc::new(tcp_config(certs.clone(), &TCP_ALPN[1..])?),
        })
    }

    pub async fn accept(&self, stream: TcpStream) -> std::io::Result<TlsStream<TcpStream>> {
        let hello = LazyConfigAcceptor::new(Default::default(), stream).await?;
        let config = match is_app(&hello.client_hello()) {
            true => &self.app,
            false => &self.browser,
        };
        hello.into_stream(config.clone()).await
    }
}

fn tcp_config(certs: Arc<Certs>, speaks: &[&[u8]]) -> Result<rustls::ServerConfig> {
    let mut tls = rustls::ServerConfig::builder_with_provider(certs.provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(certs);
    tls.alpn_protocols = speaks.iter().map(|p| p.to_vec()).collect();
    tls.max_early_data_size = 0;
    Ok(tls)
}

/// What a connection may send that the relay has not read yet, all its
/// streams together: more than one stream may (quinn's 1.25 MB, which the
/// pace of files needs), so that those the relay never reads add little.
const RECEIVE_WINDOW: u32 = 2 * 1024 * 1024;
/// What the relay keeps to send again until the client says it has it: the
/// most of files in a second ([`crate::config::Files::rate`] as it comes,
/// 32 MiB) for a client 125 ms away.
const SEND_WINDOW: u64 = 4 * 1024 * 1024;

pub fn transport() -> quinn::TransportConfig {
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(Duration::from_secs(IDLE_SECS).try_into().unwrap()))
        .keep_alive_interval(Some(Duration::from_secs(RELAY_KEEP_ALIVE_SECS)))
        .mtu_discovery_config(Some(hearth_proto::quic::mtu_discovery()))
        // native: 1 control stream; HTTP/3: CONNECT + control, plus the
        // peer's H3 control and QPACK unidirectional streams
        .max_concurrent_bidi_streams(4u32.into())
        .max_concurrent_uni_streams(4u32.into())
        .receive_window(RECEIVE_WINDOW.into())
        .send_window(SEND_WINDOW)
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
        let certs = Certs::new(Some(&dir), &Browsers::default(), None).unwrap();
        let h = certs.web_hashes();
        assert_eq!(h.len(), 2);
        assert_ne!(h[0], h[1]);
        assert!(certs.binding_ok(&WebBinding::CertHashes(vec![h[1]])));
        assert!(certs.binding_ok(&WebBinding::CertHashes(h.clone())));
        assert!(!certs.binding_ok(&WebBinding::CertHashes(vec![[7; 32]])));
        assert!(!certs.binding_ok(&WebBinding::CertHashes(vec![h[0], [7; 32]])));
        assert!(!certs.binding_ok(&WebBinding::CertHashes(vec![])));
        assert!(!certs.binding_ok(&WebBinding::Host("localhost".into())));
        // persisted: a restart serves the same certificates
        let again = Certs::new(Some(&dir), &Browsers::default(), None).unwrap();
        assert_eq!(again.web_hashes(), h);
        let _ = std::fs::remove_dir_all(&dir);
        const _: () = assert!(VALIDITY_SECS <= 14 * 86_400);
        // the next slot is still valid when advertised
        const _: () = assert!(SLOT_SECS * 2 <= VALIDITY_SECS);
    }

    #[test]
    fn the_shared_key_signs_the_same_way_each_time() {
        use p256::ecdsa::{DerSignature, signature::Verifier};
        use rcgen::SigningKey;
        let secret = Secret::new(&hearth_crypto::prims::random::<32>()).unwrap();
        let key = SharedKey::new(&secret, 1).unwrap();
        let sig = key.sign(b"message").unwrap();
        assert_eq!(key.sign(b"message").unwrap(), sig);
        let sig = DerSignature::from_bytes(&sig).unwrap();
        key.key.verifying_key().verify(b"message", &sig).unwrap();
    }

    #[test]
    fn the_relays_of_a_cluster_have_the_same_certificates() {
        let secret = |s: [u8; 32]| Some(Secret::new(&s).unwrap());
        let shared: [u8; 32] = hearth_crypto::prims::random();
        let certs = |s| Certs::new(None, &Browsers::default(), secret(s)).unwrap();
        let (a, b) = (certs(shared), certs(shared));
        assert_eq!(a.native_der, b.native_der);
        assert_eq!(a.web_hashes(), b.web_hashes());
        assert!(a.binding_ok(&WebBinding::CertHashes(b.web_hashes())));
        let later = now_secs() + SLOT_SECS;
        let next = a.web_hashes()[1];
        for c in [&a, &b] {
            c.rotate_at(later).unwrap();
            assert_eq!(c.web_hashes()[0], next);
        }
        let other = certs(hearth_crypto::prims::random());
        assert_ne!(other.native_der, a.native_der);
        assert_ne!(other.web_hashes(), a.web_hashes());
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hearth-tls-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn state<T>(certs: &Certs, f: impl FnOnce(&AutoState) -> T) -> T {
        match &*certs.web.read() {
            Web::Auto(a) => f(a),
            Web::Pki { .. } => panic!("the operator's certificate"),
        }
    }

    /// notBefore and notAfter of a DER certificate, as Unix times: the first
    /// two UTCTimes (`YYMMDDHHMMSSZ`) in it are its validity.
    fn validity(der: &[u8]) -> (i64, i64) {
        let times: Vec<i64> = der
            .windows(15)
            .filter(|w| w[0] == 0x17 && w[1] == 13 && w[14] == b'Z')
            .take(2)
            .map(|w| {
                let n = |i: usize| (w[2 + i] - b'0') * 10 + (w[3 + i] - b'0');
                let date = time::Date::from_calendar_date(
                    2000 + i32::from(n(0)),
                    time::Month::try_from(n(2)).unwrap(),
                    n(4),
                )
                .unwrap();
                date.with_hms(n(6), n(8), n(10))
                    .unwrap()
                    .assume_utc()
                    .unix_timestamp()
            })
            .collect();
        (times[0], times[1])
    }

    #[test]
    fn rotation_constants() {
        assert_eq!(SLOT_SECS, 518_400); // 6 days
        assert_eq!(VALIDITY_SECS, 1_123_200); // 13 days
        assert_eq!(SKEW_SECS, 3_600);
    }

    #[test]
    fn clock_is_unix_seconds() {
        let sys = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert!((now_secs() - sys).abs() <= 1, "{} vs {sys}", now_secs());
    }

    #[test]
    fn hex_and_fingerprints() {
        assert_eq!(hex(&[0x00, 0xab, 0x10, 0xff]), "00ab10ff");
        assert_eq!(
            cert_fingerprint(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn slots_move_forward_and_old_ones_are_pruned() {
        let dir = temp_dir("slots");
        let certs = Certs::new(Some(&dir), &Browsers::default(), None).unwrap();
        let web = dir.join("webtransport");
        // a few slots ahead: everything from now is pruned, and the dates
        // still fit the certificates' two-digit years
        let s = now_secs() / SLOT_SECS + 5;
        let t = s * SLOT_SECS + 10;
        certs.rotate_at(t).unwrap();
        let cert = |k: i64| std::fs::read(web.join(format!("{k}.cert.der"))).unwrap();
        // each slot's certificate: valid from an hour before its slot,
        // for 13 days
        for k in [s - 1, s, s + 1] {
            let start = k * SLOT_SECS - SKEW_SECS;
            assert_eq!(
                validity(&cert(k)),
                (start, start + VALIDITY_SECS),
                "slot {k}"
            );
        }
        let (prev, cur, next) = (sha256(&cert(s - 1)), sha256(&cert(s)), sha256(&cert(s + 1)));
        assert_eq!(certs.web_hashes(), vec![cur, next]);
        state(&certs, |a| assert_eq!(a.accepted, vec![prev, cur, next]));
        let serving = state(&certs, |a| a.serving.cert[0].to_vec());
        assert_eq!(serving, cert(s));
        // the same slot later: nothing changes
        certs.rotate_at(t + SLOT_SECS - 20).unwrap();
        assert_eq!(certs.web_hashes(), vec![cur, next]);
        // the next slot: the advertised next becomes current, the old
        // current is still accepted, and the slot before it is removed
        certs.rotate_at(t + SLOT_SECS).unwrap();
        let after = sha256(&cert(s + 2));
        assert_eq!(certs.web_hashes(), vec![next, after]);
        state(&certs, |a| assert_eq!(a.accepted, vec![cur, next, after]));
        assert!(certs.binding_ok(&WebBinding::CertHashes(vec![cur])));
        assert!(!certs.binding_ok(&WebBinding::CertHashes(vec![prev])));
        let mut files: Vec<_> = std::fs::read_dir(&web)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        let expect: Vec<String> = [s, s + 1, s + 2]
            .iter()
            .flat_map(|k| [format!("{k}.cert.der"), format!("{k}.key.der")])
            .collect();
        assert_eq!(files, expect);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn memory_mode_keeps_three_slots() {
        let certs = Certs::new(None, &Browsers::default(), None).unwrap();
        let s = now_secs() / SLOT_SECS + 5;
        certs.rotate_at(s * SLOT_SECS).unwrap();
        let first = certs.web_hashes();
        certs.rotate_at((s + 1) * SLOT_SECS).unwrap();
        assert_eq!(certs.web_hashes()[0], first[1]);
        state(&certs, |a| {
            assert_eq!(
                a.mem.keys().copied().collect::<Vec<_>>(),
                vec![s, s + 1, s + 2]
            );
        });
        // a binding that names many hashes is refused, and so is one that
        // names a certificate of someone else
        let mut many = vec![first[1]; 16];
        assert!(certs.binding_ok(&WebBinding::CertHashes(many.clone())));
        many[15] = [9; 32];
        assert!(!certs.binding_ok(&WebBinding::CertHashes(many.clone())));
        many[15] = first[1];
        many.push(first[1]);
        assert!(!certs.binding_ok(&WebBinding::CertHashes(many)));
        // what the relay calls now and then goes to the present slot
        certs.rotate().unwrap();
        state(&certs, |a| assert_eq!(a.slot, now_secs() / SLOT_SECS));
    }

    #[test]
    fn identity_is_recreated_when_half_of_it_is_missing() {
        let dir = temp_dir("half");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tls.cert.der"), b"stale").unwrap();
        let (cert, key) = load_or_create(Some(&dir)).unwrap();
        assert_ne!(cert, b"stale");
        assert_eq!(std::fs::read(dir.join("tls.cert.der")).unwrap(), cert);
        assert_eq!(std::fs::read(dir.join("tls.key.der")).unwrap(), key);
        // and kept from then on
        assert_eq!(load_or_create(Some(&dir)).unwrap(), (cert, key));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_relay_keeps_its_endpoint_keys_to_itself() {
        let dir = temp_dir("endpoint");
        let new = |dir| Certs::new(dir, &Browsers::default(), None).unwrap();
        let node = || {
            let rng = aws_lc_rs::rand::SystemRandom::new();
            hex(&aws_lc_rs::rand::generate::<[u8; 8]>(&rng).unwrap().expose())
        };
        let (a, b) = (node(), node());
        let first = new(Some(&*dir)).endpoint_keys(&a);
        let again = new(Some(&*dir)).endpoint_keys(&a);
        assert_eq!(again, first, "after a restart");
        let other_node = new(Some(&*dir)).endpoint_keys(&b);
        for other in [other_node, new(None).endpoint_keys(&a)] {
            assert!(other.0 != first.0 && other.1 != first.1);
        }
        assert_ne!(first.0, first.1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_relay_wakes_devices_with_a_key_of_its_own() {
        let dir = temp_dir("wake");
        let new = |dir| Certs::new(dir, &Browsers::default(), None).unwrap();
        let first = new(Some(&*dir)).wake_key();
        assert_eq!(new(Some(&*dir)).wake_key(), first, "after a restart");
        assert_ne!(new(None).wake_key(), first);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_identity_cut_while_it_is_saved_is_made_again() {
        let (dir, provider) = (temp_dir("cut"), provider());
        for (n, stale) in (0..).flat_map(|n| [(n, false), (n, true)]) {
            std::fs::create_dir_all(&dir).unwrap();
            if stale {
                std::fs::write(dir.join("tls.cert.der"), b"stale").unwrap();
            }
            cut::before(n);
            let first = load_or_create(Some(&dir));
            cut::before(usize::MAX);
            let (cert, key) = load_or_create(Some(&dir)).unwrap();
            let chain = vec![CertificateDer::from(cert.clone())];
            let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.clone()));
            let certified = certified(&provider, chain, key_der).unwrap();
            assert!(certified.keys_match().is_ok(), "cut before step {n}");
            std::fs::remove_dir_all(&dir).unwrap();
            if let Ok(first) = first {
                assert_eq!(first, (cert, key), "kept");
                if stale {
                    break;
                }
            }
        }
    }

    #[test]
    fn ca_certificate_binds_host_names() {
        let dir = temp_dir("pki");
        std::fs::create_dir_all(&dir).unwrap();
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["chat.example.org".into()]).unwrap();
        params.not_after = time::OffsetDateTime::from_unix_timestamp(2_000_000_000).unwrap();
        let cert = params.self_signed(&key).unwrap();
        std::fs::write(dir.join("cert.pem"), cert.pem()).unwrap();
        std::fs::write(dir.join("key.pem"), key.serialize_pem()).unwrap();
        let browsers = Browsers {
            certificate: Some(dir.join("cert.pem")),
            key: Some(dir.join("key.pem")),
            hosts: vec!["Chat.Example.org".into()],
        };
        let certs = Certs::new(None, &browsers, None).unwrap();
        assert!(certs.web_hashes().is_empty());
        assert_eq!(certs.expires(), Some(2_000_000_000));
        let own = Certs::new(None, &Browsers::default(), None).unwrap();
        assert_eq!(own.expires(), None);
        assert!(certs.binding_ok(&WebBinding::Host("chat.example.org".into())));
        assert!(certs.binding_ok(&WebBinding::Host("CHAT.example.org".into())));
        assert!(!certs.binding_ok(&WebBinding::Host("example.org".into())));
        assert!(!certs.binding_ok(&WebBinding::CertHashes(vec![sha256(cert.der())])));
        // browsers get the CA certificate, native clients the pinned one
        assert_eq!(served(&certs, false), cert.der().to_vec());
        assert_eq!(served(&certs, true), certs.native_der);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Accepts any certificate: these tests look at which one is served.
    #[derive(Debug)]
    struct AnyCert(Arc<CryptoProvider>);

    impl rustls::client::danger::ServerCertVerifier for AnyCert {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &rustls::pki_types::ServerName<'_>,
            _: &[u8],
            _: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    /// The certificate a client gets, which takes Ed25519 (the apps) or not
    /// (browsers), over an in-memory TLS handshake with the relay's choice.
    fn served(certs: &Arc<Certs>, ed25519: bool) -> Vec<u8> {
        let mut provider = (*certs.provider).clone();
        if !ed25519 {
            let all = provider.signature_verification_algorithms.mapping;
            let browser = |s: &rustls::SignatureScheme| *s != rustls::SignatureScheme::ED25519;
            let mapping: Vec<_> = all.iter().filter(|(s, _)| browser(s)).copied().collect();
            provider.signature_verification_algorithms.mapping = mapping.leak();
        }
        let provider = Arc::new(provider);
        let mut sc = rustls::ServerConfig::builder_with_provider(certs.provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(certs.clone());
        sc.alpn_protocols = vec![ALPN.to_vec()];
        let mut cc = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCert(provider)))
            .with_no_client_auth();
        cc.alpn_protocols = vec![ALPN.to_vec()];
        let mut client =
            rustls::ClientConnection::new(Arc::new(cc), "localhost".try_into().unwrap()).unwrap();
        let mut server = rustls::ServerConnection::new(Arc::new(sc)).unwrap();
        for _ in 0..10 {
            let mut buf = Vec::new();
            client.write_tls(&mut buf).unwrap();
            server.read_tls(&mut &buf[..]).unwrap();
            server.process_new_packets().unwrap();
            let mut buf = Vec::new();
            server.write_tls(&mut buf).unwrap();
            client.read_tls(&mut &buf[..]).unwrap();
            client.process_new_packets().unwrap();
            if let Some(c) = client.peer_certificates() {
                return c[0].to_vec();
            }
        }
        panic!("no certificate served");
    }

    #[test]
    fn certificate_follows_the_client() {
        let certs = Certs::new(None, &Browsers::default(), None).unwrap();
        let web = state(&certs, |a| a.serving.cert[0].to_vec());
        assert_eq!(served(&certs, true), certs.native_der);
        assert_eq!(served(&certs, false), web);
        assert_eq!(sha256(&web), certs.web_hashes()[0]);
    }

    #[test]
    fn transport_settings() {
        let t = format!("{:?}", transport());
        for field in [
            "max_concurrent_bidi_streams: 4,",
            "max_concurrent_uni_streams: 4,",
            "stream_receive_window: 1250000,",
            " receive_window: 2097152,",
            "send_window: 4194304,",
            "max_idle_timeout: Some(30000)",
            "keep_alive_interval: Some(25s)",
            "upper_bound: 1452, minimum_change: 127",
            "datagram_receive_buffer_size: Some(262144)",
            "datagram_send_buffer_size: 262144",
        ] {
            assert!(t.contains(field), "{field} not in {t}");
        }
    }
}
