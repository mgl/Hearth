//! Tables of keys and values, in memory or in a folder. The store of a relay
//! ([`crate::store`]) is made of them.
//!
//! On disk they are those of [`fjall`], a log-structured store: a write goes
//! to a journal, one after the other, and what was written is sorted into
//! tables later, in the background. What a write costs does not depend on how
//! much is stored, and what is read often stays in memory, up to a limit.

use crate::health::Pace;
use anyhow::{Context, Result};
use bytes::Bytes;
use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::*};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Table {
    /// Recipient and id of each message waiting, with what must be known of
    /// it without reading it.
    Waiting,
    /// The payloads, under the same keys.
    Payloads,
    Bundles,
    /// The pass of each identity that has a bundle, which every message
    /// needs.
    Passes,
    OneTime,
    /// When each identity that has one of the two was last there.
    Seen,
    Records,
    /// When each record was last used.
    Used,
    /// Those who may use a private relay, and those who ask to.
    Members,
}

/// Each with its name on disk, and the bytes that gather in memory before
/// they are sorted into a file.
const TABLES: [(Table, &str, u64); 9] = [
    (Table::Waiting, "waiting", 8 << 20),
    (Table::Payloads, "payloads", 32 << 20),
    (Table::Bundles, "bundles", 8 << 20),
    (Table::Passes, "passes", 2 << 20),
    (Table::OneTime, "one-time", 8 << 20),
    (Table::Seen, "seen", 2 << 20),
    (Table::Records, "records", 8 << 20),
    (Table::Used, "used", 2 << 20),
    (Table::Members, "members", 2 << 20),
];
/// What was read lately, kept in memory.
const CACHE: u64 = 64 << 20;
/// Writes not sorted yet, on disk: read again at the start.
const JOURNAL: u64 = 128 << 20;

/// The disk refuses. Already logged; [`Kv::repair`] tries again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Broken;

/// A change to a table: a new value for a key, or none.
pub struct Write(pub Table, pub Vec<u8>, pub Option<Bytes>);

struct Disk {
    db: fjall::Database,
    tables: Vec<fjall::Keyspace>,
}

enum Tables {
    Memory([BTreeMap<Vec<u8>, Bytes>; TABLES.len()]),
    Disk(Disk),
    /// It could not be opened again, or is closed.
    Closed,
}

pub struct Kv {
    /// `None`: in memory.
    dir: Option<PathBuf>,
    tables: RwLock<Tables>,
    broken: AtomicBool,
    /// Something was written since the last [`Self::sync`].
    unsynced: AtomicBool,
    /// How long the disk takes.
    pub writes: Pace,
}

fn open(dir: &Path) -> fjall::Result<Disk> {
    let db = fjall::Database::builder(dir)
        .cache_size(CACHE)
        .max_journaling_size(JOURNAL)
        // [`Kv::sync`] writes it, for all who wait at once
        .manual_journal_persist(true)
        .worker_threads(2)
        .open()?;
    let table = |(_, name, memory): (_, &str, _)| {
        let options = || fjall::KeyspaceCreateOptions::default().max_memtable_size(memory);
        db.keyspace(name, options)
    };
    let tables = TABLES.map(table).into_iter().collect::<Result<_, _>>()?;
    Ok(Disk { db, tables })
}

/// Whether the system refused, rather than the content being wrong.
fn unreadable(e: &fjall::Error) -> bool {
    let mut e: Option<&dyn std::error::Error> = Some(e);
    while let Some(cause) = e {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return io.kind() != std::io::ErrorKind::UnexpectedEof;
        }
        e = cause.source();
    }
    false
}

impl Kv {
    pub fn memory() -> Self {
        Self {
            dir: None,
            tables: RwLock::new(Tables::Memory(Default::default())),
            broken: false.into(),
            unsynced: false.into(),
            writes: Pace::default(),
        }
    }

    /// The tables in `dir`, made if there are none. A folder that cannot be
    /// read is an error: it may be the next time. One that makes no sense is
    /// set aside.
    pub fn open(dir: &Path) -> Result<Self> {
        let of = || format!("open {}", dir.display());
        std::fs::create_dir_all(dir).with_context(of)?;
        let disk = match open(dir) {
            Err(fjall::Error::Locked) => {
                anyhow::bail!("{} is in use: does another relay run?", dir.display())
            }
            Err(e) if unreadable(&e) => return Err(e).with_context(of),
            Err(e) => {
                let aside = dir.with_extension("damaged");
                tracing::error!(
                    "{} is damaged ({e}): kept as {}, starting empty",
                    dir.display(),
                    aside.display()
                );
                let _ = std::fs::remove_dir_all(&aside);
                std::fs::rename(dir, &aside).context("set the damaged tables aside")?;
                open(dir).with_context(of)?
            }
            Ok(disk) => disk,
        };
        Ok(Self {
            dir: Some(dir.to_path_buf()),
            tables: RwLock::new(Tables::Disk(disk)),
            broken: false.into(),
            unsynced: false.into(),
            writes: Pace::default(),
        })
    }

    /// As when the disk fails.
    #[cfg(test)]
    pub fn break_off(&self) {
        self.fail(&fjall::Error::Poisoned);
        *self.tables.write() = Tables::Closed;
    }

    fn fail(&self, e: &fjall::Error) -> Broken {
        // once, not for all that follows
        if !self.broken.swap(true, AcqRel) {
            tracing::error!("storage: {e}; nothing is taken until it works again");
        }
        Broken
    }

    pub fn failing(&self) -> bool {
        self.broken.load(Acquire)
    }

    pub fn get(&self, table: Table, key: &[u8]) -> Result<Option<Bytes>, Broken> {
        match &*self.tables.read() {
            Tables::Memory(all) => Ok(all[table as usize].get(key).cloned()),
            Tables::Disk(d) => {
                let value = d.tables[table as usize].get(key);
                Ok(value.map_err(|e| self.fail(&e))?.map(Into::into))
            }
            Tables::Closed => Err(Broken),
        }
    }

    pub fn has(&self, table: Table, key: &[u8]) -> Result<bool, Broken> {
        match &*self.tables.read() {
            Tables::Memory(all) => Ok(all[table as usize].contains_key(key)),
            Tables::Disk(d) => {
                let there = d.tables[table as usize].contains_key(key);
                there.map_err(|e| self.fail(&e))
            }
            Tables::Closed => Err(Broken),
        }
    }

    /// Hand `each` key that starts with `prefix`, and its value, in order.
    pub fn scan(
        &self,
        table: Table,
        prefix: &[u8],
        mut each: impl FnMut(&[u8], Bytes),
    ) -> Result<(), Broken> {
        match &*self.tables.read() {
            Tables::Memory(all) => {
                let from = (Bound::Included(prefix), Bound::Unbounded);
                let all = all[table as usize].range::<[u8], _>(from);
                for (k, v) in all.take_while(|(k, _)| k.starts_with(prefix)) {
                    each(k, v.clone());
                }
            }
            Tables::Disk(d) => {
                for pair in d.tables[table as usize].prefix(prefix) {
                    let (k, v) = pair.into_inner().map_err(|e| self.fail(&e))?;
                    each(&k, v.into());
                }
            }
            Tables::Closed => return Err(Broken),
        }
        Ok(())
    }

    /// Make all of `writes`, or none. Seen at once by who reads; on disk
    /// after the next [`Self::sync`].
    pub fn write(&self, writes: Vec<Write>) -> Result<(), Broken> {
        {
            let tables = self.tables.read();
            match &*tables {
                Tables::Memory(_) => {}
                Tables::Disk(d) => {
                    let mut batch = d.db.batch();
                    for Write(table, key, value) in writes {
                        match value {
                            Some(v) => batch.insert(&d.tables[table as usize], key, v),
                            None => batch.remove(&d.tables[table as usize], key),
                        }
                    }
                    batch.commit().map_err(|e| self.fail(&e))?;
                    self.unsynced.store(true, Release);
                    return Ok(());
                }
                Tables::Closed => return Err(Broken),
            }
        }
        if let Tables::Memory(all) = &mut *self.tables.write() {
            for Write(table, key, value) in writes {
                match value {
                    Some(v) => all[table as usize].insert(key, v),
                    None => all[table as usize].remove(&key),
                };
            }
        }
        Ok(())
    }

    /// Whatever was written before outlives a power cut once this returns.
    pub fn sync(&self) -> Result<(), Broken> {
        match &*self.tables.read() {
            Tables::Memory(_) => Ok(()),
            Tables::Disk(d) => {
                if !self.unsynced.swap(false, AcqRel) {
                    return Ok(());
                }
                let started = std::time::Instant::now();
                let synced = d.db.persist(fjall::PersistMode::SyncData);
                crate::telemetry::stored("sync", started, synced.is_ok());
                self.writes.disk(started.elapsed());
                synced.map_err(|e| self.fail(&e))
            }
            Tables::Closed => Err(Broken),
        }
    }

    /// After a write that failed, no other is taken: what is on disk is not
    /// known. Read it again, as at a start.
    pub fn repair(&self) {
        let Some(dir) = self.dir.as_ref().filter(|_| self.broken.load(Acquire)) else {
            return;
        };
        let mut tables = self.tables.write();
        *tables = Tables::Closed;
        match open(dir) {
            Ok(disk) => {
                *tables = Tables::Disk(disk);
                self.broken.store(false, Release);
                tracing::info!("storage works again");
            }
            Err(e) => tracing::warn!("storage still does not work: {e}"),
        }
    }

    /// Another relay may open the folder once this returns.
    pub fn close(&self) {
        let _ = self.sync();
        *self.tables.write() = Tables::Closed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::temp_dir;

    fn put(kv: &Kv, table: Table, key: &[u8], value: &'static [u8]) -> Result<(), Broken> {
        let value = Some(Bytes::from_static(value));
        kv.write(vec![Write(table, key.to_vec(), value)])
    }

    fn all(kv: &Kv, table: Table, prefix: &[u8]) -> Vec<(Vec<u8>, Bytes)> {
        let mut all = Vec::new();
        let each = |k: &[u8], v| all.push((k.to_vec(), v));
        kv.scan(table, prefix, each).unwrap();
        all
    }

    #[test]
    fn the_tables_are_in_the_order_of_their_names() {
        for (i, (table, ..)) in TABLES.into_iter().enumerate() {
            assert_eq!(table as usize, i);
        }
    }

    #[test]
    fn memory_and_disk_answer_alike() {
        let dir = temp_dir();
        for kv in [Kv::memory(), Kv::open(&dir).unwrap()] {
            put(&kv, Table::Seen, b"ab", b"1").unwrap();
            put(&kv, Table::Seen, b"aa", b"2").unwrap();
            put(&kv, Table::Seen, b"b", b"3").unwrap();
            put(&kv, Table::Used, b"a", b"4").unwrap();
            assert_eq!(kv.get(Table::Seen, b"ab").unwrap().unwrap(), "1");
            assert_eq!(kv.get(Table::Used, b"ab"), Ok(None));
            assert_eq!(kv.has(Table::Used, b"a"), Ok(true));
            assert_eq!(kv.has(Table::Used, b"b"), Ok(false));
            let a = [(b"aa".to_vec(), "2".into()), (b"ab".to_vec(), "1".into())];
            assert_eq!(all(&kv, Table::Seen, b"a"), a);
            assert_eq!(all(&kv, Table::Seen, b"").len(), 3);
            kv.write(vec![Write(Table::Seen, b"aa".to_vec(), None)])
                .unwrap();
            assert_eq!(all(&kv, Table::Seen, b"a"), a[1..]);
            kv.sync().unwrap();
            kv.close();
            assert_eq!(kv.get(Table::Seen, b"ab"), Err(Broken));
            assert_eq!(kv.has(Table::Seen, b"ab"), Err(Broken));
            assert_eq!(kv.scan(Table::Seen, b"", |_, _| ()), Err(Broken));
            assert_eq!(put(&kv, Table::Seen, b"c", b""), Err(Broken));
            assert_eq!(kv.sync(), Err(Broken));
        }
        // closed, not lost
        let kv = Kv::open(&dir).unwrap();
        assert_eq!(all(&kv, Table::Seen, b"").len(), 2);
        // and one at a time
        assert!(Kv::open(&dir).is_err());
        drop(kv);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for f in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
            let to = to.join(f.file_name());
            match f.path() {
                dir if dir.is_dir() => copy(&dir, &to),
                // held by the relay, and empty
                lock if lock.ends_with("lock") => std::fs::write(to, b"").unwrap(),
                file => drop(std::fs::copy(file, to).unwrap()),
            }
        }
    }

    /// The journal, cut anywhere as by a power cut, holds the writes up to
    /// one of them, each whole.
    #[test]
    fn a_write_cut_short_is_not_there_at_all() {
        let (dir, cut) = (temp_dir(), temp_dir());
        let kv = Kv::open(&dir).unwrap();
        for i in 0..5u8 {
            let write = |table| Write(table, vec![i], Some(vec![i; 40].into()));
            kv.write([Table::Waiting, Table::Payloads].map(write).into())
                .unwrap();
        }
        kv.sync().unwrap();
        let journal = |dir: &Path| {
            let mut files = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path());
            files.find(|f| f.extension().is_some_and(|e| e == "jnl"))
        };
        let whole = std::fs::read(journal(&dir).expect("a journal")).unwrap();
        let written = whole.iter().rposition(|b| *b != 0).unwrap() + 1;
        let mut seen = std::collections::BTreeSet::new();
        for len in (0..=written).step_by(7).chain([written]) {
            copy(&dir, &cut);
            std::fs::write(journal(&cut).unwrap(), &whole[..len]).unwrap();
            let kv = Kv::open(&cut).unwrap();
            let waiting = all(&kv, Table::Waiting, b"");
            assert_eq!(waiting, all(&kv, Table::Payloads, b""), "cut at {len}");
            let keys: Vec<u8> = waiting.iter().map(|(k, _)| k[0]).collect();
            assert_eq!(keys, (0..keys.len() as u8).collect::<Vec<_>>());
            seen.insert(keys.len());
            drop(kv);
            std::fs::remove_dir_all(&cut).unwrap();
        }
        assert_eq!(seen, (0..=5).collect());
        drop(kv);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn storage_that_failed_is_opened_again() {
        let dir = temp_dir();
        let kv = Kv::open(&dir).unwrap();
        put(&kv, Table::Seen, b"a", b"1").unwrap();
        kv.repair();
        kv.break_off();
        assert_eq!(put(&kv, Table::Seen, b"b", b"1"), Err(Broken));
        assert!(kv.failing());
        // a file where the folder should be
        let away = dir.with_extension("away");
        std::fs::rename(&dir, &away).unwrap();
        std::fs::write(&dir, b"").unwrap();
        kv.repair();
        assert_eq!(kv.sync(), Err(Broken));
        std::fs::remove_file(&dir).unwrap();
        std::fs::rename(&away, &dir).unwrap();
        kv.repair();
        assert!(!kv.failing());
        put(&kv, Table::Seen, b"b", b"1").unwrap();
        assert_eq!(all(&kv, Table::Seen, b"").len(), 2);
        drop(kv);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_the_system_refuses_is_not_taken_for_damage() {
        use std::io::{Error, ErrorKind};
        let io = |kind| unreadable(&fjall::Error::Io(Error::from(kind)));
        assert!(io(ErrorKind::PermissionDenied));
        // a file cut short
        assert!(!io(ErrorKind::UnexpectedEof));
        assert!(!unreadable(&fjall::Error::Poisoned));

        let dir = temp_dir();
        drop(Kv::open(&dir).unwrap());
        // a folder cannot be read as a file
        std::fs::remove_file(dir.join("version")).unwrap();
        std::fs::create_dir(dir.join("version")).unwrap();
        assert!(Kv::open(&dir).is_err());
        assert!(dir.join("version").is_dir(), "not set aside");
        assert!(!dir.with_extension("damaged").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tables_that_make_no_sense_are_set_aside() {
        let dir = temp_dir();
        let kv = Kv::open(&dir).unwrap();
        put(&kv, Table::Seen, b"a", b"1").unwrap();
        drop(kv);
        let version = dir.join("version");
        assert!(version.exists());
        std::fs::write(&version, b"what").unwrap();
        let kv = Kv::open(&dir).unwrap();
        assert!(all(&kv, Table::Seen, b"").is_empty());
        let aside = dir.with_extension("damaged");
        assert_eq!(std::fs::read(aside.join("version")).unwrap(), b"what");
        drop(kv);
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&aside).unwrap();
        // one that cannot be read stays where it is
        std::fs::write(&dir, b"").unwrap();
        assert!(Kv::open(&dir).is_err());
        assert!(dir.is_file());
        std::fs::remove_file(&dir).unwrap();
    }
}
