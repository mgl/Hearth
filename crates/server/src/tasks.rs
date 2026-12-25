//! What the relay does as long as it runs: take connections, share the
//! downlinks of calls, clean up and save.

use crate::journal::Journal;
use crate::store::{self, Store};
use crate::telemetry::rejected;
use crate::{Shared, cluster, conn};
use parking_lot::Mutex;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const TLS_TIMEOUT: Duration = Duration::from_secs(10);
/// How often what expired goes and what changed is saved.
const MAINTENANCE: Duration = Duration::from_secs(15);

/// Take the QUIC connections of clients and of the other relays.
pub async fn accept_quic(shared: Arc<Shared>, endpoint: quinn::Endpoint) {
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
            rejected("quic", limit);
            incoming.refuse();
            continue;
        }
        let shared = shared.clone();
        shared.conns.clone().spawn(async move {
            match incoming.await {
                Ok(c) => conn::handle(shared.clone(), c, over).await,
                Err(e) => {
                    rejected("quic", "tls");
                    tracing::debug!("handshake failed: {e}");
                }
            }
            if over.is_none() {
                conn::ip_release(&shared, ip);
            }
        });
    }
}

/// The same service over TLS/TCP, on the same port, for clients whose network
/// blocks UDP.
pub async fn accept_tcp(shared: Arc<Shared>, listener: TcpListener, tls: TlsAcceptor) {
    loop {
        let Ok((stream, remote)) = listener.accept().await else {
            // out of descriptors or the like: do not spin
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        if shared.full() {
            rejected("tcp", "limit");
            continue;
        }
        let ip = remote.ip();
        if !conn::ip_admit(&shared, ip) {
            rejected("tcp", "ip_limit");
            continue;
        }
        hearth_proto::tcp::tune(&stream);
        let (shared, tls) = (shared.clone(), tls.clone());
        shared.conns.clone().spawn(async move {
            let accepted = tokio::select! {
                t = tokio::time::timeout(TLS_TIMEOUT, tls.accept(stream)) => Some(t),
                _ = shared.closing.cancelled() => None,
            };
            match accepted {
                Some(Ok(Ok(stream))) => conn::handle_tcp(shared.clone(), stream, remote).await,
                Some(_) => {
                    rejected("tcp", "tls");
                    tracing::debug!(%remote, "tcp: tls handshake failed");
                }
                // the relay stops
                None => {}
            }
            conn::ip_release(&shared, ip);
        });
    }
}

/// Rate control of each call member's downlink (RateCap to the senders).
pub async fn adapt_rates(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(hearth_proto::rate::TICK);
    loop {
        tick.tick().await;
        cluster::front::adapt_rates(&shared);
    }
}

/// Drop what expired and save what changed, until the relay stops: a save
/// under way is finished.
pub async fn maintain(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(MAINTENANCE);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = shared.closing.cancelled() => return,
        }
        if let Err(e) = shared.certs.rotate() {
            tracing::error!("browser certificate rotation failed: {e:#}");
        }
        shared.blobs.expire(hearth_proto::now_millis()).await;
        shared.store.lock().expire(hearth_proto::now_millis());
        if let Some(dir) = &shared.data {
            save_changes(&shared.store, dir, shared.journal.as_ref()).await;
        }
    }
}

/// Save the store in `dir` if it changed since it was last saved. After a
/// failure, the next call tries again.
async fn save_changes(store: &Mutex<Store>, dir: &Path, journal: Option<&Journal>) {
    if !store.lock().take_dirty() {
        return;
    }
    match store::save(dir, snapshot(store, journal)).await {
        Ok(()) => {
            if let Some(j) = journal {
                j.saved().await;
            }
        }
        Err(e) => {
            tracing::error!("snapshot failed: {e:#}");
            store.lock().not_saved();
        }
    }
}

/// A copy of the store to save. The journal goes on from there.
pub fn snapshot(store: &Mutex<Store>, journal: Option<&Journal>) -> Store {
    let st = store.lock();
    if let Some(j) = journal {
        j.snapshot();
    }
    st.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_crypto::prims::random;

    #[tokio::test]
    async fn a_failed_save_is_tried_again() {
        let name = format!("hearth-relay-save-{:x}", u64::from_le_bytes(random()));
        let dir = std::env::temp_dir().join(name);
        let to: hearth_proto::IdentityKey = random();
        let store = Mutex::new(Store::default());
        let bundle = store::tests::bundle(1, hearth_proto::now_millis());
        store.lock().publish_bundle(to, bundle);

        // a file where the folder should be
        std::fs::write(&dir, b"").unwrap();
        save_changes(&store, &dir, None).await;
        std::fs::remove_file(&dir).unwrap();

        // nothing changed since, and yet
        save_changes(&store, &dir, None).await;
        assert!(store::load(&dir).await.unwrap().has_bundle(&to));
        assert!(!store.lock().take_dirty());

        // only what changed is saved
        std::fs::remove_dir_all(&dir).unwrap();
        save_changes(&store, &dir, None).await;
        assert!(!dir.exists());
    }
}
