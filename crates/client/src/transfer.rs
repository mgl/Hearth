//! File transfers with the relay's blob store.
//!
//! A file is sealed chunk by chunk with [`FileCipher`] under a fresh random
//! key and uploaded as an opaque blob; the key, the blob id and what the UI
//! shows (name, type, size, image dimensions) travel in the end-to-end
//! encrypted message that announces the file. Up to [`WINDOW`] chunk
//! requests are in flight at once. A dropped connection resumes where the
//! relay stopped acknowledging; an upload the relay forgot (restart without
//! a data directory, idle timeout) starts over.
//!
//! Each transfer runs as its own task, outside the engine actor, and reports
//! back through [`Internal`]. Files the user sent or opened are kept in
//! memory (bounded) and, on the desktop, sealed on disk in `files/` next to
//! the state so they open without the network and outlive the relay's
//! retention.

use crate::api::{AttachmentView, ConvId, Event, MsgId};
use crate::content::FileRef;
use crate::engine::Internal;
use crate::net::Net;
use crate::rt::{self, Instant};
use hearth_crypto::file::{FileCipher, chunk_range, sealed_size};
use hearth_proto::{BlobId, ClientMsg, ErrorCode, ServerMsg};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Chunk requests in flight per transfer: 512 KiB, enough to fill the
/// relay's per-connection rate at a 60 ms round trip.
pub const WINDOW: usize = 8;
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// A transfer that makes no progress for this long fails.
const GIVE_UP: Duration = Duration::from_secs(600);
/// Plaintext kept in memory for files sent or opened.
const MEMORY_CACHE: usize = 128 << 20;
/// Sealed files kept on disk (desktop).
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const DISK_CACHE: u64 = 2 << 30;
const PROGRESS_EVERY: Duration = Duration::from_millis(150);
/// Longest voice message (`hearth_voice::note::MAX_MS`).
pub(crate) const MAX_VOICE_MS: u32 = 10 * 60 * 1000;

/// Request ids of transfers have the top bit set; the engine's own (which
/// are persisted with the outbox) never do.
static NEXT_REQ: AtomicU32 = AtomicU32::new(0);

fn next_req() -> u32 {
    NEXT_REQ.fetch_add(1, Ordering::Relaxed) | 0x8000_0000
}

/// The media type and, for images, the dimensions of a file.
pub fn sniff(name: &str, data: &[u8]) -> (String, Option<(u32, u32)>) {
    use imagesize::ImageType;
    let image = match imagesize::image_type(data) {
        Ok(ImageType::Png) => Some("image/png"),
        Ok(ImageType::Jpeg) => Some("image/jpeg"),
        Ok(ImageType::Gif) => Some("image/gif"),
        Ok(ImageType::Webp) => Some("image/webp"),
        Ok(ImageType::Bmp) => Some("image/bmp"),
        _ => None,
    };
    if let Some(mime) = image {
        let dims = imagesize::blob_size(data).ok().and_then(|s| {
            let (w, h) = (u32::try_from(s.width).ok()?, u32::try_from(s.height).ok()?);
            (w > 0 && h > 0).then_some((w, h))
        });
        return (mime.into(), dims);
    }
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let mime = match ext.as_str() {
        "txt" | "log" | "md" => "text/plain",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "json" => "application/json",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    };
    (mime.into(), None)
}

/// Characters that reorder text: a name like `gpj.exe` behind U+202E
/// would display as `exe.jpg`.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// A file name without directories, control or bidirectional characters.
pub fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let n: String = base
        .chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
        .take(120)
        .collect::<String>()
        .trim()
        .trim_start_matches('.')
        .to_string();
    if n.is_empty() { "file".into() } else { n }
}

/// The attachment of a received message, or `None` when it is unusable.
pub fn accept(mut f: FileRef) -> Option<(FileRef, AttachmentView)> {
    if f.size > hearth_crypto::file::MAX_FILE {
        return None;
    }
    f.name = clean_name(&f.name);
    let mime = f.mime.trim().to_ascii_lowercase();
    f.mime =
        if mime.len() <= 100 && mime.contains('/') && mime.bytes().all(|b| b.is_ascii_graphic()) {
            mime
        } else {
            "application/octet-stream".into()
        };
    f.dims = f
        .dims
        .filter(|&(w, h)| (1..=65_535).contains(&w) && (1..=65_535).contains(&h));
    // only a voice message has a length, and at most ten minutes
    f.duration_ms = f
        .duration_ms
        .filter(|&ms| f.mime == "audio/ogg" && ms <= MAX_VOICE_MS);
    let view = view(&f);
    Some((f, view))
}

pub fn view(f: &FileRef) -> AttachmentView {
    AttachmentView {
        name: f.name.clone(),
        mime: f.mime.clone(),
        size: f.size,
        dims: f.dims,
        duration_ms: f.duration_ms,
    }
}

/// Reports progress to the UI at most every [`PROGRESS_EVERY`].
struct Progress {
    events: async_channel::Sender<Event>,
    conv: ConvId,
    id: MsgId,
    total: u64,
    last: Option<Instant>,
}

impl Progress {
    fn report(&mut self, done: u64) {
        let now = Instant::now();
        if done < self.total && self.last.is_some_and(|t| now - t < PROGRESS_EVERY) {
            return;
        }
        self.last = Some(now);
        let _ = self.events.try_send(Event::Transfer {
            conv: self.conv,
            id: self.id,
            done,
            total: self.total,
        });
    }
}

/// Waits between retries, longer each time; fails once nothing moved for
/// [`GIVE_UP`].
struct Backoff {
    tries: u32,
    progress: Instant,
}

impl Backoff {
    fn new() -> Self {
        Self {
            tries: 0,
            progress: Instant::now(),
        }
    }

    fn moved(&mut self) {
        self.tries = 0;
        self.progress = Instant::now();
    }

    async fn wait(&mut self) -> Result<(), String> {
        if self.progress.elapsed() > GIVE_UP {
            return Err("The relay is unreachable.".into());
        }
        let ms = (500u64 << self.tries.min(5)).min(10_000);
        self.tries += 1;
        rt::sleep(Duration::from_millis(ms)).await;
        Ok(())
    }
}

/// Requests in flight, in the order they were sent.
struct Window<'a> {
    net: &'a Net,
    q: VecDeque<(u32, u32, oneshot::Receiver<ServerMsg>)>,
}

enum Reply {
    Ok(ServerMsg),
    /// Offline, timed out or refused for a transient reason: retry.
    Retry,
}

impl<'a> Window<'a> {
    fn new(net: &'a Net) -> Self {
        Self {
            net,
            q: VecDeque::new(),
        }
    }

    fn full(&self) -> bool {
        self.q.len() >= WINDOW
    }

    /// Send a request for chunk `index`; false when offline.
    fn push(&mut self, index: u32, msg: impl FnOnce(u32) -> ClientMsg) -> bool {
        let req = next_req();
        match self.net.begin(req, msg(req)) {
            Some(rx) => {
                self.q.push_back((index, req, rx));
                true
            }
            None => false,
        }
    }

    /// The reply to the oldest request, with its chunk index.
    async fn next(&mut self) -> Option<(u32, Reply)> {
        let (index, req, rx) = self.q.pop_front()?;
        let r = match rt::timeout(RESPONSE_TIMEOUT, rx).await {
            Ok(Ok(m)) => Reply::Ok(m),
            _ => {
                self.net.forget(req);
                Reply::Retry
            }
        };
        Some((index, r))
    }

    fn clear(&mut self) {
        for (_, req, _) in self.q.drain(..) {
            self.net.forget(req);
        }
    }
}

impl Drop for Window<'_> {
    fn drop(&mut self) {
        self.clear();
    }
}

fn refusal(code: ErrorCode) -> Option<String> {
    match code {
        ErrorCode::TooLarge => Some("The file is too large for this relay.".into()),
        ErrorCode::QuotaExceeded => {
            Some("The relay's storage for files is full; try later.".into())
        }
        _ => None,
    }
}

/// Seal and upload a file; returns the blob that holds it.
async fn upload(
    net: &Net,
    key: &[u8; 32],
    data: &[u8],
    progress: &mut Progress,
) -> Result<BlobId, String> {
    let size = data.len() as u64;
    let cipher = FileCipher::new(key, size);
    let count = cipher.chunks();
    let mut backoff = Backoff::new();
    'create: loop {
        let req = next_req();
        let blob = match net
            .request(
                req,
                ClientMsg::BlobCreate {
                    req,
                    size: sealed_size(size),
                },
                RESPONSE_TIMEOUT,
            )
            .await
        {
            Some(ServerMsg::BlobCreated { blob, .. }) => blob,
            Some(ServerMsg::Error { code, .. }) if refusal(code).is_some() => {
                return Err(refusal(code).unwrap());
            }
            _ => {
                backoff.wait().await?;
                continue;
            }
        };
        let mut acked = 0u32;
        loop {
            let mut w = Window::new(net);
            let mut next = acked;
            let restart = loop {
                while !w.full() && next < count {
                    let chunk = cipher.seal(next, &data[chunk_range(size, next)]);
                    if !w.push(next, |req| ClientMsg::BlobPut {
                        req,
                        blob,
                        index: next,
                        data: chunk,
                    }) {
                        break;
                    }
                    next += 1;
                }
                let Some((index, reply)) = w.next().await else {
                    break false; // offline
                };
                match reply {
                    Reply::Ok(ServerMsg::BlobStored { .. }) => {
                        acked = index + 1;
                        backoff.moved();
                        progress.report(u64::from(acked) * size / u64::from(count));
                        if acked == count {
                            return Ok(blob);
                        }
                    }
                    Reply::Ok(ServerMsg::Error {
                        code: ErrorCode::NotFound,
                        ..
                    }) => break true,
                    Reply::Ok(ServerMsg::Error { code, .. }) if refusal(code).is_some() => {
                        return Err(refusal(code).unwrap());
                    }
                    _ => break false,
                }
            };
            drop(w);
            if restart {
                continue 'create;
            }
            backoff.wait().await?;
        }
    }
}

/// Download and open a file.
async fn download(net: &Net, f: &FileRef, progress: &mut Progress) -> Result<Vec<u8>, String> {
    let cipher = FileCipher::new(&f.key, f.size);
    let count = cipher.chunks();
    let mut out = Vec::with_capacity(f.size as usize);
    let mut got = 0u32;
    let mut backoff = Backoff::new();
    loop {
        let mut w = Window::new(net);
        let mut next = got;
        loop {
            while !w.full() && next < count {
                if !w.push(next, |req| ClientMsg::BlobGet {
                    req,
                    blob: f.blob,
                    index: next,
                }) {
                    break;
                }
                next += 1;
            }
            let Some((index, reply)) = w.next().await else {
                break;
            };
            match reply {
                Reply::Ok(ServerMsg::BlobData { data, .. }) => {
                    let plain = cipher
                        .open(index, &data)
                        .ok()
                        .filter(|p| p.len() == chunk_range(f.size, index).len())
                        .ok_or("The file is damaged.")?;
                    out.extend_from_slice(&plain);
                    got = index + 1;
                    backoff.moved();
                    progress.report(out.len() as u64);
                    if got == count {
                        return Ok(out);
                    }
                }
                Reply::Ok(ServerMsg::Error {
                    code: ErrorCode::NotFound,
                    ..
                }) => return Err("The file is no longer on the relay.".into()),
                _ => break,
            }
        }
        drop(w);
        backoff.wait().await?;
    }
}

/// Start uploading; the result comes as [`Internal::Uploaded`].
pub fn spawn_upload(
    net: Arc<Net>,
    events: async_channel::Sender<Event>,
    tx: mpsc::UnboundedSender<Internal>,
    conv: ConvId,
    id: MsgId,
    key: [u8; 32],
    data: Arc<Vec<u8>>,
) -> rt::Task {
    rt::spawn(async move {
        let mut p = Progress {
            events,
            conv,
            id,
            total: data.len() as u64,
            last: None,
        };
        let r = upload(&net, &key, &data, &mut p).await;
        let _ = tx.send(Internal::Uploaded { id, result: r });
    })
}

/// Start fetching a file: from the disk cache, else from the relay; the
/// result comes as [`Internal::Fetched`].
pub fn spawn_download(
    net: Arc<Net>,
    events: async_channel::Sender<Event>,
    tx: mpsc::UnboundedSender<Internal>,
    disk: Option<std::path::PathBuf>,
    conv: ConvId,
    id: MsgId,
    file: FileRef,
) -> rt::Task {
    rt::spawn(async move {
        if let Some(data) = disk::read(disk, file.clone()).await {
            let _ = tx.send(Internal::Fetched {
                conv,
                id,
                blob: file.blob,
                result: Ok(data),
                from_disk: true,
            });
            return;
        }
        let mut p = Progress {
            events,
            conv,
            id,
            total: file.size,
            last: None,
        };
        let r = download(&net, &file, &mut p).await;
        let _ = tx.send(Internal::Fetched {
            conv,
            id,
            blob: file.blob,
            result: r,
            from_disk: false,
        });
    })
}

/// Plaintext of recent files, most recent last.
#[derive(Default)]
pub struct MemoryCache {
    files: VecDeque<(BlobId, Arc<Vec<u8>>)>,
    bytes: usize,
}

impl MemoryCache {
    pub fn get(&mut self, blob: &BlobId) -> Option<Arc<Vec<u8>>> {
        let i = self.files.iter().position(|(b, _)| b == blob)?;
        let e = self.files.remove(i)?;
        let data = e.1.clone();
        self.files.push_back(e);
        Some(data)
    }

    pub fn put(&mut self, blob: BlobId, data: Arc<Vec<u8>>) {
        if self.get(&blob).is_some() || data.len() > MEMORY_CACHE / 2 {
            return;
        }
        self.bytes += data.len();
        self.files.push_back((blob, data));
        while self.bytes > MEMORY_CACHE {
            let Some((_, d)) = self.files.pop_front() else {
                break;
            };
            self.bytes -= d.len();
        }
    }
}

/// Sealed copies of files on disk (desktop). Files are named after their
/// blob and sealed with their own key, so the cache is as private as the
/// relay's copy; the keys stay in the encrypted state.
pub mod disk {
    use super::*;
    use std::path::PathBuf;

    #[cfg(not(target_arch = "wasm32"))]
    fn hex(b: &BlobId) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn path(dir: &std::path::Path, blob: &BlobId) -> PathBuf {
        dir.join(hex(blob))
    }

    pub async fn read(dir: Option<PathBuf>, f: FileRef) -> Option<Vec<u8>> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let dir = dir?;
            tokio::task::spawn_blocking(move || {
                let sealed = std::fs::read(path(&dir, &f.blob)).ok()?;
                FileCipher::new(&f.key, f.size)
                    .open_all(&sealed, f.size)
                    .ok()
            })
            .await
            .ok()
            .flatten()
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (dir, f);
            None
        }
    }

    /// Seal and store a file, in the background.
    pub fn write(dir: Option<PathBuf>, f: FileRef, data: Arc<Vec<u8>>) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(dir) = dir {
            tokio::task::spawn_blocking(move || {
                let sealed = FileCipher::new(&f.key, f.size).seal_all(&data);
                let p = path(&dir, &f.blob);
                let tmp = p.with_extension("tmp");
                let r = std::fs::create_dir_all(&dir)
                    .and_then(|()| std::fs::write(&tmp, &sealed))
                    .and_then(|()| std::fs::rename(&tmp, &p));
                if let Err(e) = r {
                    tracing::debug!("could not cache a file: {e}");
                    let _ = std::fs::remove_file(&tmp);
                }
            });
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (dir, f, data);
    }

    /// Delete cached files no message refers to any more, then the oldest
    /// ones beyond [`DISK_CACHE`].
    pub fn prune(dir: Option<PathBuf>, keep: std::collections::HashSet<BlobId>) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(dir) = dir {
            tokio::task::spawn_blocking(move || {
                let Ok(rd) = std::fs::read_dir(&dir) else {
                    return;
                };
                let keep: std::collections::HashSet<String> = keep.iter().map(hex).collect();
                let mut kept = Vec::new();
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let Ok(meta) = e.metadata() else { continue };
                    if keep.contains(&name) {
                        kept.push((meta.modified().ok(), meta.len(), e.path()));
                    } else {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
                kept.sort_by_key(|k| std::cmp::Reverse(k.0));
                let mut total = 0u64;
                for (_, len, p) in kept {
                    total += len;
                    if total > DISK_CACHE {
                        let _ = std::fs::remove_file(p);
                    }
                }
            });
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (dir, keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_images_and_extensions() {
        // 1x1 PNG header
        let png = [
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0,
            0, 0, 3, 0, 0, 0, 2, 8, 6, 0, 0, 0,
        ];
        assert_eq!(sniff("x.bin", &png), ("image/png".into(), Some((3, 2))));
        assert_eq!(
            sniff("Notes.PDF", b"%PDF-1.7"),
            ("application/pdf".into(), None)
        );
        assert_eq!(
            sniff("noext", b"hello"),
            ("application/octet-stream".into(), None)
        );
    }

    #[test]
    fn names_lose_directories_and_controls() {
        assert_eq!(clean_name("../../etc/passwd"), "passwd");
        assert_eq!(clean_name("C:\\Users\\a\\photo.jpg"), "photo.jpg");
        assert_eq!(clean_name("a\u{0}b\nc.txt"), "abc.txt");
        assert_eq!(clean_name(".hidden"), "hidden");
        assert_eq!(clean_name("cod\u{202e}gpj.exe"), "codgpj.exe");
        assert_eq!(clean_name("///"), "file");
        assert_eq!(clean_name(&"x".repeat(500)).len(), 120);
    }

    #[test]
    fn accept_sanitises_received_files() {
        let f = FileRef {
            blob: [1; 16],
            key: [2; 32],
            size: 10,
            name: "dir/evil\u{202e}.png".into(),
            mime: "IMAGE/PNG".into(),
            dims: Some((0, 5)),
            duration_ms: Some(1000),
        };
        let (f, v) = accept(f).unwrap();
        assert_eq!(f.duration_ms, None, "an image has no length");
        assert_eq!(f.name, "evil.png");
        assert_eq!(v.mime, "image/png");
        assert_eq!(v.dims, None);
        let bad = FileRef {
            mime: "text/html; <script>".into(),
            ..f.clone()
        };
        assert_eq!(accept(bad).unwrap().0.mime, "application/octet-stream");
        let huge = FileRef {
            size: hearth_crypto::file::MAX_FILE + 1,
            ..f
        };
        assert!(accept(huge).is_none());
    }

    #[test]
    fn only_voice_messages_have_a_length_of_ten_minutes_at_most() {
        let voice = FileRef {
            blob: [1; 16],
            key: [2; 32],
            size: 10,
            name: "Voice message.ogg".into(),
            mime: "audio/ogg".into(),
            dims: None,
            duration_ms: Some(600_000),
        };
        let (_, v) = accept(voice.clone()).unwrap();
        assert!(v.is_voice());
        assert_eq!(v.duration_ms, Some(600_000));
        let long = FileRef {
            duration_ms: Some(600_001),
            ..voice.clone()
        };
        assert!(!accept(long).unwrap().1.is_voice());
        let not_audio = FileRef {
            mime: "application/pdf".into(),
            ..voice
        };
        assert_eq!(accept(not_audio).unwrap().1.duration_ms, None);
    }

    #[test]
    fn memory_cache_is_bounded_and_recent_first() {
        let mut c = MemoryCache::default();
        let big = Arc::new(vec![0u8; MEMORY_CACHE / 3]);
        c.put([1; 16], big.clone());
        c.put([2; 16], big.clone());
        assert!(c.get(&[1; 16]).is_some()); // 1 is now the most recent
        c.put([3; 16], big.clone());
        c.put([4; 16], big);
        // the least recently used went first
        assert!(c.get(&[2; 16]).is_none());
        assert!(c.get(&[1; 16]).is_some());
        assert!(c.get(&[3; 16]).is_some() && c.get(&[4; 16]).is_some());
        // too large to keep
        c.put([5; 16], Arc::new(vec![0u8; MEMORY_CACHE / 2 + 1]));
        assert!(c.get(&[5; 16]).is_none());
        assert!(c.bytes <= MEMORY_CACHE);
    }

    #[test]
    fn transfer_requests_never_collide_with_the_engine() {
        for _ in 0..3 {
            assert!(next_req() & 0x8000_0000 != 0);
        }
    }
}
