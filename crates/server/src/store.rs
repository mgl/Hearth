//! Server state: prekey bundles, one-time prekeys, offline queues and records.
//! Everything stored here is either public key material or E2E ciphertext.

use anyhow::Result;
use bytes::Bytes;
use hearth_proto::{
    ErrorCode, IdentityKey, MAX_ONE_TIME_PREKEYS, OneTimePrekey, PrekeyBundle, Record, RecordSlot,
    ServerMsg, SignedPrekey,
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
    pub last_seen: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Queued {
    pub id: u64,
    pub ts: u64,
    /// Shared by the queues of all its recipients.
    pub payload: Bytes,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredRecord {
    writer: [u8; 32],
    version: u64,
    data: Bytes,
    last_used: u64,
}

/// Cloning it copies no payload, so that a snapshot holds the lock briefly.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Store {
    queues: HashMap<IdentityKey, VecDeque<Queued>>,
    bundles: HashMap<IdentityKey, StoredBundle>,
    one_time: HashMap<IdentityKey, VecDeque<OneTimePrekey>>,
    records: HashMap<RecordSlot, StoredRecord>,
    next_id: u64,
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

    pub fn touch(&mut self, who: &IdentityKey, now: u64) {
        if let Some(b) = self.bundles.get_mut(who) {
            b.last_seen = now;
        }
    }

    pub fn enqueue(
        &mut self,
        to: IdentityKey,
        ts: u64,
        payload: Bytes,
    ) -> Result<ServerMsg, ErrorCode> {
        let bytes = self.queue_bytes.entry(to).or_default();
        let q = self.queues.entry(to).or_default();
        if q.len() >= MAX_QUEUE_MSGS || *bytes + payload.len() > MAX_QUEUE_BYTES {
            return Err(ErrorCode::QueueFull);
        }
        self.next_id += 1;
        let id = self.next_id;
        *bytes += payload.len();
        let msg = ServerMsg::Deliver {
            id,
            ts,
            payload: payload.clone(),
        };
        q.push_back(Queued { id, ts, payload });
        self.dirty = true;
        Ok(msg)
    }

    /// Messages waiting for offline recipients, all queues together.
    pub fn queued_total(&self) -> usize {
        self.queues.values().map(VecDeque::len).sum()
    }

    pub fn queued_for(&self, who: &IdentityKey) -> usize {
        self.queues.get(who).map_or(0, VecDeque::len)
    }

    pub fn pending(&self, who: &IdentityKey) -> Vec<ServerMsg> {
        self.queues
            .get(who)
            .map(|q| {
                q.iter()
                    .map(|m| ServerMsg::Deliver {
                        id: m.id,
                        ts: m.ts,
                        payload: m.payload.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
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

    pub fn publish_bundle(&mut self, who: IdentityKey, b: StoredBundle) {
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

    /// Keep `r`, whose signature was checked: in an empty slot, or in place
    /// of an older one of the same writer. The same one again is fine: each
    /// connection of the writer sends it, which keeps it from expiring.
    pub fn put_record(&mut self, r: Record, now: u64) -> Result<(), ErrorCode> {
        let full = !self.has_room_for_records();
        match self.records.get_mut(&r.slot) {
            None if full => return Err(ErrorCode::QuotaExceeded),
            Some(old) if old.writer != r.writer => return Err(ErrorCode::BadRequest),
            Some(old) if old.version == r.version && old.data == r.data => {
                old.last_used = now;
                return Ok(());
            }
            Some(old) if old.version >= r.version => return Err(ErrorCode::BadRequest),
            _ => {}
        }
        let kept = StoredRecord {
            writer: r.writer,
            version: r.version,
            data: r.data.into(),
            last_used: now,
        };
        self.records.insert(r.slot, kept);
        self.dirty = true;
        Ok(())
    }

    pub fn record(&mut self, slot: &RecordSlot, now: u64) -> Option<Vec<u8>> {
        let r = self.records.get_mut(slot)?;
        r.last_used = now;
        Some(r.data.to_vec())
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
    let mut f = opts.open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

/// Crash-safe write: temp file + fsync + atomic rename.
pub async fn save(dir: &Path, store: Store) -> Result<()> {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let data = postcard::to_allocvec(&store)?;
        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join("state.bin.tmp");
        write_private(&tmp, &data)?;
        std::fs::rename(&tmp, dir.join("state.bin"))?;
        Ok(())
    })
    .await??;
    Ok(())
}

pub async fn load(dir: &Path) -> Result<Store> {
    let path = dir.join("state.bin");
    if !path.exists() {
        return Ok(Store::default());
    }
    let bytes = tokio::fs::read(path).await?;
    let mut s: Store = postcard::from_bytes(&bytes)?;
    s.recompute();
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_proto::KEM_PUBLIC;

    const A: IdentityKey = [1; 32];
    const B: IdentityKey = [2; 32];
    const C: IdentityKey = [3; 32];
    const DAY: u64 = 24 * 3600 * 1000;

    fn bundle(x: u8, last_seen: u64) -> StoredBundle {
        StoredBundle {
            identity_x: [x; 32],
            identity_x_sig: [x; 64],
            spk: SignedPrekey {
                id: 1,
                key: [x; 32],
                kem: [x; KEM_PUBLIC],
                sig: [x; 64],
            },
            last_seen,
        }
    }

    fn otk(id: u32) -> OneTimePrekey {
        OneTimePrekey {
            id,
            key: [id as u8; 32],
        }
    }

    fn ids(msgs: &[ServerMsg]) -> Vec<u64> {
        msgs.iter()
            .map(|m| match m {
                ServerMsg::Deliver { id, .. } => *id,
                other => panic!("{other:?}"),
            })
            .collect()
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
    fn queues_number_their_messages_and_count_them() {
        let mut s = Store::default();
        assert!(!s.take_dirty());
        let m = s.enqueue(A, 7, b"one".as_slice().into()).unwrap();
        assert_eq!(
            m,
            ServerMsg::Deliver {
                id: 1,
                ts: 7,
                payload: b"one".as_slice().into()
            }
        );
        assert!(s.take_dirty());
        assert!(!s.take_dirty());
        s.enqueue(A, 8, b"two".as_slice().into()).unwrap();
        s.enqueue(B, 9, b"three".as_slice().into()).unwrap();
        assert_eq!(ids(&s.pending(&A)), vec![1, 2]);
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
    fn a_queue_holds_at_most_its_bytes() {
        let mut s = Store::default();
        // exactly the limit fits, one byte more does not
        s.enqueue(A, 0, vec![0; MAX_QUEUE_BYTES - 1].into())
            .unwrap();
        s.enqueue(A, 0, vec![0; 1].into()).unwrap();
        assert_eq!(
            s.enqueue(A, 0, vec![0; 1].into()),
            Err(ErrorCode::QueueFull)
        );
        assert_eq!(s.enqueue(A, 0, vec![].into()).map(|_| ()), Ok(()));
        // other recipients are not affected
        s.enqueue(B, 0, vec![0; 10].into()).unwrap();
    }

    #[test]
    fn a_queue_holds_at_most_its_messages() {
        let mut s = Store::default();
        for _ in 0..MAX_QUEUE_MSGS {
            s.enqueue(A, 0, vec![1].into()).unwrap();
        }
        assert_eq!(s.enqueue(A, 0, vec![1].into()), Err(ErrorCode::QueueFull));
        assert_eq!(s.queued_total(), MAX_QUEUE_MSGS);
    }

    #[test]
    fn acks_remove_messages_and_free_their_bytes() {
        let mut s = Store::default();
        s.enqueue(A, 0, vec![0; 10].into()).unwrap();
        s.enqueue(A, 0, vec![0; 20].into()).unwrap();
        s.enqueue(A, 0, vec![0; 40].into()).unwrap();
        s.enqueue(B, 0, vec![0; 5].into()).unwrap();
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
        s.enqueue(A, 0, vec![0; MAX_QUEUE_BYTES - 50].into())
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
        s.enqueue(A, t, vec![0; 10].into()).unwrap();
        s.enqueue(A, t + 1, vec![0; 20].into()).unwrap();
        s.enqueue(B, t + 1, vec![0; 30].into()).unwrap();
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

    fn record(slot: u8, writer: u8, version: u64, data: u8) -> Record {
        Record {
            slot: [slot; 32],
            writer: [writer; 32],
            version,
            data: vec![data; 3],
            sig: [0; 64],
        }
    }

    #[test]
    fn a_record_is_replaced_by_a_later_one_of_its_writer() {
        let mut s = Store::default();
        assert_eq!(s.record(&[1; 32], 0), None);
        assert!(!s.has_record(&[1; 32]));
        assert_eq!(s.put_record(record(1, 7, 5, 1), 0), Ok(()));
        assert!(s.has_record(&[1; 32]) && !s.has_record(&[2; 32]));
        assert!(s.take_dirty());
        let refused = Err(ErrorCode::BadRequest);
        assert_eq!(s.put_record(record(1, 8, 6, 2), 0), refused, "not theirs");
        assert_eq!(s.put_record(record(1, 7, 4, 2), 0), refused, "older");
        assert_eq!(s.put_record(record(1, 7, 4, 1), 0), refused, "older");
        assert_eq!(s.put_record(record(1, 7, 5, 2), 0), refused, "not newer");
        assert_eq!(s.put_record(record(1, 7, 5, 1), 0), Ok(()), "sent again");
        assert_eq!(s.record(&[1; 32], 0), Some(vec![1; 3]));
        assert!(!s.take_dirty());
        assert_eq!(s.put_record(record(1, 7, 6, 2), 0), Ok(()));
        assert_eq!(s.record(&[1; 32], 0), Some(vec![2; 3]));
        assert!(s.take_dirty());
    }

    #[test]
    fn records_are_kept_up_to_a_limit() {
        let mut s = Store::default();
        for i in 0..MAX_RECORDS {
            assert!(s.has_room_for_records());
            let mut r = record(0, 7, 1, 1);
            r.slot[..8].copy_from_slice(&i.to_be_bytes());
            s.put_record(r, 0).unwrap();
        }
        assert!(!s.has_room_for_records());
        let full = Err(ErrorCode::QuotaExceeded);
        assert_eq!(s.put_record(record(9, 7, 1, 1), 0), full);
        assert_eq!(s.put_record(record(0, 7, 2, 1), 0), Ok(()), "a later one");
    }

    #[test]
    fn a_record_nobody_uses_expires() {
        assert_eq!(RECORD_TTL_MS, 180 * DAY);
        let mut s = Store::default();
        s.put_record(record(1, 7, 1, 1), 0).unwrap();
        s.put_record(record(2, 7, 1, 1), 0).unwrap();
        s.put_record(record(3, 7, 1, 1), 0).unwrap();
        s.record(&[2; 32], DAY);
        s.put_record(record(3, 7, 1, 1), DAY).unwrap();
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
        s.enqueue(A, 5, vec![7; MAX_QUEUE_BYTES - 10].into())
            .unwrap();
        s.enqueue(A, 6, b"hello".as_slice().into()).unwrap();
        s.publish_bundle(B, bundle(2, 9));
        s.upload_one_time(B, vec![otk(4), otk(5)]);
        s.put_record(record(1, 7, 5, 1), 0).unwrap();
        save(&dir, s.clone()).await.unwrap();
        let mut l = load(&dir).await.unwrap();
        assert_eq!(l.pending(&A), s.pending(&A));
        assert_eq!(l.fetch_bundle(&B), s.fetch_bundle(&B));
        assert_eq!(l.one_time_count(&B), 1);
        assert_eq!(l.record(&[1; 32], 0), Some(vec![1; 3]));
        // the byte counts are rebuilt, not saved
        assert_eq!(l.queue_bytes[&A], MAX_QUEUE_BYTES - 5);
        assert_eq!(
            l.enqueue(A, 0, vec![0; 6].into()),
            Err(ErrorCode::QueueFull)
        );
        // and numbering goes on
        assert_eq!(ids(&[l.enqueue(B, 0, vec![].into()).unwrap()]), vec![3]);
        // a corrupt file is an error, not an empty relay
        std::fs::write(dir.join("state.bin"), [0xff; 3]).unwrap();
        assert!(load(&dir).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
