//! Hearth relay server.
//!
//! An untrusted, account-less relay: it authenticates connections by Ed25519
//! identity (proof of possession bound to the TLS session), stores prekey
//! bundles, queues opaque E2E payloads for offline recipients and forwards
//! encrypted call media between members of a room (SFU without decoding).

mod conn;
mod limits;
mod rooms;
mod store;
mod tls;

use anyhow::{Context, Result};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc};

pub use tls::cert_fingerprint;

#[derive(Debug, Clone)]
pub struct Config {
    pub listen: SocketAddr,
    /// Directory for the TLS identity and the persisted state. `None` = memory only.
    pub data_dir: Option<PathBuf>,
    pub max_connections: usize,
    pub max_connections_per_ip: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: "0.0.0.0:7443".parse().unwrap(),
            data_dir: None,
            max_connections: 50_000,
            max_connections_per_ip: 32,
        }
    }
}

pub(crate) struct Online {
    pub conn_id: u64,
    pub tx: mpsc::Sender<hearth_proto::ServerMsg>,
    pub conn: quinn::Connection,
}

pub(crate) struct Shared {
    pub store: Mutex<store::Store>,
    pub online: Mutex<HashMap<hearth_proto::IdentityKey, Online>>,
    pub rooms: rooms::Rooms,
    pub per_ip: Mutex<HashMap<std::net::IpAddr, usize>>,
    pub next_conn_id: AtomicU64,
    pub config: Config,
}

pub struct ServerHandle {
    pub addr: SocketAddr,
    pub cert_der: Vec<u8>,
    endpoint: quinn::Endpoint,
    shared: Arc<Shared>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl ServerHandle {
    /// Graceful shutdown: close connections, persist state.
    pub async fn shutdown(self) {
        self.endpoint.close(0u32.into(), b"server shutdown");
        for t in &self.tasks {
            t.abort();
        }
        if let Some(dir) = &self.shared.config.data_dir {
            let snapshot = self.shared.store.lock().snapshot();
            if let Err(e) = store::save(dir, &snapshot).await {
                tracing::error!("final snapshot failed: {e:#}");
            }
        }
        self.endpoint.wait_idle().await;
    }
}

pub async fn start(config: Config) -> Result<ServerHandle> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let (cert_der, key_der) = tls::load_or_create(config.data_dir.as_deref())?;
    let server_config = tls::server_config(cert_der.clone(), key_der)?;
    let endpoint = quinn::Endpoint::server(server_config, config.listen).context("bind")?;
    let addr = endpoint.local_addr()?;

    let initial = match &config.data_dir {
        Some(dir) => store::load(dir).await.unwrap_or_else(|e| {
            tracing::warn!("could not load state ({e:#}), starting empty");
            store::Store::default()
        }),
        None => store::Store::default(),
    };

    let shared = Arc::new(Shared {
        store: Mutex::new(initial),
        online: Mutex::new(HashMap::new()),
        rooms: rooms::Rooms::default(),
        per_ip: Mutex::new(HashMap::new()),
        next_conn_id: AtomicU64::new(1),
        config: config.clone(),
    });

    let mut tasks = Vec::new();
    // accept loop
    {
        let endpoint = endpoint.clone();
        let shared = shared.clone();
        let sem = Arc::new(Semaphore::new(config.max_connections));
        tasks.push(tokio::spawn(async move {
            while let Some(incoming) = endpoint.accept().await {
                let Ok(permit) = sem.clone().try_acquire_owned() else {
                    incoming.refuse();
                    continue;
                };
                let ip = incoming.remote_address().ip();
                if !conn::ip_admit(&shared, ip) {
                    incoming.refuse();
                    continue;
                }
                let shared = shared.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    match incoming.await {
                        Ok(c) => conn::handle(shared.clone(), c).await,
                        Err(e) => tracing::debug!("handshake failed: {e}"),
                    }
                    conn::ip_release(&shared, ip);
                });
            }
        }));
    }
    // maintenance: expiry + periodic persistence
    {
        let shared = shared.clone();
        tasks.push(tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(15));
            loop {
                tick.tick().await;
                let snapshot = {
                    let mut st = shared.store.lock();
                    st.expire(hearth_proto::now_millis());
                    st.take_dirty().then(|| st.snapshot())
                };
                if let (Some(dir), Some(s)) = (&shared.config.data_dir, snapshot) {
                    if let Err(e) = store::save(dir, &s).await {
                        tracing::error!("snapshot failed: {e:#}");
                    }
                }
            }
        }));
    }
    tracing::info!("listening on {addr}, certificate SHA-256 {}", cert_fingerprint(&cert_der));
    Ok(ServerHandle { addr, cert_der, endpoint, shared, tasks })
}
