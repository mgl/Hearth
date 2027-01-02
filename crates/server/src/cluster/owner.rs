//! What a relay does for the identities, files and tokens it owns, whichever
//! relay their clients are connected to.

use super::link::Link;
use super::{Delivery, Event, Holds, Lacks, Mailbox, Refused, Reply, Request};
use crate::Shared;
use crate::sessions::Delivered;
use crate::store::{Added, OTK_LOW_WATERMARK, Queued, Share};
use crate::wake;
use bytes::Bytes;
use clos_crypto::token::Grant;
use clos_proto::{ErrorCode, IdentityKey, Pass, Recipient, now_millis};
use std::collections::HashSet;
use std::sync::Arc;

/// People for whom messages that found no room are counted.
const REFUSED_MAX: usize = 100_000;
/// Of [`Attached::unread`]: one is enough to wake.
const UNREAD_MAX: usize = 1000;

/// Where an identity is signed in.
pub struct Attached {
    conn: u64,
    since: u64,
    /// Whoever sends it signals must show it.
    pass: Option<Pass>,
    /// The relay it is connected to; `None`: this one.
    link: Option<Arc<Link>>,
    /// Messages worth waking it that it has not acknowledged: its connection
    /// may be dead already, as when a phone sleeps.
    unread: Vec<u64>,
}

impl Attached {
    fn node(&self) -> Option<&str> {
        self.link.as_ref().map(|l| l.node.as_str())
    }

    /// Send the message on its way; `None` if there is none. A client of
    /// this relay may also have it already, from the other owner.
    fn deliver(&self, shared: &Shared, who: IdentityKey, message: Queued) -> Option<Delivered> {
        let conn = self.conn;
        let Some(l) = &self.link else {
            return shared.sessions.deliver(&who, conn, message);
        };
        let event = Event::Deliver {
            identity: who,
            conn,
            message,
        };
        l.push(event).then_some(Delivered::Sent)
    }

    fn signal(&self, shared: &Shared, identity: IdentityKey, payload: Bytes) {
        let conn = self.conn;
        match &self.link {
            Some(l) => l.offer(Event::Signaled {
                identity,
                conn,
                payload,
            }),
            None => shared.sessions.signal(&identity, conn, payload),
        }
    }

    fn replaced(&self, shared: &Shared, identity: IdentityKey) {
        let conn = self.conn;
        match &self.link {
            Some(l) => {
                l.push(Event::Replaced { identity, conn });
            }
            None => shared.sessions.replaced(&identity, conn),
        }
    }

    fn refused(&self, shared: &Shared, identity: IdentityKey, count: Refused) {
        let conn = self.conn;
        match &self.link {
            Some(l) => {
                l.push(Event::Refused {
                    identity,
                    conn,
                    count,
                });
            }
            None => shared.sessions.refused(&identity, conn, count),
        }
    }

    fn one_time_low(&self, shared: &Shared, identity: IdentityKey, remaining: u32) {
        let conn = self.conn;
        match &self.link {
            Some(l) => {
                l.push(Event::OneTimeLow {
                    identity,
                    conn,
                    remaining,
                });
            }
            None => shared.sessions.one_time_low(&identity, conn, remaining),
        }
    }
}

/// Answer a request that came over `link`, or from this relay itself.
pub async fn serve(shared: &Arc<Shared>, link: Option<&Arc<Link>>, request: Request) -> Reply {
    let now = now_millis();
    match request {
        Request::Enqueue { ts, payload, to } => {
            let message = |(to, id): (Recipient, _)| {
                let message = Queued {
                    id,
                    ts,
                    tag: to.tag,
                    payload: payload.clone(),
                    stranger: true,
                    wake: to.wake,
                };
                (to, message)
            };
            match enqueue(shared, to.into_iter().map(message).collect()).await {
                Ok(ended) => Reply::Enqueued(ended),
                Err(code) => Reply::Refused(code),
            }
        }
        Request::Attach {
            identity,
            conn,
            since,
            fresh,
        } => {
            let new = Attached {
                conn,
                since,
                pass: None,
                link: link.cloned(),
                unread: Vec::new(),
            };
            let sharing = shared.clone();
            let attach = move |st: &mut Share| Ok(attach(&sharing, st, identity, new, fresh, now));
            let attached = shared.store.with(&identity, attach).await;
            attached.map_or_else(Reply::Refused, Reply::Attached)
        }
        Request::Publish { identity, bundle } => {
            let sharing = shared.clone();
            let publish = move |st: &mut Share| {
                st.publish_bundle(&identity, &bundle)?;
                if let Some(a) = sharing.attached.lock().get_mut(&identity) {
                    a.pass = Some(bundle.pass);
                }
                Ok(())
            };
            done(shared.store.with(&identity, publish).await)
        }
        Request::UploadOneTime { identity, keys } => {
            let upload = move |st: &mut Share| st.upload_one_time(&identity, keys);
            done(shared.store.with(&identity, upload).await)
        }
        Request::FetchBundle { identity } => {
            let fetch = move |st: &mut Share| st.fetch_bundle(&identity);
            let (bundle, left) = match shared.store.with(&identity, fetch).await {
                Ok(Some(found)) => found,
                Ok(None) => return Reply::Bundle(None),
                Err(code) => return Reply::Refused(code),
            };
            // a relay that starts again must not hand it out once more
            if bundle.one_time.is_some()
                && let Err(code) = shared.store.synced().await
            {
                return Reply::Refused(code);
            }
            if left < OTK_LOW_WATERMARK
                && let Some(a) = shared.attached.lock().get(&identity)
            {
                a.one_time_low(shared, identity, left as u32);
            }
            Reply::Bundle(Some(Box::new(bundle)))
        }
        Request::Grant {
            identity,
            blinded,
            entries,
        } => {
            let shared = shared.clone();
            let grant = tokio::task::spawn_blocking(move || {
                if entries {
                    return shared.members.grant(&identity, &blinded);
                }
                let daily = shared.blobs.limits.read().daily_upload;
                shared.tokens.grant(identity, &blinded, daily, now)
            });
            match grant.await {
                Ok(Ok(Grant { evaluated, proof })) => Reply::Granted { evaluated, proof },
                Ok(Err(code)) => Reply::Refused(code),
                Err(_) => Reply::Refused(ErrorCode::Internal),
            }
        }
        Request::Spend { nonces, entries } => Reply::Spent(match entries {
            true => shared.members.spend(&nonces),
            false => shared.tokens.spend(&nonces, now),
        }),
        Request::Keep {
            identity,
            bundle,
            one_time,
            messages,
        } => {
            let keep = move |st: &mut Share| {
                if let Some(b) = bundle {
                    st.publish_bundle(&identity, &b)?;
                }
                if !one_time.is_empty() {
                    st.upload_one_time(&identity, one_time)?;
                }
                Ok(())
            };
            if let Err(code) = shared.store.with(&identity, keep).await {
                return Reply::Refused(code);
            }
            let messages = messages.into_iter().map(|m| (identity.into(), m)).collect();
            // a full queue is full on the other relay too
            done(enqueue(shared, messages).await.map(drop))
        }
        Request::MailMissing { mailboxes } => {
            let Some(&([first, ..], _)) = mailboxes.first() else {
                return Reply::MailMissing(Vec::new());
            };
            let missing = move |st: &mut Share| {
                let missing = |(who, there)| missing(st, &who, there);
                mailboxes.into_iter().map(missing).collect()
            };
            let missing = shared.store.with_share(first, missing).await;
            missing.map_or_else(Reply::Refused, Reply::MailMissing)
        }
        Request::PutRecord { slot, record, paid } => {
            let put = move |st: &mut Share| {
                // no room is said first: nothing is to be paid then
                if !paid && !st.has_record(&slot)? && st.has_room_for_records() {
                    return Err(ErrorCode::BadToken);
                }
                st.put_record(&slot, &record)
            };
            let put = shared.store.with(&slot, put).await;
            match put {
                Ok(()) => done(shared.store.synced().await),
                refused => done(refused),
            }
        }
        Request::GetRecord { slot } => {
            let get = move |st: &mut Share| st.record(&slot, now);
            let record = shared.store.with(&slot, get).await;
            record.map_or_else(Reply::Refused, Reply::Record)
        }
        Request::RecordsMissing { mut slots } => {
            let Some(&([first, ..], _)) = slots.first() else {
                return Reply::RecordsMissing(slots);
            };
            let missing = move |st: &mut Share| {
                let mut error = None;
                slots.retain(|(slot, version)| match st.version(slot) {
                    Ok(here) => outdated(here, *version),
                    Err(e) => {
                        error = Some(e);
                        false
                    }
                });
                error.map_or(Ok(slots), Err)
            };
            let missing = shared.store.with_share(first, missing).await;
            missing.map_or_else(Reply::Refused, Reply::RecordsMissing)
        }
        Request::BlobCreate { blob, size, age } => {
            let created = now.saturating_sub(age);
            done(shared.blobs.create(blob, size, created, now))
        }
        Request::BlobCancel { blob } => {
            shared.blobs.cancel(blob);
            Reply::Done
        }
        Request::BlobPut { blob, index, data } => {
            done(shared.blobs.put(blob, index, data, now).await)
        }
        Request::BlobGet { blob, index } => match shared.blobs.get_here(blob, index).await {
            Ok(data) => Reply::Chunk(data),
            Err(code) => Reply::Refused(code),
        },
        Request::BlobsMissing { mut blobs } => {
            blobs.retain(|b| !shared.blobs.has(b));
            Reply::Missing(blobs)
        }
    }
}

fn done(r: Result<(), ErrorCode>) -> Reply {
    r.map_or_else(Reply::Refused, |()| Reply::Done)
}

/// Queue messages for distinct recipients, or for one, and push them to those
/// who are there. They outlive this relay once this returns.
async fn enqueue(
    shared: &Arc<Shared>,
    messages: Vec<(Recipient, Queued)>,
) -> Result<Vec<Delivery>, ErrorCode> {
    let sharing = shared.clone();
    // by the thread that queues it: who signs in meanwhile gets the message
    // from the queue or pushed, not both
    let push = move |st: &mut Share, who: &IdentityKey, m: &Queued, added| {
        match added {
            // the first answer was lost, or another owner copied it
            Added::Again => return Delivery::Queued,
            Added::Full if m.stranger => return Delivery::FullForStrangers,
            Added::Full => return Delivery::Full,
            Added::New => {}
        }
        let wakes = m.wake && !m.stranger;
        let mut attached = sharing.attached.lock();
        let there = attached.get_mut(who);
        let sent = there.and_then(|a| {
            let sent = a.deliver(&sharing, *who, m.clone())?;
            if wakes && sent != Delivered::Acknowledged && a.unread.len() < UNREAD_MAX {
                a.unread.push(m.id);
            }
            Some(sent)
        });
        match sent {
            Some(Delivered::Acknowledged) => {
                // else it comes once more
                let _ = st.ack(who, &[m.id]);
                Delivery::Online
            }
            Some(_) => Delivery::Online,
            None => {
                if wakes {
                    wake_once(&sharing, *who);
                }
                Delivery::Queued
            }
        }
    };
    let ended = shared.store.enqueue(messages, push).await?;
    shared.store.synced().await?;
    Ok(ended)
}

/// Wake `who`: the first of its owners does.
fn wake_once(shared: &Arc<Shared>, who: IdentityKey) {
    let owners = shared.cluster.view().owners(&who);
    if owners.first() == Some(&shared.cluster.here()) {
        wake::wake(shared, who);
    }
}

/// `who` has these messages.
pub fn ack(shared: &Shared, who: IdentityKey, ids: Vec<u64>) {
    if let Some(a) = shared.attached.lock().get_mut(&who) {
        a.unread.retain(|id| !ids.contains(id));
    }
    shared.store.ack(who, ids);
}

/// These messages, of strangers or not, found no room.
pub fn full(shared: &Shared, messages: &[(IdentityKey, bool)]) {
    let mut refused = shared.refused.lock();
    for (who, stranger) in messages {
        if refused.len() >= REFUSED_MAX && !refused.contains_key(who) {
            continue;
        }
        let one = Refused {
            strangers: (*stranger).into(),
            others: (!stranger).into(),
        };
        refused.entry(*who).or_default().add(one);
    }
}

/// Tell those who are there what they did not get.
pub fn tell_refused(shared: &Shared) {
    let attached = shared.attached.lock();
    shared.refused.lock().retain(|who, count| {
        let there = attached.get(who);
        there.inspect(|a| a.refused(shared, *who, *count)).is_none()
    });
}

/// Hand `payload` to those of `to` who are connected and whose pass comes
/// with it, and forget it.
pub fn signal(shared: &Shared, to: &[Recipient], payload: &Bytes) {
    let attached = shared.attached.lock();
    for r in to {
        if let Some(a) = attached.get(&r.who)
            && r.pass.is_some()
            && a.pass == r.pass
        {
            a.signal(shared, r.who, payload.clone());
        }
    }
}

/// `new` is where `identity` is now. `None` if it signed in elsewhere since.
fn attach(
    shared: &Shared,
    st: &mut Share,
    identity: IdentityKey,
    mut new: Attached,
    fresh: bool,
    now: u64,
) -> Option<Mailbox> {
    new.pass = st.pass(&identity).unwrap_or_default();
    {
        let mut attached = shared.attached.lock();
        if let Some(old) = attached.get(&identity)
            && (old.node(), old.conn) != (new.node(), new.conn)
        {
            if !fresh && old.since > new.since {
                return None;
            }
            old.replaced(shared, identity);
            new.unread.clone_from(&old.unread);
        }
        attached.insert(identity, new);
    }
    // a disk that fails does not keep anyone from calls
    let _ = st.touch(&identity, now);
    Some(Mailbox {
        pending: st.pending(&identity).unwrap_or_default(),
        one_time: st.one_time_count(&identity).unwrap_or(0) as u32,
        bundle: st.published(&identity).unwrap_or_default(),
    })
}

/// Whether the version of a record that is `here`, if any, is older than the
/// one that is `there`.
fn outdated(here: Option<u64>, there: u64) -> bool {
    here.is_none_or(|here| here < there)
}

/// What the mailbox of `who` lacks of what is in `there`.
fn missing(st: &Share, who: &IdentityKey, there: Holds) -> Result<Lacks, ErrorCode> {
    let published = st.bundle(who)?.map(|b| b.published);
    let here: HashSet<u64> = match there.messages[..] {
        [] => HashSet::new(),
        _ => st.waiting(who)?.into_iter().collect(),
    };
    let mut messages = there.messages;
    messages.retain(|id| !here.contains(id));
    Ok(Lacks {
        bundle: there.published > published,
        messages,
    })
}

/// Connection `conn` of relay `node` is gone.
pub fn detach(shared: &Arc<Shared>, node: &str, identity: &IdentityKey, conn: u64) {
    remove(shared, Some(node), identity, conn);
}

/// Connection `conn` of this relay is gone.
pub fn detach_here(shared: &Arc<Shared>, identity: &IdentityKey, conn: u64) {
    remove(shared, None, identity, conn);
}

fn remove(shared: &Arc<Shared>, node: Option<&str>, identity: &IdentityKey, conn: u64) {
    let mut attached = shared.attached.lock();
    let there = attached.get(identity);
    if there.is_some_and(|a| (a.node(), a.conn) == (node, conn)) {
        let gone = attached.remove(identity);
        if gone.is_some_and(|a| !a.unread.is_empty()) {
            wake_once(shared, *identity);
        }
    }
}

/// A link is down, and its relay's clients out of reach.
pub fn detach_all(shared: &Arc<Shared>, link: &Arc<Link>) {
    let there = |a: &Attached| a.link.as_ref().is_some_and(|l| l.id == link.id);
    shared.attached.lock().retain(|who, a| {
        let gone = there(a);
        if gone && !a.unread.is_empty() {
            wake_once(shared, *who);
        }
        !gone
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn so_many_people_are_counted() {
        let relays = crate::cluster::tests::relays(1).await;
        let shared = &relays[0].shared;
        let person = |n: usize| {
            let mut id = [0; 32];
            id[..8].copy_from_slice(&n.to_be_bytes());
            (id, true)
        };
        let all: Vec<_> = (0..=REFUSED_MAX).map(person).collect();
        full(shared, &all);
        full(shared, &all[..1]);
        let refused = shared.refused.lock();
        assert_eq!(refused.len(), REFUSED_MAX);
        assert!(!refused.contains_key(&all[REFUSED_MAX].0));
        assert_eq!(refused[&all[0].0].strangers, 2, "those there still are");
    }

    #[tokio::test]
    async fn only_who_was_on_a_link_that_is_down_is_woken() {
        use crate::cluster::{front, tests};
        use crate::wake::tests::{address, asked_at_last, asked_soon, service};
        let relays = tests::relays(3).await;
        let (here, owner) = (&relays[0].shared, &relays[1].shared);
        let (url, mut asked) = service("201 Created").await;
        for wake in [false, true] {
            let who = tests::owned_by(&relays[0], [1, 2]);
            let (s, _out) = crate::sessions::tests::session(100, true);
            let s = s.of(who);
            let mut b = crate::store::tests::bundle(1, now_millis());
            b.wake = Some(Box::new(address(&url)));
            front::publish(here, who, b).await;
            front::sign_in(here, &s).await;
            here.sessions.open(&s);
            s.catch_up(Vec::new()).await.unwrap();
            let pass = Some([1; 16]);
            let to = vec![Recipient {
                pass,
                wake,
                ..who.into()
            }];
            front::send(here, to, vec![1].into()).await.unwrap();
            let other = owner.cluster.link(2).unwrap();
            let its_own = owner.attached.lock()[&who].link.clone().unwrap();
            for (link, woken) in [(other, false), (its_own, wake)] {
                detach_all(owner, &link);
                if woken {
                    asked_at_last(&mut asked).await;
                } else {
                    assert_eq!(asked_soon(&mut asked).await, None);
                }
            }
        }
    }

    #[test]
    fn only_a_newer_record_is_asked_for() {
        assert!(outdated(None, 0));
        assert!(outdated(Some(4), 5));
        assert!(!outdated(Some(5), 5));
        assert!(!outdated(Some(6), 5));
    }
}
