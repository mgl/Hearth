//! Attachment blobs: end-to-end ciphertext of files sent in conversations,
//! kept for a limited time so that recipients can download them when they
//! come online. The relay never sees a key; a blob is opaque bytes under a
//! random id that only the sender and the recipients learn, whoever they are:
//! what each identity uploads is limited by `tokens`.
//!
//! With a data directory each blob is one file under `blobs/`, written as
//! `<id>.part` while it uploads and renamed when complete; a blob's age is
//! its file's modification time, so nothing else needs persisting.
//! Without one (tests) blobs live in memory.

use crate::bucket::Bucket;
use crate::config::Files;
use crate::health::{Share, reserve};
use bytes::Bytes;
use hearth_proto::{BlobId, ErrorCode, blob_chunk_len, blob_chunks, hex};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// An upload with no chunk for this long is abandoned.
const UPLOAD_IDLE_MS: u64 = 10 * 60 * 1000;

struct Stored {
    size: u64,
    created: u64,
    /// The content, without a data directory.
    data: Option<Arc<Vec<u8>>>,
}

struct Upload {
    size: u64,
    /// Before now when the blob is copied from another relay.
    created: u64,
    next: u32,
    touched: u64,
    /// A chunk is being written (no second one meanwhile).
    writing: bool,
    data: Vec<u8>,
}

#[derive(Default)]
struct State {
    stored: HashMap<BlobId, Stored>,
    uploads: HashMap<BlobId, Upload>,
    /// Those that went to the bucket lately, and when: the client may not
    /// know yet.
    gone: HashMap<BlobId, u64>,
    /// Bytes of the stored blobs plus the full size of the uploads.
    used: u64,
}

pub struct Blobs {
    dir: Option<PathBuf>,
    pub limits: RwLock<Files>,
    /// Where complete files go, if not in `dir`.
    pub bucket: Option<Bucket>,
    st: Mutex<State>,
    /// Those refused for lack of space, since the last look at the relay.
    pub refused: AtomicU64,
    /// What the disk leaves them.
    room: AtomicU64,
}

impl State {
    /// The oldest blobs, all from before `before`, that take `bytes` together.
    fn oldest(&self, before: u64, bytes: u64) -> Option<Vec<BlobId>> {
        let old = self.stored.iter().filter(|(_, s)| s.created < before);
        let mut old: Vec<_> = old.map(|(id, s)| (s.created, *id, s.size)).collect();
        old.sort_unstable();
        let mut sum = 0;
        let enough = old.iter().position(|(_, _, size)| {
            sum += size;
            sum >= bytes
        })?;
        Some(old[..=enough].iter().map(|(_, id, _)| *id).collect())
    }
}

/// Delete these files, soon.
fn delete(files: Vec<PathBuf>) {
    let all = move || {
        for f in files {
            let _ = std::fs::remove_file(f);
        }
    };
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => drop(runtime.spawn_blocking(all)),
        Err(_) => all(),
    }
}

fn parse_hex(s: &str) -> Option<BlobId> {
    if s.len() != 32 {
        return None;
    }
    let mut id = [0u8; 16];
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(id)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, ErrorCode> {
    let started = std::time::Instant::now();
    let done = tokio::task::spawn_blocking(f).await;
    crate::telemetry::stored("file", started, matches!(done, Ok(Ok(_))));
    match done {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => {
            tracing::error!("blob storage: {e}");
            Err(ErrorCode::Internal)
        }
        Err(_) => Err(ErrorCode::Internal),
    }
}

impl Blobs {
    /// Blobs in memory only.
    pub fn memory(limits: Files) -> Self {
        Self {
            dir: None,
            limits: RwLock::new(limits),
            bucket: None,
            st: Mutex::default(),
            refused: 0.into(),
            room: u64::MAX.into(),
        }
    }

    /// Blobs under `<data>/blobs`: complete ones are kept (their age from
    /// the file time), unfinished uploads are deleted.
    pub fn open(data: &Path, limits: Files) -> std::io::Result<Self> {
        let dir = data.join("blobs");
        std::fs::create_dir_all(&dir)?;
        let mut st = State::default();
        for e in std::fs::read_dir(&dir)? {
            let e = e?;
            let name = e.file_name();
            let name = name.to_string_lossy();
            match parse_hex(&name) {
                Some(id) => {
                    let meta = e.metadata()?;
                    let created = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_millis() as u64);
                    st.used += meta.len();
                    st.stored.insert(
                        id,
                        Stored {
                            size: meta.len(),
                            created,
                            data: None,
                        },
                    );
                }
                None => {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        Ok(Self {
            dir: Some(dir),
            limits: RwLock::new(limits),
            bucket: None,
            st: Mutex::new(st),
            refused: 0.into(),
            room: u64::MAX.into(),
        })
    }

    /// Leave some of the disk free, for the messages.
    pub fn fit(&self, disk: Option<Share>) {
        let room = disk.map_or(u64::MAX, |d| {
            let left = d.max.saturating_sub(d.used);
            (self.stored().1 + left).saturating_sub(reserve(d.max))
        });
        self.room.store(room, Relaxed);
    }

    fn path(&self, id: &BlobId, part: bool) -> Option<PathBuf> {
        let name = if part {
            format!("{}.part", hex(id))
        } else {
            hex(id)
        };
        self.dir.as_ref().map(|d| d.join(name))
    }

    /// The files that must go for what is stored and reserved to fit, all
    /// older than what was created at `created`; `None` if they are too young.
    fn too_many(&self, st: &State, limits: &Files, created: u64, now: u64) -> Option<Vec<BlobId>> {
        let storage = limits.storage.min(self.room.load(Relaxed));
        let short = st.used.saturating_sub(storage);
        if short == 0 {
            return Some(Vec::new());
        }
        let young = now.saturating_sub(limits.keep_at_least.as_millis() as u64);
        // a copy of an old file does not push out a later one
        let before = young.min(created);
        // some more at once: finding them takes a while
        let old = st.oldest(before, short + storage / 100);
        old.or_else(|| st.oldest(before, short))
    }

    /// Reserve `size` bytes for the blob `id`, or free them with
    /// [`Self::cancel`]. Older files only make room for it with its first
    /// chunk: it is paid then.
    pub fn create(&self, id: BlobId, size: u64, created: u64, now: u64) -> Result<(), ErrorCode> {
        let limits = self.limits.read().clone();
        if size == 0 || size > limits.max_blob() {
            return Err(ErrorCode::TooLarge);
        }
        let mut st = self.st.lock();
        if st.stored.contains_key(&id) || st.uploads.contains_key(&id) {
            return Err(ErrorCode::BadRequest);
        }
        st.used += size;
        if self.too_many(&st, &limits, created, now).is_none() {
            st.used -= size;
            self.refused.fetch_add(1, Relaxed);
            return Err(ErrorCode::QuotaExceeded);
        }
        st.uploads.insert(
            id,
            Upload {
                size,
                created,
                next: 0,
                touched: now,
                writing: false,
                data: Vec::new(),
            },
        );
        Ok(())
    }

    /// Forget an upload that has not started.
    pub fn cancel(&self, id: BlobId) {
        let mut st = self.st.lock();
        if let Some(u) = st.uploads.remove(&id) {
            st.used -= u.size;
        }
    }

    /// Store chunk `index` of upload `id`.
    pub async fn put(
        &self,
        id: BlobId,
        index: u32,
        data: impl Into<Bytes>,
        now: u64,
    ) -> Result<(), ErrorCode> {
        let data = data.into();
        let path = {
            let mut st = self.st.lock();
            let Some(u) = st.uploads.get_mut(&id) else {
                // the last chunk again, after the blob completed
                return if st.stored.contains_key(&id) || st.gone.contains_key(&id) {
                    Ok(())
                } else {
                    Err(ErrorCode::NotFound)
                };
            };
            if index < u.next {
                return Ok(());
            }
            if index > u.next || data.len() != blob_chunk_len(u.size, index) {
                return Err(ErrorCode::BadRequest);
            }
            if u.writing {
                return Err(ErrorCode::RateLimited);
            }
            if index == 0 {
                let created = u.created;
                let limits = self.limits.read().clone();
                let old = self.too_many(&st, &limits, created, now);
                let old = old.ok_or(ErrorCode::QuotaExceeded)?;
                let gone = old.iter().filter_map(|id| self.forget(&mut st, id));
                delete(gone.collect());
            }
            let u = st.uploads.get_mut(&id).ok_or(ErrorCode::NotFound)?;
            match self.path(&id, true) {
                Some(p) => {
                    u.writing = true;
                    p
                }
                None => {
                    u.data.extend_from_slice(&data);
                    return self.advance(&mut st, id, now);
                }
            }
        };
        let stored = self.write(id, index, data, path).await;
        let mut st = self.st.lock();
        if let Some(u) = st.uploads.get_mut(&id) {
            u.writing = false;
        }
        stored?;
        self.advance(&mut st, id, now)
    }

    /// Write a chunk to the file of an upload; after the last one, put it in
    /// its place, before anyone can ask for it.
    async fn write(
        &self,
        id: BlobId,
        index: u32,
        data: Bytes,
        part: PathBuf,
    ) -> Result<(), ErrorCode> {
        let offset = u64::from(index) * hearth_proto::BLOB_CHUNK as u64;
        let path = part.clone();
        blocking(move || {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .open(&path)?;
            f.seek(SeekFrom::Start(offset))?;
            f.write_all(&data)
        })
        .await?;
        let created = {
            let st = self.st.lock();
            // expired meanwhile
            let u = st.uploads.get(&id).ok_or(ErrorCode::NotFound)?;
            if index + 1 < blob_chunks(u.size) {
                return Ok(());
            }
            u.created
        };
        if let Some(bucket) = &self.bucket {
            if let Err(e) = bucket.put(&id, &part).await {
                tracing::error!("a file does not get to the bucket: {e:#}");
                return Err(ErrorCode::Internal);
            }
            let _ = blocking(move || std::fs::remove_file(part)).await;
            return Ok(());
        }
        let Some(full) = self.path(&id, false) else {
            return Ok(());
        };
        blocking(move || {
            let created = Duration::from_millis(created);
            let f = std::fs::OpenOptions::new().write(true).open(&part)?;
            f.set_modified(std::time::UNIX_EPOCH + created)?;
            // whole on disk before it is taken for complete, also after a
            // power cut
            f.sync_all()?;
            std::fs::rename(&part, &full)?;
            full.parent().map_or(Ok(()), crate::store::sync_dir)
        })
        .await
    }

    /// One more chunk of upload `id` arrived; complete it after the last.
    fn advance(&self, st: &mut State, id: BlobId, now: u64) -> Result<(), ErrorCode> {
        let u = st.uploads.get_mut(&id).ok_or(ErrorCode::NotFound)?;
        u.next += 1;
        u.touched = now;
        if u.next == blob_chunks(u.size) {
            let u = st.uploads.remove(&id).unwrap();
            if self.bucket.is_some() {
                st.used -= u.size;
                st.gone.insert(id, now);
                return Ok(());
            }
            st.stored.insert(
                id,
                Stored {
                    size: u.size,
                    created: u.created,
                    data: self.dir.is_none().then(|| Arc::new(u.data)),
                },
            );
        }
        Ok(())
    }

    /// Chunk `index` of complete blob `id`, wherever it is.
    pub async fn get(&self, id: BlobId, index: u32) -> Result<Vec<u8>, ErrorCode> {
        let Some(bucket) = self.bucket.as_ref().filter(|_| !self.has(&id)) else {
            return self.get_here(id, index).await;
        };
        let offset = index as usize * hearth_proto::BLOB_CHUNK;
        match bucket.get(&id, offset, hearth_proto::BLOB_CHUNK).await {
            Ok(Some(data)) if data.is_empty() => Err(ErrorCode::BadRequest),
            Ok(Some(data)) => Ok(data.into()),
            Ok(None) => Err(ErrorCode::NotFound),
            Err(e) => {
                tracing::error!("a file cannot be read from the bucket: {e:#}");
                Err(ErrorCode::Internal)
            }
        }
    }

    /// The same, if it is in the data folder.
    pub async fn get_here(&self, id: BlobId, index: u32) -> Result<Vec<u8>, ErrorCode> {
        let (size, data) = {
            let st = self.st.lock();
            let s = st.stored.get(&id).ok_or(ErrorCode::NotFound)?;
            (s.size, s.data.clone())
        };
        let len = blob_chunk_len(size, index);
        if len == 0 {
            return Err(ErrorCode::BadRequest);
        }
        let offset = u64::from(index) * hearth_proto::BLOB_CHUNK as u64;
        match (data, self.path(&id, false)) {
            (Some(d), _) => Ok(d[offset as usize..offset as usize + len].to_vec()),
            (None, Some(path)) => {
                blocking(move || {
                    let mut f = std::fs::File::open(path)?;
                    f.seek(SeekFrom::Start(offset))?;
                    let mut buf = vec![0; len];
                    f.read_exact(&mut buf)?;
                    Ok(buf)
                })
                .await
            }
            (None, None) => Err(ErrorCode::NotFound),
        }
    }

    /// Take a complete blob off the list; its file is left to delete.
    fn forget(&self, st: &mut State, id: &BlobId) -> Option<PathBuf> {
        st.used -= st.stored.remove(id)?.size;
        self.path(id, false)
    }

    /// Drop expired blobs and abandoned uploads.
    pub async fn expire(&self, now: u64) {
        let ttl = self.limits.read().keep.as_millis() as u64;
        let mut files = Vec::new();
        {
            let mut st = self.st.lock();
            let old: Vec<BlobId> = st
                .stored
                .iter()
                .filter(|(_, s)| now.saturating_sub(s.created) > ttl)
                .map(|(id, _)| *id)
                .collect();
            files.extend(old.iter().filter_map(|id| self.forget(&mut st, id)));
            st.gone
                .retain(|_, at| now.saturating_sub(*at) <= UPLOAD_IDLE_MS);
            let idle: Vec<BlobId> = st
                .uploads
                .iter()
                .filter(|(_, u)| !u.writing && now.saturating_sub(u.touched) > UPLOAD_IDLE_MS)
                .map(|(id, _)| *id)
                .collect();
            for id in idle {
                let u = st.uploads.remove(&id).unwrap();
                st.used -= u.size;
                files.extend(self.path(&id, true));
            }
        }
        if !files.is_empty() {
            let _ = blocking(move || {
                for f in files {
                    let _ = std::fs::remove_file(f);
                }
                Ok(())
            })
            .await;
        }
    }

    /// The complete blobs, with their size and when they were created.
    pub fn list(&self) -> Vec<(BlobId, u64, u64)> {
        let st = self.st.lock();
        let all = st.stored.iter().map(|(id, s)| (*id, s.size, s.created));
        all.collect()
    }

    /// Whether blob `id` is here, complete.
    pub fn has(&self, id: &BlobId) -> bool {
        self.st.lock().stored.contains_key(id)
    }

    /// Delete the complete blob `id`.
    pub async fn remove(&self, id: BlobId) {
        {
            let mut st = self.st.lock();
            let Some(s) = st.stored.remove(&id) else {
                return;
            };
            st.used -= s.size;
        }
        if let Some(f) = self.path(&id, false) {
            let _ = blocking(move || std::fs::remove_file(f)).await;
        }
    }

    /// Complete blobs: how many, and their bytes.
    pub fn stored(&self) -> (u64, u64) {
        let st = self.st.lock();
        (
            st.stored.len() as u64,
            st.stored.values().map(|s| s.size).sum(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_proto::BLOB_CHUNK;

    const T0: u64 = 1_800_000_000_000;

    fn content(size: usize) -> Vec<u8> {
        (0..size).map(|i| (i % 251) as u8).collect()
    }

    fn limits() -> Files {
        crate::Config::default().files
    }

    fn create(b: &Blobs, size: u64, now: u64) -> Result<BlobId, ErrorCode> {
        let id = hearth_crypto::prims::random();
        b.create(id, size, now, now).map(|()| id)
    }

    /// The same, with its first chunk.
    async fn begin(b: &Blobs, size: u64, now: u64) -> Result<BlobId, ErrorCode> {
        let id = create(b, size, now)?;
        let first = vec![0; blob_chunk_len(size, 0)];
        b.put(id, 0, first, now).await.map(|()| id)
    }

    async fn upload(b: &Blobs, data: &[u8], now: u64) -> BlobId {
        let id = create(b, data.len() as u64, now).unwrap();
        for (i, c) in data.chunks(BLOB_CHUNK).enumerate() {
            b.put(id, i as u32, c.to_vec(), now).await.unwrap();
        }
        id
    }

    async fn download(b: &Blobs, id: BlobId, size: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for i in 0..blob_chunks(size as u64) {
            out.extend(b.get(id, i).await.unwrap());
        }
        out
    }

    async fn round_trip(b: &Blobs) {
        let data = content(2 * BLOB_CHUNK + 10);
        let id = upload(b, &data, T0).await;
        assert_eq!(download(b, id, data.len()).await, data);
        assert_eq!(b.stored(), (1, data.len() as u64));
        assert_eq!(b.get(id, 3).await, Err(ErrorCode::BadRequest));
        assert_eq!(b.get([9; 16], 0).await, Err(ErrorCode::NotFound));
    }

    #[tokio::test]
    async fn memory_round_trip() {
        round_trip(&Blobs::memory(limits())).await;
    }

    #[tokio::test]
    async fn disk_round_trip_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("hearth-blobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let b = Blobs::open(&dir, limits()).unwrap();
        round_trip(&b).await;
        // an unfinished upload is not kept across a restart
        let unfinished = create(&b, 2 * BLOB_CHUNK as u64, T0).unwrap();
        b.put(unfinished, 0, vec![0; BLOB_CHUNK], T0).await.unwrap();
        let data = content(2 * BLOB_CHUNK + 10);
        let reopened = Blobs::open(&dir, limits()).unwrap();
        assert_eq!(reopened.stored(), (1, data.len() as u64));
        let ids: Vec<BlobId> = reopened.st.lock().stored.keys().copied().collect();
        assert_eq!(download(&reopened, ids[0], data.len()).await, data);
        assert_eq!(std::fs::read_dir(dir.join("blobs")).unwrap().count(), 1);
        // expiry deletes the file
        reopened.expire(T0 + 31 * 24 * 3600 * 1000).await;
        assert_eq!(reopened.stored(), (0, 0));
        assert_eq!(std::fs::read_dir(dir.join("blobs")).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A full disk, say.
    #[tokio::test]
    async fn an_upload_goes_on_once_the_disk_takes_it_again() {
        let dir = std::env::temp_dir().join(format!("hearth-blobs-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let b = Blobs::open(&dir, limits()).unwrap();
        let data = content(BLOB_CHUNK + 10);
        let (first, last) = data.split_at(BLOB_CHUNK);
        let id = create(&b, data.len() as u64, T0).unwrap();
        // directories in the place of the files
        let (part, full) = (b.path(&id, true).unwrap(), b.path(&id, false).unwrap());
        std::fs::create_dir(&part).unwrap();
        let refused = Err(ErrorCode::Internal);
        assert_eq!(b.put(id, 0, first.to_vec(), T0).await, refused);
        std::fs::remove_dir(&part).unwrap();
        b.put(id, 0, first.to_vec(), T0).await.unwrap();
        std::fs::create_dir(&full).unwrap();
        assert_eq!(b.put(id, 1, last.to_vec(), T0).await, refused);
        assert_eq!(b.get(id, 0).await, Err(ErrorCode::NotFound), "not complete");
        std::fs::remove_dir(&full).unwrap();
        b.put(id, 1, last.to_vec(), T0).await.unwrap();
        assert_eq!(download(&b, id, data.len()).await, data);
        assert_eq!(b.stored(), (1, data.len() as u64), "counted once");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn uploads_are_checked() {
        let b = Blobs::memory(limits());
        assert_eq!(create(&b, 0, T0), Err(ErrorCode::TooLarge));
        assert_eq!(
            create(&b, limits().max_blob() + 1, T0),
            Err(ErrorCode::TooLarge)
        );
        assert!(create(&b, limits().max_blob(), T0).is_ok());
        let id = create(&b, BLOB_CHUNK as u64 + 1, T0).unwrap();
        // out of order, or the wrong length
        assert_eq!(
            b.put(id, 1, vec![0; 1], T0).await,
            Err(ErrorCode::BadRequest)
        );
        assert_eq!(
            b.put(id, 0, vec![0; BLOB_CHUNK - 1], T0).await,
            Err(ErrorCode::BadRequest)
        );
        // not downloadable before it is complete
        b.put(id, 0, vec![0; BLOB_CHUNK], T0).await.unwrap();
        assert_eq!(b.get(id, 0).await, Err(ErrorCode::NotFound));
        // a chunk sent again is acknowledged again, before and after completion
        b.put(id, 0, vec![0; BLOB_CHUNK], T0).await.unwrap();
        b.put(id, 1, vec![7], T0).await.unwrap();
        b.put(id, 1, vec![7], T0).await.unwrap();
        assert_eq!(b.get(id, 1).await.unwrap(), vec![7]);
        assert_eq!(
            b.put(id, 2, vec![7], T0).await,
            Ok(()),
            "complete: acknowledged"
        );
    }

    #[tokio::test]
    async fn storage_is_reserved_until_an_upload_ends() {
        let b = Blobs::memory(Files {
            max_size: 984, // sealed: 1000
            storage: 1500,
            ..limits()
        });
        let abandoned = create(&b, 1000, T0).unwrap();
        assert_eq!(create(&b, 501, T0), Err(ErrorCode::QuotaExceeded));
        let cancelled = create(&b, 500, T0).unwrap();
        b.cancel(cancelled);
        assert_eq!(b.st.lock().used, 1000);
        b.expire(T0 + UPLOAD_IDLE_MS + 1).await;
        assert!(b.st.lock().uploads.is_empty());
        assert_eq!(b.st.lock().used, 0);
        for id in [abandoned, cancelled] {
            let late = b.put(id, 0, vec![0; 1000], T0).await;
            assert_eq!(late, Err(ErrorCode::NotFound));
        }
    }

    #[tokio::test]
    async fn the_oldest_make_room_but_not_before_their_time() {
        let hour = 3_600_000;
        let b = Blobs::memory(Files {
            storage: 100,
            keep_at_least: Duration::from_millis(hour),
            ..limits()
        });
        let mut ids = Vec::new();
        for n in 0..4 {
            ids.push(upload(&b, &[n; 25], T0 + u64::from(n)).await);
        }
        let there = |b: &Blobs| -> Vec<bool> { ids.iter().map(|id| b.has(id)).collect() };
        let late = T0 + hour + 1;
        assert_eq!(create(&b, 51, late + 1), Err(ErrorCode::QuotaExceeded));
        assert_eq!(create(&b, 1, late - 1), Err(ErrorCode::QuotaExceeded));
        assert_eq!(there(&b), [true; 4], "nothing goes for nothing");
        // the first one is old enough
        let unpaid = create(&b, 25, late).unwrap();
        assert_eq!(there(&b), [true; 4], "it is not paid yet");
        b.cancel(unpaid);
        begin(&b, 25, late).await.unwrap();
        assert_eq!(there(&b), [false, true, true, true]);
        // a copy from another relay is older than those here
        let copy = |created| b.create(hearth_crypto::prims::random(), 5, created, late + hour);
        assert_eq!(copy(T0), Err(ErrorCode::QuotaExceeded));
        let id = hearth_crypto::prims::random();
        b.create(id, 5, T0 + 9, late + hour).unwrap();
        b.put(id, 0, vec![0; 5], late + hour).await.unwrap();
        assert_eq!(there(&b), [false, false, true, true]);
    }

    #[tokio::test]
    async fn files_leave_room_on_the_disk() {
        let b = Blobs::memory(limits());
        upload(&b, &[1; 300], T0).await;
        // a tenth of it stays free
        let disk = |used| Some(Share { used, max: 1000 });
        b.fit(disk(700));
        assert_eq!(create(&b, 201, T0), Err(ErrorCode::QuotaExceeded));
        assert_eq!(b.refused.load(Relaxed), 1);
        b.cancel(create(&b, 200, T0).unwrap());
        b.fit(disk(950));
        assert_eq!(create(&b, 1, T0), Err(ErrorCode::QuotaExceeded));
        assert_eq!(b.refused.load(Relaxed), 2);
        b.fit(None);
        b.cancel(create(&b, 2000, T0).unwrap());
    }

    #[tokio::test]
    async fn what_makes_room_leaves_the_disk() {
        let dir = std::env::temp_dir().join(format!("hearth-room-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tight = Files {
            storage: 100,
            keep_at_least: Duration::ZERO,
            ..limits()
        };
        let b = Blobs::open(&dir, tight).unwrap();
        let id = upload(&b, &[1; 90], T0).await;
        let file = b.path(&id, false).unwrap();
        assert!(file.exists());
        begin(&b, 90, T0 + 1000).await.unwrap();
        let gone = async {
            while file.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let gone = tokio::time::timeout(Duration::from_secs(10), gone).await;
        gone.expect("it still takes room");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_hundredth_of_the_space_is_freed_at_once() {
        let b = Blobs::memory(Files {
            storage: 1000,
            keep_at_least: Duration::ZERO,
            ..limits()
        });
        for n in 0..100 {
            upload(&b, &[n; 10], T0 + u64::from(n)).await;
        }
        begin(&b, 10, T0 + 1000).await.unwrap();
        assert_eq!(b.stored(), (99, 990), "two gone, one more");
        begin(&b, 10, T0 + 1000).await.unwrap();
        assert_eq!(b.stored(), (100, 1000), "there was room left");
    }

    #[tokio::test]
    async fn files_go_to_the_bucket_and_come_back() {
        use crate::bucket::{dated, tests};
        let fake = tests::Fake::start().await;
        let dir = std::env::temp_dir().join(format!("hearth-staged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut b = Blobs::open(&dir, limits()).unwrap();
        let before = upload(&b, &[5; 10], T0).await;
        b.bucket = Some(tests::bucket(&fake));
        let data = content(BLOB_CHUNK * 17 + 10);
        let id = dated(20_000, hearth_crypto::prims::random());
        b.create(id, data.len() as u64, T0, T0).unwrap();
        let mut chunks: Vec<_> = data.chunks(BLOB_CHUNK).zip(0..).collect();
        let (last, n) = chunks.pop().unwrap();
        for (c, i) in chunks {
            b.put(id, i, c.to_vec(), T0).await.unwrap();
        }
        assert_eq!(b.get(id, 0).await, Err(ErrorCode::NotFound), "not whole");
        fake.fail(true);
        let put = || b.put(id, n, last.to_vec(), T0);
        assert_eq!(put().await, Err(ErrorCode::Internal));
        assert_eq!(b.get(id, 0).await, Err(ErrorCode::Internal));
        fake.fail(false);
        assert_eq!(put().await, Ok(()));
        assert_eq!(put().await, Ok(()), "the answer was lost");
        assert_eq!(download(&b, id, data.len()).await, data);
        assert_eq!(b.get(id, n + 1).await, Err(ErrorCode::BadRequest));
        assert_eq!(b.get(id, 32).await, Err(ErrorCode::BadRequest));
        assert_eq!(b.get_here(id, 0).await, Err(ErrorCode::NotFound));
        // only the one from before is still here
        assert_eq!((b.stored(), b.st.lock().used), ((1, 10), 10));
        assert_eq!(std::fs::read_dir(dir.join("blobs")).unwrap().count(), 1);
        assert_eq!(b.get(before, 0).await, Ok(vec![5; 10]));
        b.expire(T0 + UPLOAD_IDLE_MS).await;
        assert_eq!(put().await, Ok(()));
        b.expire(T0 + UPLOAD_IDLE_MS + 1).await;
        assert_eq!(put().await, Err(ErrorCode::NotFound));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn blobs_expire_after_their_ttl() {
        let b = Blobs::memory(Files {
            keep: std::time::Duration::from_secs(60),
            ..limits()
        });
        let id = upload(&b, &[1, 2, 3], T0).await;
        b.expire(T0 + 60_000).await;
        assert!(b.get(id, 0).await.is_ok());
        b.expire(T0 + 60_001).await;
        assert_eq!(b.get(id, 0).await, Err(ErrorCode::NotFound));
        assert_eq!(b.st.lock().used, 0);
    }

    #[tokio::test]
    async fn a_copy_is_as_old_as_the_original() {
        let dir = std::env::temp_dir().join(format!("hearth-copies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let on_disk = Blobs::open(&dir, limits()).unwrap();
        let in_memory = Blobs::memory(limits());
        let id = hearth_crypto::prims::random();
        for b in [&on_disk, &in_memory] {
            b.create(id, 3, T0 - 5000, T0).unwrap();
            let again = b.create(id, 3, T0, T0);
            assert_eq!(again, Err(ErrorCode::BadRequest), "being uploaded");
            assert!(!b.has(&id) && b.list().is_empty());
            b.put(id, 0, vec![1, 2, 3], T0).await.unwrap();
            assert!(b.has(&id));
            assert_eq!(b.list(), [(id, 3, T0 - 5000)]);
            let again = b.create(id, 3, T0, T0);
            assert_eq!(again, Err(ErrorCode::BadRequest), "complete");
        }
        let reopened = Blobs::open(&dir, limits()).unwrap();
        assert_eq!(reopened.list(), [(id, 3, T0 - 5000)]);
        for b in [&reopened, &in_memory] {
            b.remove(id).await;
            b.remove(id).await;
            assert!(!b.has(&id));
            assert_eq!(b.st.lock().used, 0);
        }
        assert_eq!(std::fs::read_dir(dir.join("blobs")).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn idle_uploads_are_dropped() {
        let b = Blobs::memory(limits());
        let kept = upload(&b, &[1, 2, 3], T0).await;
        let idle = create(&b, 700, T0).unwrap();
        // ten minutes without a chunk: still there, then dropped
        b.expire(T0 + 600_000).await;
        assert!(b.st.lock().uploads.contains_key(&idle));
        let fresh = create(&b, 100, T0 + 600_000).unwrap();
        b.expire(T0 + 600_001).await;
        {
            let st = b.st.lock();
            assert!(!st.uploads.contains_key(&idle));
            assert!(st.uploads.contains_key(&fresh), "a recent upload stays");
            assert_eq!(st.used, 3 + 100, "the idle upload's bytes are freed");
        }
        assert!(b.get(kept, 0).await.is_ok());
    }

    #[test]
    fn ids_round_trip_through_file_names() {
        let id: BlobId = core::array::from_fn(|i| i as u8 * 17);
        assert_eq!(parse_hex(&hex(&id)), Some(id));
        assert_eq!(parse_hex("zz"), None);
        assert_eq!(parse_hex(&format!("{}.part", hex(&id))), None);
    }
}
