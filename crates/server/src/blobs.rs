//! Attachment blobs: end-to-end ciphertext of files sent in conversations,
//! kept for a limited time so that recipients can download them when they
//! come online. The relay never sees a key; a blob is opaque bytes under a
//! random id that only the sender and the recipients learn.
//!
//! With a data directory each blob is one file under `blobs/`, written as
//! `<id>.part` while it uploads and renamed when complete; a blob's age is
//! its file's modification time, so nothing else needs persisting.
//! Without one (tests) blobs live in memory.

use hearth_proto::{BlobId, ErrorCode, IdentityKey, blob_chunk_len, blob_chunks};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Uploads one identity may have in progress at once.
const UPLOADS_PER_IDENTITY: usize = 4;
/// An upload with no chunk for this long is abandoned.
const UPLOAD_IDLE_MS: u64 = 10 * 60 * 1000;
const DAY_MS: u64 = 24 * 3600 * 1000;

#[derive(Debug, Clone)]
pub struct BlobLimits {
    /// Largest blob.
    pub max_size: u64,
    /// All blobs together, uploads in progress included.
    pub max_total: u64,
    /// How long a blob is kept.
    pub ttl: Duration,
    /// Bytes one identity may upload per day (UTC).
    pub daily_per_identity: u64,
}

impl BlobLimits {
    /// The limits in the units an operator sets them in: the largest file
    /// in MiB (sealed, so a little more; never above the protocol's
    /// [`MAX_BLOB`](hearth_proto::MAX_BLOB)), the storage in GiB, the
    /// lifetime in days and the daily upload per identity in MiB.
    pub fn new(max_mib: u64, storage_gib: u64, ttl_days: u64, daily_mib: u64) -> Self {
        Self {
            max_size: (max_mib << 20)
                .saturating_add(64 << 10)
                .min(hearth_proto::MAX_BLOB),
            max_total: storage_gib << 30,
            ttl: Duration::from_secs(ttl_days * 24 * 3600),
            daily_per_identity: daily_mib << 20,
        }
    }
}

impl Default for BlobLimits {
    fn default() -> Self {
        Self::new(100, 10, 30, 1024)
    }
}

struct Stored {
    size: u64,
    created: u64,
    /// The content, without a data directory.
    data: Option<Arc<Vec<u8>>>,
}

struct Upload {
    owner: IdentityKey,
    size: u64,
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
    /// Bytes of the stored blobs plus the full size of the uploads.
    used: u64,
    daily: HashMap<IdentityKey, (u64, u64)>,
}

pub struct Blobs {
    dir: Option<PathBuf>,
    pub limits: BlobLimits,
    st: Mutex<State>,
}

fn hex(id: &BlobId) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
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
    match tokio::task::spawn_blocking(f).await {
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
    pub fn memory(limits: BlobLimits) -> Self {
        Self {
            dir: None,
            limits,
            st: Mutex::default(),
        }
    }

    /// Blobs under `<data>/blobs`: complete ones are kept (their age from
    /// the file time), unfinished uploads are deleted.
    pub fn open(data: &Path, limits: BlobLimits) -> std::io::Result<Self> {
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
            limits,
            st: Mutex::new(st),
        })
    }

    fn path(&self, id: &BlobId, part: bool) -> Option<PathBuf> {
        let name = if part {
            format!("{}.part", hex(id))
        } else {
            hex(id)
        };
        self.dir.as_ref().map(|d| d.join(name))
    }

    /// Reserve a blob of `size` bytes for `owner`.
    pub fn create(&self, owner: IdentityKey, size: u64, now: u64) -> Result<BlobId, ErrorCode> {
        if size == 0 || size > self.limits.max_size {
            return Err(ErrorCode::TooLarge);
        }
        let mut st = self.st.lock();
        if st.uploads.values().filter(|u| u.owner == owner).count() >= UPLOADS_PER_IDENTITY {
            return Err(ErrorCode::RateLimited);
        }
        if st.used + size > self.limits.max_total {
            return Err(ErrorCode::QuotaExceeded);
        }
        let day = now / DAY_MS;
        let daily = st.daily.entry(owner).or_insert((day, 0));
        if daily.0 != day {
            *daily = (day, 0);
        }
        if daily.1 + size > self.limits.daily_per_identity {
            return Err(ErrorCode::QuotaExceeded);
        }
        daily.1 += size;
        st.used += size;
        let mut id: BlobId = [0; 16];
        aws_lc_rs::rand::fill(&mut id).map_err(|_| ErrorCode::Internal)?;
        st.uploads.insert(
            id,
            Upload {
                owner,
                size,
                next: 0,
                touched: now,
                writing: false,
                data: Vec::new(),
            },
        );
        Ok(id)
    }

    /// Store chunk `index` of `owner`'s upload `id`.
    pub async fn put(
        &self,
        owner: IdentityKey,
        id: BlobId,
        index: u32,
        data: Vec<u8>,
        now: u64,
    ) -> Result<(), ErrorCode> {
        let path = {
            let mut st = self.st.lock();
            let Some(u) = st.uploads.get_mut(&id).filter(|u| u.owner == owner) else {
                // the last chunk again, after the blob completed
                return if st.stored.contains_key(&id) {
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
        let offset = u64::from(index) * hearth_proto::BLOB_CHUNK as u64;
        let written = blocking(move || {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .open(&path)?;
            f.seek(SeekFrom::Start(offset))?;
            f.write_all(&data)
        })
        .await;
        let last = {
            let mut st = self.st.lock();
            let u = st.uploads.get_mut(&id);
            let last = u.as_ref().map(|u| index + 1 == blob_chunks(u.size));
            if let Some(u) = u {
                u.writing = false;
            }
            last
        };
        written?;
        // expired meanwhile
        let last = last.ok_or(ErrorCode::NotFound)?;
        if last {
            // under its final name before anyone can ask for it
            let (part, full) = (self.path(&id, true), self.path(&id, false));
            if let (Some(part), Some(full)) = (part, full) {
                blocking(move || std::fs::rename(part, full)).await?;
            }
        }
        self.advance(&mut self.st.lock(), id, now)
    }

    /// One more chunk of upload `id` arrived; complete it after the last.
    fn advance(&self, st: &mut State, id: BlobId, now: u64) -> Result<(), ErrorCode> {
        let u = st.uploads.get_mut(&id).ok_or(ErrorCode::NotFound)?;
        u.next += 1;
        u.touched = now;
        if u.next == blob_chunks(u.size) {
            let u = st.uploads.remove(&id).unwrap();
            st.stored.insert(
                id,
                Stored {
                    size: u.size,
                    created: now,
                    data: self.dir.is_none().then(|| Arc::new(u.data)),
                },
            );
        }
        Ok(())
    }

    /// Chunk `index` of complete blob `id`.
    pub async fn get(&self, id: BlobId, index: u32) -> Result<Vec<u8>, ErrorCode> {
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

    /// Drop expired blobs and abandoned uploads.
    pub async fn expire(&self, now: u64) {
        let ttl = self.limits.ttl.as_millis() as u64;
        let mut files = Vec::new();
        {
            let mut st = self.st.lock();
            let old: Vec<BlobId> = st
                .stored
                .iter()
                .filter(|(_, s)| now.saturating_sub(s.created) > ttl)
                .map(|(id, _)| *id)
                .collect();
            for id in old {
                let s = st.stored.remove(&id).unwrap();
                st.used -= s.size;
                files.extend(self.path(&id, false));
            }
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
            let today = now / DAY_MS;
            st.daily.retain(|_, (day, _)| *day == today);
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

    const ALICE: IdentityKey = [1; 32];
    const BOB: IdentityKey = [2; 32];
    const T0: u64 = 1_800_000_000_000;

    fn content(size: usize) -> Vec<u8> {
        (0..size).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn limits_are_set_in_operator_units() {
        let l = BlobLimits::new(1, 2, 3, 4);
        assert_eq!(l.max_size, (1 << 20) + (64 << 10), "a sealed 1 MiB file");
        assert_eq!(l.max_total, 2 << 30);
        assert_eq!(l.ttl, Duration::from_secs(3 * 86_400));
        assert_eq!(l.daily_per_identity, 4 << 20);
        let d = BlobLimits::default();
        assert_eq!(d.max_size, hearth_proto::MAX_BLOB, "a sealed 100 MiB file");
        assert_eq!(
            BlobLimits::new(1000, 0, 0, 0).max_size,
            hearth_proto::MAX_BLOB
        );
        assert_eq!((d.max_total, d.daily_per_identity), (10 << 30, 1 << 30));
    }

    async fn upload(b: &Blobs, owner: IdentityKey, data: &[u8], now: u64) -> BlobId {
        let id = b.create(owner, data.len() as u64, now).unwrap();
        for (i, c) in data.chunks(BLOB_CHUNK).enumerate() {
            b.put(owner, id, i as u32, c.to_vec(), now).await.unwrap();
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
        let id = upload(b, ALICE, &data, T0).await;
        assert_eq!(download(b, id, data.len()).await, data);
        assert_eq!(b.stored(), (1, data.len() as u64));
        assert_eq!(b.get(id, 3).await, Err(ErrorCode::BadRequest));
        assert_eq!(b.get([9; 16], 0).await, Err(ErrorCode::NotFound));
    }

    #[tokio::test]
    async fn memory_round_trip() {
        round_trip(&Blobs::memory(BlobLimits::default())).await;
    }

    #[tokio::test]
    async fn disk_round_trip_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("hearth-blobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let b = Blobs::open(&dir, BlobLimits::default()).unwrap();
        round_trip(&b).await;
        // an unfinished upload is not kept across a restart
        let unfinished = b.create(BOB, 2 * BLOB_CHUNK as u64, T0).unwrap();
        b.put(BOB, unfinished, 0, vec![0; BLOB_CHUNK], T0)
            .await
            .unwrap();
        let data = content(2 * BLOB_CHUNK + 10);
        let reopened = Blobs::open(&dir, BlobLimits::default()).unwrap();
        assert_eq!(reopened.stored(), (1, data.len() as u64));
        let ids: Vec<BlobId> = reopened.st.lock().stored.keys().copied().collect();
        assert_eq!(download(&reopened, ids[0], data.len()).await, data);
        assert_eq!(std::fs::read_dir(dir.join("blobs")).unwrap().count(), 1);
        // expiry deletes the file
        reopened
            .expire(hearth_proto::now_millis() + 31 * DAY_MS)
            .await;
        assert_eq!(reopened.stored(), (0, 0));
        assert_eq!(std::fs::read_dir(dir.join("blobs")).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn uploads_are_checked() {
        let b = Blobs::memory(BlobLimits::default());
        assert_eq!(b.create(ALICE, 0, T0), Err(ErrorCode::TooLarge));
        assert_eq!(
            b.create(ALICE, hearth_proto::MAX_BLOB + 1, T0),
            Err(ErrorCode::TooLarge)
        );
        assert!(b.create(ALICE, hearth_proto::MAX_BLOB, T0).is_ok());
        let id = b.create(ALICE, BLOB_CHUNK as u64 + 1, T0).unwrap();
        // someone else's upload
        assert_eq!(
            b.put(BOB, id, 0, vec![0; BLOB_CHUNK], T0).await,
            Err(ErrorCode::NotFound)
        );
        // out of order, or the wrong length
        assert_eq!(
            b.put(ALICE, id, 1, vec![0; 1], T0).await,
            Err(ErrorCode::BadRequest)
        );
        assert_eq!(
            b.put(ALICE, id, 0, vec![0; BLOB_CHUNK - 1], T0).await,
            Err(ErrorCode::BadRequest)
        );
        // not downloadable before it is complete
        b.put(ALICE, id, 0, vec![0; BLOB_CHUNK], T0).await.unwrap();
        assert_eq!(b.get(id, 0).await, Err(ErrorCode::NotFound));
        // a chunk sent again is acknowledged again, before and after completion
        b.put(ALICE, id, 0, vec![0; BLOB_CHUNK], T0).await.unwrap();
        b.put(ALICE, id, 1, vec![7], T0).await.unwrap();
        b.put(ALICE, id, 1, vec![7], T0).await.unwrap();
        assert_eq!(b.get(id, 1).await.unwrap(), vec![7]);
        assert_eq!(
            b.put(ALICE, id, 2, vec![7], T0).await,
            Ok(()),
            "complete: acknowledged"
        );
    }

    #[tokio::test]
    async fn quotas() {
        let b = Blobs::memory(BlobLimits {
            max_size: 1000,
            max_total: 2500,
            ttl: Duration::from_secs(60),
            daily_per_identity: 1500,
        });
        let a1 = b.create(ALICE, 1000, T0).unwrap();
        assert!(b.create(ALICE, 500, T0).is_ok());
        assert_eq!(b.create(ALICE, 1, T0), Err(ErrorCode::QuotaExceeded));
        // the next day the identity may upload again, within the total
        let tomorrow = T0 + DAY_MS;
        assert!(b.create(ALICE, 1000, tomorrow).is_ok());
        assert_eq!(b.create(BOB, 1, tomorrow), Err(ErrorCode::QuotaExceeded));
        // abandoned uploads free their space
        b.expire(tomorrow + UPLOAD_IDLE_MS + 1).await;
        assert!(b.st.lock().uploads.is_empty());
        assert_eq!(b.st.lock().used, 0);
        assert_eq!(
            b.put(ALICE, a1, 0, vec![0; 1000], T0).await,
            Err(ErrorCode::NotFound)
        );
        // at most a few uploads at once
        let b = Blobs::memory(BlobLimits::default());
        for _ in 0..UPLOADS_PER_IDENTITY {
            b.create(ALICE, 10, T0).unwrap();
        }
        assert_eq!(b.create(ALICE, 10, T0), Err(ErrorCode::RateLimited));
        assert!(b.create(BOB, 10, T0).is_ok());
    }

    #[tokio::test]
    async fn blobs_expire_after_their_ttl() {
        let b = Blobs::memory(BlobLimits {
            ttl: Duration::from_secs(60),
            ..BlobLimits::default()
        });
        let id = upload(&b, ALICE, &[1, 2, 3], T0).await;
        b.expire(T0 + 60_000).await;
        assert!(b.get(id, 0).await.is_ok());
        b.expire(T0 + 60_001).await;
        assert_eq!(b.get(id, 0).await, Err(ErrorCode::NotFound));
        assert_eq!(b.st.lock().used, 0);
    }

    #[tokio::test]
    async fn idle_uploads_and_old_daily_counts_are_dropped() {
        let b = Blobs::memory(BlobLimits::default());
        let kept = upload(&b, BOB, &[1, 2, 3], T0).await;
        let idle = b.create(ALICE, 700, T0).unwrap();
        // ten minutes without a chunk: still there, then dropped
        b.expire(T0 + 600_000).await;
        assert!(b.st.lock().uploads.contains_key(&idle));
        let fresh = b.create(ALICE, 100, T0 + 600_000).unwrap();
        b.expire(T0 + 600_001).await;
        {
            let st = b.st.lock();
            assert!(!st.uploads.contains_key(&idle));
            assert!(st.uploads.contains_key(&fresh), "a recent upload stays");
            assert_eq!(st.used, 3 + 100, "the idle upload's bytes are freed");
            // today's count is kept: it is what the quota is checked against
            assert_eq!(st.daily.get(&ALICE), Some(&(T0 / DAY_MS, 800)));
        }
        assert!(b.get(kept, 0).await.is_ok());
        // the next day, yesterday's counts go
        b.expire((T0 / DAY_MS + 1) * DAY_MS).await;
        assert!(b.st.lock().daily.is_empty());
    }

    #[test]
    fn ids_round_trip_through_file_names() {
        let id: BlobId = core::array::from_fn(|i| i as u8 * 17);
        assert_eq!(parse_hex(&hex(&id)), Some(id));
        assert_eq!(parse_hex("zz"), None);
        assert_eq!(parse_hex(&format!("{}.part", hex(&id))), None);
    }
}
