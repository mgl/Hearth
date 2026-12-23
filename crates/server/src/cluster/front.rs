//! What a relay does for the clients connected to it: find the owners of what
//! they ask for, and ask them.

use super::link::Link;
use super::{Delivery, Event, Mailbox, Node, Reply, Request, ask, owner};
use crate::Shared;
use crate::rooms::{Member, Room};
use crate::sessions::{Delivered, Session};
use crate::store::{OTK_LOW_WATERMARK, Queued, StoredBundle};
use futures_util::future::join_all;
use hearth_crypto::prims::random;
use hearth_crypto::token::Grant;
use hearth_proto::*;
use opentelemetry::KeyValue;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// A relay may stop while it is asked. The pause after each attempt, by when
/// the view may show it.
const TRIES: [Duration; 3] = [
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::ZERO,
];

/// Ask the owners of `key` one after the other, until one gives an answer
/// that `good` takes; else the last answer, if any.
async fn first(
    shared: &Arc<Shared>,
    key: &[u8],
    request: Request,
    good: impl Fn(&Reply) -> bool,
) -> Option<Reply> {
    let mut last = None;
    for node in shared.cluster.view().owners(key) {
        if let Some(r) = ask(shared, node, request.clone()).await {
            if good(&r) {
                return Some(r);
            }
            last = Some(r);
        }
    }
    last
}

/// Ask all the owners of `key` at once.
async fn both(shared: &Arc<Shared>, key: &[u8], request: Request) -> Vec<Reply> {
    let owners = shared.cluster.view().owners(key);
    let asked = owners.into_iter().map(|n| ask(shared, n, request.clone()));
    join_all(asked).await.into_iter().flatten().collect()
}

/// Queue `payload` for each of `to`, who are distinct.
pub async fn send(
    shared: &Arc<Shared>,
    to: Vec<IdentityKey>,
    payload: Vec<u8>,
) -> Result<(), ErrorCode> {
    let ts = now_millis();
    let size = payload.len();
    // the same id with each owner
    let mut left: Vec<(IdentityKey, u64)> = to
        .into_iter()
        .map(|who| (who, u64::from_be_bytes(random())))
        .collect();
    let mut full = false;
    for pause in TRIES {
        let view = shared.cluster.view();
        let mut by_node: HashMap<Node, Vec<(IdentityKey, u64)>> = HashMap::new();
        for m in &left {
            for node in view.owners(&m.0) {
                by_node.entry(node).or_default().push(*m);
            }
        }
        let asked = by_node.into_iter().map(|(node, to)| {
            let request = Request::Enqueue {
                ts,
                payload: payload.clone(),
                to: to.clone(),
            };
            async move { (to, ask(shared, node, request).await) }
        });
        // with the owner where it went best
        let mut best: HashMap<IdentityKey, Delivery> = HashMap::new();
        for (to, reply) in join_all(asked).await {
            if let Some(Reply::Enqueued(ended)) = reply {
                for ((who, _), d) in to.into_iter().zip(ended) {
                    let b = best.entry(who).or_insert(d);
                    *b = d.max(*b);
                }
            }
        }
        left.retain(|(who, _)| !best.contains_key(who));
        let metrics = &crate::telemetry::METRICS;
        for d in best.into_values() {
            let delivery = match d {
                Delivery::Full => {
                    full = true;
                    continue;
                }
                Delivery::Queued => "queued",
                Delivery::Online => "online",
            };
            metrics.message_bytes.add(size as u64, &[]);
            metrics
                .messages
                .add(1, &[KeyValue::new("delivery", delivery)]);
        }
        if left.is_empty() {
            break;
        }
        tokio::time::sleep(pause).await;
    }
    if !left.is_empty() {
        // the client sends it again; who has it already will notice
        return Err(ErrorCode::RateLimited);
    }
    if full {
        return Err(ErrorCode::QueueFull);
    }
    Ok(())
}

/// Tell the owners that `session` is where its identity is now; what they
/// hold for it.
pub async fn sign_in(shared: &Arc<Shared>, session: &Session) -> Mailbox {
    let owners = shared.cluster.view().owners(&session.identity);
    attach(shared, session, owners, true).await
}

async fn attach(
    shared: &Arc<Shared>,
    session: &Session,
    owners: Vec<Node>,
    fresh: bool,
) -> Mailbox {
    let request = Request::Attach {
        identity: session.identity,
        conn: session.conn_id,
        since: session.since,
        fresh,
    };
    let asked = owners.into_iter().map(|n| {
        let request = request.clone();
        async move { (n, ask(shared, n, request).await) }
    });
    let mut all = Mailbox::default();
    let mut attached = Vec::new();
    for (node, reply) in join_all(asked).await {
        match reply {
            Some(Reply::Attached(Some(m))) => {
                attached.push(node);
                all.pending.extend(m.pending);
                all.one_time += m.one_time;
                all.has_bundle |= m.has_bundle;
            }
            Some(Reply::Attached(None)) => session.replaced(),
            _ => {}
        }
    }
    session.attach(attached);
    all
}

/// After a change of the view: make the owners that do not know where our
/// clients are aware of it, and send the clients what they were holding.
pub async fn attach_again(shared: &Arc<Shared>) {
    let view = shared.cluster.view();
    let sessions = shared.sessions.all();
    // so many at a time
    for some in sessions.chunks(64) {
        let again = some.iter().map(|s| async {
            let owners = view.owners(&s.identity);
            let known = s.attached();
            let new: Vec<_> = owners
                .iter()
                .filter(|n| !known.contains(n))
                .copied()
                .collect();
            if new.is_empty() {
                return;
            }
            // whether it has enough one-time prekeys is for the first to say
            let first = new.contains(&owners[0]);
            s.detach(|n| owners.contains(n));
            let mailbox = attach(shared, s, new, false).await;
            for m in mailbox.pending {
                receive(shared, s, m);
            }
            if first && (mailbox.one_time as usize) < OTK_LOW_WATERMARK {
                s.one_time_low(mailbox.one_time);
            }
        });
        join_all(again).await;
    }
}

/// An owner has a message for a client.
fn receive(shared: &Arc<Shared>, session: &Session, message: Queued) {
    let id = message.id;
    if session.deliver(message) == Some(Delivered::Acknowledged) {
        // to all: one of them did not hear the first time
        tell_owners(shared, session, |identity| Event::Ack {
            identity,
            ids: vec![id],
        });
    }
}

/// An owner pushes a message to connection `conn`.
pub fn deliver(shared: &Arc<Shared>, link: &Link, who: IdentityKey, conn: u64, message: Queued) {
    let ack = message.id;
    match shared.sessions.deliver(&who, conn, message) {
        Some(Delivered::Acknowledged) => {
            link.push(Event::Ack {
                identity: who,
                ids: vec![ack],
            });
        }
        Some(_) => {}
        None => {
            link.push(Event::Detach {
                identity: who,
                conn,
            });
        }
    }
}

fn tell_owners(shared: &Shared, session: &Session, event: impl Fn(IdentityKey) -> Event) {
    for (node, link) in session.attached() {
        if (node, link) == shared.cluster.here() {
            match event(session.identity) {
                Event::Ack { identity, ids } => shared.store.lock().ack(&identity, &ids),
                Event::Detach { identity, conn } => owner::detach_here(shared, &identity, conn),
                _ => {}
            }
        } else {
            shared.cluster.tell(node, event(session.identity));
        }
    }
}

/// The client has these messages.
pub fn acknowledged(shared: &Shared, session: &Session, ids: Vec<u64>) {
    session.acknowledged(&ids);
    tell_owners(shared, session, |identity| Event::Ack {
        identity,
        ids: ids.clone(),
    });
}

pub fn sign_out(shared: &Shared, session: &Session) {
    shared.sessions.close(session);
    tell_owners(shared, session, |identity| Event::Detach {
        identity,
        conn: session.conn_id,
    });
}

pub async fn publish(shared: &Arc<Shared>, identity: IdentityKey, bundle: StoredBundle) {
    let bundle = Box::new(bundle);
    both(shared, &identity, Request::Publish { identity, bundle }).await;
}

pub async fn upload_one_time(
    shared: &Arc<Shared>,
    identity: IdentityKey,
    keys: Vec<OneTimePrekey>,
) {
    let request = Request::UploadOneTime { identity, keys };
    first(shared, &identity, request, |_| true).await;
}

pub async fn fetch_bundle(
    shared: &Arc<Shared>,
    identity: IdentityKey,
) -> Option<Box<PrekeyBundle>> {
    let there = |r: &Reply| matches!(r, Reply::Bundle(Some(_)));
    match first(shared, &identity, Request::FetchBundle { identity }, there).await {
        Some(Reply::Bundle(b)) => b,
        _ => None,
    }
}

pub async fn grant_tokens(
    shared: &Arc<Shared>,
    identity: IdentityKey,
    blinded: Vec<[u8; 32]>,
) -> Result<Grant, ErrorCode> {
    if blinded.len() > TOKEN_BATCH {
        return Err(ErrorCode::BadRequest);
    }
    let request = Request::Grant { identity, blinded };
    // the first one that answers counts them, whatever it says
    match first(shared, &identity, request, |_| true).await {
        Some(Reply::Granted { evaluated, proof }) => Ok(Grant { evaluated, proof }),
        Some(Reply::Refused(code)) => Err(code),
        _ => Err(ErrorCode::Internal),
    }
}

/// Spend `tokens`. Those before a bad one are spent too, so that checking them
/// again cannot be asked for.
async fn spend(shared: &Arc<Shared>, tokens: Vec<Token>) -> Result<(), ErrorCode> {
    let count = tokens.len();
    let checking = shared.clone();
    let check = move || checking.tokens.check(&tokens, now_millis());
    let good = tokio::task::spawn_blocking(check).await;
    let good = good.map_err(|_| ErrorCode::Internal)?;
    let bad = good.len() < count;
    let view = shared.cluster.view();
    // each with its first owner, who remembers it
    let mut by_node: HashMap<Node, Vec<[u8; 32]>> = HashMap::new();
    for nonce in good {
        by_node
            .entry(view.owners(&nonce)[0])
            .or_default()
            .push(nonce);
    }
    let asked = by_node
        .into_iter()
        .map(|(node, nonces)| ask(shared, node, Request::Spend { nonces }));
    let spent = join_all(asked).await;
    if spent.iter().any(Option::is_none) {
        return Err(ErrorCode::Internal);
    }
    if bad || spent.contains(&Some(Reply::Spent(false))) {
        return Err(ErrorCode::BadToken);
    }
    Ok(())
}

/// Reserve a blob of `size` bytes, paid with `tokens`: spent only if there is
/// room for it.
pub async fn create_blob(
    shared: &Arc<Shared>,
    size: u64,
    tokens: Vec<Token>,
) -> Result<BlobId, ErrorCode> {
    let blob: BlobId = random();
    let request = Request::BlobCreate { blob, size, age: 0 };
    done(both(shared, &blob, request).await)?;
    let paid = if tokens.len() == blob_tokens(size) {
        spend(shared, tokens).await
    } else {
        Err(ErrorCode::BadRequest)
    };
    if paid.is_err() {
        both(shared, &blob, Request::BlobCancel { blob }).await;
    }
    paid.map(|()| blob)
}

/// Done if one of them did it: files are copied later where they miss.
fn done(replies: Vec<Reply>) -> Result<(), ErrorCode> {
    let mut why = ErrorCode::Internal;
    for r in replies {
        match r {
            Reply::Done => return Ok(()),
            // the other one, which has the upload, says more
            Reply::Refused(ErrorCode::NotFound) if why != ErrorCode::Internal => {}
            Reply::Refused(code) => why = code,
            _ => {}
        }
    }
    Err(why)
}

pub async fn put_blob(
    shared: &Arc<Shared>,
    blob: BlobId,
    index: u32,
    data: Vec<u8>,
) -> Result<(), ErrorCode> {
    let request = Request::BlobPut { blob, index, data };
    let put = done(both(shared, &blob, request.clone()).await);
    if put != Err(ErrorCode::NotFound) {
        return put;
    }
    // the owners changed since it was created
    for node in shared.cluster.view().ranking(&blob).into_iter().skip(2) {
        match ask(shared, node, request.clone()).await {
            Some(Reply::Done) => return Ok(()),
            Some(Reply::Refused(ErrorCode::NotFound)) | None => {}
            Some(Reply::Refused(code)) => return Err(code),
            Some(_) => {}
        }
    }
    put
}

pub async fn get_blob(
    shared: &Arc<Shared>,
    blob: BlobId,
    index: u32,
) -> Result<Vec<u8>, ErrorCode> {
    let mut why = ErrorCode::NotFound;
    // the others too: they may have had it before the owners changed
    for node in shared.cluster.view().ranking(&blob) {
        match ask(shared, node, Request::BlobGet { blob, index }).await {
            Some(Reply::Chunk(data)) => return Ok(data),
            Some(Reply::Refused(ErrorCode::NotFound)) => {}
            Some(Reply::Refused(code)) => why = code,
            _ => why = ErrorCode::Internal,
        }
    }
    Err(why)
}

/// Enter a call's room; `None` if it is full.
pub fn join(shared: &Shared, id: RoomId, member: Member) -> Option<Arc<Room>> {
    let room = shared.rooms.join(id, member)?;
    tell_room(shared, &room);
    Some(room)
}

pub fn leave(shared: &Shared, room: &Arc<Room>, conn_id: u64) {
    shared.rooms.leave(room, conn_id);
    tell_room(shared, room);
}

/// Tell the other relays who is in a room here.
pub fn tell_room(shared: &Shared, room: &Room) {
    if shared.cluster.alone() {
        return;
    }
    let _order = shared.cluster.telling.lock();
    shared.cluster.tell_all(&Event::Room {
        room: room.id,
        members: room.ours(),
    });
}

/// The rate control tick of the calls.
pub fn adapt_rates(shared: &Shared) {
    let _order = shared.cluster.telling.lock();
    shared.rooms.adapt_rates(|r, members| {
        r.each_relay(|n| {
            let (room, members) = (r.id, members.clone());
            shared.cluster.tell(n, Event::Room { room, members });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::tests::session;

    #[tokio::test]
    async fn a_client_that_signed_in_elsewhere_since_is_told_when_it_comes_back() {
        let config = crate::Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            data: None,
            ..Default::default()
        };
        let relay = crate::start(config).await.unwrap();
        let shared = &relay.shared;
        let (new, mut new_rx) = session(9, true);
        sign_in(shared, &new).await;
        let (tx, mut old_rx) = tokio::sync::mpsc::channel(9);
        let old = new.earlier(2, tx);
        let owners = shared.cluster.view().owners(&old.identity);
        attach(shared, &old, owners, false).await;
        assert_eq!(old_rx.try_recv(), Ok(ServerMsg::Replaced));
        assert!(new_rx.try_recv().is_err(), "it stays");
        assert!(old.attached().is_empty());
        relay.shutdown().await;
    }
}
