//! What was queued since the last snapshot of the store, on disk before the
//! relay tells a sender that it has their message: when the relay is killed,
//! the next one queues it again.
//!
//! Only messages are here. What clients acknowledged since the snapshot comes
//! back too, and they drop what they already have; bundles and device lists
//! are sent again by the clients that connect.
//!
//! The files `queue-<n>.log` hold entries one after the other. A snapshot
//! starts another file, and removes the earlier ones once it is saved. A
//! thread writes: what comes while it waits for the disk goes with the next
//! write, so that a busy relay does not wait for the disk once per message.

use crate::cut;
use crate::store::{Queued, Store, sync_dir};
use crate::tls::sha256;
use anyhow::{Context, Result};
use bytes::Bytes;
use hearth_proto::IdentityKey;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use tokio::sync::oneshot;

/// Entries written at once.
const BATCH_MAX: usize = 256;

/// A payload queued for these identities, each with the message's id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub ts: u64,
    pub payload: Bytes,
    pub to: Vec<(IdentityKey, u64)>,
}

impl Entry {
    /// Its length, a checksum and itself: an entry cut short shows.
    fn encode(&self) -> Vec<u8> {
        let body = postcard::to_allocvec(self).expect("an entry");
        let len = (body.len() as u32).to_be_bytes();
        [&len[..], &sha256(&body)[..8], &body].concat()
    }

    /// The first entry of `log`, and what follows.
    fn decode(log: &[u8]) -> Option<(Self, &[u8])> {
        let (len, log) = log.split_first_chunk()?;
        let (sum, log) = log.split_first_chunk::<8>()?;
        let (body, rest) = log.split_at_checked(u32::from_be_bytes(*len) as usize)?;
        let whole = sha256(body)[..8] == *sum;
        Some((postcard::from_bytes(body).ok().filter(|_| whole)?, rest))
    }
}

/// The files.
struct Log {
    dir: PathBuf,
    number: u64,
    /// That of `number`, once something is written.
    file: Option<File>,
}

impl Log {
    /// The log in `dir`, with what it holds.
    fn open(dir: &Path) -> Result<(Self, Vec<Entry>)> {
        std::fs::create_dir_all(dir)?;
        let mut files = files(dir)?;
        files.sort();
        let mut entries = Vec::new();
        for (_, path) in &files {
            let log = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
            let mut rest = &log[..];
            while let Some((entry, after)) = Entry::decode(rest) {
                entries.push(entry);
                rest = after;
            }
            if !rest.is_empty() {
                // the relay stopped before it said that it had this
                tracing::warn!("{} ends in the middle of a message", path.display());
            }
        }
        let log = Self {
            dir: dir.to_path_buf(),
            number: files.last().map_or(0, |(n, _)| n + 1),
            file: None,
        };
        Ok((log, entries))
    }

    /// Add encoded entries: they are on disk when this returns.
    fn add(&mut self, entries: &[u8]) -> std::io::Result<()> {
        let written = self.write(entries);
        if written.is_err() {
            // nothing after an entry cut short would be read
            self.next();
        }
        written
    }

    fn write(&mut self, entries: &[u8]) -> std::io::Result<()> {
        cut::step()?;
        let file = match &mut self.file {
            Some(file) => file,
            None => {
                let mut o = std::fs::OpenOptions::new();
                o.append(true).create(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
                let file = o.open(self.dir.join(format!("queue-{}.log", self.number)))?;
                sync_dir(&self.dir)?;
                self.file.insert(file)
            }
        };
        let (start, end) = entries.split_at(entries.len() / 2);
        file.write_all(start)?;
        cut::step()?;
        file.write_all(end)?;
        file.sync_data()
    }

    /// What follows goes in another file.
    fn next(&mut self) {
        self.file = None;
        self.number += 1;
    }

    /// Remove the files before the present one. One that cannot be is
    /// removed after the next snapshot; its messages would come twice.
    fn forget(&self) {
        for (n, path) in files(&self.dir).into_iter().flatten() {
            if n < self.number {
                let _ = cut::step().and_then(|()| std::fs::remove_file(path));
            }
        }
    }
}

fn files(dir: &Path) -> std::io::Result<Vec<(u64, PathBuf)>> {
    let mut files = Vec::new();
    for f in std::fs::read_dir(dir)? {
        let path = f?.path();
        let name = path.file_name().and_then(|n| n.to_str());
        let number = name.and_then(|n| n.strip_prefix("queue-")?.strip_suffix(".log"));
        if let Some(n) = number.and_then(|n| n.parse().ok()) {
            files.push((n, path));
        }
    }
    Ok(files)
}

enum Op {
    Add(Vec<u8>, oneshot::Sender<()>),
    Next,
    Forget(oneshot::Sender<()>),
}

pub struct Journal(mpsc::Sender<Op>);

impl Journal {
    /// The journal in `dir`; what it holds is queued in `store`.
    pub fn open(dir: &Path, store: &mut Store) -> Result<Self> {
        let (mut log, entries) = Log::open(dir).context("journal")?;
        let mut queues: HashMap<IdentityKey, Vec<Queued>> = HashMap::new();
        for Entry { ts, payload, to } in entries {
            for (who, id) in to {
                let payload = payload.clone();
                let queue = queues.entry(who).or_default();
                queue.push(Queued { id, ts, payload });
            }
        }
        for (who, mut messages) in queues {
            // an answer that was lost, and the message came again
            let mut once = HashSet::new();
            messages.retain(|m| once.insert(m.id));
            for m in store.missing(&who, messages) {
                // a full queue was full then too
                let _ = store.enqueue(who, m);
            }
        }
        let (tx, ops) = mpsc::channel();
        std::thread::Builder::new()
            .name("hearth-journal".into())
            .spawn(move || run(&mut log, &ops))?;
        Ok(Self(tx))
    }

    /// Returns once `entry` is on disk, or cannot be: it is still queued, as
    /// long as the relay runs.
    pub async fn add(&self, entry: &Entry) {
        let (tx, done) = oneshot::channel();
        let _ = self.0.send(Op::Add(entry.encode(), tx));
        let _ = done.await;
    }

    /// The store is being copied, and is locked: what comes from now on is
    /// not in the copy.
    pub fn snapshot(&self) {
        let _ = self.0.send(Op::Next);
    }

    /// The last copy is saved.
    pub async fn saved(&self) {
        let (tx, done) = oneshot::channel();
        let _ = self.0.send(Op::Forget(tx));
        let _ = done.await;
    }
}

/// Entries written together, and who waits for them.
#[derive(Default)]
struct Batch {
    entries: Vec<u8>,
    waiting: Vec<oneshot::Sender<()>>,
}

impl Batch {
    fn write(&mut self, log: &mut Log) {
        if self.waiting.is_empty() {
            return;
        }
        if let Err(e) = log.add(&self.entries) {
            tracing::error!("queued messages would not survive a crash: {e}");
        }
        self.entries.clear();
        for w in self.waiting.drain(..) {
            let _ = w.send(());
        }
    }
}

fn run(log: &mut Log, ops: &mpsc::Receiver<Op>) {
    let mut batch = Batch::default();
    while let Ok(first) = ops.recv() {
        for op in std::iter::once(first).chain(ops.try_iter().take(BATCH_MAX)) {
            match op {
                Op::Add(entry, done) => {
                    batch.entries.extend(entry);
                    batch.waiting.push(done);
                }
                Op::Next => {
                    batch.write(log);
                    log.next();
                }
                Op::Forget(done) => {
                    log.forget();
                    let _ = done.send(());
                }
            }
        }
        batch.write(log);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_crypto::prims::random;

    fn temp_dir() -> PathBuf {
        let name: [u8; 8] = random();
        std::env::temp_dir().join(format!("hearth-journal-{}", crate::hex(&name)))
    }

    fn entry(n: u8) -> Entry {
        Entry {
            ts: n.into(),
            payload: vec![n; 100].into(),
            to: vec![(random(), n.into()), (random(), n.into())],
        }
    }

    fn held(dir: &Path) -> Vec<Entry> {
        Log::open(dir).unwrap().1
    }

    #[test]
    fn entries_are_read_back_until_the_snapshot_that_holds_them_is_saved() {
        let dir = temp_dir();
        let [a, b, c] = [1, 2, 3].map(entry);
        let (mut log, none) = Log::open(&dir).unwrap();
        assert_eq!(none, []);
        log.add(&a.encode()).unwrap();
        log.add(&b.encode()).unwrap();
        assert_eq!(held(&dir), [a.clone(), b.clone()]);
        log.next();
        log.add(&c.encode()).unwrap();
        assert_eq!(held(&dir), [a, b, c.clone()], "not saved yet");
        log.forget();
        assert_eq!(held(&dir), std::slice::from_ref(&c));
        // another start leaves them until its own snapshot
        let (mut log, _) = Log::open(&dir).unwrap();
        log.add(&entry(4).encode()).unwrap();
        assert_eq!(held(&dir).len(), 2);
        assert_eq!(held(&dir)[0], c);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_entry_cut_short_or_damaged_is_not_read() {
        let (a, b) = (entry(1), entry(2));
        let both = [a.encode(), b.encode()].concat();
        let (first, rest) = Entry::decode(&both).unwrap();
        assert_eq!(first, a);
        assert_eq!(Entry::decode(rest), Some((b, &[][..])));
        for n in 0..rest.len() {
            assert_eq!(Entry::decode(&rest[..n]), None);
            let mut damaged = rest.to_vec();
            damaged[n] ^= 1;
            assert_eq!(Entry::decode(&damaged), None, "byte {n}");
        }
    }

    /// A disk that is full for a while, say.
    #[test]
    fn a_write_cut_short_does_not_hide_the_next_ones() {
        let dir = temp_dir();
        let (mut log, _) = Log::open(&dir).unwrap();
        let [a, b, c] = [1, 2, 3].map(entry);
        log.add(&a.encode()).unwrap();
        cut::before(1);
        assert!(log.add(&b.encode()).is_err());
        cut::before(usize::MAX);
        log.add(&c.encode()).unwrap();
        assert_eq!(held(&dir), [a.clone(), c.clone()]);
        // or it stopped there
        cut::before(1);
        assert!(log.add(&b.encode()).is_err());
        cut::before(usize::MAX);
        let (mut log, _) = Log::open(&dir).unwrap();
        log.add(&b.encode()).unwrap();
        assert_eq!(held(&dir), [a, c, b]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn the_messages_of_a_relay_that_crashed_are_queued_once() {
        let dir = temp_dir();
        let e = entry(1);
        let [a, b] = [e.to[0].0, e.to[1].0];
        let mut before = Store::default();
        let journal = Journal::open(&dir, &mut before).unwrap();
        journal.add(&e).await;
        journal.add(&e).await;
        // the snapshot already had one of the two
        let m = Queued {
            id: 1,
            ts: 1,
            payload: e.payload.clone(),
        };
        let mut store = Store::default();
        store.enqueue(a, m.clone()).unwrap();
        let journal = Journal::open(&dir, &mut store).unwrap();
        assert_eq!(store.pending(&a), std::slice::from_ref(&m));
        assert_eq!(store.pending(&b), [m]);
        journal.add(&e).await;
        journal.snapshot();
        journal.saved().await;
        let mut store = Store::default();
        Journal::open(&dir, &mut store).unwrap();
        assert_eq!(store.queued_total(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
