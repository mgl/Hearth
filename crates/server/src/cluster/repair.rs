//! Copies what the owners miss, when they change: a relay that comes back was
//! not told what happened meanwhile, and one that stops leaves a single copy
//! of what it held.

use super::{Node, Reply, Request, View, ask, front};
use crate::Shared;
use crate::store::Queued;
use futures_util::StreamExt;
use hearth_proto::{BLOB_CHUNK, BlobId, ErrorCode, IdentityKey, blob_chunks, now_millis};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// Changes come together, as when all relays restart.
const SETTLE: Duration = Duration::from_millis(200);
/// How often what failed is tried again.
const TICK: Duration = Duration::from_secs(5);
/// Payload bytes copied in one request.
pub const BATCH: usize = 1024 * 1024;
/// Identities copied at once.
const AT_ONCE: usize = 32;

/// Follow the view for as long as the relay runs.
pub async fn run(shared: Arc<Shared>) {
    // as of when everything here was copied to its owners
    let mut kept = View::default();
    let mut files = Files {
        copied: View::default(),
        last: shared.cluster.view(),
        since: Instant::now(),
    };
    let tick = TICK.min(shared.cluster.copy_files_after);
    loop {
        let changed = tokio::time::timeout(tick, shared.cluster.changed.notified()).await;
        if changed.is_ok() {
            tokio::time::sleep(SETTLE).await;
        }
        let view = shared.cluster.view();
        front::attach_again(&shared).await;
        if *view == kept {
            // nothing to copy
        } else if copy_small(&shared, before(&kept, &view), &view).await {
            kept = (*view).clone();
        }
        // files are large, and most relays that stop come back soon
        if files.due(&view, shared.cluster.copy_files_after, Instant::now()) {
            if copy_files(&shared, &view).await {
                files.copied = (*view).clone();
            }
            // for the next attempt, if it takes one
            files.since = Instant::now();
        }
    }
}

/// When to copy files.
struct Files {
    copied: View,
    last: Arc<View>,
    /// The last change, or attempt.
    since: Instant,
}

impl Files {
    /// Whether there are some to copy, `after` so long without a change.
    fn due(&mut self, view: &Arc<View>, after: Duration, now: Instant) -> bool {
        if *view != self.last {
            (self.last, self.since) = (view.clone(), now);
        }
        **view != self.copied && now - self.since >= after
    }
}

/// The view whose owners have all they should, just before `new`; an empty one
/// if there were others since `kept`.
fn before<'a>(kept: &'a View, new: &View) -> &'a View {
    static NONE: View = View {
        nodes: Vec::new(),
        number: 0,
    };
    match new.number - kept.number {
        1 => kept,
        _ => &NONE,
    }
}

/// Those that `new` makes owners of `key` and that `old` did not.
fn newcomers(shared: &Shared, old: &View, new: &View, key: &[u8]) -> (Vec<Node>, bool) {
    let here = shared.cluster.here();
    let mut to = new.owners(key);
    let ours = to.contains(&here);
    to.retain(|n| *n != here);
    if ours {
        let before = old.owners(key);
        to.retain(|n| !before.contains(n));
    }
    (to, ours)
}

/// Copy all but the files. Returns whether all of it worked.
async fn copy_small(shared: &Arc<Shared>, old: &View, new: &View) -> bool {
    let mailboxes = copy_mailboxes(shared, old, new).await;
    copy_records(shared, old, new).await && mailboxes
}

/// Returns whether all of it worked.
async fn copy_mailboxes(shared: &Arc<Shared>, old: &View, new: &View) -> bool {
    let all = shared.store.lock().identities();
    let copies = all.into_iter().map(|who| async move {
        let (to, ours) = newcomers(shared, old, new, &who);
        copy_mailbox(shared, new, who, to, ours).await
    });
    let copies = futures_util::stream::iter(copies).buffer_unordered(AT_ONCE);
    copies.fold(true, |all, ok| async move { all && ok }).await
}

async fn copy_mailbox(
    shared: &Arc<Shared>,
    view: &View,
    who: IdentityKey,
    to: Vec<Node>,
    ours: bool,
) -> bool {
    let first = view.owners(&who)[0];
    let (bundle, messages, one_time) = {
        let mut st = shared.store.lock();
        let (bundle, messages) = match to.is_empty() {
            true => (None, Vec::new()),
            false => (st.bundle(&who), st.pending(&who)),
        };
        // moved, not copied: only one relay may hand one out. Lost if the
        // other one does not answer, and then the client makes more.
        let move_them = first != shared.cluster.here();
        let one_time = move_them.then(|| st.take_one_time(&who));
        (bundle, messages, one_time.unwrap_or_default())
    };
    let ids: Vec<u64> = messages.iter().map(|m| m.id).collect();
    let published = bundle.as_ref().map(|b| b.published);
    let mut ok = true;
    if !one_time.is_empty() {
        let request = Request::Keep {
            identity: who,
            bundle: None,
            one_time,
            messages: Vec::new(),
        };
        ok &= ask(shared, first, request).await.is_some();
    }
    let batches = batches(messages);
    for node in to {
        let mut bundle = bundle.clone().map(Box::new);
        for messages in &batches {
            if messages.is_empty() && bundle.is_none() {
                continue;
            }
            let request = Request::Keep {
                identity: who,
                bundle: bundle.take(),
                one_time: Vec::new(),
                messages: messages.clone(),
            };
            if ask(shared, node, request).await != Some(Reply::Done) {
                ok = false;
                break;
            }
        }
    }
    if ok && !ours {
        // only what was copied: more may have come
        let mut st = shared.store.lock();
        st.ack(&who, &ids);
        if let Some(published) = published {
            st.forget_bundle(&who, published);
        }
    }
    ok
}

/// Copy each device list to the owners that miss it, and drop those that are
/// not ours. Returns whether all of them answered.
async fn copy_records(shared: &Arc<Shared>, old: &View, new: &View) -> bool {
    let all = shared.store.lock().all_records();
    let copies = all.into_iter().map(|(slot, record)| async move {
        let (to, ours) = newcomers(shared, old, new, &slot);
        let version = record.version;
        let (mut answered, mut kept) = (true, true);
        for node in to {
            let record = record.clone();
            let paid = true;
            match ask(shared, node, Request::PutRecord { slot, record, paid }).await {
                // it has one that is as good
                Some(Reply::Done | Reply::Refused(ErrorCode::BadRequest)) => {}
                // no room: it stays here, where it is found too
                Some(_) => kept = false,
                None => answered = false,
            }
        }
        if answered && kept && !ours {
            shared.store.lock().forget_record(&slot, version);
        }
        answered
    });
    let copies = futures_util::stream::iter(copies).buffer_unordered(AT_ONCE);
    copies.fold(true, |all, ok| async move { all && ok }).await
}

/// Cut in requests of about [`BATCH`] bytes, at least one.
fn batches(messages: Vec<Queued>) -> Vec<Vec<Queued>> {
    let mut all = vec![Vec::new()];
    let mut bytes = 0;
    for m in messages {
        if bytes > BATCH {
            all.push(Vec::new());
            bytes = 0;
        }
        // what goes with each payload counts too, for the empty ones
        bytes += m.payload.len() + 32;
        all.last_mut().expect("never empty").push(m);
    }
    all
}

/// Copy each file to its owners that miss it, whatever the reason, and drop
/// those that are not ours. Returns whether all of it worked.
async fn copy_files(shared: &Arc<Shared>, view: &View) -> bool {
    let here = shared.cluster.here();
    let mut all = shared.blobs.list();
    let mut to: HashMap<Node, Vec<(BlobId, u64, u64)>> = Default::default();
    for b in &all {
        for n in view.owners(&b.0).into_iter().filter(|n| *n != here) {
            to.entry(n).or_default().push(*b);
        }
    }
    let mut failed = HashSet::new();
    for (node, blobs) in to {
        for some in blobs.chunks(4096) {
            let ids = some.iter().map(|b| b.0).collect();
            let missing: HashSet<BlobId> =
                match ask(shared, node, Request::BlobsMissing { blobs: ids }).await {
                    Some(Reply::Missing(m)) => m.into_iter().collect(),
                    // none of them can be dropped
                    _ => {
                        failed.extend(some.iter().map(|b| b.0));
                        continue;
                    }
                };
            for &(id, size, created) in some.iter().filter(|b| missing.contains(&b.0)) {
                if !copy_file(shared, node, id, size, created).await {
                    failed.insert(id);
                }
            }
        }
    }
    all.retain(|b| !failed.contains(&b.0) && !view.owners(&b.0).contains(&here));
    for (id, ..) in all {
        shared.blobs.remove(id).await;
    }
    failed.is_empty()
}

async fn copy_file(
    shared: &Arc<Shared>,
    node: Node,
    blob: BlobId,
    size: u64,
    created: u64,
) -> bool {
    let age = now_millis().saturating_sub(created);
    let create = Request::BlobCreate { blob, size, age };
    if ask(shared, node, create).await != Some(Reply::Done) {
        // no room, or the other owner is copying it: seen the next time
        return false;
    }
    for index in 0..blob_chunks(size) {
        // expired meanwhile, or unreadable: the other relay forgets it too
        let Ok(data) = shared.blobs.get(blob, index).await else {
            return false;
        };
        debug_assert!(data.len() <= BLOB_CHUNK);
        let put = Request::BlobPut { blob, index, data };
        if ask(shared, node, put).await != Some(Reply::Done) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::tests::{message, owned_by, relays, unreachable};
    use crate::store::tests::{bundle, otk, record};
    use crate::store::{MAX_RECORDS, StoredRecord};

    #[tokio::test]
    async fn files_wait_until_nothing_changes() {
        let view = |n| {
            let nodes = (0..n).map(|n| ((n, 0), [0; 32])).collect();
            Arc::new(View {
                nodes,
                number: n as u64,
            })
        };
        let (start, after) = (Instant::now(), Duration::from_secs(9));
        let mut files = Files {
            copied: View::default(),
            last: view(1),
            since: start,
        };
        let mut due = |n, secs| files.due(&view(n), after, start + Duration::from_secs(secs));
        assert!(!due(1, 8) && due(1, 9));
        assert!(!due(2, 10) && !due(2, 18), "a change");
        assert!(due(2, 19) && due(2, 30));
        files.copied = (*view(2)).clone();
        assert!(!files.due(&view(2), after, start + after * 9), "done");
    }

    #[test]
    fn a_view_that_was_missed_is_not_forgotten() {
        let view = |number| View {
            nodes: vec![((0, 0), [0; 32])],
            number,
        };
        assert_eq!(before(&view(4), &view(5)), &view(4));
        assert_eq!(before(&view(4), &view(6)), &View::default());
    }

    #[tokio::test]
    async fn what_a_relay_no_longer_owns_goes_to_the_owners() {
        let relays = relays(3).await;
        let [first, second, old] = [0, 1, 2].map(|i| &relays[i].shared);
        let keys = || vec![otk(1), otk(2), otk(3)];
        // one with everything, one with one-time prekeys only
        let [all, few] = [(); 2].map(|_| owned_by(&relays[0], [0, 1]));
        {
            let mut st = old.store.lock();
            st.publish_bundle(all, bundle(1, 0));
            st.upload_one_time(all, keys());
            st.enqueue(all, message(5)).unwrap();
        }
        let view = old.cluster.view();
        let nobody = unreachable(&view);
        old.store.lock().upload_one_time(few, keys());
        let owners = |view: &View| newcomers(old, &View::default(), view, &few).0;
        assert!(!copy_mailbox(old, &nobody, few, owners(&nobody), false).await);

        old.store.lock().upload_one_time(few, keys());
        assert!(copy_small(old, &View::default(), &view).await);
        assert!(old.store.lock().identities().is_empty());
        for (relay, one_time) in [(first, 3), (second, 0)] {
            let st = relay.store.lock();
            assert_eq!(st.pending(&all), [message(5)]);
            assert!(st.has_bundle(&all) && !st.has_bundle(&few));
            assert_eq!(st.one_time_count(&all), one_time);
            assert_eq!(st.one_time_count(&few), one_time);
        }

        // it stays here if it cannot be copied
        old.store.lock().enqueue(all, message(6)).unwrap();
        assert!(!copy_small(old, &View::default(), &nobody).await);
        assert_eq!(old.store.lock().pending(&all), [message(6)]);
    }

    #[tokio::test]
    async fn a_file_is_dropped_once_its_owners_have_it() {
        let relays = relays(3).await;
        let [first, second, old] = [0, 1, 2].map(|i| &relays[i].shared);
        let view = old.cluster.view();
        let file: BlobId = std::iter::repeat_with(hearth_crypto::prims::random)
            .find(|b: &BlobId| view.owners(b).iter().all(|n| n.0 != 2))
            .unwrap();
        let now = now_millis();
        old.blobs.create(file, 5, now, now).unwrap();
        old.blobs.put(file, 0, vec![7; 5], now).await.unwrap();
        // one of them has no room
        let room = std::mem::take(&mut second.blobs.limits.write().storage);
        assert!(!copy_files(old, &view).await);
        assert!(first.blobs.has(&file) && old.blobs.has(&file));
        second.blobs.limits.write().storage = room;
        assert!(copy_files(old, &view).await);
        assert!(second.blobs.has(&file) && !old.blobs.has(&file));
        assert_eq!(second.blobs.get(file, 0).await, Ok(vec![7; 5]));
    }

    #[tokio::test]
    async fn a_device_list_goes_to_the_owners() {
        let relays = relays(3).await;
        let [first, second, old] = [0, 1, 2].map(|i| &relays[i].shared);
        // past what the relays do by themselves once linked
        tokio::time::sleep(SETTLE * 5).await;
        let view = old.cluster.view();
        let slot = owned_by(&relays[0], [0, 1]);
        let put = |shared: &Shared, version| {
            let mut record = record(0, version, 1).1;
            record.last_used = now_millis();
            shared.store.lock().put_record(slot, record).unwrap();
        };
        let versions = || {
            let at = |s: &Arc<Shared>| {
                let all = s.store.lock().all_records();
                let r = all.into_iter().find(|(s, _)| *s == slot);
                r.map(|(_, r)| r.version)
            };
            [at(first), at(second), at(old)]
        };
        put(old, 2);
        let nobody = unreachable(&view);
        assert!(!copy_small(old, &View::default(), &nobody).await);
        assert_eq!(versions(), [None, None, Some(2)]);

        // one has no room, and none can be made by trying again
        let filler: Vec<_> = (0..MAX_RECORDS as u64)
            .map(|i| {
                let mut slot = [0; 32];
                slot[..8].copy_from_slice(&i.to_be_bytes());
                (slot, record(0, 1, 1).1)
            })
            .collect();
        let fill = |r: (_, StoredRecord)| second.store.lock().put_record(r.0, r.1).unwrap();
        filler.iter().cloned().for_each(fill);
        assert!(copy_records(old, &View::default(), &view).await);
        assert_eq!(versions(), [Some(2), None, Some(2)]);
        for (slot, _) in &filler {
            second.store.lock().forget_record(slot, 1);
        }

        // one has a later one
        put(first, 3);
        assert!(copy_records(old, &View::default(), &view).await);
        assert_eq!(versions(), [Some(3), Some(2), None]);
        // which it gives to the other
        assert!(copy_records(first, &View::default(), &first.cluster.view()).await);
        assert_eq!(versions(), [Some(3), Some(3), None]);
    }

    #[test]
    fn a_queue_is_copied_in_parts() {
        assert_eq!(batches(vec![]), [vec![]]);
        let message = |id| Queued {
            id,
            ts: 0,
            payload: vec![0; BATCH / 2].into(),
        };
        let all = batches((0..7).map(message).collect());
        let ids: Vec<Vec<u64>> = all
            .iter()
            .map(|b| b.iter().map(|m| m.id).collect())
            .collect();
        assert_eq!(ids, [vec![0, 1], vec![2, 3], vec![4, 5], vec![6]]);
        let full = Queued {
            id: 0,
            ts: 0,
            payload: vec![0; BATCH - 32].into(),
        };
        assert_eq!(batches(vec![full; 3]).len(), 2, "one more than fits");
        let empty = Queued {
            id: 0,
            ts: 0,
            payload: vec![].into(),
        };
        let all = batches(vec![empty; 40_000]);
        assert_eq!(all.len(), 2, "empty payloads count");
    }
}
