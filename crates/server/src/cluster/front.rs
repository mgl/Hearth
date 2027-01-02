//! What a relay does for the clients connected to it: find the owners of what
//! they ask for, and ask them.

use super::link::Link;
use super::{Delivery, Event, Mailbox, Node, Reply, Request, ask, owner};
use crate::rooms::{Member, Room};
use crate::sessions::{Delivered, Session};
use crate::store::{OTK_LOW_WATERMARK, Queued, StoredBundle, StoredRecord};
use crate::{Shared, bucket};
use bytes::Bytes;
use clos_crypto::devices::verify_record;
use clos_crypto::prims::random;
use clos_crypto::token::Grant;
use clos_proto::*;
use futures_util::future::join_all;
use opentelemetry::KeyValue;
use std::collections::{HashMap, HashSet};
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

/// What became of a message.
#[derive(Debug, PartialEq, Eq)]
pub struct Sent {
    /// For how many it waits.
    pub waiting: usize,
    /// Those who had no room for it.
    pub full: Vec<IdentityKey>,
}

/// Queue `payload` for each of `to`, who are distinct. One whose queue is full
/// does not get it, and does not keep it from the others.
pub async fn send(
    shared: &Arc<Shared>,
    to: Vec<Recipient>,
    payload: Bytes,
) -> Result<Sent, ErrorCode> {
    let ts = now_millis();
    let size = payload.len();
    // the same id with each owner
    let mut left: Vec<(Recipient, u64)> = to
        .into_iter()
        .map(|to| (to, u64::from_be_bytes(random())))
        .collect();
    let everyone = left.len();
    // with the owner where it went best
    let mut best: HashMap<IdentityKey, Delivery> = HashMap::new();
    for pause in TRIES {
        let view = shared.cluster.view();
        let mut by_node: HashMap<Node, Vec<(Recipient, u64)>> = HashMap::new();
        for m in &left {
            for node in view.owners(&m.0.who) {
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
        let mut unanswered = HashSet::new();
        for (to, reply) in join_all(asked).await {
            if let Some(Reply::Enqueued(ended)) = reply {
                for ((to, _), d) in to.into_iter().zip(ended) {
                    let b = best.entry(to.who).or_insert(d);
                    *b = d.max(*b);
                }
            } else {
                unanswered.extend(to.into_iter().map(|(to, _)| to.who));
            }
        }
        // even if the other owner has it: another relay takes the place of
        // one that is gone, and nobody else would tell it
        left.retain(|(to, _)| unanswered.contains(&to.who));
        if left.is_empty() {
            break;
        }
        tokio::time::sleep(pause).await;
    }
    let queued = best.len();
    let metrics = &crate::telemetry::METRICS;
    let (mut full, mut waiting) = (Vec::new(), 0);
    for (who, d) in best {
        let delivery = match d {
            Delivery::Full | Delivery::FullForStrangers => {
                full.push((who, d == Delivery::FullForStrangers));
                continue;
            }
            Delivery::Queued => {
                waiting += 1;
                "queued"
            }
            Delivery::Online => "online",
        };
        metrics.message_bytes.add(size as u64, &[]);
        metrics
            .messages
            .add(1, &[KeyValue::new("delivery", delivery)]);
    }
    if queued != everyone {
        // the client sends it again; who has it already will notice
        return Err(ErrorCode::RateLimited);
    }
    tell_full(shared, &full);
    if full.len() == everyone {
        return Err(ErrorCode::QueueFull);
    }
    let full = full.into_iter().map(|(who, _)| who).collect();
    Ok(Sent { waiting, full })
}

/// Have the first owner of each count a message that they did not get.
fn tell_full(shared: &Arc<Shared>, full: &[(IdentityKey, bool)]) {
    let view = shared.cluster.view();
    let mut by_node: HashMap<Node, Vec<_>> = HashMap::new();
    for m in full {
        if let Some(node) = view.owners(&m.0).first() {
            by_node.entry(*node).or_default().push(*m);
        }
    }
    for (node, who) in by_node {
        if node == shared.cluster.here() {
            owner::full(shared, &who);
        } else if let Some(l) = shared.cluster.link(node.0) {
            l.offer(Event::Full(who));
        }
    }
}

/// Hand `payload` to those of `to`, who are distinct, who are connected. One
/// owner of each is enough: both know where they are.
pub fn signal(shared: &Arc<Shared>, to: Vec<Recipient>, payload: &Bytes) {
    let view = shared.cluster.view();
    let mut by_node: HashMap<Node, Vec<Recipient>> = HashMap::new();
    for r in to {
        if let Some(node) = view.owners(&r.who).first() {
            by_node.entry(*node).or_default().push(r);
        }
    }
    for (node, to) in by_node {
        if node == shared.cluster.here() {
            owner::signal(shared, &to, payload);
        } else if let Some(l) = shared.cluster.link(node.0) {
            let payload = payload.clone();
            l.offer(Event::Signal { to, payload });
        }
    }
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
                let bundles = all.bundle.into_iter().chain(m.bundle);
                all.bundle = bundles.max_by_key(|b| b.at);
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

fn tell_owners(shared: &Arc<Shared>, session: &Session, event: impl Fn(IdentityKey) -> Event) {
    for (node, link) in session.attached() {
        if (node, link) == shared.cluster.here() {
            match event(session.identity) {
                Event::Ack { identity, ids } => owner::ack(shared, identity, ids),
                Event::Detach { identity, conn } => owner::detach_here(shared, &identity, conn),
                _ => {}
            }
        } else {
            shared.cluster.tell(node, event(session.identity));
        }
    }
}

/// The client has these messages.
pub fn acknowledged(shared: &Arc<Shared>, session: &Session, ids: Vec<u64>) {
    session.acknowledged(&ids);
    tell_owners(shared, session, |identity| Event::Ack {
        identity,
        ids: ids.clone(),
    });
}

pub fn sign_out(shared: &Arc<Shared>, session: &Session) {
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

/// Upload tokens for `identity`, or `entries` to a private relay: one relay
/// counts what an identity gets of each.
pub async fn grant_tokens(
    shared: &Arc<Shared>,
    identity: IdentityKey,
    blinded: Vec<[u8; 32]>,
    entries: bool,
) -> Result<Grant, ErrorCode> {
    let request = Request::Grant {
        identity,
        blinded,
        entries,
    };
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
    match spend_checked(shared, good, false).await {
        None => Err(ErrorCode::Internal),
        Some(true) if !bad => Ok(()),
        Some(_) => Err(ErrorCode::BadToken),
    }
}

/// Spend tokens that were checked, upload tokens or `entries`: whether none
/// was spent before, at any relay. `None` if a relay did not answer.
async fn spend_checked(shared: &Arc<Shared>, nonces: Vec<[u8; 32]>, entries: bool) -> Option<bool> {
    let view = shared.cluster.view();
    // each with its first owner, who remembers it
    let mut by_node: HashMap<Node, Vec<[u8; 32]>> = HashMap::new();
    for nonce in nonces {
        by_node
            .entry(view.owners(&nonce)[0])
            .or_default()
            .push(nonce);
    }
    let asked = by_node
        .into_iter()
        .map(|(node, nonces)| ask(shared, node, Request::Spend { nonces, entries }));
    let spent = join_all(asked).await;
    let spent: Option<Vec<Reply>> = spent.into_iter().collect();
    Some(!spent?.contains(&Reply::Spent(false)))
}

/// Spend the entry `token` of an anonymous connection to a private relay: as
/// of when it is good, if it is, and was shown to no relay before.
pub async fn enter(shared: &Arc<Shared>, token: Token) -> Option<u64> {
    let checking = shared.clone();
    let check = move || checking.members.check(token);
    let (as_of, nonce) = tokio::task::spawn_blocking(check).await.ok()??;
    let new = spend_checked(shared, vec![nonce], true).await;
    (new == Some(true)).then_some(as_of)
}

/// Reserve a blob of `size` bytes, paid with `tokens`: spent only if there is
/// room for it.
pub async fn create_blob(
    shared: &Arc<Shared>,
    size: u64,
    tokens: Vec<Token>,
) -> Result<BlobId, ErrorCode> {
    // on its way to the bucket, a file is with the sender's relay only
    let bucket = shared.blobs.bucket.is_some();
    let now = now_millis();
    let blob: BlobId = match bucket {
        true => bucket::dated(bucket::day(now), random()),
        false => random(),
    };
    if bucket {
        shared.blobs.create(blob, size, now, now)?;
    } else {
        let request = Request::BlobCreate { blob, size, age: 0 };
        done(both(shared, &blob, request).await)?;
    }
    let paid = if tokens.len() == blob_tokens(size) {
        spend(shared, tokens).await
    } else {
        Err(ErrorCode::BadRequest)
    };
    if paid.is_err() {
        if bucket {
            shared.blobs.cancel(blob);
        } else {
            both(shared, &blob, Request::BlobCancel { blob }).await;
        }
    }
    paid.map(|()| blob)
}

/// Done if one of them did it: files are copied later where they miss.
fn done(replies: Vec<Reply>) -> Result<(), ErrorCode> {
    let mut why = None;
    for r in replies {
        match r {
            Reply::Done => return Ok(()),
            Reply::Refused(code) => why = Some(reason(why, code)),
            _ => {}
        }
    }
    Err(why.unwrap_or(ErrorCode::Internal))
}

/// Of two reasons why relays refuse, the one to tell the client: that one of
/// them knows nothing of a file says less.
fn reason(before: Option<ErrorCode>, code: ErrorCode) -> ErrorCode {
    match before {
        Some(before) if code == ErrorCode::NotFound => before,
        _ => code,
    }
}

/// Keep `record`. A slot not used yet is paid with `token`, spent only if
/// there is room for it.
pub async fn put_record(
    shared: &Arc<Shared>,
    record: Record,
    token: Option<Token>,
) -> Result<(), ErrorCode> {
    // the slot is that of whoever signed: nobody else writes there
    let slot = verify_record(&record).map_err(|_| ErrorCode::BadRequest)?;
    let record = StoredRecord::new(record, now_millis());
    let put = |paid| {
        let record = record.clone();
        both(shared, &slot, Request::PutRecord { slot, record, paid })
    };
    let replies = put(false).await;
    let refused = |code| replies.contains(&Reply::Refused(code));
    // one of them has a later one
    if refused(ErrorCode::BadRequest) {
        return Err(ErrorCode::BadRequest);
    }
    if !refused(ErrorCode::BadToken) {
        return done(replies);
    }
    // if one of them has the slot, or had it before the owners changed, it
    // was paid already
    let known = replies.contains(&Reply::Done) || find_record(shared, slot).await.is_some();
    if !known {
        spend(shared, vec![token.ok_or(ErrorCode::BadToken)?]).await?;
    }
    done(put(true).await)
}

/// The data of what `slot` holds.
pub async fn get_record(shared: &Arc<Shared>, slot: RecordSlot) -> Option<Vec<u8>> {
    let r = find_record(shared, slot).await?;
    Some(r.data.into())
}

/// The latest record that the relays have for `slot`.
async fn find_record(shared: &Arc<Shared>, slot: RecordSlot) -> Option<StoredRecord> {
    let latest = |replies: Vec<Reply>| {
        let records = replies.into_iter().filter_map(|r| match r {
            Reply::Record(r) => r,
            _ => None,
        });
        records.max_by_key(|r| r.version)
    };
    let request = Request::GetRecord { slot };
    let here = latest(both(shared, &slot, request.clone()).await);
    if here.is_some() {
        return here;
    }
    // the others may have had it before the owners changed
    let others = shared.cluster.view().ranking(&slot).into_iter().skip(2);
    let asked = others.map(|n| ask(shared, n, request.clone()));
    latest(join_all(asked).await.into_iter().flatten().collect())
}

pub async fn put_blob(
    shared: &Arc<Shared>,
    blob: BlobId,
    index: u32,
    data: Bytes,
) -> Result<(), ErrorCode> {
    if shared.blobs.bucket.is_some() {
        return shared.blobs.put(blob, index, data, now_millis()).await;
    }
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
    if shared.blobs.bucket.is_some() {
        match shared.blobs.get(blob, index).await {
            // sent before there was a bucket
            Err(ErrorCode::NotFound) => {}
            got => return got,
        }
    }
    let mut why = None;
    // the others too: they may have had it before the owners changed
    for node in shared.cluster.view().ranking(&blob) {
        match ask(shared, node, Request::BlobGet { blob, index }).await {
            Some(Reply::Chunk(data)) => return Ok(data),
            Some(Reply::Refused(code)) => why = Some(reason(why, code)),
            _ => why = Some(ErrorCode::Internal),
        }
    }
    Err(why.unwrap_or(ErrorCode::NotFound))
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
    use crate::cluster::tests::{message, owned_by, relays, until};
    use crate::sessions::tests::session;
    use crate::store::{Share, tests::bundle, tests::otk};

    #[test]
    fn the_client_is_told_the_reason_that_says_most() {
        use ErrorCode::*;
        let why = |codes: &[ErrorCode]| done(codes.iter().copied().map(Reply::Refused).collect());
        assert_eq!(why(&[]), Err(Internal));
        assert_eq!(why(&[NotFound, NotFound]), Err(NotFound));
        assert_eq!(why(&[QueueFull, NotFound]), Err(QueueFull));
        assert_eq!(why(&[NotFound, QueueFull]), Err(QueueFull));
        let one = vec![Reply::Refused(QueueFull), Reply::Done];
        assert_eq!(done(one), Ok(()));
    }

    #[tokio::test]
    async fn an_upload_goes_on_where_it_began() {
        let relays = relays(3).await;
        let [here, _, began] = [0, 1, 2].map(|i| &relays[i].shared);
        let view = here.cluster.view();
        let blob: BlobId = std::iter::repeat_with(random)
            .find(|b: &BlobId| view.owners(b).iter().all(|n| n.0 != 2))
            .unwrap();
        let put = || put_blob(here, blob, 0, vec![7; 9].into());
        assert_eq!(put().await, Err(ErrorCode::NotFound));
        assert_eq!(get_blob(here, blob, 0).await, Err(ErrorCode::NotFound));
        let now = now_millis();
        began.blobs.create(blob, 9, now, now).unwrap();
        assert_eq!(put().await, Ok(()));
        assert_eq!(get_blob(here, blob, 0).await, Ok(vec![7; 9]));
    }

    #[tokio::test]
    async fn the_latest_device_list_counts() {
        use clos_crypto::devices::{Device, Root, record_slot};
        use clos_crypto::identity::Identity;

        let relays = relays(3).await;
        let here = &relays[0].shared;
        let view = here.cluster.view();
        let root = Root::generate();
        let list = |version| {
            let device = Device::of(&Identity::generate());
            let list = root.sign(version, vec![device]).unwrap();
            root.record(&list).unwrap()
        };
        let [r1, r2, r3, r4] = [1, 2, 3, 4].map(list);
        let slot = record_slot(&root.public()).unwrap();
        let ranking = view.ranking(&slot);
        let [first, second, other] = [0, 1, 2].map(|i| &relays[ranking[i].0].shared);
        let put = async |shared: &Shared, r: StoredRecord| {
            let put = move |s: &mut Share| s.put_record(&slot, &r);
            shared.store.with(&slot, put).await.unwrap();
        };
        let keep = async |shared: &Shared, r: &Record| {
            put(shared, StoredRecord::new(r.clone(), now_millis())).await;
        };
        let forget = async |shared: &Shared| {
            let forget = move |s: &mut Share| s.forget_record(&slot, u64::MAX);
            shared.store.with(&slot, forget).await.unwrap();
        };
        let has = async |shared: &Shared| {
            let has = shared.store.with(&slot, move |s| s.has_record(&slot));
            has.await.unwrap()
        };
        let unpaid = Err(ErrorCode::BadToken);
        assert_eq!(put_record(here, r1.clone(), None).await, unpaid);
        assert_eq!(get_record(here, slot).await, None);

        // paid already, at a relay that owned it
        keep(other, &r1).await;
        assert_eq!(get_record(here, slot).await, Some(r1.data.clone()));
        assert_eq!(put_record(here, r2.clone(), None).await, Ok(()));
        assert!(has(first).await && has(second).await);
        // what someone else signs goes to a slot of their own, to be paid
        let theirs = Root::generate();
        let device = Device::of(&Identity::generate());
        let list = theirs.sign(9, vec![device]).unwrap();
        let record = theirs.record(&list).unwrap();
        assert_eq!(put_record(here, record, None).await, unpaid);
        assert_eq!(get_record(here, slot).await, Some(r2.data.clone()));

        // an owner came back with nothing, or with an old one
        keep(first, &r2).await;
        assert_eq!(get_record(here, slot).await, Some(r2.data.clone()));
        assert_eq!(put_record(here, r3.clone(), None).await, Ok(()));
        assert!(has(second).await);
        for (one, two) in [(first, second), (second, first)] {
            for s in [one, two] {
                forget(s).await;
            }
            keep(one, &r2).await;
            keep(two, &r3).await;
            assert_eq!(get_record(here, slot).await, Some(r3.data.clone()));
            let old = put_record(here, r2.clone(), None).await;
            assert_eq!(old, Err(ErrorCode::BadRequest));
        }
        assert_eq!(put_record(here, r4.clone(), None).await, Ok(()));
        assert_eq!(get_record(here, slot).await, Some(r4.data));
    }

    #[tokio::test]
    async fn the_owners_know_who_is_connected() {
        let mut relays = relays(2).await;
        let other = relays.pop().unwrap();
        let (here, there) = (&relays[0].shared, &other.shared);
        let attached = |n| {
            let of = |s: &Shared| s.attached.lock().len();
            (of(here), of(there)) == (n, n)
        };
        let (s, _rx) = session(9, true);
        sign_in(here, &s).await;
        assert!(attached(1));
        sign_out(here, &s);
        until(|| attached(0)).await;
        // one that stops takes its clients along
        sign_in(there, &s).await;
        assert!(attached(1));
        other.shutdown().await;
        until(|| here.attached.lock().is_empty()).await;
    }

    #[tokio::test]
    async fn a_message_that_comes_twice_is_queued_once() {
        let relays = relays(2).await;
        let here = &relays[0].shared;
        let who = owned_by(&relays[0], [0, 1]);
        for _ in 0..2 {
            let request = Request::Enqueue {
                ts: 0,
                payload: vec![1].into(),
                to: vec![(who.into(), 5)],
            };
            both(here, &who, request).await;
        }
        for r in &relays {
            let queue = r.shared.store.with(&who, move |s| s.pending(&who));
            let stranger = Queued {
                stranger: true,
                ..message(5)
            };
            assert_eq!(queue.await, Ok(vec![stranger]));
        }
    }

    #[tokio::test]
    async fn the_last_to_sign_in_is_the_one_attached() {
        let relays = relays(2).await;
        let here = &relays[0].shared;
        let identity: IdentityKey = random();
        let attach = async |conn, since, fresh| {
            let request = Request::Attach {
                identity,
                conn,
                since,
                fresh,
            };
            let reply = ask(here, here.cluster.here(), request).await;
            matches!(reply, Some(Reply::Attached(Some(_))))
        };
        assert!(attach(1, 5, true).await);
        assert!(!attach(2, 4, false).await, "it signed in elsewhere since");
        assert!(attach(1, 4, false).await, "the same one");
        assert!(attach(1, 5, false).await);
        assert!(attach(3, 5, false).await);
        assert!(attach(4, 6, false).await);
        assert!(attach(5, 1, true).await, "whatever its clock says");
    }

    #[tokio::test]
    async fn a_client_hears_of_a_low_stock_from_its_first_owner() {
        let relays = relays(2).await;
        let here = &relays[0].shared;
        let low = async |owners, stock| {
            let (s, mut rx) = session(9, true);
            let who = owned_by(&relays[0], owners);
            let s = s.of(who);
            here.sessions.open(&s);
            s.catch_up(vec![]).await.unwrap();
            let keys = (0..stock as u32).map(otk).collect();
            let upload = move |s: &mut Share| s.upload_one_time(&who, keys);
            here.store.with(&who, upload).await.unwrap();
            // the other relay knows already
            let known = here.cluster.view().owners(&who);
            s.attach(known.into_iter().filter(|n| n.0 != 0).collect());
            attach_again(here).await;
            rx.try_recv().ok()
        };
        assert_eq!(low([0, 1], OTK_LOW_WATERMARK).await, None);
        let remaining = OTK_LOW_WATERMARK as u32 - 1;
        let told = ServerMsg::OneTimeLow { remaining };
        assert_eq!(low([0, 1], OTK_LOW_WATERMARK - 1).await, Some(told));
        assert_eq!(low([1, 0], 1).await, None);
    }

    #[tokio::test]
    async fn people_are_told_what_found_no_room() {
        use crate::cluster::Refused;

        let relays = relays(2).await;
        let here = &relays[0].shared;
        for (owners, first) in [([0, 1], 0), ([1, 0], 1)] {
            let owner = &relays[first].shared;
            let who = owned_by(&relays[0], owners);
            let full = |count: &Refused| {
                owner.refused.lock().get(&who) == Some(count) && here.refused.lock().len() <= 1
            };
            tell_full(here, &[(who, true)]);
            tell_full(here, &[(who, true), (who, false)]);
            let count = Refused {
                strangers: 2,
                others: 1,
            };
            until(|| full(&count)).await;
            // nobody there: it stays
            owner::tell_refused(owner);
            assert!(full(&count));
            let (s, mut rx) = session(9, true);
            let s = s.of(who);
            here.sessions.open(&s);
            sign_in(here, &s).await;
            s.catch_up(vec![]).await.unwrap();
            owner::tell_refused(owner);
            let told = tokio::time::timeout(Duration::from_secs(5), rx.recv());
            let refused = ServerMsg::Refused {
                strangers: 2,
                others: 1,
            };
            assert_eq!(told.await, Ok(Some(refused)));
            assert!(owner.refused.lock().is_empty(), "once");
        }
    }

    #[tokio::test]
    async fn those_someone_knows_are_counted_apart_from_strangers() {
        use crate::cluster::Refused;

        let relays = relays(1).await;
        let here = &relays[0].shared;
        let who = random();
        publish(here, who, bundle(1, now_millis())).await;
        let from = |pass| vec![Recipient { pass, ..who.into() }];
        // 8 MiB for strangers, 64 MiB with those of the others
        let large = |mib: usize| Bytes::from(vec![0; mib << 20]);
        let refused = Err(ErrorCode::QueueFull);
        assert_eq!(send(here, from(None), large(9)).await, refused);
        assert_eq!(send(here, from(Some([2; 16])), large(9)).await, refused);
        assert!(send(here, from(Some([1; 16])), large(60)).await.is_ok());
        assert_eq!(send(here, from(Some([1; 16])), large(9)).await, refused);
        let count = Refused {
            strangers: 2,
            others: 1,
        };
        assert_eq!(here.refused.lock().get(&who), Some(&count));
    }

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
        let (tx, mut old_rx) = crate::outbox::sized(9, crate::limits::OUTBOX_BYTES);
        let old = new.earlier(2, tx);
        let owners = shared.cluster.view().owners(&old.identity);
        attach(shared, &old, owners, false).await;
        assert_eq!(old_rx.try_recv(), Ok(ServerMsg::Replaced));
        assert!(new_rx.try_recv().is_err(), "it stays");
        assert!(old.attached().is_empty());
        relay.shutdown().await;
    }
}
