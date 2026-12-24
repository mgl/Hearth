//! Hearth relay server.
//!
//! An untrusted, account-less relay: it authenticates connections by Ed25519
//! identity (proof of possession bound to the TLS session), stores prekey
//! bundles, queues opaque E2E payloads for offline recipients and forwards
//! encrypted call media between members of a room (SFU without decoding).
//! Clients send over a second, anonymous connection, so the relay does not
//! learn who sends a message. Several relays can make one service
//! (`cluster`).

mod blobs;
mod cluster;
pub mod config;
mod conn;
mod limits;
mod rooms;
mod sessions;
mod socket;
mod store;
mod telemetry;
mod tls;
mod tokens;
mod websocket;
mod wire;

#[cfg(feature = "otel")]
pub mod otel;

use anyhow::{Context, Result};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

pub use config::Config;
pub use tls::{cert_fingerprint, hex};

pub(crate) struct Shared {
    pub store: Mutex<store::Store>,
    /// The clients signed in here.
    pub sessions: sessions::Sessions,
    /// Where the identities this relay owns are signed in. Locked after
    /// `store`.
    pub attached: Mutex<HashMap<hearth_proto::IdentityKey, cluster::owner::Attached>>,
    pub cluster: cluster::Cluster,
    pub rooms: rooms::Rooms,
    pub per_ip: Mutex<HashMap<std::net::IpAddr, usize>>,
    pub next_conn_id: AtomicU64,
    /// As last read; `data` is the folder in use.
    pub config: RwLock<Config>,
    pub data: Option<PathBuf>,
    pub certs: Arc<tls::Certs>,
    pub blobs: blobs::Blobs,
    pub tokens: tokens::Tokens,
    /// Cancelled when the relay shuts down: connections close.
    pub closing: tokio_util::sync::CancellationToken,
    /// Every connection's task, waited for at shutdown.
    pub conns: tokio_util::task::TaskTracker,
}

impl Shared {
    /// Whether as many connections are open as allowed.
    fn full(&self) -> bool {
        self.conns.len() >= self.config.read().connections.max
    }
}

pub struct ServerHandle {
    pub addr: SocketAddr,
    pub cert_der: Vec<u8>,
    endpoint: quinn::Endpoint,
    shared: Arc<Shared>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    /// Ends quinn's tasks.
    quic: tokio_util::sync::CancellationToken,
    /// Completes once the UDP socket is closed.
    udp_closed: tokio::sync::oneshot::Receiver<()>,
}

impl ServerHandle {
    /// Messages waiting in the relay's queues for their recipients to
    /// acknowledge them.
    pub fn queued_messages(&self) -> usize {
        self.shared.store.lock().queued_total()
    }

    /// Messages waiting in one recipient's queue.
    pub fn queued_for(&self, to: &hearth_proto::IdentityKey) -> usize {
        self.shared.store.lock().queued_for(to)
    }

    /// Complete files stored here, and their bytes.
    pub fn files(&self) -> (u64, u64) {
        self.shared.blobs.stored()
    }

    /// Relays of the cluster, and how many of them can be reached, this one
    /// included.
    pub fn relays(&self) -> (usize, usize) {
        self.shared.cluster.counts()
    }

    /// Device lists kept.
    pub fn records(&self) -> usize {
        self.shared.store.lock().records()
    }

    /// SHA-256 hashes of the browser certificates to pin (current, next).
    /// Empty when a CA certificate is configured.
    pub fn web_hashes(&self) -> Vec<[u8; 32]> {
        self.shared.certs.web_hashes()
    }

    /// Take new settings and the present content of the certificate files,
    /// without closing a connection. Returns whether anything changed; on an
    /// error, nothing did. `listen` and `data` apply at the next start.
    pub fn reload(&self, new: &Config) -> Result<bool> {
        let certificate = self.shared.certs.set_browsers(&new.browsers)?;
        let mut config = self.shared.config.write();
        if *config == *new {
            return Ok(certificate);
        }
        if (config.listen, &config.data, &config.cluster) != (new.listen, &new.data, &new.cluster) {
            tracing::warn!("`listen`, `data` and [cluster] only change when the relay restarts");
        }
        *self.shared.blobs.limits.write() = new.files.clone();
        *config = new.clone();
        Ok(true)
    }

    /// Graceful shutdown: close connections, persist state, and give the
    /// port back. Once this returns, the UDP and TCP sockets are closed and
    /// a relay can start again on the same port.
    pub async fn shutdown(self) {
        let ServerHandle {
            endpoint,
            shared,
            tasks,
            quic,
            udp_closed,
            ..
        } = self;
        shared.closing.cancel();
        endpoint.close(0u32.into(), b"server shutdown");
        // the accept loops own the TCP listener and handles to the endpoint:
        // wait until they are gone, not only told to go
        for t in &tasks {
            t.abort();
        }
        for t in tasks {
            let _ = t.await;
        }
        shared.conns.close();
        if tokio::time::timeout(Duration::from_secs(5), shared.conns.wait())
            .await
            .is_err()
        {
            tracing::warn!("connections still open 5 s after shutdown");
        }
        if let Some(dir) = &shared.data {
            let snapshot = shared.store.lock().clone();
            if let Err(e) = store::save(dir, snapshot).await {
                tracing::error!("final snapshot failed: {e:#}");
            }
        }
        // time for the clients to hear of it
        let _ = tokio::time::timeout(Duration::from_secs(2), endpoint.wait_idle()).await;
        drop(endpoint);
        quic.cancel();
        if tokio::time::timeout(Duration::from_secs(5), udp_closed)
            .await
            .is_err()
        {
            tracing::warn!("UDP socket still open 5 s after shutdown");
        }
    }
}

pub async fn start(config: Config) -> Result<ServerHandle> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let cluster = cluster::Cluster::new(&config.cluster)?;
    let secret = cluster.secret().cloned();
    let certs = tls::Certs::new(config.data.as_deref(), &config.browsers, secret.clone())?;
    let cert_der = certs.native_der.clone();
    let server_config = tls::server_config(certs.clone(), !cluster.alone())?;
    let quic = tokio_util::sync::CancellationToken::new();
    let runtime: Arc<dyn quinn::Runtime> = Arc::new(socket::Tasks(quic.clone()));
    let socket::Bound {
        udp,
        udp_closed,
        tcp,
    } = socket::bind(config.listen, &runtime)
        .await
        .context("bind")?;
    let endpoint = quinn::Endpoint::new_with_abstract_socket(
        quinn::EndpointConfig::default(),
        Some(server_config),
        udp,
        runtime,
    )
    .context("endpoint")?;
    let addr = endpoint.local_addr()?;

    let initial = match &config.data {
        Some(dir) => store::load(dir).await.unwrap_or_else(|e| {
            tracing::warn!("could not load state ({e:#}), starting empty");
            store::Store::default()
        }),
        None => store::Store::default(),
    };

    let blobs = match &config.data {
        Some(dir) => blobs::Blobs::open(dir, config.files.clone()).context("blob storage")?,
        None => blobs::Blobs::memory(config.files.clone()),
    };
    let shared = Arc::new(Shared {
        store: Mutex::new(initial),
        sessions: Default::default(),
        attached: Default::default(),
        cluster,
        rooms: rooms::Rooms::default(),
        per_ip: Mutex::new(HashMap::new()),
        next_conn_id: AtomicU64::new(1),
        config: RwLock::new(config.clone()),
        data: config.data.clone(),
        certs,
        blobs,
        tokens: tokens::Tokens::new(hearth_proto::now_millis(), secret),
        closing: Default::default(),
        conns: Default::default(),
    });
    telemetry::register_gauges(&shared);

    let mut tasks = Vec::new();
    // accept loop
    {
        let endpoint = endpoint.clone();
        let shared = shared.clone();
        tasks.push(tokio::spawn(async move {
            while let Some(incoming) = endpoint.accept().await {
                let ip = incoming.remote_address().ip();
                let peer = shared.cluster.is_peer(ip.to_canonical());
                let over = if shared.full() {
                    Some("limit")
                } else if conn::ip_admit(&shared, ip) {
                    None
                } else {
                    Some("ip_limit")
                };
                if let Some(limit) = over
                    && !peer
                {
                    telemetry::rejected("quic", limit);
                    incoming.refuse();
                    continue;
                }
                let shared = shared.clone();
                shared.conns.clone().spawn(async move {
                    match incoming.await {
                        Ok(c) => conn::handle(shared.clone(), c, over).await,
                        Err(e) => {
                            telemetry::rejected("quic", "tls");
                            tracing::debug!("handshake failed: {e}");
                        }
                    }
                    if over.is_none() {
                        conn::ip_release(&shared, ip);
                    }
                });
            }
        }));
    }
    // rate control of each call member's downlink (RateCap to the senders)
    {
        let shared = shared.clone();
        tasks.push(tokio::spawn(async move {
            let mut tick = tokio::time::interval(hearth_proto::rate::TICK);
            loop {
                tick.tick().await;
                cluster::front::adapt_rates(&shared);
            }
        }));
    }
    if !shared.cluster.alone() {
        let (links, endpoint) = (shared.clone(), endpoint.clone());
        tasks.push(tokio::spawn(async move {
            if let Err(e) = cluster::link::run(links, endpoint).await {
                tracing::error!("links with the other relays: {e:#}");
            }
        }));
        tasks.push(tokio::spawn(cluster::repair::run(shared.clone())));
    }
    // the same service over TLS/TCP, on the same port, for clients whose
    // network blocks UDP
    match tcp {
        Ok(listener) => {
            let acceptor =
                tokio_rustls::TlsAcceptor::from(Arc::new(tls::tcp_config(shared.certs.clone())?));
            let shared = shared.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    let (stream, remote) = match listener.accept().await {
                        Ok(a) => a,
                        Err(_) => {
                            // out of descriptors or the like: do not spin
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    };
                    if shared.full() {
                        telemetry::rejected("tcp", "limit");
                        continue;
                    }
                    let ip = remote.ip();
                    if !conn::ip_admit(&shared, ip) {
                        telemetry::rejected("tcp", "ip_limit");
                        continue;
                    }
                    hearth_proto::tcp::tune(&stream);
                    let (shared, acceptor) = (shared.clone(), acceptor.clone());
                    shared.conns.clone().spawn(async move {
                        let tls = tokio::select! {
                            t = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream)) => t,
                            _ = shared.closing.cancelled() => {
                                conn::ip_release(&shared, ip);
                                return;
                            }
                        };
                        match tls {
                            Ok(Ok(tls)) => conn::handle_tcp(shared.clone(), tls, remote).await,
                            _ => {
                                telemetry::rejected("tcp", "tls");
                                tracing::debug!(%remote, "tcp: tls handshake failed");
                            }
                        }
                        conn::ip_release(&shared, ip);
                    });
                }
            }));
        }
        Err(e) => tracing::warn!("tcp fallback disabled, cannot listen on {addr}: {e}"),
    }
    // maintenance: expiry + periodic persistence
    {
        let shared = shared.clone();
        tasks.push(tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(15));
            loop {
                tick.tick().await;
                if let Err(e) = shared.certs.rotate() {
                    tracing::error!("browser certificate rotation failed: {e:#}");
                }
                shared.blobs.expire(hearth_proto::now_millis()).await;
                let snapshot = {
                    let mut st = shared.store.lock();
                    st.expire(hearth_proto::now_millis());
                    st.take_dirty().then(|| st.clone())
                };
                if let (Some(dir), Some(s)) = (&shared.data, snapshot)
                    && let Err(e) = store::save(dir, s).await
                {
                    tracing::error!("snapshot failed: {e:#}");
                }
            }
        }));
    }
    tracing::info!(
        "listening on {addr}, certificate SHA-256 {}",
        cert_fingerprint(&cert_der)
    );
    let web = shared.certs.web_hashes();
    if !web.is_empty() {
        tracing::info!(
            "browser certificate hashes: {}",
            web.iter().map(|h| hex(h)).collect::<Vec<_>>().join(",")
        );
    }
    Ok(ServerHandle {
        addr,
        cert_der,
        endpoint,
        shared,
        tasks,
        quic,
        udp_closed,
    })
}
