//! What a relay keeps for people who are away: their prekey bundles, one-time
//! prekeys, queues, and device lists. Everything stored here is either public
//! key material or E2E ciphertext.
//!
//! It is kept in tables ([`crate::kv`]), on disk if the relay has a folder:
//! what it takes in memory does not grow with what waits, but for the size of
//! each queue that is not empty.
//!
//! The disk may be slow, and the threads that carry calls must never wait for
//! it. So the store has threads of its own ([`Store::with`]), each for a share
//! of the keys. All that concerns one key is done by the same one, in order:
//! nothing needs a lock.

use crate::config::Messages;
use crate::cut;
use crate::health::Pace;
use crate::kv::{Broken, Kv, Table, Write};
use crate::limits::TokenBucket;
use crate::members::Member;
use anyhow::Result;
use bytes::{BufMut, Bytes};
use hearth_proto::{
    ErrorCode, IdentityKey, MAX_ONE_TIME_PREKEYS, OneTimePrekey, Pass, PrekeyBundle, PublicKey,
    Recipient, Record, RecordSlot, SignedPrekey, Tag, WakeAddress, now_millis,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use tokio::sync::oneshot;

/// The most that the settings may let wait for one device
/// ([`Messages::max_per_device`], [`Messages::storage_per_device`]): a client
/// that signs in gets it all at once.
pub const MAX_QUEUE_MSGS: usize = 50_000;
pub const MAX_QUEUE_BYTES: usize = 256 * 1024 * 1024;
/// Of these, what strangers may take: those who do not show the pass of the
/// recipient. Never more than a quarter of what may wait.
pub const MAX_STRANGER_MSGS: usize = 1000;
pub const MAX_STRANGER_BYTES: usize = 8 * 1024 * 1024;
/// What a waiting message takes of the relay's room besides its content:
/// its two keys, its place and what the storage adds, rounded up.
pub const KEPT_WITH_EACH: u64 = 160;
/// Messages from strangers per second (burst) that one recipient gets, all
/// strangers together. A large group that one joins is one at first.
pub const STRANGER_RATE: (f64, f64) = (5.0, 1000.0);
/// One-time prekeys per second (burst) handed out for one identity: its
/// device makes others when few are left. Beyond it, bundles go without.
pub const ONE_TIME_RATE: (f64, f64) = (1.0 / 30.0, 100.0);
pub const BUNDLE_TTL_MS: u64 = 180 * 24 * 3600 * 1000;
/// Records kept, about 4.3 kB each.
pub const MAX_RECORDS: u64 = 1_000_000;
/// A record nobody has read or written for this long goes.
pub const RECORD_TTL_MS: u64 = BUNDLE_TTL_MS;
pub const OTK_LOW_WATERMARK: usize = 20;

#[derive(Clone, Serialize, Deserialize)]
pub struct StoredBundle {
    pub key: PublicKey,
    pub spk: SignedPrekey,
    pub pass: Pass,
    /// Of the copies on several relays, the one published last counts.
    pub published: u64,
    pub last_seen: u64,
    /// Where to wake it when it is away.
    pub wake: Option<Box<WakeAddress>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    /// Drawn at random: the same on every relay that holds the message.
    pub id: u64,
    pub ts: u64,
    /// The recipient's own.
    pub tag: Tag,
    /// Shared by the queues of all its recipients.
    pub payload: Bytes,
    /// Whoever sent it did not show the recipient's pass.
    pub stranger: bool,
    /// Whether it is worth waking the recipient, when it comes.
    #[serde(skip)]
    pub wake: bool,
}

/// A [`Record`] whose signature was checked: it is kept in the slot of its
/// writer, which has no other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRecord {
    pub version: u64,
    pub data: Bytes,
    pub last_used: u64,
}

impl StoredRecord {
    pub fn new(r: Record, now: u64) -> Self {
        Self {
            version: r.version,
            data: r.data.into(),
            last_used: now,
        }
    }
}

/// What a client knows of its bundle here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Published {
    pub at: u64,
    /// The X25519 key.
    pub signed_prekey: [u8; 32],
    pub pass: Pass,
    pub wake: Option<Box<WakeAddress>>,
}

/// Where a bundle is.
const BUNDLE: [Table; 2] = [Table::Bundles, Table::Passes];

/// Threads, each with its share of the keys.
const THREADS: usize = 4;
/// Keys are gone through by their first byte, one such share after the other.
pub const SHARES: std::ops::RangeInclusive<u8> = 0..=u8::MAX;
/// That someone was there, or used a record, is noted once a day.
const NOTED: u64 = 24 * 3600 * 1000;
/// What nobody waits to see on disk is there after this long.
const SYNC: Duration = Duration::from_secs(1);

impl From<Broken> for ErrorCode {
    fn from(_: Broken) -> Self {
        Self::Internal
    }
}

type Stored<T> = Result<T, ErrorCode>;

/// What is known of a message that waits without reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Waiting {
    /// Its place in the queue: they are stored in the order of their ids.
    place: u64,
    ts: u64,
    len: u32,
    stranger: bool,
    tag: Tag,
}

impl Waiting {
    fn encode(self) -> Bytes {
        let mut b = Vec::with_capacity(37);
        b.put_u64(self.place);
        b.put_u64(self.ts);
        b.put_u32(self.len);
        b.put_u8(self.stranger.into());
        b.put_slice(&self.tag);
        b.into()
    }

    fn decode(b: &[u8]) -> Option<Self> {
        let (place, b) = b.split_first_chunk()?;
        let (ts, b) = b.split_first_chunk()?;
        let (len, b) = b.split_first_chunk()?;
        let (stranger, tag) = b.split_first()?;
        Some(Self {
            place: u64::from_be_bytes(*place),
            ts: u64::from_be_bytes(*ts),
            len: u32::from_be_bytes(*len),
            stranger: match stranger {
                0 => false,
                1 => true,
                _ => return None,
            },
            tag: tag.try_into().ok()?,
        })
    }
}

fn key(who: &IdentityKey, id: u64) -> Vec<u8> {
    [&who[..], &id.to_be_bytes()].concat()
}

/// Whose message a key names, and which.
fn parse(key: &[u8]) -> Option<(IdentityKey, u64)> {
    let (who, id) = key.split_first_chunk()?;
    Some((*who, u64::from_be_bytes(id.try_into().ok()?)))
}

fn encode(value: &impl Serialize) -> Option<Bytes> {
    let b = postcard::to_allocvec(value).expect("to memory");
    Some(b.into())
}

fn decode<T: DeserializeOwned>(value: Option<Bytes>) -> Stored<Option<T>> {
    let read = value.map(|v| postcard::from_bytes(&v)).transpose();
    read.map_err(|e| {
        tracing::error!("storage: an entry makes no sense: {e}");
        ErrorCode::Internal
    })
}

fn time(ts: u64) -> Option<Bytes> {
    Some(ts.to_be_bytes().to_vec().into())
}

/// The size of a queue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Size {
    messages: u32,
    bytes: u32,
    /// Of these, those of strangers.
    stranger_messages: u32,
    stranger_bytes: u32,
}

/// What others may ask for one identity.
struct Guard {
    strangers: TokenBucket,
    one_time: TokenBucket,
}

impl Default for Guard {
    fn default() -> Self {
        let new = |(rate, burst)| TokenBucket::new(rate, burst);
        Self {
            strangers: new(STRANGER_RATE),
            one_time: new(ONE_TIME_RATE),
        }
    }
}

/// What the threads count together.
#[derive(Default)]
struct Counts {
    messages: AtomicU64,
    bytes: AtomicU64,
    records: AtomicU64,
    /// The most `bytes`.
    room: AtomicU64,
    /// How long a message waits, in milliseconds.
    keep: AtomicU64,
    /// The most for one device.
    queue_messages: AtomicU64,
    queue_bytes: AtomicU64,
    max_records: AtomicU64,
    /// The next [`Waiting::place`].
    place: AtomicU64,
}

impl Counts {
    /// What the messages that wait take of the room.
    fn taken(&self) -> u64 {
        self.bytes.load(Relaxed) + self.messages.load(Relaxed) * KEPT_WITH_EACH
    }

    fn set_limits(&self, m: &Messages) {
        self.room.store(m.storage, Relaxed);
        self.keep.store(m.keep.as_millis() as u64, Relaxed);
        self.queue_messages.store(m.max_per_device as u64, Relaxed);
        self.queue_bytes.store(m.storage_per_device, Relaxed);
    }
}

/// A thread's share of the store.
pub struct Share {
    kv: Arc<Kv>,
    /// Of the queues that are not empty.
    sizes: BTreeMap<IdentityKey, Size>,
    /// Of the identities with a bundle here that strangers wrote to lately.
    guards: HashMap<IdentityKey, Guard>,
    counts: Arc<Counts>,
}

impl Share {
    fn count(&mut self, who: &IdentityKey, bytes: usize, stranger: bool) {
        let s = self.sizes.entry(*who).or_default();
        s.messages += 1;
        s.bytes += bytes as u32;
        if stranger {
            s.stranger_messages += 1;
            s.stranger_bytes += bytes as u32;
        }
        self.counts.messages.fetch_add(1, Relaxed);
        self.counts.bytes.fetch_add(bytes as u64, Relaxed);
    }

    fn discount(&mut self, who: &IdentityKey, bytes: usize, stranger: bool) {
        let Some(s) = self.sizes.get_mut(who) else {
            return;
        };
        s.messages -= 1;
        s.bytes -= bytes as u32;
        if stranger {
            s.stranger_messages -= 1;
            s.stranger_bytes -= bytes as u32;
        }
        if s.messages == 0 {
            self.sizes.remove(who);
        }
        self.counts.messages.fetch_sub(1, Relaxed);
        self.counts.bytes.fetch_sub(bytes as u64, Relaxed);
    }

    fn has_room(&self, who: &IdentityKey, bytes: usize, stranger: bool) -> bool {
        let s = self.sizes.get(who).copied().unwrap_or_default();
        let messages = self.counts.queue_messages.load(Relaxed) as usize;
        let most = self.counts.queue_bytes.load(Relaxed) as usize;
        let known = !stranger
            || (s.stranger_messages as usize) < MAX_STRANGER_MSGS.min(messages / 4)
                && s.stranger_bytes as usize + bytes <= MAX_STRANGER_BYTES.min(most / 4);
        known
            && (s.messages as usize) < messages
            && s.bytes as usize + bytes <= most
            && self.counts.taken() + bytes as u64 + KEPT_WITH_EACH <= self.counts.room.load(Relaxed)
    }

    fn guard(&mut self, who: &IdentityKey) -> &mut Guard {
        self.guards.entry(*who).or_default()
    }

    /// The pass of `who`, if it has a bundle here.
    pub fn pass(&self, who: &IdentityKey) -> Stored<Option<Pass>> {
        let pass = self.kv.get(Table::Passes, who)?;
        Ok(pass.and_then(|p| Pass::try_from(&p[..]).ok()))
    }

    /// Whether the relay takes a message for `who` that comes from a
    /// stranger, for how many came lately.
    fn stranger_may(&mut self, who: &IdentityKey) -> Stored<bool> {
        // nothing is kept of the others, whom anyone can make up
        Ok(self.pass(who)?.is_none() || self.guard(who).strangers.take(1.0))
    }

    /// Add each message to the queue of its recipient: what became of it.
    pub fn enqueue(&mut self, messages: &[(IdentityKey, Queued)]) -> Stored<Vec<Stored<()>>> {
        let mut writes = Vec::with_capacity(2 * messages.len());
        let mut results = Vec::with_capacity(messages.len());
        for (who, m) in messages {
            let len = m.payload.len();
            if !self.has_room(who, len, m.stranger) || m.stranger && !self.stranger_may(who)? {
                results.push(Err(ErrorCode::QueueFull));
                continue;
            }
            self.count(who, len, m.stranger);
            let waiting = Waiting {
                place: self.counts.place.fetch_add(1, Relaxed),
                ts: m.ts,
                len: len as u32,
                stranger: m.stranger,
                tag: m.tag,
            };
            let key = key(who, m.id);
            writes.push(Write(Table::Waiting, key.clone(), Some(waiting.encode())));
            writes.push(Write(Table::Payloads, key, Some(m.payload.clone())));
            results.push(Ok(()));
        }
        if let Err(e) = self.kv.write(writes) {
            for ((who, m), r) in messages.iter().zip(results) {
                if r.is_ok() {
                    self.discount(who, m.payload.len(), m.stranger);
                }
            }
            return Err(e.into());
        }
        Ok(results)
    }

    /// Whether message `id` is in the queue of `to`.
    pub fn holds(&self, to: &IdentityKey, id: u64) -> Stored<bool> {
        Ok(self.sizes.contains_key(to) && self.kv.has(Table::Waiting, &key(to, id))?)
    }

    pub fn queued_for(&self, who: &IdentityKey) -> usize {
        self.sizes.get(who).map_or(0, |s| s.messages as usize)
    }

    /// The ids of the messages that wait for `who`, in no order.
    pub fn waiting(&self, who: &IdentityKey) -> Stored<Vec<u64>> {
        let mut ids = Vec::new();
        if self.sizes.contains_key(who) {
            let each = |key: &[u8], _| ids.extend(parse(key).map(|(_, id)| id));
            self.kv.scan(Table::Waiting, who, each)?;
        }
        Ok(ids)
    }

    pub fn pending(&self, who: &IdentityKey) -> Stored<Vec<Queued>> {
        if !self.sizes.contains_key(who) {
            return Ok(Vec::new());
        }
        let mut waiting = BTreeMap::new();
        self.kv.scan(Table::Waiting, who, |key, w| {
            waiting.extend(parse(key).zip(Waiting::decode(&w)));
        })?;
        let mut queue = Vec::with_capacity(waiting.len());
        self.kv.scan(Table::Payloads, who, |key, payload| {
            let Some((id, w)) = parse(key).and_then(|k| Some((k.1, waiting.get(&k)?))) else {
                return;
            };
            queue.push((
                w.place,
                Queued {
                    id,
                    ts: w.ts,
                    tag: w.tag,
                    payload,
                    stranger: w.stranger,
                    wake: false,
                },
            ));
        })?;
        queue.sort_unstable_by_key(|(place, _)| *place);
        Ok(queue.into_iter().map(|(_, m)| m).collect())
    }

    /// `who` has these messages.
    pub fn ack(&mut self, who: &IdentityKey, ids: &[u64]) -> Stored<()> {
        if !self.sizes.contains_key(who) {
            return Ok(());
        }
        let keys = ids.iter().collect::<HashSet<_>>();
        self.remove(keys.into_iter().map(|id| key(who, *id)).collect())
    }

    /// Remove the messages under `keys` that are there.
    fn remove(&mut self, keys: Vec<Vec<u8>>) -> Stored<()> {
        let (mut writes, mut gone) = (Vec::new(), Vec::new());
        for key in keys {
            let there = self.kv.get(Table::Waiting, &key)?;
            let Some(w) = there.and_then(|w| Waiting::decode(&w)) else {
                continue;
            };
            gone.extend(parse(&key).map(|(who, _)| (who, w)));
            writes.push(Write(Table::Waiting, key.clone(), None));
            writes.push(Write(Table::Payloads, key, None));
        }
        self.kv.write(writes)?;
        for (who, w) in gone {
            self.discount(&who, w.len as usize, w.stranger);
        }
        Ok(())
    }

    /// Everyone something is kept for, of those whose keys start with `first`.
    pub fn identities(&self, first: u8) -> Stored<BTreeSet<IdentityKey>> {
        let (mut from, mut to) = ([0; 32], [u8::MAX; 32]);
        (from[0], to[0]) = (first, first);
        let mut all: BTreeSet<_> = self.sizes.range(from..=to).map(|(who, _)| *who).collect();
        let each = |who: &[u8], _| all.extend(IdentityKey::try_from(who));
        self.kv.scan(Table::Seen, &[first], each)?;
        Ok(all)
    }

    fn time(&self, table: Table, key: &[u8; 32]) -> Stored<Option<u64>> {
        let time = self.kv.get(table, key)?;
        Ok(time.and_then(|t| Some(u64::from_be_bytes(t[..].try_into().ok()?))))
    }

    /// `who` was there at `now`.
    pub fn touch(&mut self, who: &IdentityKey, now: u64) -> Stored<()> {
        match self.time(Table::Seen, who)? {
            Some(seen) if now >= seen + NOTED => {
                Ok(self
                    .kv
                    .write(vec![Write(Table::Seen, who.to_vec(), time(now))])?)
            }
            _ => Ok(()),
        }
    }

    pub fn bundle(&self, who: &IdentityKey) -> Stored<Option<StoredBundle>> {
        let bundle = decode::<StoredBundle>(self.kv.get(Table::Bundles, who)?);
        // one that makes no sense is replaced by the next
        let Ok(Some(mut b)) = bundle else {
            return Ok(None);
        };
        b.last_seen = b.last_seen.max(self.time(Table::Seen, who)?.unwrap_or(0));
        Ok(Some(b))
    }

    pub fn published(&self, who: &IdentityKey) -> Stored<Option<Published>> {
        Ok(self.bundle(who)?.map(|b| Published {
            at: b.published,
            signed_prekey: b.spk.key,
            pass: b.pass,
            wake: b.wake,
        }))
    }

    /// Where to wake `who`.
    pub fn wake_address(&self, who: &IdentityKey) -> Stored<Option<WakeAddress>> {
        Ok(self.bundle(who)?.and_then(|b| b.wake).map(|w| *w))
    }

    /// Nobody is at `address` any more, unless `who` has given another.
    pub fn forget_wake(&mut self, who: &IdentityKey, address: &WakeAddress) -> Stored<()> {
        let Some(mut b) = self.bundle(who)? else {
            return Ok(());
        };
        if b.wake.as_deref() == Some(address) {
            b.wake = None;
            let write = Write(Table::Bundles, who.to_vec(), encode(&b));
            self.kv.write(vec![write])?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn has_bundle(&self, who: &IdentityKey) -> Stored<bool> {
        Ok(self.kv.has(Table::Bundles, who)?)
    }

    /// Keep `b`, unless a newer one is there.
    pub fn publish_bundle(&mut self, who: &IdentityKey, b: &StoredBundle) -> Stored<()> {
        let old = self.bundle(who)?;
        let seen = old.as_ref().map_or(0, |b| b.last_seen).max(b.last_seen);
        let mut writes = vec![Write(Table::Seen, who.to_vec(), time(seen))];
        if old.as_ref().is_none_or(|old| old.published <= b.published) {
            writes.push(Write(Table::Bundles, who.to_vec(), encode(b)));
            let pass = Bytes::copy_from_slice(&b.pass);
            writes.push(Write(Table::Passes, who.to_vec(), Some(pass)));
        }
        Ok(self.kv.write(writes)?)
    }

    /// Forget the bundle of `who`, unless it is newer than `published`.
    pub fn forget_bundle(&mut self, who: &IdentityKey, published: u64) -> Stored<()> {
        if self.bundle(who)?.is_some_and(|b| b.published <= published) {
            self.drop_from(&BUNDLE, who)?;
        }
        Ok(())
    }

    /// Forget what these tables have for `who`, and `who` once nothing is
    /// left.
    fn drop_from(&mut self, tables: &[Table], who: &IdentityKey) -> Stored<()> {
        let mut writes: Vec<_> = tables
            .iter()
            .map(|t| Write(*t, who.to_vec(), None))
            .collect();
        let mut left = false;
        for other in [Table::Bundles, Table::OneTime] {
            left |= !tables.contains(&other) && self.kv.has(other, who)?;
        }
        if !left {
            writes.push(Write(Table::Seen, who.to_vec(), None));
        }
        Ok(self.kv.write(writes)?)
    }

    fn one_time(&self, who: &IdentityKey) -> Stored<Vec<OneTimePrekey>> {
        let keys = decode(self.kv.get(Table::OneTime, who)?)?;
        Ok(keys.unwrap_or_default())
    }

    pub fn upload_one_time(&mut self, who: &IdentityKey, new: Vec<OneTimePrekey>) -> Stored<()> {
        let mut keys = self.one_time(who)?;
        for k in new {
            if keys.len() >= MAX_ONE_TIME_PREKEYS {
                break;
            }
            if !keys.iter().any(|e| e.id == k.id) {
                keys.push(k);
            }
        }
        let mut writes = vec![Write(Table::OneTime, who.to_vec(), encode(&keys))];
        if !self.kv.has(Table::Seen, who)? {
            writes.push(Write(Table::Seen, who.to_vec(), time(now_millis())));
        }
        Ok(self.kv.write(writes)?)
    }

    pub fn one_time_count(&self, who: &IdentityKey) -> Stored<usize> {
        Ok(self.one_time(who)?.len())
    }

    /// The one-time prekeys of `who`, which are no longer here.
    pub fn take_one_time(&mut self, who: &IdentityKey) -> Stored<Vec<OneTimePrekey>> {
        let keys = self.one_time(who)?;
        if !keys.is_empty() {
            self.drop_from(&[Table::OneTime], who)?;
        }
        Ok(keys)
    }

    /// The bundle of `target`, with a one-time prekey if one is left, and how
    /// many are left then. Whoever gets it must only do so once that is on
    /// disk ([`Store::synced`]): given twice, the prekey would start a session
    /// that its owner cannot read.
    pub fn fetch_bundle(&mut self, target: &IdentityKey) -> Stored<Option<(PrekeyBundle, usize)>> {
        let Some(b) = self.bundle(target)? else {
            return Ok(None);
        };
        let mut keys = self.one_time(target)?;
        let one_time = !keys.is_empty() && self.guard(target).one_time.take(1.0);
        let one_time = one_time.then(|| keys.remove(0));
        if one_time.is_some() {
            let left = Write(Table::OneTime, target.to_vec(), encode(&keys));
            self.kv.write(vec![left])?;
        }
        let bundle = PrekeyBundle {
            key: b.key,
            signed_prekey: b.spk,
            one_time,
        };
        Ok(Some((bundle, keys.len())))
    }

    pub fn has_record(&self, slot: &RecordSlot) -> Stored<bool> {
        Ok(self.kv.has(Table::Records, slot)?)
    }

    pub fn has_room_for_records(&self) -> bool {
        self.counts.records.load(Relaxed) < self.counts.max_records.load(Relaxed)
    }

    fn read_record(&self, slot: &RecordSlot) -> Stored<Option<StoredRecord>> {
        let record: Option<StoredRecord> = decode(self.kv.get(Table::Records, slot)?)?;
        let Some(mut r) = record else {
            return Ok(None);
        };
        r.last_used = r.last_used.max(self.time(Table::Used, slot)?.unwrap_or(0));
        Ok(Some(r))
    }

    /// The version of what `slot` holds.
    pub fn version(&self, slot: &RecordSlot) -> Stored<Option<u64>> {
        Ok(self.read_record(slot)?.map(|r| r.version))
    }

    /// Keep `r`: in an empty slot, or in place of an older one, which is of
    /// the same writer since the slot is its own. The same one again is
    /// fine: each connection of the writer sends it, which keeps it from
    /// expiring.
    pub fn put_record(&mut self, slot: &RecordSlot, r: &StoredRecord) -> Stored<()> {
        let old = self.read_record(slot)?;
        let used = old.as_ref().map_or(0, |old| old.last_used);
        let new = match &old {
            None if !self.has_room_for_records() => return Err(ErrorCode::QuotaExceeded),
            None => true,
            Some(old) if old.version == r.version && old.data == r.data => false,
            Some(old) if old.version >= r.version => return Err(ErrorCode::BadRequest),
            Some(_) => true,
        };
        let mut writes = Vec::new();
        if new {
            writes.push(Write(Table::Records, slot.to_vec(), encode(r)));
        }
        if new || r.last_used >= used + NOTED {
            let used = time(used.max(r.last_used));
            writes.push(Write(Table::Used, slot.to_vec(), used));
        }
        self.kv.write(writes)?;
        if old.is_none() {
            self.counts.records.fetch_add(1, Relaxed);
        }
        Ok(())
    }

    /// What `slot` holds, for a client that asks at `now`.
    pub fn record(&mut self, slot: &RecordSlot, now: u64) -> Stored<Option<StoredRecord>> {
        let mut r = self.read_record(slot)?;
        if let Some(r) = &mut r
            && now >= r.last_used + NOTED
        {
            r.last_used = now;
            let used = Write(Table::Used, slot.to_vec(), time(now));
            self.kv.write(vec![used])?;
        }
        Ok(r)
    }

    /// All those whose slots start with `first`, to copy: that does not count
    /// as a use.
    pub fn records(&self, first: u8) -> Stored<Vec<(RecordSlot, StoredRecord)>> {
        let mut slots: Vec<RecordSlot> = Vec::new();
        let each = |slot: &[u8], _| slots.extend(RecordSlot::try_from(slot));
        self.kv.scan(Table::Used, &[first], each)?;
        let mut all = Vec::with_capacity(slots.len());
        for slot in slots {
            all.extend(self.read_record(&slot)?.map(|r| (slot, r)));
        }
        Ok(all)
    }

    /// Forget what `slot` holds, unless it is newer than `version`.
    pub fn forget_record(&mut self, slot: &RecordSlot, version: u64) -> Stored<()> {
        if self
            .read_record(slot)?
            .is_some_and(|r| r.version <= version)
        {
            let gone = [Table::Records, Table::Used].map(|t| Write(t, slot.to_vec(), None));
            self.kv.write(gone.into())?;
            self.counts.records.fetch_sub(1, Relaxed);
        }
        Ok(())
    }

    /// Keep `m`, or forget who it was.
    pub fn keep_member(&mut self, who: &IdentityKey, m: Option<&Member>) -> Stored<()> {
        let member = Write(Table::Members, who.to_vec(), m.and_then(encode));
        Ok(self.kv.write(vec![member])?)
    }

    /// Whether the relay was private when it last ran.
    pub fn private(&self) -> Stored<bool> {
        Ok(self.kv.has(Table::Members, PRIVATE)?)
    }

    pub fn set_private(&mut self, on: bool) -> Stored<()> {
        let mark = on.then(Bytes::new);
        Ok(self
            .kv
            .write(vec![Write(Table::Members, PRIVATE.to_vec(), mark)])?)
    }

    /// The identities with a bundle here, of those that start with `first`.
    pub fn published_ids(&self, first: u8) -> Stored<Vec<IdentityKey>> {
        let mut all = Vec::new();
        let each = |who: &[u8], _| all.extend(IdentityKey::try_from(who));
        self.kv.scan(Table::Passes, &[first], each)?;
        Ok(all)
    }

    /// Forget what is too old at `now`, of the keys that start with `first`.
    pub fn expire(&mut self, first: u8, now: u64) -> Stored<()> {
        let mut old = Vec::new();
        let keep = self.counts.keep.load(Relaxed);
        self.kv.scan(Table::Waiting, &[first], |key, w| {
            let ts = Waiting::decode(&w).map_or(0, |w| w.ts);
            if now.saturating_sub(ts) >= keep {
                old.push(key.to_vec());
            }
        })?;
        self.remove(old)?;
        let silent = |table, ttl| {
            let mut silent: Vec<[u8; 32]> = Vec::new();
            self.kv.scan(table, &[first], |key, t| {
                let t = t[..].try_into().map_or(0, u64::from_be_bytes);
                if now.saturating_sub(t) > ttl {
                    silent.extend(<[u8; 32]>::try_from(key));
                }
            })?;
            Stored::Ok(silent)
        };
        self.guards
            .retain(|who, g| who[0] != first || !g.strangers.is_full() || !g.one_time.is_full());
        let gone = silent(Table::Seen, BUNDLE_TTL_MS)?;
        let slots = silent(Table::Used, RECORD_TTL_MS)?;
        for who in gone {
            self.drop_from(&[Table::Bundles, Table::Passes, Table::OneTime], &who)?;
        }
        for slot in slots {
            self.forget_record(&slot, u64::MAX)?;
        }
        Ok(())
    }
}

/// Where it is noted that the relay is private: no identity is that short.
const PRIVATE: &[u8] = b"private";

type Job = Box<dyn FnOnce(&mut Share) + Send>;

enum Op {
    Do(Job),
    Stop,
}

pub struct Store {
    kv: Arc<Kv>,
    counts: Arc<Counts>,
    threads: Vec<mpsc::Sender<Op>>,
    sync: mpsc::Sender<oneshot::Sender<Stored<()>>>,
    running: parking_lot::Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl Store {
    /// The store in `dir`, or in memory only.
    pub fn open(dir: Option<&Path>) -> Result<Self> {
        let kv = match dir {
            Some(dir) => Kv::open(&dir.join("store"))?,
            None => Kv::memory(),
        };
        Self::start(kv).map_err(|e| anyhow::anyhow!("read the store: {e:?}"))
    }

    fn start(kv: Kv) -> Stored<Self> {
        let (kv, counts) = (Arc::new(kv), Arc::new(Counts::default()));
        counts.set_limits(&crate::Config::default().messages);
        counts.room.store(u64::MAX, Relaxed);
        counts.max_records.store(MAX_RECORDS, Relaxed);
        // after those of the last run, whose clock was the same
        counts.place.store(now_millis() << 20, Relaxed);
        let mut shares: Vec<Share> = (0..THREADS)
            .map(|_| Share {
                kv: kv.clone(),
                sizes: BTreeMap::new(),
                guards: HashMap::new(),
                counts: counts.clone(),
            })
            .collect();
        kv.scan(Table::Waiting, &[], |key, w| {
            if let Some(((who, _), w)) = parse(key).zip(Waiting::decode(&w)) {
                shares[thread(&who)].count(&who, w.len as usize, w.stranger);
            }
        })?;
        kv.scan(Table::Used, &[], |_, _| {
            counts.records.fetch_add(1, Relaxed);
        })?;
        let mut running = Vec::new();
        let mut spawn = |name: &str, run: Box<dyn FnOnce() + Send>| {
            // to tell clients that another took their place
            let runtime = tokio::runtime::Handle::try_current().ok();
            let run = move || {
                let _runtime = runtime.as_ref().map(|r| r.enter());
                run();
            };
            let thread = std::thread::Builder::new().name(name.into()).spawn(run);
            running.push(thread.map_err(|_| ErrorCode::Internal)?);
            Stored::Ok(())
        };
        let mut threads = Vec::new();
        for share in shares {
            let (tx, ops) = mpsc::channel();
            spawn("hearth-store", Box::new(move || work(share, &ops)))?;
            threads.push(tx);
        }
        let (sync, waiting) = mpsc::channel();
        let synced = kv.clone();
        spawn("hearth-sync", Box::new(move || syncs(&synced, &waiting)))?;
        Ok(Self {
            kv,
            counts,
            threads,
            sync,
            running: running.into(),
        })
    }

    /// Do `what` with the share of the store that `key` is in. All that is
    /// asked for a key is done in order.
    pub async fn with<T: Send + 'static>(
        &self,
        key: &[u8; 32],
        what: impl FnOnce(&mut Share) -> Stored<T> + Send + 'static,
    ) -> Stored<T> {
        self.on(thread(key), what).await
    }

    /// The same for the keys that start with `first`.
    pub async fn with_share<T: Send + 'static>(
        &self,
        first: u8,
        what: impl FnOnce(&mut Share) -> Stored<T> + Send + 'static,
    ) -> Stored<T> {
        self.on(thread(&[first; 32]), what).await
    }

    async fn on<T: Send + 'static>(
        &self,
        thread: usize,
        what: impl FnOnce(&mut Share) -> Stored<T> + Send + 'static,
    ) -> Stored<T> {
        let (tx, done) = oneshot::channel();
        let job = move |share: &mut Share| drop(tx.send(what(share)));
        let _ = self.threads[thread].send(Op::Do(Box::new(job)));
        // the store is closed, or the job panicked
        done.await.unwrap_or(Err(ErrorCode::Internal))
    }

    /// `who` has these messages. Done soon.
    pub fn ack(&self, who: IdentityKey, ids: Vec<u64>) {
        let job = move |share: &mut Share| {
            // else they come once more
            let _ = share.ack(&who, &ids);
        };
        let _ = self.threads[thread(&who)].send(Op::Do(Box::new(job)));
    }

    /// Add messages to the queues of their recipients, who are distinct, and
    /// hand each to `then`, with what became of it, before anything else is
    /// done for its recipient. In the order of `messages`. Those of strangers
    /// are not any more if they show the pass.
    pub async fn enqueue<T: Send + 'static>(
        &self,
        messages: Vec<(Recipient, Queued)>,
        then: impl Fn(&mut Share, &IdentityKey, &Queued, Added) -> T + Clone + Send + 'static,
    ) -> Stored<Vec<T>> {
        let count = messages.len();
        let mut parts: Vec<(Vec<usize>, Vec<_>)> = vec![Default::default(); THREADS];
        for (i, m) in messages.into_iter().enumerate() {
            let part = &mut parts[thread(&m.0.who)];
            part.0.push(i);
            part.1.push(m);
        }
        let asked = parts.into_iter().enumerate();
        let asked = asked.filter(|(_, p)| !p.0.is_empty());
        let asked = asked.map(|(n, (places, mut messages))| {
            let then = then.clone();
            let add = move |share: &mut Share| {
                let mut results = Vec::with_capacity(messages.len());
                let mut kept = Vec::with_capacity(messages.len());
                for (i, (to, mut m)) in places.into_iter().zip(messages.drain(..)) {
                    let who = to.who;
                    if m.stranger && to.pass.is_some() {
                        m.stranger = share.pass(&who)? != to.pass;
                    }
                    if share.holds(&who, m.id)? {
                        results.push((i, then(share, &who, &m, Added::Again)));
                    } else {
                        kept.push((i, (who, m)));
                    }
                }
                let (places, new): (Vec<_>, Vec<_>) = kept.into_iter().unzip();
                let added = share.enqueue(&new)?;
                for ((i, (who, m)), added) in places.into_iter().zip(&new).zip(added) {
                    let added = added.map_or(Added::Full, |()| Added::New);
                    results.push((i, then(share, who, m, added)));
                }
                Ok(results)
            };
            self.on(n, add)
        });
        let mut all: Vec<Option<T>> = (0..count).map(|_| None).collect();
        for part in futures_util::future::join_all(asked).await {
            for (i, r) in part? {
                all[i] = Some(r);
            }
        }
        Ok(all.into_iter().flatten().collect())
    }

    /// Returns once all that was done so far would outlive a crash.
    pub async fn synced(&self) -> Stored<()> {
        let (tx, done) = oneshot::channel();
        let _ = self.sync.send(tx);
        done.await.unwrap_or(Err(ErrorCode::Internal))
    }

    /// The members of a private relay, those who ask, and those refused.
    pub fn members(&self) -> Stored<Vec<(IdentityKey, Member)>> {
        let mut all = Vec::new();
        self.kv.scan(Table::Members, &[], |who, m| {
            let member = decode(Some(m)).ok().flatten();
            all.extend(IdentityKey::try_from(who).ok().zip(member));
        })?;
        Ok(all)
    }

    /// How many messages wait, and for how long.
    pub fn set_limits(&self, m: &Messages) {
        self.counts.set_limits(m);
    }

    /// Messages waiting for their recipients, all queues together, and their
    /// bytes.
    pub fn queued(&self) -> (u64, u64) {
        let c = &self.counts;
        (c.messages.load(Relaxed), c.bytes.load(Relaxed))
    }

    /// Bytes that may still wait.
    pub fn free(&self) -> u64 {
        let c = &self.counts;
        c.room.load(Relaxed).saturating_sub(c.taken())
    }

    pub fn record_count(&self) -> u64 {
        self.counts.records.load(Relaxed)
    }

    /// Whether the disk refuses what is stored.
    pub fn failing(&self) -> bool {
        self.kv.failing()
    }

    /// How long the disk takes to write what was done.
    pub fn writes(&self) -> &Pace {
        &self.kv.writes
    }

    /// If the disk failed, see whether it works again.
    pub async fn repair(&self) {
        let kv = self.kv.clone();
        let _ = tokio::task::spawn_blocking(move || kv.repair()).await;
    }

    /// End what is under way, and give the folder back.
    pub async fn close(&self) {
        for t in &self.threads {
            let _ = t.send(Op::Stop);
        }
        let running = std::mem::take(&mut *self.running.lock());
        let kv = self.kv.clone();
        let close = move || {
            // the last one, that syncs, goes with the store
            for t in running.into_iter().take(THREADS) {
                let _ = t.join();
            }
            kv.close();
        };
        let _ = tokio::task::spawn_blocking(close).await;
    }
}

/// What became of a message for a queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    New,
    /// It was there already.
    Again,
    /// There is no room.
    Full,
}

fn thread(key: &[u8; 32]) -> usize {
    key[0] as usize % THREADS
}

fn work(mut share: Share, ops: &mpsc::Receiver<Op>) {
    while let Ok(Op::Do(job)) = ops.recv() {
        // logged by the panic hook; who asked gets an error
        let _ = catch_unwind(AssertUnwindSafe(|| job(&mut share)));
    }
}

/// Those who wait while the disk is busy share the next write.
fn syncs(kv: &Kv, waiting: &mpsc::Receiver<oneshot::Sender<Stored<()>>>) {
    loop {
        let first = match waiting.recv_timeout(SYNC) {
            Ok(first) => Some(first),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let all: Vec<_> = first.into_iter().chain(waiting.try_iter()).collect();
        let synced = kv.sync().map_err(ErrorCode::from);
        for w in all {
            let _ = w.send(synced);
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use hearth_proto::{DSA_PUBLIC, KEM_PUBLIC, SIGNATURE, Signature};

    const A: IdentityKey = [1; 32];
    const B: IdentityKey = [2; 32];
    const C: IdentityKey = [3; 32];
    const DAY: u64 = 24 * 3600 * 1000;
    const KEEP_MS: u64 = 30 * DAY;
    const QUEUE_MSGS: usize = 10_000;
    const QUEUE_BYTES: usize = 64 << 20;

    pub fn bundle(x: u8, last_seen: u64) -> StoredBundle {
        StoredBundle {
            key: PublicKey {
                ed: [x; 32],
                dsa: [x; DSA_PUBLIC],
                owner: [0; 32],
            },
            spk: SignedPrekey {
                id: 1,
                key: [x; 32],
                kem: [x; KEM_PUBLIC],
                sig: Signature([x; SIGNATURE]),
            },
            pass: [x; 16],
            published: 0,
            last_seen,
            wake: None,
        }
    }

    pub fn otk(id: u32) -> OneTimePrekey {
        OneTimePrekey {
            id,
            key: [id as u8; 32],
        }
    }

    pub fn record(slot: u8, version: u64, data: u8) -> (RecordSlot, StoredRecord) {
        let r = StoredRecord {
            version,
            data: vec![data; 3].into(),
            last_used: 0,
        };
        ([slot; 32], r)
    }

    pub fn temp_dir() -> std::path::PathBuf {
        let name: [u8; 8] = hearth_crypto::prims::random();
        std::env::temp_dir().join(format!("hearth-store-{}", crate::hex(&name)))
    }

    /// All of a store in one share, in memory.
    fn share() -> Share {
        let counts = Counts::default();
        counts.set_limits(&crate::Config::default().messages);
        counts.room.store(u64::MAX, Relaxed);
        counts.max_records.store(MAX_RECORDS, Relaxed);
        Share {
            kv: Arc::new(Kv::memory()),
            sizes: BTreeMap::new(),
            guards: HashMap::new(),
            counts: Arc::new(counts),
        }
    }

    impl Store {
        pub fn set_max_records(&self, records: u64) {
            self.counts.max_records.store(records, Relaxed);
        }
    }

    fn message(id: u64, ts: u64, payload: impl Into<Vec<u8>>) -> Queued {
        Queued {
            id,
            ts,
            tag: id.to_be_bytes().repeat(2).try_into().unwrap(),
            payload: Bytes::from(payload.into()),
            stranger: false,
            wake: false,
        }
    }

    fn add(s: &mut Share, who: IdentityKey, m: Queued) -> Result<(), ErrorCode> {
        s.enqueue(&[(who, m)]).unwrap()[0]
    }

    fn ids(s: &Share, who: &IdentityKey) -> Vec<u64> {
        let queue = s.pending(who).unwrap();
        queue.iter().map(|m| m.id).collect()
    }

    fn size(s: &Share, who: &IdentityKey) -> (u32, u32) {
        let s = s.sizes.get(who).copied().unwrap_or_default();
        (s.messages, s.bytes)
    }

    fn total(s: &Share) -> (u64, u64) {
        let c = &s.counts;
        (c.messages.load(Relaxed), c.bytes.load(Relaxed))
    }

    #[test]
    fn limits() {
        assert_eq!(1.0 / ONE_TIME_RATE.0, 30.0); // seconds
        assert_eq!(BUNDLE_TTL_MS, 15_552_000_000); // 180 days
        assert_eq!(RECORD_TTL_MS, 180 * DAY);
        assert_eq!(NOTED, DAY);
        assert_eq!(OTK_LOW_WATERMARK, 20);
    }

    #[test]
    fn queues_keep_their_messages_in_order_and_count_them() {
        let mut s = share();
        add(&mut s, A, message(9, 7, b"one")).unwrap();
        assert_eq!(s.pending(&A).unwrap(), [message(9, 7, b"one")]);
        add(&mut s, A, message(2, 8, b"two")).unwrap();
        add(&mut s, B, message(3, 9, b"three")).unwrap();
        let queue = [message(9, 7, b"one"), message(2, 8, b"two")];
        assert_eq!(s.pending(&A).unwrap(), queue);
        assert_eq!(ids(&s, &B), [3]);
        assert!(ids(&s, &C).is_empty());
        assert_eq!(s.waiting(&A).unwrap(), [2, 9]);
        assert!(s.waiting(&C).unwrap().is_empty());
        let queued = [A, B, C].map(|who| s.queued_for(&who));
        assert_eq!(queued, [2, 1, 0]);
        assert_eq!((size(&s, &A), size(&s, &B)), ((2, 6), (1, 5)));
        assert_eq!(total(&s), (3, 11));
        assert_eq!(s.holds(&A, 9), Ok(true));
        assert_eq!(s.holds(&A, 3), Ok(false));
        assert_eq!(s.holds(&C, 3), Ok(false));
    }

    #[test]
    fn a_queue_holds_at_most_its_bytes() {
        let mut s = share();
        // exactly the limit fits, one byte more does not
        add(&mut s, A, message(1, 0, vec![0; QUEUE_BYTES - 1])).unwrap();
        add(&mut s, A, message(2, 0, [0])).unwrap();
        let full = Err(ErrorCode::QueueFull);
        assert_eq!(add(&mut s, A, message(3, 0, [0])), full);
        assert_eq!(add(&mut s, A, message(4, 0, [])), Ok(()));
        // other recipients are not affected
        add(&mut s, B, message(5, 0, vec![0; 10])).unwrap();
        assert_eq!(s.waiting(&A).unwrap(), [1, 2, 4]);
    }

    #[test]
    fn a_queue_is_as_long_as_the_settings_say() {
        let mut s = share();
        let limits = Messages {
            keep: Duration::from_secs(3600),
            max_per_device: 100,
            storage_per_device: 1000,
            ..crate::Config::default().messages
        };
        s.counts.set_limits(&limits);
        let full = Err(ErrorCode::QueueFull);
        for id in 0..100 {
            add(&mut s, A, message(id, 0, [1])).unwrap();
        }
        assert_eq!(add(&mut s, A, message(100, 0, [1])), full);
        add(&mut s, B, message(1, 0, vec![1; 1000])).unwrap();
        assert_eq!(add(&mut s, B, message(2, 0, [1])), full);
        // strangers never take more than a quarter of it
        assert!(s.has_room(&C, 250, true));
        assert!(!s.has_room(&C, 251, true));
        for id in 0..25 {
            assert!(s.has_room(&C, 1, true), "{id}");
            s.sizes.entry(C).or_default().stranger_messages += 1;
        }
        assert!(!s.has_room(&C, 1, true));
        assert!(s.has_room(&C, 1, false));
        s.expire(A[0], 3600 * 1000 - 1).unwrap();
        assert_eq!(s.queued_for(&A), 100);
        s.expire(A[0], 3600 * 1000).unwrap();
        assert_eq!(s.queued_for(&A), 0);
    }

    #[test]
    fn a_queue_holds_at_most_its_messages() {
        let mut s = share();
        for id in 0..QUEUE_MSGS as u64 {
            add(&mut s, A, message(id, 0, [1])).unwrap();
        }
        let more = message(u64::MAX, 0, [1]);
        assert_eq!(add(&mut s, A, more.clone()), Err(ErrorCode::QueueFull));
        assert_eq!(s.queued_for(&A), QUEUE_MSGS);
        s.ack(&A, &[0]).unwrap();
        assert_eq!(add(&mut s, A, more), Ok(()));
    }

    #[test]
    fn strangers_have_a_place_of_their_own() {
        let mut s = share();
        let stranger = |id, len| Queued {
            stranger: true,
            ..message(id, 0, vec![0; len])
        };
        add(&mut s, A, stranger(1, MAX_STRANGER_BYTES - 1)).unwrap();
        add(&mut s, A, stranger(2, 1)).unwrap();
        let full = Err(ErrorCode::QueueFull);
        assert_eq!(add(&mut s, A, stranger(3, 1)), full);
        // it takes nothing from the others
        add(&mut s, A, message(4, 0, [0; 9])).unwrap();
        assert_eq!(s.pending(&A).unwrap()[1], stranger(2, 1));
        s.ack(&A, &[1, 4]).unwrap();
        for id in 5..4 + MAX_STRANGER_MSGS as u64 {
            add(&mut s, A, stranger(id, 0)).unwrap();
        }
        assert_eq!(add(&mut s, A, stranger(3, 0)), full);
        assert_eq!(s.queued_for(&A), MAX_STRANGER_MSGS);
        add(&mut s, A, message(4, 0, [])).unwrap();
        let all = s.waiting(&A).unwrap();
        s.ack(&A, &all).unwrap();
        assert!(!s.sizes.contains_key(&A));
        add(&mut s, A, stranger(1, MAX_STRANGER_BYTES)).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn strangers_write_at_a_pace() {
        let mut s = share();
        s.publish_bundle(&A, &bundle(1, 0)).unwrap();
        let mut write = |who, stranger| {
            let m = Queued {
                stranger,
                ..message(1, 0, [])
            };
            let added = add(&mut s, who, m);
            s.ack(&who, &[1]).unwrap();
            added
        };
        let full = Err(ErrorCode::QueueFull);
        for _ in 0..STRANGER_RATE.1 as usize {
            assert_eq!(write(A, true), Ok(()));
        }
        assert_eq!(write(A, true), full);
        assert_eq!(write(A, false), Ok(()));
        assert_eq!(write(B, true), Ok(()), "another");
        tokio::time::advance(Duration::from_millis(201)).await;
        assert_eq!([write(A, true), write(A, true)], [Ok(()), full]);
        assert_eq!(s.guards.len(), 1, "nothing is kept of who has no bundle");
        s.expire(A[0], 0).unwrap();
        assert_eq!(s.guards.len(), 1);
        tokio::time::advance(Duration::from_secs(3600)).await;
        s.expire(B[0], 0).unwrap();
        assert_eq!(s.guards.len(), 1);
        s.expire(A[0], 0).unwrap();
        assert!(s.guards.is_empty());
    }

    #[tokio::test]
    async fn who_shows_the_pass_is_no_stranger() {
        let store = Store::open(None).unwrap();
        let publish = |s: &mut Share| s.publish_bundle(&A, &bundle(9, 0));
        store.with(&A, publish).await.unwrap();
        let shown = [None, Some([9; 16]), Some([8; 16])];
        let to = shown.map(|pass| Recipient { pass, ..A.into() });
        let unknown = Recipient {
            pass: Some([9; 16]),
            ..B.into()
        };
        let messages = to.into_iter().chain([unknown]).zip(0..);
        let messages = messages.map(|(to, id)| {
            let m = Queued {
                stranger: true,
                ..message(id, 0, [])
            };
            (to, m)
        });
        let added = store.enqueue(messages.collect(), |_, _, m, _| m.stranger);
        assert_eq!(added.await, Ok(vec![true, false, true, true]));
        // a new pass takes the place of the old one, which goes with the
        // bundle
        let again = |s: &mut Share| {
            let mut b = bundle(9, 0);
            b.pass = [8; 16];
            s.publish_bundle(&A, &b)?;
            let new = s.pass(&A)?;
            s.forget_bundle(&A, 0)?;
            Ok((new, s.pass(&A)?))
        };
        assert_eq!(store.with(&A, again).await, Ok((Some([8; 16]), None)));
    }

    #[test]
    fn all_queues_together_hold_at_most_the_room_there_is() {
        let mut s = share();
        s.counts.room.store(10 + 2 * KEPT_WITH_EACH, Relaxed);
        let messages = [
            (A, message(1, 0, [0; 6])),
            (B, message(2, 0, [0; 5])),
            (B, message(3, 0, [0; 4])),
        ];
        let full = Err(ErrorCode::QueueFull);
        assert_eq!(s.enqueue(&messages), Ok(vec![Ok(()), full, Ok(())]));
        assert_eq!(total(&s), (2, 10));
        assert_eq!(add(&mut s, C, message(4, 0, [0])), full);
        s.ack(&A, &[1]).unwrap();
        assert_eq!(add(&mut s, C, message(4, 0, [0])), Ok(()));
    }

    #[test]
    fn acks_remove_messages_and_free_their_bytes() {
        let mut s = share();
        for (id, len) in [(1, 10), (2, 20), (3, 40)] {
            add(&mut s, A, message(id, 0, vec![0; len])).unwrap();
        }
        add(&mut s, B, message(4, 0, [0; 5])).unwrap();
        // unknown ids, or someone else's: nothing changes
        s.ack(&A, &[4, 99]).unwrap();
        s.ack(&C, &[1]).unwrap();
        assert_eq!((size(&s, &A), total(&s)), ((3, 70), (4, 75)));
        // the same one twice counts once
        s.ack(&A, &[2, 2]).unwrap();
        assert_eq!(ids(&s, &A), [1, 3]);
        assert_eq!((size(&s, &A), total(&s)), ((2, 50), (3, 55)));
        s.ack(&A, &[1, 3]).unwrap();
        assert!(ids(&s, &A).is_empty() && !s.sizes.contains_key(&A));
        assert_eq!(total(&s), (1, 5));
        assert_eq!(s.kv.has(Table::Payloads, &key(&A, 1)), Ok(false));
    }

    #[test]
    fn nothing_is_counted_that_could_not_be_written() {
        let mut s = share();
        add(&mut s, A, message(1, 0, [0; 5])).unwrap();
        s.kv.close();
        let internal = ErrorCode::Internal;
        let more = [(A, message(2, 0, [0; 5])), (B, message(3, 0, [0; 5]))];
        assert_eq!(s.enqueue(&more), Err(internal));
        assert_eq!(s.ack(&A, &[1]), Err(internal));
        assert_eq!((size(&s, &A), total(&s)), ((1, 5), (1, 5)));
        assert!(!s.sizes.contains_key(&B));
    }

    #[test]
    fn the_bundle_published_last_counts() {
        let published = |x, published| StoredBundle {
            published,
            ..bundle(x, 0)
        };
        let mut s = share();
        s.publish_bundle(&A, &published(1, 5)).unwrap();
        s.upload_one_time(&A, vec![otk(1)]).unwrap();
        let mut old = published(2, 4);
        old.last_seen = 9;
        s.publish_bundle(&A, &old).unwrap();
        let kept = s.bundle(&A).unwrap().unwrap();
        assert_eq!((kept.key.ed, kept.last_seen), ([1; 32], 9));
        assert_eq!(s.one_time_count(&A), Ok(1));
        s.publish_bundle(&A, &published(3, 5)).unwrap();
        let kept = s.bundle(&A).unwrap().unwrap();
        assert_eq!((kept.key.ed, kept.last_seen), ([3; 32], 9));
        s.forget_bundle(&A, 4).unwrap();
        assert_eq!(s.has_bundle(&A), Ok(true));
        s.forget_bundle(&A, 5).unwrap();
        assert_eq!(s.has_bundle(&A), Ok(false));
    }

    #[test]
    fn everyone_something_is_kept_for_is_listed() {
        let mut s = share();
        let other = |n| [[1; 31].as_slice(), &[n]].concat().try_into().unwrap();
        let [d, e]: [IdentityKey; 2] = [other(8), other(9)];
        let all = |s: &Share, first| s.identities(first).unwrap();
        assert!(all(&s, 1).is_empty());
        add(&mut s, A, message(1, 0, [])).unwrap();
        s.publish_bundle(&d, &bundle(1, 0)).unwrap();
        s.publish_bundle(&A, &bundle(1, 0)).unwrap();
        s.upload_one_time(&e, vec![otk(1), otk(2)]).unwrap();
        s.publish_bundle(&B, &bundle(1, 0)).unwrap();
        assert_eq!(all(&s, 1), BTreeSet::from([A, d, e]));
        assert_eq!(all(&s, 2), BTreeSet::from([B]));
        assert_eq!(s.take_one_time(&A), Ok(vec![]));
        assert_eq!(s.take_one_time(&e), Ok(vec![otk(1), otk(2)]));
        assert_eq!(all(&s, 1), BTreeSet::from([A, d]));
        // each of the two keeps an identity here
        s.upload_one_time(&d, vec![otk(1)]).unwrap();
        s.forget_bundle(&d, 0).unwrap();
        assert_eq!(all(&s, 1), BTreeSet::from([A, d]));
        s.take_one_time(&d).unwrap();
        assert_eq!(all(&s, 1), BTreeSet::from([A]));
        s.upload_one_time(&B, vec![otk(1)]).unwrap();
        s.take_one_time(&B).unwrap();
        assert_eq!(all(&s, 2), BTreeSet::from([B]));
    }

    #[test]
    fn bundles_and_one_time_prekeys() {
        let mut s = share();
        assert_eq!(s.fetch_bundle(&A), Ok(None));
        s.publish_bundle(&A, &bundle(1, 0)).unwrap();
        assert_eq!((s.has_bundle(&A), s.has_bundle(&B)), (Ok(true), Ok(false)));
        let keys = [1, 2, 2, 3, 1].map(otk).to_vec();
        s.upload_one_time(&A, keys).unwrap();
        assert_eq!(s.one_time_count(&A), Ok(3));
        assert_eq!(s.one_time_count(&B), Ok(0));
        // one per fetch, oldest first, then none
        for (key, left) in [(Some(1), 2), (Some(2), 1), (Some(3), 0), (None, 0)] {
            let (b, n) = s.fetch_bundle(&A).unwrap().unwrap();
            assert_eq!(b.key.ed, [1; 32]);
            assert_eq!((b.one_time, n), (key.map(otk), left));
        }
        // at most MAX_ONE_TIME_PREKEYS are kept
        s.upload_one_time(&A, (0..300).map(otk).collect()).unwrap();
        assert_eq!(s.one_time_count(&A), Ok(MAX_ONE_TIME_PREKEYS));
        // and stay when the bundle changes
        s.publish_bundle(&A, &bundle(9, 5)).unwrap();
        assert_eq!(s.one_time_count(&A), Ok(MAX_ONE_TIME_PREKEYS));
        let (b, _) = s.fetch_bundle(&A).unwrap().unwrap();
        assert_eq!(b.key.ed, [9; 32]);
    }

    #[test]
    fn old_messages_and_silent_identities_expire() {
        let t = 1_000 * DAY;
        let mut s = share();
        let expire = |s: &mut Share, now| [1, 2].map(|first| s.expire(first, now).unwrap());
        add(&mut s, A, message(1, t, [0; 10])).unwrap();
        add(&mut s, A, message(2, t + 1, [0; 20])).unwrap();
        add(&mut s, B, message(3, t + 1, [0; 30])).unwrap();
        s.publish_bundle(&A, &bundle(1, t)).unwrap();
        s.publish_bundle(&B, &bundle(2, t)).unwrap();
        s.upload_one_time(&B, vec![otk(1)]).unwrap();
        // nothing old enough yet
        expire(&mut s, t + KEEP_MS - 1);
        assert_eq!(total(&s), (3, 60));
        // the first message is 30 days old: gone, its bytes too
        expire(&mut s, t + KEEP_MS);
        assert_eq!((ids(&s, &A), ids(&s, &B)), (vec![2], vec![3]));
        assert_eq!(total(&s), (2, 50));
        // only of the share asked for
        s.expire(1, t + 1 + KEEP_MS).unwrap();
        assert_eq!((ids(&s, &A), ids(&s, &B)), (vec![], vec![3]));
        expire(&mut s, t + 1 + KEEP_MS);
        assert!(s.sizes.is_empty());
        // an identity seen recently keeps its bundle; it is noted once a day
        s.touch(&A, t + DAY - 1).unwrap();
        assert_eq!(s.bundle(&A).unwrap().unwrap().last_seen, t);
        s.touch(&A, t + DAY).unwrap();
        assert_eq!(s.bundle(&A).unwrap().unwrap().last_seen, t + DAY);
        s.touch(&C, t + DAY).unwrap();
        assert!(s.identities(3).unwrap().is_empty());
        expire(&mut s, t + BUNDLE_TTL_MS);
        assert_eq!((s.has_bundle(&A), s.has_bundle(&B)), (Ok(true), Ok(true)));
        expire(&mut s, t + BUNDLE_TTL_MS + 1);
        assert_eq!((s.has_bundle(&A), s.has_bundle(&B)), (Ok(true), Ok(false)));
        assert_eq!(s.one_time_count(&B), Ok(0));
        assert!(s.identities(2).unwrap().is_empty());
        expire(&mut s, t + DAY + BUNDLE_TTL_MS + 1);
        assert_eq!(s.has_bundle(&A), Ok(false));
    }

    fn put(s: &mut Share, (slot, r): (RecordSlot, StoredRecord)) -> Result<(), ErrorCode> {
        s.put_record(&slot, &r)
    }

    fn data(s: &mut Share) -> Option<Bytes> {
        s.record(&[1; 32], 0).unwrap().map(|r| r.data)
    }

    #[test]
    fn a_record_is_replaced_by_a_later_one() {
        let mut s = share();
        assert_eq!(s.record(&[1; 32], 0), Ok(None));
        assert_eq!(s.has_record(&[1; 32]), Ok(false));
        assert_eq!(s.version(&[1; 32]), Ok(None));
        assert_eq!(put(&mut s, record(1, 5, 1)), Ok(()));
        assert_eq!(s.has_record(&[1; 32]), Ok(true));
        assert_eq!(s.has_record(&[2; 32]), Ok(false));
        assert_eq!(s.version(&[1; 32]), Ok(Some(5)));
        let refused = Err(ErrorCode::BadRequest);
        assert_eq!(put(&mut s, record(1, 4, 2)), refused, "older");
        assert_eq!(put(&mut s, record(1, 4, 1)), refused, "older");
        assert_eq!(put(&mut s, record(1, 5, 2)), refused, "not newer");
        assert_eq!(put(&mut s, record(1, 5, 1)), Ok(()), "sent again");
        assert_eq!(data(&mut s), Some(vec![1; 3].into()));
        assert_eq!(put(&mut s, record(1, 6, 2)), Ok(()));
        assert_eq!(data(&mut s), Some(vec![2; 3].into()));
        assert_eq!(s.counts.records.load(Relaxed), 1);
    }

    #[test]
    fn a_record_is_forgotten_unless_a_newer_one_came() {
        let mut s = share();
        put(&mut s, record(1, 5, 1)).unwrap();
        s.forget_record(&[1; 32], 4).unwrap();
        assert_eq!(s.records(1), Ok(vec![record(1, 5, 1)]));
        assert_eq!(s.records(2), Ok(vec![]));
        s.forget_record(&[1; 32], 5).unwrap();
        assert_eq!(s.has_record(&[1; 32]), Ok(false));
        assert_eq!(s.records(1), Ok(vec![]));
        s.forget_record(&[1; 32], 5).unwrap();
        assert_eq!(s.counts.records.load(Relaxed), 0);
    }

    #[test]
    fn records_are_kept_up_to_a_limit() {
        let mut s = share();
        s.counts.max_records.store(2, Relaxed);
        for i in [0, 1] {
            assert!(s.has_room_for_records());
            put(&mut s, record(i, 1, 1)).unwrap();
        }
        assert!(!s.has_room_for_records());
        let full = Err(ErrorCode::QuotaExceeded);
        assert_eq!(put(&mut s, record(9, 1, 1)), full);
        assert_eq!(put(&mut s, record(0, 2, 1)), Ok(()), "a later one");
    }

    #[test]
    fn the_use_of_a_record_is_noted_once_a_day() {
        let mut s = share();
        let (slot, mut r) = record(1, 1, 1);
        let mut noted = |at| {
            r.last_used = at;
            s.put_record(&slot, &r).unwrap();
            s.read_record(&slot).unwrap().unwrap().last_used
        };
        assert_eq!(noted(5), 5);
        assert_eq!(noted(DAY), 5);
        assert_eq!(noted(DAY + 5), DAY + 5);
    }

    #[test]
    fn a_record_nobody_uses_expires() {
        let mut s = share();
        let mut again = |n: u8, at| {
            let (slot, mut r) = record(n, 1, 1);
            r.last_used = at;
            s.put_record(&slot, &r).unwrap();
        };
        for n in 1..=3 {
            again(n, 0);
        }
        again(3, DAY);
        again(3, 0);
        let read = s.record(&[2; 32], DAY).unwrap().unwrap();
        assert_eq!(read.last_used, DAY);
        let mut expire = |now| {
            for n in 1..=3 {
                s.expire(n, now).unwrap();
            }
            [1, 2, 3].map(|n| s.has_record(&[n; 32]).unwrap())
        };
        assert_eq!(expire(RECORD_TTL_MS), [true; 3]);
        assert_eq!(expire(RECORD_TTL_MS + 1), [false, true, true]);
        assert_eq!(expire(RECORD_TTL_MS + DAY), [false, true, true]);
        assert_eq!(expire(RECORD_TTL_MS + DAY + 1), [false; 3]);
    }

    #[test]
    fn an_entry_that_makes_no_sense_is_an_error() {
        let s = share();
        let bad = |t| Write(t, A.to_vec(), Some(vec![0xff; 3].into()));
        let tables = [Table::Bundles, Table::OneTime, Table::Records];
        s.kv.write(tables.map(bad).into()).unwrap();
        let internal = ErrorCode::Internal;
        assert!(s.bundle(&A).unwrap().is_none(), "to publish again");
        assert_eq!(s.one_time_count(&A), Err(internal));
        assert_eq!(s.version(&A), Err(internal));
        assert_eq!(Waiting::decode(&[0; 36]), None);
        assert_eq!(Waiting::decode(&[0; 38]), None);
    }

    #[tokio::test]
    async fn a_store_that_was_closed_opens_as_it_was() {
        let dir = temp_dir();
        let store = Store::open(Some(&dir)).unwrap();
        let messages: Vec<_> = (0..20u8)
            .map(|i| ([i; 32].into(), message(7, 5, vec![i; i as usize])))
            .collect();
        let sent = messages.clone();
        let added = store.enqueue(messages, |_, who, m, added| (who[0], m.id, added));
        let expected: Vec<_> = (0..20).map(|i| (i, 7, Added::New)).collect();
        assert_eq!(added.await, Ok(expected), "in their order");
        let last = message(1, 6, b"last");
        let added = store.enqueue(
            vec![(B.into(), last.clone()), (C.into(), sent[3].1.clone())],
            |_, _, _, a| a,
        );
        assert_eq!(added.await, Ok(vec![Added::New, Added::Again]));
        let fill = |s: &mut Share| {
            s.publish_bundle(&B, &bundle(2, 9))?;
            s.upload_one_time(&B, vec![otk(4), otk(5)])?;
            put(s, record(2, 5, 1))
        };
        store.with(&B, fill).await.unwrap();
        store.ack([9; 32], vec![7]);
        let there = store.with(&[9; 32], |s| s.holds(&[9; 32], 7)).await;
        assert_eq!(there, Ok(false), "in order");
        assert_eq!(store.queued(), (20, 190 + 4 - 9));
        assert!(Store::open(Some(&dir)).is_err(), "in use");
        store.synced().await.unwrap();
        assert!(store.writes().take().all > 0);
        store.close().await;
        assert!(store.with(&B, |s| s.pending(&B)).await.is_err());
        assert!(store.synced().await.is_err());

        let store = Store::open(Some(&dir)).unwrap();
        assert_eq!((store.queued(), store.record_count()), ((20, 185), 1));
        let read = |s: &mut Share| {
            let (b, left) = s.fetch_bundle(&B)?.unwrap();
            Ok((s.pending(&B)?, b.key.ed, b.one_time, left, size(s, &B)))
        };
        let queue = vec![sent[2].1.clone(), last];
        let expected = (queue, [2; 32], Some(otk(4)), 1, (2, 6));
        assert_eq!(store.with(&B, read).await, Ok(expected));
        // what is added now goes after what was there
        let next = store.enqueue(vec![(B.into(), message(0, 0, []))], |_, _, _, a| a);
        next.await.unwrap();
        assert_eq!(store.with(&B, |s| Ok(ids(s, &B))).await, Ok(vec![7, 1, 0]));
        store.set_limits(&Messages {
            storage: 185 + 4 * KEPT_WITH_EACH,
            ..crate::Config::default().messages
        });
        let full = store.enqueue(vec![(C.into(), message(1, 0, [0]))], |_, _, _, a| a);
        assert_eq!(full.await, Ok(vec![Added::Full]));
        store.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_keys_are_shared_among_the_threads() {
        let used: BTreeSet<_> = SHARES.map(|b| thread(&[b; 32])).collect();
        assert_eq!(used, (0..THREADS).collect());
    }

    #[tokio::test]
    async fn a_store_whose_disk_failed_works_once_repaired() {
        let dir = temp_dir();
        let store = Store::open(Some(&dir)).unwrap();
        store.kv.break_off();
        let put = |s: &mut Share| s.publish_bundle(&A, &bundle(1, 0));
        assert!(store.with(&A, put).await.is_err());
        assert!(store.failing());
        store.repair().await;
        assert!(!store.failing());
        assert_eq!(store.with(&A, put).await, Ok(()));
        store.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_request_that_panics_fails_alone() {
        let store = Store::open(None).unwrap();
        let failed = store.with(&A, |_| -> Stored<()> { panic!("on purpose") });
        assert_eq!(failed.await, Err(ErrorCode::Internal));
        assert_eq!(store.with(&A, |s| Ok(s.queued_for(&A))).await, Ok(0));
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_that_cannot_be_synced_is_an_error() {
        assert!(sync_dir(&std::env::temp_dir()).is_ok());
        assert!(sync_dir(&temp_dir()).is_err());
    }

    #[test]
    fn a_file_cut_anywhere_is_the_last_one_or_the_new_one() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).unwrap();
        replace(&dir, "file", b"old").unwrap();
        for n in 0.. {
            cut::before(n);
            let replaced = replace(&dir, "file", b"newer").is_ok();
            cut::before(usize::MAX);
            let expected: &[u8] = if replaced { b"newer" } else { b"old" };
            let there = std::fs::read(dir.join("file")).unwrap();
            assert_eq!(there, expected, "cut before step {n}");
            if replaced {
                assert!(n >= 3, "nothing was cut");
                break;
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
