//! Hearth relay server.
//!
//! An untrusted, account-less relay: it authenticates connections by Ed25519
//! identity (proof of possession bound to the TLS session), stores prekey
//! bundles, queues opaque E2E payloads for offline recipients and forwards
//! encrypted call media between members of a room (SFU without decoding).
//! Clients send over a second, anonymous connection, so the relay does not
//! learn who sends a message. Several relays can make one service
//! (`cluster`).

pub mod admin;
pub mod alerts;
mod blobs;
mod bucket;
mod cluster;
mod conduct;
pub mod config;
mod conn;
mod cut;
pub mod health;
mod ids;
mod kv;
mod limits;
mod members;
mod networks;
mod outbox;
mod rooms;
mod sessions;
mod socket;
mod store;
mod tasks;
mod telemetry;
mod tls;
mod tokens;
mod wake;
mod websocket;
mod wire;

#[cfg(feature = "otel")]
pub mod otel;

use anyhow::{Context, Result};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::time::Duration;

pub use config::Config;
pub use hearth_proto::hex;
pub use telemetry::CountProblems;
pub use tls::cert_fingerprint;

pub(crate) struct Shared {
    pub store: store::Store,
    /// The clients signed in here.
    pub sessions: sessions::Sessions,
    /// Where the identities this relay owns are signed in. Only changed for
    /// an identity by the thread of `store` that has it.
    pub attached: Mutex<HashMap<hearth_proto::IdentityKey, cluster::owner::Attached>>,
    /// What people did not get, until they are told. In memory only.
    pub refused: Mutex<HashMap<hearth_proto::IdentityKey, cluster::Refused>>,
    pub cluster: cluster::Cluster,
    pub rooms: rooms::Rooms,
    pub networks: networks::Networks,
    /// Connections of clients being made.
    pub pending: AtomicUsize,
    pub next_conn_id: AtomicU64,
    /// As last read.
    pub config: RwLock<Config>,
    pub certs: Arc<tls::Certs>,
    pub blobs: blobs::Blobs,
    pub waker: wake::Waker,
    pub health: health::Watch,
    pub tokens: tokens::Tokens,
    /// Who may use the relay, if it is private.
    pub members: members::Members,
    /// Cancelled when the relay shuts down: connections close.
    pub closing: tokio_util::sync::CancellationToken,
    /// Every connection's task, waited for at shutdown.
    pub conns: tokio_util::task::TaskTracker,
    pub started: std::time::Instant,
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
    /// Ends by itself when the relay stops.
    maintenance: tokio::task::JoinHandle<()>,
    /// Ends quinn's tasks.
    quic: tokio_util::sync::CancellationToken,
    /// Completes once the UDP socket is closed.
    udp_closed: tokio::sync::oneshot::Receiver<()>,
}

impl ServerHandle {
    /// Messages waiting in the relay's queues for their recipients to
    /// acknowledge them.
    pub fn queued_messages(&self) -> usize {
        self.shared.store.queued().0 as usize
    }

    /// Messages waiting in one recipient's queue.
    pub async fn queued_for(&self, to: &hearth_proto::IdentityKey) -> usize {
        let who = *to;
        let queued = move |s: &mut store::Share| Ok(s.queued_for(&who));
        self.shared.store.with(to, queued).await.unwrap_or(0)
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
        self.shared.store.record_count() as usize
    }

    /// Who may use the relay if it is private, who asks to and who was
    /// refused.
    pub fn members(&self) -> Vec<hearth_proto::MemberInfo> {
        self.shared.members.everyone()
    }

    /// Let `who` in or not, as whoever runs the relay.
    pub async fn decide(
        &self,
        who: hearth_proto::IdentityKey,
        what: hearth_proto::Decision,
    ) -> Result<(), hearth_proto::ErrorCode> {
        members::decide(&self.shared, None, who, what).await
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
        self.shared.store.set_limits(&new.messages);
        *self.shared.rooms.limits.write() = new.calls.clone();
        self.shared.members.set_most(new.connections.requests);
        if config.private != new.private {
            let (shared, on) = (self.shared.clone(), new.private);
            tokio::spawn(async move {
                match members::set_private(&shared, on).await {
                    Ok(()) => tracing::info!(private = on, "who may use the relay has changed"),
                    Err(e) => tracing::error!("`private` not applied: {e:?}"),
                }
            });
        }
        *config = new.clone();
        Ok(true)
    }

    /// Graceful shutdown: close connections, persist state, and give the
    /// port back. Once this returns, the UDP and TCP sockets are closed and
    /// a relay can start again on the same port.
    #[inline(never)]
    pub fn shutdown(self) -> Boxed<()> {
        Box::pin(self.close())
    }

    async fn close(self) {
        let Self {
            endpoint,
            shared,
            tasks,
            maintenance,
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
        let _ = maintenance.await;
        if let Some(dir) = &shared.config.read().data {
            admin::closed(dir);
        }
        shared.store.close().await;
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

/// What [`start`] and [`ServerHandle::shutdown`] return.
///
/// An `async fn` is compiled again in every crate that awaits it, with all it
/// runs: the whole relay, 50 s for each test program. Boxed in a function that
/// is not inlined, it is compiled once, here.
pub type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[inline(never)]
pub fn start(config: Config) -> Boxed<Result<ServerHandle>> {
    Box::pin(run(config))
}

async fn run(config: Config) -> Result<ServerHandle> {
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
        certs.endpoint_config(&config.cluster.node),
        Some(server_config),
        udp,
        runtime,
    )
    .context("endpoint")?;
    let addr = endpoint.local_addr()?;

    let store = store::Store::open(config.data.as_deref())?;
    store.set_limits(&config.messages);
    let bucket = bucket::Bucket::open(&config.bucket)?;
    anyhow::ensure!(
        bucket.is_none() || config.data.is_some(),
        "a bucket needs a data folder, for the files under way"
    );
    let mut blobs = match &config.data {
        Some(dir) => blobs::Blobs::open(dir, config.files.clone()).context("blob storage")?,
        None => blobs::Blobs::memory(config.files.clone()),
    };
    blobs.bucket = bucket;
    let waker = wake::Waker::new(&config.wake, &certs.wake_key())?;
    let now = hearth_proto::now_millis();
    let known = store.members();
    let known = known.map_err(|e| anyhow::anyhow!("read the members: {e:?}"))?;
    let shared = Arc::new(Shared {
        store,
        sessions: Default::default(),
        attached: Default::default(),
        refused: Default::default(),
        cluster,
        rooms: rooms::Rooms::new(config.calls.clone()),
        networks: Default::default(),
        pending: Default::default(),
        next_conn_id: AtomicU64::new(1),
        config: RwLock::new(config.clone()),
        certs,
        blobs,
        waker,
        health: health::Watch::new(config.data.as_deref()),
        tokens: tokens::Tokens::new(now, secret.clone()),
        members: members::Members::new(known, now, secret),
        closing: Default::default(),
        conns: Default::default(),
        started: std::time::Instant::now(),
    });
    // before the first client
    shared.members.set_most(config.connections.requests);
    let private = members::set_private(&shared, config.private).await;
    private.map_err(|e| anyhow::anyhow!("keep who may use the relay: {e:?}"))?;
    telemetry::register_gauges(&shared);

    let mut tasks = vec![
        tokio::spawn(tasks::accept_quic(shared.clone(), endpoint.clone())),
        tokio::spawn(tasks::adapt_rates(shared.clone())),
        tokio::spawn(health::watch(shared.clone())),
        tokio::spawn(health::take_turns(shared.clone())),
    ];
    if let Some(dir) = &config.data {
        match admin::open(dir).await {
            Ok(commands) => tasks.push(tokio::spawn(admin::serve(shared.clone(), commands))),
            Err(e) => tracing::error!("the commands of the operator will not work: {e:#}"),
        }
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
    if shared.blobs.bucket.is_some() {
        tasks.push(tokio::spawn(tasks::empty_bucket(shared.clone())));
    }
    let maintenance = tokio::spawn(tasks::maintain(shared.clone()));
    match tcp {
        Ok(listener) => {
            let tls = tls::Tcp::new(&shared.certs)?;
            let accept = tasks::accept_tcp(shared.clone(), listener, tls);
            tasks.push(tokio::spawn(accept));
        }
        Err(e) => tracing::warn!("tcp fallback disabled, cannot listen on {addr}: {e}"),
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
        maintenance,
        quic,
        udp_closed,
    })
}
