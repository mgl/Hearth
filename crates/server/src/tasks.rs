//! What the relay does as long as it runs: take connections, share the
//! downlinks of calls, clean up and save.

use crate::networks::Network;
use crate::store::{SHARES, Share};
use crate::telemetry::rejected;
use crate::tls::Tcp;
use crate::{Shared, bucket, cluster, conn};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;
use tokio::net::TcpListener;

const TLS_TIMEOUT: Duration = Duration::from_secs(10);
/// How often what expired goes: a share of the store each time, all of it in
/// about an hour.
const MAINTENANCE: Duration = Duration::from_secs(15);
/// How often a day of files may leave the bucket.
const BUCKET: Duration = Duration::from_secs(3600);

/// Whether an address has to show that it is its own before anything is spent
/// on it: always when it is that of another relay, which no limit keeps out.
fn must_prove(peer: bool, proved: bool, doubtful: impl FnOnce() -> bool) -> bool {
    !proved && (peer || doubtful())
}

/// Take the QUIC connections of clients and of the other relays.
pub async fn accept_quic(shared: Arc<Shared>, endpoint: quinn::Endpoint) {
    while let Some(incoming) = endpoint.accept().await {
        let ip = incoming.remote_address().ip();
        let peer = shared.cluster.is_peer(ip.to_canonical());
        let network = Network::from(ip);
        let per_ip = shared.config.read().connections.per_ip;
        let pending = shared.pending.load(Relaxed);
        let proved = incoming.remote_address_validated();
        if must_prove(peer, proved, || {
            shared.networks.doubtful(network, per_ip, pending)
        }) {
            // it comes again with the proof
            let _ = incoming.retry();
            continue;
        }
        let over = if shared.full() {
            Some("limit")
        } else {
            shared.networks.admit(network, per_ip).err()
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
            shared.pending.fetch_add(1, Relaxed);
            let made = incoming.await;
            shared.pending.fetch_sub(1, Relaxed);
            match made {
                Ok(c) => conn::handle(shared.clone(), c, over).await,
                Err(e) => {
                    rejected("quic", "tls");
                    tracing::debug!("handshake failed: {e}");
                }
            }
            if over.is_none() {
                shared.networks.release(network);
            }
        });
    }
}

/// The same service over TLS/TCP, on the same port, for clients whose network
/// blocks UDP.
pub async fn accept_tcp(shared: Arc<Shared>, listener: TcpListener, tls: Tcp) {
    let mut refused = false;
    loop {
        let (stream, remote) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                if !std::mem::replace(&mut refused, true) {
                    tracing::error!("no connection can be taken over TCP: {e}");
                }
                // out of descriptors or the like: do not spin
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        refused = false;
        if shared.full() {
            rejected("tcp", "limit");
            continue;
        }
        let network = Network::from(remote.ip());
        let per_ip = shared.config.read().connections.per_ip;
        if let Err(limit) = shared.networks.admit(network, per_ip) {
            rejected("tcp", limit);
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
            shared.networks.release(network);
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

/// Delete the files of the bucket whose days are over.
pub async fn empty_bucket(shared: Arc<Shared>) {
    let Some(bucket) = &shared.blobs.bucket else {
        return;
    };
    let mut tick = tokio::time::interval(BUCKET);
    loop {
        tick.tick().await;
        let keep = shared.blobs.limits.read().keep.as_millis() as u64;
        let last = bucket::day(hearth_proto::now_millis().saturating_sub(keep));
        let days = match bucket.days().await {
            Ok(days) => days,
            Err(e) => {
                tracing::error!("the bucket cannot be read: {e:#}");
                continue;
            }
        };
        for day in days.into_iter().filter(|day| *day < last) {
            // one relay for each day
            let first = shared.cluster.view().ranking(&day.to_be_bytes())[0];
            if first != shared.cluster.here() {
                continue;
            }
            if let Err(e) = bucket.forget(day).await {
                tracing::error!("old files stay in the bucket: {e:#}");
            }
        }
    }
}

/// Drop what expired, until the relay stops.
pub async fn maintain(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(MAINTENANCE);
    for first in SHARES.cycle() {
        tokio::select! {
            _ = tick.tick() => {}
            _ = shared.closing.cancelled() => return,
        }
        if let Err(e) = shared.certs.rotate() {
            tracing::error!("browser certificate rotation failed: {e:#}");
        }
        cluster::owner::tell_refused(&shared);
        shared.networks.forget(hearth_proto::now_millis());
        crate::members::forget(&shared).await;
        shared.blobs.expire(hearth_proto::now_millis()).await;
        shared.store.repair().await;
        let expire = move |s: &mut Share| s.expire(first, hearth_proto::now_millis());
        let _ = shared.store.with_share(first, expire).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_address_that_is_doubted_and_did_not_prove_itself_must() {
        assert!(must_prove(false, false, || true));
        assert!(!must_prove(false, false, || false));
        assert!(!must_prove(false, true, || true), "once is enough");
        assert!(must_prove(true, false, || false), "another relay always");
        assert!(!must_prove(true, true, || true));
    }
}
