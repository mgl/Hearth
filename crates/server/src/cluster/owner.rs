//! What a relay does for the identities, files and tokens it owns, whichever
//! relay their clients are connected to.

use super::link::Link;
use super::{Delivery, Event, Mailbox, Reply, Request};
use crate::Shared;
use crate::journal::Entry;
use crate::sessions::Delivered;
use crate::store::{OTK_LOW_WATERMARK, Queued};
use hearth_crypto::token::Grant;
use hearth_proto::{ErrorCode, IdentityKey, now_millis};
use std::sync::Arc;

/// Where an identity is signed in.
pub struct Attached {
    conn: u64,
    since: u64,
    /// The relay it is connected to; `None`: this one.
    link: Option<Arc<Link>>,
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

    fn replaced(&self, shared: &Shared, identity: IdentityKey) {
        let conn = self.conn;
        match &self.link {
            Some(l) => {
                l.push(Event::Replaced { identity, conn });
            }
            None => shared.sessions.replaced(&identity, conn),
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
            let queue = |(who, id)| {
                let payload = payload.clone();
                let message = Queued { id, ts, payload };
                enqueue(shared, who, message)
            };
            let ended = to.iter().copied().map(queue).collect();
            journal(shared, Entry { ts, payload, to }).await;
            Reply::Enqueued(ended)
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
                link: link.cloned(),
            };
            Reply::Attached(attach(shared, identity, new, fresh, now))
        }
        Request::Publish { identity, bundle } => {
            shared.store.lock().publish_bundle(identity, *bundle);
            Reply::Done
        }
        Request::UploadOneTime { identity, keys } => {
            shared.store.lock().upload_one_time(identity, keys);
            Reply::Done
        }
        Request::FetchBundle { identity } => {
            let (bundle, left) = shared.store.lock().fetch_bundle(&identity);
            if bundle.is_some()
                && left < OTK_LOW_WATERMARK
                && let Some(a) = shared.attached.lock().get(&identity)
            {
                a.one_time_low(shared, identity, left as u32);
            }
            Reply::Bundle(bundle.map(Box::new))
        }
        Request::Grant { identity, blinded } => {
            let shared = shared.clone();
            let grant = tokio::task::spawn_blocking(move || {
                let daily = shared.blobs.limits.read().daily_upload;
                shared.tokens.grant(identity, &blinded, daily, now)
            });
            match grant.await {
                Ok(Ok(Grant { evaluated, proof })) => Reply::Granted { evaluated, proof },
                Ok(Err(code)) => Reply::Refused(code),
                Err(_) => Reply::Refused(ErrorCode::Internal),
            }
        }
        Request::Spend { nonces } => Reply::Spent(shared.tokens.spend(&nonces, now)),
        Request::Keep {
            identity,
            bundle,
            one_time,
            messages,
        } => {
            let new = {
                let mut st = shared.store.lock();
                if let Some(b) = bundle {
                    st.publish_bundle(identity, *b);
                }
                if !one_time.is_empty() {
                    st.upload_one_time(identity, one_time);
                }
                st.missing(&identity, messages)
            };
            for m in new {
                let (ts, payload, to) = (m.ts, m.payload.clone(), vec![(identity, m.id)]);
                enqueue(shared, identity, m);
                journal(shared, Entry { ts, payload, to }).await;
            }
            Reply::Done
        }
        Request::PutRecord { slot, record, paid } => {
            let mut st = shared.store.lock();
            // no room is said first: nothing is to be paid then
            if !paid && !st.has_record(&slot) && st.has_room_for_records() {
                return Reply::Refused(ErrorCode::BadToken);
            }
            done(st.put_record(slot, record))
        }
        Request::GetRecord { slot } => Reply::Record(shared.store.lock().record(&slot, now)),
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
        Request::BlobGet { blob, index } => match shared.blobs.get(blob, index).await {
            Ok(data) => Reply::Chunk(data),
            Err(code) => Reply::Refused(code),
        },
        Request::BlobsMissing { mut blobs } => {
            blobs.retain(|b| !shared.blobs.has(b));
            Reply::Missing(blobs)
        }
    }
}

/// The relay that asked may forget what is queued here: have it survive this
/// one.
async fn journal(shared: &Shared, entry: Entry) {
    if let Some(j) = &shared.journal {
        j.add(&entry).await;
    }
}

fn done(r: Result<(), ErrorCode>) -> Reply {
    r.map_or_else(Reply::Refused, |()| Reply::Done)
}

fn enqueue(shared: &Shared, who: IdentityKey, message: Queued) -> Delivery {
    // held throughout: who signs in meanwhile gets the message from the queue
    // or pushed, not both
    let mut st = shared.store.lock();
    // a second time: the first answer was lost, or another owner copied it
    if !shared.cluster.alone() && st.holds(&who, message.id) {
        return Delivery::Queued;
    }
    if st.enqueue(who, message.clone()).is_err() {
        return Delivery::Full;
    }
    let id = message.id;
    let attached = shared.attached.lock();
    match attached
        .get(&who)
        .and_then(|a| a.deliver(shared, who, message))
    {
        Some(Delivered::Acknowledged) => {
            st.ack(&who, &[id]);
            Delivery::Online
        }
        Some(_) => Delivery::Online,
        None => Delivery::Queued,
    }
}

/// `new` is where `identity` is now. `None` if it signed in elsewhere since.
fn attach(
    shared: &Shared,
    identity: IdentityKey,
    new: Attached,
    fresh: bool,
    now: u64,
) -> Option<Mailbox> {
    let mut st = shared.store.lock();
    {
        let mut attached = shared.attached.lock();
        if let Some(old) = attached.get(&identity)
            && (old.node(), old.conn) != (new.node(), new.conn)
        {
            if !fresh && old.since > new.since {
                return None;
            }
            old.replaced(shared, identity);
        }
        attached.insert(identity, new);
    }
    st.touch(&identity, now);
    Some(Mailbox {
        pending: st.pending(&identity),
        one_time: st.one_time_count(&identity) as u32,
        has_bundle: st.has_bundle(&identity),
    })
}

/// Connection `conn` of relay `node` is gone.
pub fn detach(shared: &Shared, node: &str, identity: &IdentityKey, conn: u64) {
    remove(shared, Some(node), identity, conn);
}

/// Connection `conn` of this relay is gone.
pub fn detach_here(shared: &Shared, identity: &IdentityKey, conn: u64) {
    remove(shared, None, identity, conn);
}

fn remove(shared: &Shared, node: Option<&str>, identity: &IdentityKey, conn: u64) {
    let mut attached = shared.attached.lock();
    let there = attached.get(identity);
    if there.is_some_and(|a| (a.node(), a.conn) == (node, conn)) {
        attached.remove(identity);
    }
}

/// A link is down, and its relay's clients out of reach.
pub fn detach_all(shared: &Shared, link: &Arc<Link>) {
    let there = |a: &Attached| a.link.as_ref().is_some_and(|l| l.id == link.id);
    shared.attached.lock().retain(|_, a| !there(a));
}
