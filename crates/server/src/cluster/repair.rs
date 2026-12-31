//! Copies what the owners miss, when they change: a relay that comes back was
//! not told what happened meanwhile, and one that stops leaves a single copy
//! of what it held.

use super::{Holds, Lacks, Node, Reply, Request, View, ask, front};
use crate::Shared;
use crate::store::{Queued, SHARES, Share};
use futures_util::StreamExt;
use hearth_proto::{
    BLOB_CHUNK, BlobId, ErrorCode, IdentityKey, RecordSlot, blob_chunks, now_millis,
};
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
/// Identities copied at once, of a share.
const AT_ONCE: usize = 32;
/// Shares of the store gone through at once.
const SHARES_AT_ONCE: usize = 4;
/// Messages, or device lists, that another relay is asked about at once.
const IDS: usize = 16_384;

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
    let shares = SHARES.map(|first| copy_mail(shared, old, new, first));
    let shares = futures_util::stream::iter(shares).buffer_unordered(SHARES_AT_ONCE);
    shares.fold(true, |all, ok| async move { all && ok }).await
}

/// A mailbox to copy.
struct Mail {
    who: IdentityKey,
    holds: Holds,
    /// Its new owners, and what each lacks.
    to: Vec<(Node, Lacks)>,
    /// Whether it stays here.
    ours: bool,
}

/// Copy the mailboxes of the identities that start with `first`. A relay that
/// comes back has most of them: the others only send what it says it lacks.
async fn copy_mail(shared: &Arc<Shared>, old: &View, new: &View, first: u8) -> bool {
    let all = shared
        .store
        .with_share(first, move |st| st.identities(first));
    let Ok(all) = all.await else {
        return false;
    };
    let owners: Vec<_> = all
        .into_iter()
        .map(|who| (who, newcomers(shared, old, new, &who)))
        .collect();
    let held = {
        let who: Vec<_> = owners
            .iter()
            .map(|(who, (to, _))| (*who, !to.is_empty()))
            .collect();
        move |st: &mut Share| {
            let holds = |(who, copied): (IdentityKey, bool)| match copied {
                false => Ok(Holds::default()),
                true => Ok(Holds {
                    published: st.bundle(&who)?.map(|b| b.published),
                    messages: st.waiting(&who)?,
                }),
            };
            who.into_iter().map(holds).collect::<Result<Vec<_>, _>>()
        }
    };
    let Ok(held) = shared.store.with_share(first, held).await else {
        return false;
    };
    let mut asked: HashMap<Node, Vec<(IdentityKey, Holds)>> = HashMap::new();
    for ((who, (to, _)), holds) in owners.iter().zip(&held) {
        for node in to {
            let asked = asked.entry(*node).or_default();
            asked.push((*who, holds.clone()));
        }
    }
    let mut lacks: HashMap<(Node, IdentityKey), Lacks> = HashMap::new();
    for (node, mailboxes) in asked {
        for some in in_parts(mailboxes) {
            let who: Vec<_> = some.iter().map(|(who, _)| (node, *who)).collect();
            let request = Request::MailMissing { mailboxes: some };
            if let Some(Reply::MailMissing(missing)) = ask(shared, node, request).await {
                lacks.extend(who.into_iter().zip(missing));
            }
        }
    }
    let mut ok = true;
    let mut mail = Vec::new();
    for ((who, (to, ours)), holds) in owners.into_iter().zip(held) {
        let asked = to.len();
        let to: Vec<_> = to
            .into_iter()
            .filter_map(|n| Some((n, lacks.remove(&(n, who))?)))
            .collect();
        // one that did not answer: it stays here until the next time
        let answered = to.len() == asked;
        ok &= answered;
        let ours = ours || !answered;
        mail.push(Mail {
            who,
            holds,
            to,
            ours,
        });
    }
    let copies = mail.into_iter().map(|m| copy_mailbox(shared, new, m));
    let copies = futures_util::stream::iter(copies).buffer_unordered(AT_ONCE);
    copies.fold(ok, |all, ok| async move { all && ok }).await
}

/// Cut in requests that name about [`IDS`] messages or mailboxes.
fn in_parts(mailboxes: Vec<(IdentityKey, Holds)>) -> Vec<Vec<(IdentityKey, Holds)>> {
    let mut all: Vec<Vec<_>> = Vec::new();
    let mut ids = IDS;
    for m in mailboxes {
        if ids >= IDS {
            all.push(Vec::new());
            ids = 0;
        }
        // an identity takes as much as a few ids
        ids += m.1.messages.len() + 4;
        all.last_mut().expect("never empty").push(m);
    }
    all
}

async fn copy_mailbox(shared: &Arc<Shared>, view: &View, mail: Mail) -> bool {
    let who = mail.who;
    let first = view.owners(&who)[0];
    // moved, not copied: only one relay may hand one out. Lost if the other
    // one does not answer, and then the client makes more.
    let move_them = first != shared.cluster.here();
    let read = {
        let bundle = mail.to.iter().any(|(_, l)| l.bundle);
        let messages = mail.to.iter().any(|(_, l)| !l.messages.is_empty());
        move |st: &mut Share| {
            let bundle = if bundle { st.bundle(&who)? } else { None };
            let messages = match messages {
                true => st.pending(&who)?,
                false => Vec::new(),
            };
            let one_time = match move_them {
                true => st.take_one_time(&who)?,
                false => Vec::new(),
            };
            Ok((bundle, messages, one_time))
        }
    };
    let Ok((bundle, messages, one_time)) = shared.store.with(&who, read).await else {
        return false;
    };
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
    for (node, lacks) in mail.to {
        let mut bundle = bundle.clone().filter(|_| lacks.bundle).map(Box::new);
        let ids: HashSet<u64> = lacks.messages.into_iter().collect();
        let messages = messages.iter().filter(|m| ids.contains(&m.id));
        for messages in batches(messages.cloned().collect()) {
            if messages.is_empty() && bundle.is_none() {
                continue;
            }
            let request = Request::Keep {
                identity: who,
                bundle: bundle.take(),
                one_time: Vec::new(),
                messages,
            };
            if ask(shared, node, request).await != Some(Reply::Done) {
                ok = false;
                break;
            }
        }
    }
    if ok && !mail.ours {
        // only what was copied: more may have come
        let forget = move |st: &mut Share| {
            st.ack(&who, &mail.holds.messages)?;
            match mail.holds.published {
                Some(published) => st.forget_bundle(&who, published),
                None => Ok(()),
            }
        };
        ok = shared.store.with(&who, forget).await.is_ok();
    }
    ok
}

/// Copy each device list to the owners that miss it, and drop those that are
/// not ours. Returns whether all of them answered.
async fn copy_records(shared: &Arc<Shared>, old: &View, new: &View) -> bool {
    let shares = SHARES.map(|first| copy_lists(shared, old, new, first));
    let shares = futures_util::stream::iter(shares).buffer_unordered(SHARES_AT_ONCE);
    shares.fold(true, |all, ok| async move { all && ok }).await
}

/// The same for the slots that start with `first`.
async fn copy_lists(shared: &Arc<Shared>, old: &View, new: &View, first: u8) -> bool {
    let all = shared.store.with_share(first, move |st| st.records(first));
    let Ok(all) = all.await else {
        return false;
    };
    let owners: Vec<_> = all
        .iter()
        .map(|(slot, _)| newcomers(shared, old, new, slot))
        .collect();
    let mut asked: HashMap<Node, Vec<(RecordSlot, u64)>> = HashMap::new();
    for ((slot, r), (to, _)) in all.iter().zip(&owners) {
        for node in to {
            let asked = asked.entry(*node).or_default();
            asked.push((*slot, r.version));
        }
    }
    let mut lacks: HashSet<(Node, RecordSlot)> = HashSet::new();
    let mut silent: HashSet<Node> = HashSet::new();
    for (node, slots) in asked {
        for some in slots.chunks(IDS) {
            let slots = some.to_vec();
            match ask(shared, node, Request::RecordsMissing { slots }).await {
                Some(Reply::RecordsMissing(m)) => {
                    lacks.extend(m.into_iter().map(|(slot, _)| (node, slot)));
                }
                _ => {
                    silent.insert(node);
                }
            }
        }
    }
    let lacks = &lacks;
    let copies = all.into_iter().zip(owners);
    let copies = copies.map(|((slot, record), (to, ours))| {
        let mut answered = to.iter().all(|n| !silent.contains(n));
        async move {
            let version = record.version;
            let mut kept = true;
            for node in to.into_iter().filter(|n| lacks.contains(&(*n, slot))) {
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
                let forget = move |st: &mut Share| st.forget_record(&slot, version);
                let _ = shared.store.with(&slot, forget).await;
            }
            answered
        }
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
        bytes += m.payload.len() + 48;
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
        let Ok(data) = shared.blobs.get_here(blob, index).await else {
            return false;
        };
        debug_assert!(data.len() <= BLOB_CHUNK);
        let data = data.into();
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
    use crate::store::StoredBundle;
    use crate::store::tests::{bundle, otk, record};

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

    /// Do `what` with the store of a relay.
    async fn at<T: Send + 'static>(
        relay: &Shared,
        key: [u8; 32],
        what: impl FnOnce(&mut Share) -> Result<T, ErrorCode> + Send + 'static,
    ) -> T {
        relay.store.with(&key, what).await.unwrap()
    }

    async fn add(relay: &Shared, who: IdentityKey, id: u64) {
        let added = relay
            .store
            .enqueue(vec![(who.into(), message(id))], |_, _, _, a| a);
        added.await.unwrap();
    }

    /// Its messages, whether it has a bundle, and its one-time prekeys.
    async fn mailbox(relay: &Shared, who: IdentityKey) -> (Vec<Queued>, bool, usize) {
        let read = move |s: &mut Share| {
            Ok((
                s.pending(&who)?,
                s.has_bundle(&who)?,
                s.one_time_count(&who)?,
            ))
        };
        at(relay, who, read).await
    }

    #[tokio::test]
    async fn what_a_relay_no_longer_owns_goes_to_the_owners() {
        let relays = relays(3).await;
        let [first, second, old] = [0, 1, 2].map(|i| &relays[i].shared);
        // past what the relays do by themselves once linked
        tokio::time::sleep(SETTLE * 5).await;
        let keys = || vec![otk(1), otk(2), otk(3)];
        // one with everything, one with one-time prekeys only
        let all = owned_by(&relays[0], [0, 1]);
        // in another share, as the one-time prekeys of its share get lost
        let few = std::iter::repeat_with(|| owned_by(&relays[0], [0, 1]))
            .find(|few| few[0] != all[0])
            .unwrap();
        let publish = move |s: &mut Share| {
            s.publish_bundle(&all, &bundle(1, 0))?;
            s.upload_one_time(&all, keys())
        };
        at(old, all, publish).await;
        add(old, all, 5).await;
        let view = old.cluster.view();
        let nobody = unreachable(&view);
        let upload = move |s: &mut Share| s.upload_one_time(&few, keys());
        at(old, few, upload).await;
        assert!(!copy_mail(old, &View::default(), &nobody, few[0]).await);

        at(old, few, upload).await;
        assert!(copy_small(old, &View::default(), &view).await);
        for who in [all, few] {
            let left = move |s: &mut Share| s.identities(who[0]);
            assert!(!at(old, who, left).await.contains(&who));
        }
        for (relay, one_time) in [(first, 3), (second, 0)] {
            let copied = (vec![message(5)], true, one_time);
            assert_eq!(mailbox(relay, all).await, copied);
            assert_eq!(mailbox(relay, few).await, (vec![], false, one_time));
        }

        // it stays here if it cannot be copied
        add(old, all, 6).await;
        assert!(!copy_small(old, &View::default(), &nobody).await);
        assert_eq!(mailbox(old, all).await.0, [message(6)]);
    }

    #[tokio::test]
    async fn an_owner_that_comes_back_is_sent_what_it_lacks() {
        let relays = relays(2).await;
        let [here, there] = [0, 1].map(|i| &relays[i].shared);
        tokio::time::sleep(SETTLE * 5).await;
        let who = owned_by(&relays[0], [0, 1]);
        let published = |x, published| StoredBundle {
            published,
            ..bundle(x, 0)
        };
        let publish = |b| move |s: &mut Share| s.publish_bundle(&who, &b);
        at(here, who, publish(published(1, 7))).await;
        at(there, who, publish(published(2, 6))).await;
        for id in 1..=3 {
            add(here, who, id).await;
        }
        add(there, who, 2).await;
        let lacks = async |published, messages: &[u64]| {
            let messages = messages.to_vec();
            let holds = Holds {
                published,
                messages,
            };
            let mailboxes = vec![(who, holds)];
            let request = Request::MailMissing { mailboxes };
            let node = here.cluster.view().owners(&who)[1];
            match ask(here, node, request).await {
                Some(Reply::MailMissing(l)) => (l[0].bundle, l[0].messages.clone()),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(lacks(Some(7), &[1, 2, 3]).await, (true, vec![1, 3]));
        assert_eq!(lacks(Some(6), &[2]).await, (false, vec![]));
        assert_eq!(lacks(None, &[]).await, (false, vec![]));
        let view = here.cluster.view();
        assert!(copy_small(here, &View::default(), &view).await);
        let messages = [2, 1, 3].map(message).to_vec();
        assert_eq!(mailbox(there, who).await, (messages, true, 0));
        let newest = at(there, who, move |s| s.bundle(&who)).await.unwrap();
        assert_eq!(newest.key.ed, [1; 32]);
        assert_eq!(mailbox(here, who).await.0.len(), 3, "it stays here too");
        assert_eq!(lacks(Some(7), &[1, 2, 3]).await, (false, vec![]));
    }

    #[test]
    fn many_mailboxes_are_asked_about_in_parts() {
        let mail = |ids| {
            let messages = vec![0; ids];
            let published = None;
            let holds = Holds {
                published,
                messages,
            };
            ([1; 32], holds)
        };
        assert!(in_parts(vec![]).is_empty());
        let sizes = |all: Vec<Vec<_>>| all.iter().map(Vec::len).collect::<Vec<_>>();
        assert_eq!(
            sizes(in_parts(vec![mail(IDS - 5), mail(0), mail(0)])),
            [2, 1]
        );
        assert_eq!(sizes(in_parts(vec![mail(IDS - 4), mail(0)])), [1, 1]);
        assert_eq!(sizes(in_parts(vec![mail(0); IDS / 4 + 1])), [IDS / 4, 1]);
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
        let put = async |shared: &Shared, version| {
            let mut record = record(0, version, 1).1;
            record.last_used = now_millis();
            at(shared, slot, move |s| s.put_record(&slot, &record)).await;
        };
        let versions = async || {
            let mut all = [None; 3];
            for (at_one, s) in all.iter_mut().zip([first, second, old]) {
                *at_one = at(s, slot, move |s| s.version(&slot)).await;
            }
            all
        };
        put(old, 2).await;
        let nobody = unreachable(&view);
        assert!(!copy_small(old, &View::default(), &nobody).await);
        assert_eq!(versions().await, [None, None, Some(2)]);

        // one has no room, and none can be made by trying again
        second.store.set_max_records(0);
        assert!(copy_records(old, &View::default(), &view).await);
        assert_eq!(versions().await, [Some(2), None, Some(2)]);
        second.store.set_max_records(9);

        // one has a later one
        put(first, 3).await;
        assert!(copy_records(old, &View::default(), &view).await);
        assert_eq!(versions().await, [Some(3), Some(2), None]);
        // which it gives to the other
        assert!(copy_records(first, &View::default(), &first.cluster.view()).await);
        assert_eq!(versions().await, [Some(3), Some(3), None]);
    }

    #[test]
    fn a_queue_is_copied_in_parts() {
        assert_eq!(batches(vec![]), [vec![]]);
        let message = |id| Queued {
            id,
            ts: 0,
            tag: [0; 16],
            payload: vec![0; BATCH / 2].into(),
            stranger: false,
            wake: false,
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
            tag: [0; 16],
            payload: vec![0; BATCH - 48].into(),
            stranger: false,
            wake: false,
        };
        assert_eq!(batches(vec![full; 3]).len(), 2, "one more than fits");
        let empty = Queued {
            id: 0,
            ts: 0,
            tag: [0; 16],
            payload: vec![].into(),
            stranger: false,
            wake: false,
        };
        let all = batches(vec![empty; 40_000]);
        assert_eq!(all.len(), 2, "empty payloads count");
    }
}
