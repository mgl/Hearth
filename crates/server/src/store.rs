//! Server state: prekey bundles, one-time prekeys, offline queues and records.
//! Everything stored here is either public key material or E2E ciphertext.

use crate::cut;
use anyhow::{Context, Result};
use bytes::Bytes;
use hearth_proto::{
    ErrorCode, IdentityKey, MAX_ONE_TIME_PREKEYS, OneTimePrekey, PrekeyBundle, Record, RecordSlot,
    SignedPrekey,
};
use serde::{Deserialize, Serialize};
use serde_big_array::BigArray;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

pub const MAX_QUEUE_MSGS: usize = 10_000;
pub const MAX_QUEUE_BYTES: usize = 64 * 1024 * 1024;
pub const QUEUE_TTL_MS: u64 = 30 * 24 * 3600 * 1000;
pub const BUNDLE_TTL_MS: u64 = 180 * 24 * 3600 * 1000;
/// Records kept, about 1.2 kB each.
pub const MAX_RECORDS: usize = 100_000;
/// A record nobody has read or written for this long goes.
pub const RECORD_TTL_MS: u64 = BUNDLE_TTL_MS;
pub const OTK_LOW_WATERMARK: usize = 20;

#[derive(Clone, Serialize, Deserialize)]
pub struct StoredBundle {
    pub identity_x: [u8; 32],
    #[serde(with = "BigArray")]
    pub identity_x_sig: [u8; 64],
    pub spk: SignedPrekey,
    /// Of the copies on several relays, the one published last counts.
    pub published: u64,
    pub last_seen: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    /// Drawn at random: the same on every relay that holds the message.
    pub id: u64,
    pub ts: u64,
    /// Shared by the queues of all its recipients.
    pub payload: Bytes,
}

/// A [`Record`] whose signature was checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRecord {
    pub writer: [u8; 32],
    pub version: u64,
    pub data: Bytes,
    pub last_used: u64,
}

impl StoredRecord {
    pub fn new(r: Record, now: u64) -> Self {
        Self {
            writer: r.writer,
            version: r.version,
            data: r.data.into(),
            last_used: now,
        }
    }
}

/// Cloning it copies no payload, so that a snapshot holds the lock briefly.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Store {
    queues: HashMap<IdentityKey, VecDeque<Queued>>,
    bundles: HashMap<IdentityKey, StoredBundle>,
    one_time: HashMap<IdentityKey, VecDeque<OneTimePrekey>>,
    records: HashMap<RecordSlot, StoredRecord>,
    /// Nothing changed after this was saved: the relay had stopped.
    last: bool,
    #[serde(skip)]
    queue_bytes: HashMap<IdentityKey, usize>,
    #[serde(skip)]
    dirty: bool,
}

impl Store {
    fn recompute(&mut self) {
        self.queue_bytes = self
            .queues
            .iter()
            .map(|(k, q)| (*k, q.iter().map(|m| m.payload.len()).sum()))
            .collect();
    }

    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// What [`Self::take_dirty`] announced is not on disk after all.
    pub fn not_saved(&mut self) {
        self.dirty = true;
    }

    pub fn touch(&mut self, who: &IdentityKey, now: u64) {
        if let Some(b) = self.bundles.get_mut(who) {
            b.last_seen = now;
        }
    }

    /// Add `m` to the queue of `to`.
    pub fn enqueue(&mut self, to: IdentityKey, m: Queued) -> Result<(), ErrorCode> {
        let bytes = self.queue_bytes.entry(to).or_default();
        let q = self.queues.entry(to).or_default();
        if q.len() >= MAX_QUEUE_MSGS || *bytes + m.payload.len() > MAX_QUEUE_BYTES {
            return Err(ErrorCode::QueueFull);
        }
        *bytes += m.payload.len();
        q.push_back(m);
        self.dirty = true;
        Ok(())
    }

    /// Whether message `id` is in the queue of `to`.
    pub fn holds(&self, to: &IdentityKey, id: u64) -> bool {
        let q = self.queues.get(to);
        q.is_some_and(|q| q.iter().any(|m| m.id == id))
    }

    /// Those of `messages` that the queue of `to` does not hold yet.
    pub fn missing(&self, to: &IdentityKey, messages: Vec<Queued>) -> Vec<Queued> {
        let Some(q) = self.queues.get(to) else {
            return messages;
        };
        let here: HashSet<u64> = q.iter().map(|m| m.id).collect();
        let new = messages.into_iter().filter(|m| !here.contains(&m.id));
        new.collect()
    }

    /// Messages waiting for offline recipients, all queues together.
    pub fn queued_total(&self) -> usize {
        self.queues.values().map(VecDeque::len).sum()
    }

    pub fn queued_for(&self, who: &IdentityKey) -> usize {
        self.queues.get(who).map_or(0, VecDeque::len)
    }

    pub fn pending(&self, who: &IdentityKey) -> Vec<Queued> {
        let q = self.queues.get(who);
        q.map_or_else(Vec::new, |q| q.iter().cloned().collect())
    }

    /// Everyone something is kept for.
    pub fn identities(&self) -> HashSet<IdentityKey> {
        let queues = self.queues.keys().chain(self.bundles.keys());
        queues.chain(self.one_time.keys()).copied().collect()
    }

    pub fn bundle(&self, who: &IdentityKey) -> Option<StoredBundle> {
        self.bundles.get(who).cloned()
    }

    /// The one-time prekeys of `who`, which are no longer here.
    pub fn take_one_time(&mut self, who: &IdentityKey) -> Vec<OneTimePrekey> {
        let keys: Vec<_> = self.one_time.remove(who).unwrap_or_default().into();
        self.dirty |= !keys.is_empty();
        keys
    }

    /// Forget the bundle of `who`, unless it is newer than `published`.
    pub fn forget_bundle(&mut self, who: &IdentityKey, published: u64) {
        if self
            .bundles
            .get(who)
            .is_some_and(|b| b.published <= published)
        {
            self.bundles.remove(who);
            self.dirty = true;
        }
    }

    pub fn ack(&mut self, who: &IdentityKey, ids: &[u64]) {
        if let Some(q) = self.queues.get_mut(who) {
            let before = q.len();
            let mut freed = 0;
            let ids: HashSet<u64> = ids.iter().copied().collect();
            q.retain(|m| {
                let keep = !ids.contains(&m.id);
                if !keep {
                    freed += m.payload.len();
                }
                keep
            });
            if q.len() != before {
                self.dirty = true;
                if let Some(b) = self.queue_bytes.get_mut(who) {
                    *b = b.saturating_sub(freed);
                }
            }
            if q.is_empty() {
                self.queues.remove(who);
                self.queue_bytes.remove(who);
            }
        }
    }

    /// Keep `b`, unless a newer one is there.
    pub fn publish_bundle(&mut self, who: IdentityKey, b: StoredBundle) {
        if let Some(old) = self.bundles.get_mut(&who)
            && old.published > b.published
        {
            old.last_seen = old.last_seen.max(b.last_seen);
            return;
        }
        let rotated_identity_x = self
            .bundles
            .get(&who)
            .is_some_and(|old| old.identity_x != b.identity_x);
        if rotated_identity_x {
            self.one_time.remove(&who);
        }
        self.bundles.insert(who, b);
        self.dirty = true;
    }

    pub fn has_bundle(&self, who: &IdentityKey) -> bool {
        self.bundles.contains_key(who)
    }

    pub fn upload_one_time(&mut self, who: IdentityKey, keys: Vec<OneTimePrekey>) {
        let q = self.one_time.entry(who).or_default();
        for k in keys {
            if q.len() >= MAX_ONE_TIME_PREKEYS {
                break;
            }
            if !q.iter().any(|e| e.id == k.id) {
                q.push_back(k);
            }
        }
        self.dirty = true;
    }

    pub fn one_time_count(&self, who: &IdentityKey) -> usize {
        self.one_time.get(who).map_or(0, |q| q.len())
    }

    /// Returns the bundle (consuming one one-time prekey) and the remaining count.
    pub fn fetch_bundle(&mut self, target: &IdentityKey) -> (Option<PrekeyBundle>, usize) {
        let Some(b) = self.bundles.get(target) else {
            return (None, 0);
        };
        let otk = self.one_time.get_mut(target).and_then(|q| q.pop_front());
        if otk.is_some() {
            self.dirty = true;
        }
        let bundle = PrekeyBundle {
            identity: *target,
            identity_x: b.identity_x,
            identity_x_sig: b.identity_x_sig,
            signed_prekey: b.spk.clone(),
            one_time: otk,
        };
        (Some(bundle), self.one_time_count(target))
    }

    pub fn has_record(&self, slot: &RecordSlot) -> bool {
        self.records.contains_key(slot)
    }

    pub fn records(&self) -> usize {
        self.records.len()
    }

    pub fn has_room_for_records(&self) -> bool {
        self.records() < MAX_RECORDS
    }

    /// Keep `r`: in an empty slot, or in place of an older one of the same
    /// writer. The same one again is fine: each connection of the writer
    /// sends it, which keeps it from expiring.
    pub fn put_record(&mut self, slot: RecordSlot, r: StoredRecord) -> Result<(), ErrorCode> {
        let full = !self.has_room_for_records();
        match self.records.get_mut(&slot) {
            None if full => return Err(ErrorCode::QuotaExceeded),
            Some(old) if old.writer != r.writer => return Err(ErrorCode::BadRequest),
            Some(old) if old.version == r.version && old.data == r.data => {
                old.last_used = old.last_used.max(r.last_used);
                return Ok(());
            }
            Some(old) if old.version >= r.version => return Err(ErrorCode::BadRequest),
            _ => {}
        }
        self.records.insert(slot, r);
        self.dirty = true;
        Ok(())
    }

    /// What `slot` holds, for a client that asks at `now`.
    pub fn record(&mut self, slot: &RecordSlot, now: u64) -> Option<StoredRecord> {
        let r = self.records.get_mut(slot)?;
        r.last_used = now;
        Some(r.clone())
    }

    /// All of them, to copy: that does not count as a use.
    pub fn all_records(&self) -> Vec<(RecordSlot, StoredRecord)> {
        self.records.iter().map(|(s, r)| (*s, r.clone())).collect()
    }

    /// Forget what `slot` holds, unless it is newer than `version`.
    pub fn forget_record(&mut self, slot: &RecordSlot, version: u64) {
        if self.records.get(slot).is_some_and(|r| r.version <= version) {
            self.records.remove(slot);
            self.dirty = true;
        }
    }

    pub fn expire(&mut self, now: u64) {
        let before = self.records.len();
        self.records
            .retain(|_, r| now.saturating_sub(r.last_used) <= RECORD_TTL_MS);
        let mut changed = self.records.len() != before;
        for q in self.queues.values_mut() {
            let before = q.len();
            q.retain(|m| now.saturating_sub(m.ts) < QUEUE_TTL_MS);
            changed |= q.len() != before;
        }
        self.queues.retain(|_, q| !q.is_empty());
        let stale: Vec<IdentityKey> = self
            .bundles
            .iter()
            .filter(|(_, b)| now.saturating_sub(b.last_seen) > BUNDLE_TTL_MS)
            .map(|(k, _)| *k)
            .collect();
        for k in stale {
            self.bundles.remove(&k);
            self.one_time.remove(&k);
            changed = true;
        }
        if changed {
            self.recompute();
            self.dirty = true;
        }
    }
}

pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    cut::step()?;
    let mut f = opts.open(path)?;
    let (start, end) = data.split_at(data.len() / 2);
    f.write_all(start)?;
    cut::step()?;
    f.write_all(end)?;
    f.sync_all()
}

/// Makes the files just created in `dir`, or renamed there, survive a power
/// cut. (NTFS does it on its own, and cannot open a directory.)
pub fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Write `data` in `dir` as `name`, in place of the file there, if any:
/// whatever stops it, the file has the old content or the new one. Once this
/// returns, a power cut does not bring the old one back.
pub fn replace(dir: &Path, name: &str, data: &[u8]) -> std::io::Result<()> {
    let tmp = dir.join(format!("{name}.tmp"));
    write_private(&tmp, data)?;
    cut::step()?;
    std::fs::rename(&tmp, dir.join(name))?;
    sync_dir(dir)
}

const FILE: &str = "state.bin";

/// Save `store`, which changes no more: the relay stops.
pub async fn save_last(dir: &Path, mut store: Store) -> Result<()> {
    store.last = true;
    save(dir, store).await
}

/// Save a snapshot of a store.
pub async fn save(dir: &Path, store: Store) -> Result<()> {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || write(&dir, &store)).await?
}

fn write(dir: &Path, store: &Store) -> Result<()> {
    let data = postcard::to_allocvec(store)?;
    std::fs::create_dir_all(dir)?;
    Ok(replace(dir, FILE, &data)?)
}

/// The store saved in `dir`, or an empty one. A file that cannot be read is an
/// error: it may be the next time. One that makes no sense is set aside, for
/// the next save not to replace it.
pub async fn load(dir: &Path) -> Result<Store> {
    let path = dir.join(FILE);
    let bytes = match tokio::fs::read(&path).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Store::default()),
        r => r.with_context(|| format!("read {}", path.display()))?,
    };
    let mut s: Store = match postcard::from_bytes(&bytes) {
        Ok(s) => s,
        Err(e) => {
            let aside = dir.join(format!("{FILE}.damaged"));
            tracing::error!(
                "{} is damaged ({e}): kept as {}, starting empty",
                path.display(),
                aside.display()
            );
            std::fs::rename(&path, aside).context("set the damaged state aside")?;
            return Ok(Store::default());
        }
    };
    s.recompute();
    // Whoever got a one-time prekey after the snapshot uses it: given again,
    // it would start a session that its owner cannot read. Without one,
    // sessions start all the same, and the clients bring others. So they
    // only outlive a relay that stopped in order, once.
    let first = std::mem::take(&mut s.last);
    if !first || save(dir, s.clone()).await.is_err() {
        s.dirty = !s.one_time.is_empty();
        s.one_time.clear();
    }
    Ok(s)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use hearth_proto::KEM_PUBLIC;

    const A: IdentityKey = [1; 32];
    const B: IdentityKey = [2; 32];
    const C: IdentityKey = [3; 32];
    const DAY: u64 = 24 * 3600 * 1000;

    pub fn bundle(x: u8, last_seen: u64) -> StoredBundle {
        StoredBundle {
            identity_x: [x; 32],
            identity_x_sig: [x; 64],
            spk: SignedPrekey {
                id: 1,
                key: [x; 32],
                kem: [x; KEM_PUBLIC],
                sig: [x; 64],
            },
            published: 0,
            last_seen,
        }
    }

    pub fn otk(id: u32) -> OneTimePrekey {
        OneTimePrekey {
            id,
            key: [id as u8; 32],
        }
    }

    fn message(id: u64, ts: u64, payload: impl Into<Vec<u8>>) -> Queued {
        Queued {
            id,
            ts,
            payload: Bytes::from(payload.into()),
        }
    }

    fn ids(msgs: &[Queued]) -> Vec<u64> {
        msgs.iter().map(|m| m.id).collect()
    }

    #[test]
    fn limits() {
        assert_eq!(MAX_QUEUE_MSGS, 10_000);
        assert_eq!(MAX_QUEUE_BYTES, 67_108_864); // 64 MiB
        assert_eq!(QUEUE_TTL_MS, 30 * DAY);
        assert_eq!(QUEUE_TTL_MS, 2_592_000_000);
        assert_eq!(BUNDLE_TTL_MS, 15_552_000_000); // 180 days
        assert_eq!(OTK_LOW_WATERMARK, 20);
    }

    #[test]
    fn queues_keep_their_messages_in_order_and_count_them() {
        let mut s = Store::default();
        assert!(!s.take_dirty());
        s.enqueue(A, message(9, 7, b"one")).unwrap();
        assert_eq!(s.pending(&A), [message(9, 7, b"one")]);
        assert!(s.take_dirty());
        assert!(!s.take_dirty());
        s.enqueue(A, message(2, 8, b"two")).unwrap();
        s.enqueue(B, message(3, 9, b"three")).unwrap();
        assert_eq!(ids(&s.pending(&A)), vec![9, 2]);
        assert_eq!(ids(&s.pending(&B)), vec![3]);
        assert!(s.pending(&C).is_empty());
        assert_eq!(s.queued_total(), 3);
        assert_eq!(
            (s.queued_for(&A), s.queued_for(&B), s.queued_for(&C)),
            (2, 1, 0)
        );
        assert_eq!(s.queue_bytes[&A], 6);
        assert_eq!(s.queue_bytes[&B], 5);
    }

    #[test]
    fn what_another_relay_holds_is_told_apart() {
        let mut s = Store::default();
        let both = [message(1, 0, b"one"), message(2, 0, b"two")];
        assert_eq!(s.missing(&A, both.to_vec()), both);
        s.enqueue(A, both[0].clone()).unwrap();
        assert_eq!(s.missing(&A, both.to_vec()), both[1..]);
        assert_eq!(s.missing(&B, both.to_vec()), both);
        assert!(s.holds(&A, 1) && !s.holds(&A, 2) && !s.holds(&B, 1));
    }

    #[test]
    fn the_bundle_published_last_counts() {
        let published = |x, published| StoredBundle {
            published,
            ..bundle(x, 0)
        };
        let mut s = Store::default();
        s.publish_bundle(A, published(1, 5));
        s.upload_one_time(A, vec![otk(1)]);
        let mut old = published(2, 4);
        old.last_seen = 9;
        s.publish_bundle(A, old);
        let kept = s.bundle(&A).unwrap();
        assert_eq!((kept.identity_x, kept.last_seen), ([1; 32], 9));
        assert_eq!(s.one_time_count(&A), 1);
        s.publish_bundle(A, published(3, 5));
        assert_eq!(s.bundle(&A).unwrap().identity_x, [3; 32]);
        s.take_dirty();
        s.forget_bundle(&A, 4);
        assert!(s.has_bundle(&A) && !s.take_dirty());
        s.forget_bundle(&A, 5);
        assert!(!s.has_bundle(&A) && s.take_dirty());
    }

    #[test]
    fn everyone_something_is_kept_for_is_listed() {
        let mut s = Store::default();
        assert!(s.identities().is_empty());
        s.enqueue(A, message(1, 0, [])).unwrap();
        s.publish_bundle(B, bundle(1, 0));
        s.publish_bundle(A, bundle(1, 0));
        s.upload_one_time(C, vec![otk(1), otk(2)]);
        assert_eq!(s.identities(), HashSet::from([A, B, C]));
        s.take_dirty();
        assert!(s.take_one_time(&A).is_empty() && !s.take_dirty());
        assert_eq!(s.take_one_time(&C), [otk(1), otk(2)]);
        assert!(s.take_dirty());
        assert_eq!(s.identities(), HashSet::from([A, B]));
    }

    #[test]
    fn a_queue_holds_at_most_its_bytes() {
        let mut s = Store::default();
        // exactly the limit fits, one byte more does not
        s.enqueue(A, message(1, 0, vec![0; MAX_QUEUE_BYTES - 1]))
            .unwrap();
        s.enqueue(A, message(2, 0, vec![0; 1])).unwrap();
        assert_eq!(
            s.enqueue(A, message(3, 0, vec![0; 1])),
            Err(ErrorCode::QueueFull)
        );
        assert_eq!(s.enqueue(A, message(4, 0, [])).map(|_| ()), Ok(()));
        // other recipients are not affected
        s.enqueue(B, message(5, 0, vec![0; 10])).unwrap();
    }

    #[test]
    fn a_queue_holds_at_most_its_messages() {
        let mut s = Store::default();
        for _ in 0..MAX_QUEUE_MSGS {
            s.enqueue(A, message(1, 0, vec![1])).unwrap();
        }
        assert_eq!(
            s.enqueue(A, message(2, 0, vec![1])),
            Err(ErrorCode::QueueFull)
        );
        assert_eq!(s.queued_total(), MAX_QUEUE_MSGS);
    }

    #[test]
    fn acks_remove_messages_and_free_their_bytes() {
        let mut s = Store::default();
        s.enqueue(A, message(1, 0, vec![0; 10])).unwrap();
        s.enqueue(A, message(2, 0, vec![0; 20])).unwrap();
        s.enqueue(A, message(3, 0, vec![0; 40])).unwrap();
        s.enqueue(B, message(4, 0, vec![0; 5])).unwrap();
        s.take_dirty();
        // unknown ids, or someone else's: nothing changes
        s.ack(&A, &[4, 99]);
        s.ack(&C, &[1]);
        assert!(!s.take_dirty());
        assert_eq!(s.queue_bytes[&A], 70);
        s.ack(&A, &[2]);
        assert!(s.take_dirty());
        assert_eq!(ids(&s.pending(&A)), vec![1, 3]);
        assert_eq!(s.queue_bytes[&A], 50);
        // the freed bytes are usable again
        s.enqueue(A, message(5, 0, vec![0; MAX_QUEUE_BYTES - 50]))
            .unwrap();
        s.ack(&A, &[1, 3, 5]);
        assert!(s.pending(&A).is_empty());
        assert!(!s.queues.contains_key(&A) && !s.queue_bytes.contains_key(&A));
        assert_eq!(s.queued_total(), 1);
    }

    #[test]
    fn bundles_and_one_time_prekeys() {
        let mut s = Store::default();
        assert!(!s.has_bundle(&A));
        assert_eq!(s.fetch_bundle(&A), (None, 0));
        s.publish_bundle(A, bundle(1, 0));
        assert!(s.has_bundle(&A) && !s.has_bundle(&B));
        assert!(s.take_dirty());
        s.upload_one_time(A, vec![otk(1), otk(2), otk(2), otk(3), otk(1)]);
        assert!(s.take_dirty());
        assert_eq!(s.one_time_count(&A), 3);
        assert_eq!(s.one_time_count(&B), 0);
        // one per fetch, oldest first, then none
        let (b, left) = s.fetch_bundle(&A);
        let b = b.unwrap();
        assert_eq!(
            (b.identity, b.identity_x, b.one_time, left),
            (A, [1; 32], Some(otk(1)), 2)
        );
        assert!(s.take_dirty());
        s.fetch_bundle(&A);
        s.fetch_bundle(&A);
        s.take_dirty();
        let (b, left) = s.fetch_bundle(&A);
        assert_eq!((b.unwrap().one_time, left), (None, 0));
        assert!(!s.take_dirty());
        // at most MAX_ONE_TIME_PREKEYS are kept
        s.upload_one_time(A, (0..300).map(otk).collect());
        assert_eq!(s.one_time_count(&A), MAX_ONE_TIME_PREKEYS);
        // the same X25519 identity: the prekeys stay
        s.publish_bundle(A, bundle(1, 5));
        assert_eq!(s.one_time_count(&A), MAX_ONE_TIME_PREKEYS);
        // a new one: they were for the old key, they go
        s.publish_bundle(A, bundle(9, 5));
        assert_eq!(s.one_time_count(&A), 0);
        assert_eq!(s.fetch_bundle(&A).0.unwrap().identity_x, [9; 32]);
    }

    #[test]
    fn old_messages_and_silent_identities_expire() {
        let t = 1_000 * DAY;
        let mut s = Store::default();
        s.enqueue(A, message(1, t, vec![0; 10])).unwrap();
        s.enqueue(A, message(2, t + 1, vec![0; 20])).unwrap();
        s.enqueue(B, message(3, t + 1, vec![0; 30])).unwrap();
        s.publish_bundle(A, bundle(1, t));
        s.publish_bundle(B, bundle(2, t));
        s.upload_one_time(B, vec![otk(1)]);
        s.take_dirty();
        // nothing old enough yet
        s.expire(t + QUEUE_TTL_MS - 1);
        assert!(!s.take_dirty());
        assert_eq!(s.queued_total(), 3);
        // the first message is 30 days old: gone, its bytes too
        s.expire(t + QUEUE_TTL_MS);
        assert!(s.take_dirty());
        assert_eq!(ids(&s.pending(&A)), vec![2]);
        assert_eq!(ids(&s.pending(&B)), vec![3]);
        assert_eq!(s.queue_bytes[&A], 20);
        s.expire(t + 1 + QUEUE_TTL_MS);
        assert_eq!(s.queued_total(), 0);
        assert!(s.queues.is_empty() && s.queue_bytes.is_empty());
        // an identity seen recently keeps its bundle
        s.touch(&A, t + DAY);
        s.touch(&C, t + DAY);
        s.take_dirty();
        s.expire(t + BUNDLE_TTL_MS);
        assert!(s.has_bundle(&A) && s.has_bundle(&B));
        assert!(!s.take_dirty());
        s.expire(t + BUNDLE_TTL_MS + 1);
        assert!(s.has_bundle(&A) && !s.has_bundle(&B));
        assert_eq!(s.one_time_count(&B), 0);
        assert!(s.take_dirty());
        s.expire(t + DAY + BUNDLE_TTL_MS + 1);
        assert!(!s.has_bundle(&A));
    }

    pub fn record(slot: u8, version: u64, data: u8) -> (RecordSlot, StoredRecord) {
        let r = StoredRecord {
            writer: [7; 32],
            version,
            data: vec![data; 3].into(),
            last_used: 0,
        };
        ([slot; 32], r)
    }

    fn put(s: &mut Store, (slot, r): (RecordSlot, StoredRecord)) -> Result<(), ErrorCode> {
        s.put_record(slot, r)
    }

    fn data(s: &mut Store) -> Option<Bytes> {
        s.record(&[1; 32], 0).map(|r| r.data)
    }

    #[test]
    fn a_record_is_replaced_by_a_later_one_of_its_writer() {
        let mut s = Store::default();
        assert_eq!(s.record(&[1; 32], 0), None);
        assert!(!s.has_record(&[1; 32]));
        assert_eq!(put(&mut s, record(1, 5, 1)), Ok(()));
        assert!(s.has_record(&[1; 32]) && !s.has_record(&[2; 32]));
        assert!(s.take_dirty());
        let refused = Err(ErrorCode::BadRequest);
        let mut other = record(1, 6, 2);
        other.1.writer = [8; 32];
        assert_eq!(put(&mut s, other), refused, "not theirs");
        assert_eq!(put(&mut s, record(1, 4, 2)), refused, "older");
        assert_eq!(put(&mut s, record(1, 4, 1)), refused, "older");
        assert_eq!(put(&mut s, record(1, 5, 2)), refused, "not newer");
        assert_eq!(put(&mut s, record(1, 5, 1)), Ok(()), "sent again");
        assert_eq!(data(&mut s), Some(vec![1; 3].into()));
        assert!(!s.take_dirty());
        assert_eq!(put(&mut s, record(1, 6, 2)), Ok(()));
        assert_eq!(data(&mut s), Some(vec![2; 3].into()));
        assert!(s.take_dirty());
    }

    #[test]
    fn a_record_is_forgotten_unless_a_newer_one_came() {
        let mut s = Store::default();
        put(&mut s, record(1, 5, 1)).unwrap();
        s.take_dirty();
        s.forget_record(&[1; 32], 4);
        assert!(s.has_record(&[1; 32]) && !s.take_dirty());
        assert_eq!(s.all_records(), [record(1, 5, 1)]);
        s.forget_record(&[1; 32], 5);
        assert!(!s.has_record(&[1; 32]) && s.take_dirty());
    }

    #[test]
    fn records_are_kept_up_to_a_limit() {
        let mut s = Store::default();
        for i in 0..MAX_RECORDS {
            assert!(s.has_room_for_records());
            let (mut slot, r) = record(0, 1, 1);
            slot[..8].copy_from_slice(&i.to_be_bytes());
            s.put_record(slot, r).unwrap();
        }
        assert!(!s.has_room_for_records());
        let full = Err(ErrorCode::QuotaExceeded);
        assert_eq!(put(&mut s, record(9, 1, 1)), full);
        assert_eq!(put(&mut s, record(0, 2, 1)), Ok(()), "a later one");
    }

    #[test]
    fn a_record_nobody_uses_expires() {
        assert_eq!(RECORD_TTL_MS, 180 * DAY);
        let mut s = Store::default();
        put(&mut s, record(1, 1, 1)).unwrap();
        put(&mut s, record(2, 1, 1)).unwrap();
        put(&mut s, record(3, 1, 1)).unwrap();
        s.record(&[2; 32], DAY);
        let (slot, mut again) = record(3, 1, 1);
        again.last_used = DAY;
        s.put_record(slot, again).unwrap();
        put(&mut s, record(3, 1, 1)).unwrap();
        s.take_dirty();
        s.expire(RECORD_TTL_MS);
        assert!(!s.take_dirty() && s.has_record(&[1; 32]));
        s.expire(RECORD_TTL_MS + 1);
        assert!(s.take_dirty() && !s.has_record(&[1; 32]));
        assert!(s.has_record(&[2; 32]), "read a day later");
        assert!(s.has_record(&[3; 32]), "sent again a day later");
    }

    #[tokio::test]
    async fn saved_state_loads_back() {
        let dir = std::env::temp_dir().join(format!("hearth-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // nothing saved yet: empty
        assert_eq!(load(&dir).await.unwrap().queued_total(), 0);
        let mut s = Store::default();
        s.enqueue(A, message(1, 5, vec![7; MAX_QUEUE_BYTES - 10]))
            .unwrap();
        s.enqueue(A, message(2, 6, b"hello")).unwrap();
        s.publish_bundle(B, bundle(2, 9));
        s.upload_one_time(B, vec![otk(4), otk(5)]);
        put(&mut s, record(1, 5, 1)).unwrap();
        save_last(&dir, s.clone()).await.unwrap();
        let mut l = load(&dir).await.unwrap();
        assert_eq!(l.pending(&A), s.pending(&A));
        assert_eq!(l.fetch_bundle(&B), s.fetch_bundle(&B));
        assert_eq!(l.one_time_count(&B), 1);
        assert_eq!(data(&mut l), Some(vec![1; 3].into()));
        // the byte counts are rebuilt, not saved
        assert_eq!(l.queue_bytes[&A], MAX_QUEUE_BYTES - 5);
        assert_eq!(
            l.enqueue(A, message(3, 0, vec![0; 6])),
            Err(ErrorCode::QueueFull)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir() -> std::path::PathBuf {
        let name: [u8; 8] = hearth_crypto::prims::random();
        std::env::temp_dir().join(format!("hearth-store-{}", crate::hex(&name)))
    }

    #[tokio::test]
    async fn a_save_cut_anywhere_leaves_the_last_one_or_the_new_one() {
        let dir = temp_dir();
        let mut s = Store::default();
        s.enqueue(A, message(1, 0, vec![1; 100])).unwrap();
        save(&dir, s.clone()).await.unwrap();
        s.enqueue(A, message(2, 0, vec![2; 100])).unwrap();
        for n in 0.. {
            cut::before(n);
            let saved = write(&dir, &s).is_ok();
            cut::before(usize::MAX);
            let l = load(&dir).await.unwrap();
            let expected = if saved { vec![1, 2] } else { vec![1] };
            assert_eq!(ids(&l.pending(&A)), expected, "cut before step {n}");
            if saved {
                assert!(n >= 3, "nothing was cut");
                break;
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_that_cannot_be_synced_is_an_error() {
        assert!(sync_dir(&std::env::temp_dir()).is_ok());
        assert!(sync_dir(&temp_dir()).is_err());
    }

    #[tokio::test]
    async fn a_state_that_makes_no_sense_is_set_aside() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), [0xff; 3]).unwrap();
        assert_eq!(load(&dir).await.unwrap().identities().len(), 0);
        save(&dir, Store::default()).await.unwrap();
        let aside = std::fs::read(dir.join("state.bin.damaged")).unwrap();
        assert_eq!(aside, [0xff; 3]);
        // one that cannot be read stays where it is
        std::fs::remove_file(dir.join(FILE)).unwrap();
        std::fs::create_dir(dir.join(FILE)).unwrap();
        assert!(load(&dir).await.is_err());
        assert!(dir.join(FILE).is_dir());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn one_time_prekeys_only_outlive_a_relay_that_stopped_once() {
        let dir = temp_dir();
        let mut s = Store::default();
        s.publish_bundle(A, bundle(1, 0));
        s.upload_one_time(A, vec![otk(1), otk(2)]);
        save_last(&dir, s.clone()).await.unwrap();
        let mut l = load(&dir).await.unwrap();
        assert_eq!(l.one_time_count(&A), 2);
        assert!(!l.take_dirty());
        // it crashes: one may have been given since
        let mut l = load(&dir).await.unwrap();
        assert_eq!((l.one_time_count(&A), l.has_bundle(&A)), (0, true));
        assert!(l.take_dirty());
        // a snapshot, then a crash
        save(&dir, s.clone()).await.unwrap();
        assert_eq!(load(&dir).await.unwrap().one_time_count(&A), 0);
        // it stopped, but cannot note that it runs again
        save_last(&dir, s).await.unwrap();
        std::fs::create_dir(dir.join("state.bin.tmp")).unwrap();
        assert_eq!(load(&dir).await.unwrap().one_time_count(&A), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
