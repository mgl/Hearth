//! File transfers with the relay's blob store.
//!
//! A file is sealed chunk by chunk with [`FileCipher`] under a fresh random
//! key and uploaded as an opaque blob; the key, the blob id and what the UI
//! shows (name, type, size, image dimensions) travel in the end-to-end
//! encrypted message that announces the file. Up to [`WINDOW`] chunk
//! requests are in flight at once. A dropped connection resumes where the
//! relay stopped acknowledging; an upload the relay forgot (restart without
//! a data directory, idle timeout) starts over. Both ways, files go over the
//! anonymous session; tokens pay for uploads ([`Wallet`]).
//!
//! Each transfer runs as its own task, outside the engine actor, and reports
//! back through [`Internal`]. Files the user sent or opened are kept in
//! memory (bounded) and, on the desktop, sealed on disk in `files/` next to
//! the state so they open without the network and outlive the relay's
//! retention.

use crate::api::{AttachmentView, ConvId, Event, MAX_FILE, MsgId};
use crate::content::FileRef;
use crate::engine::Internal;
use crate::net::Net;
use crate::rt::{self, Clock, Instant};
use crate::wallet::{Short, Wallet};
use hearth_crypto::file::{FileCipher, chunk_range, sealed_size};
use hearth_crypto::prims::random;
use hearth_proto::{BlobId, ClientMsg, ErrorCode, ServerMsg, blob_tokens};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Chunk requests in flight per transfer: 512 KiB, enough to fill the
/// relay's per-connection rate at a 60 ms round trip.
pub const WINDOW: usize = 8;
pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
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

pub fn next_req() -> u32 {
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
        .collect();
    let n = n
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end();
    if n.is_empty() { "file" } else { n }.into()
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
    /// Of a transfer that no conversation shows.
    fn untold(total: u64) -> Self {
        Self {
            events: async_channel::bounded(1).0, // nobody receives
            conv: ConvId::Direct([0; 32]),
            id: [0; 16],
            total,
            last: None,
        }
    }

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
    progress: Clock,
}

impl Backoff {
    fn new() -> Self {
        Self {
            tries: 0,
            progress: Clock::now(),
        }
    }

    fn moved(&mut self) {
        self.tries = 0;
        self.progress = Clock::now();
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
    wallet: &Wallet,
    key: &[u8; 32],
    data: &[u8],
    progress: &mut Progress,
) -> Result<BlobId, String> {
    let size = data.len() as u64;
    let cipher = FileCipher::new(key, size);
    let count = cipher.chunks();
    let net = &*wallet.anon;
    let mut backoff = Backoff::new();
    'create: loop {
        let size_sealed = sealed_size(size);
        let tokens = match wallet.take(blob_tokens(size_sealed)).await {
            Ok(tokens) => tokens,
            Err(Short::Today) => {
                return Err("You sent as much as this relay allows in a day.".into());
            }
            Err(Short::Now) => {
                backoff.wait().await?;
                continue;
            }
        };
        let req = next_req();
        let create = ClientMsg::BlobCreate {
            req,
            size: size_sealed,
            tokens: tokens.clone(),
        };
        let blob = match net.request(req, create, RESPONSE_TIMEOUT).await {
            Some(ServerMsg::BlobCreated { blob, .. }) => blob,
            Some(ServerMsg::Error { code, .. }) if refusal(code).is_some() => {
                wallet.put_back(tokens);
                return Err(refusal(code).unwrap());
            }
            reply => {
                if let Some(ServerMsg::Error { code, .. }) = reply
                    && code == ErrorCode::BadToken
                {
                    wallet.clear();
                }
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

/// Seal `data` for another of our devices and leave it on the relay.
pub async fn give(wallet: &Wallet, data: Vec<u8>) -> Result<FileRef, String> {
    let (key, size) = (random(), data.len() as u64);
    let blob = upload(wallet, &key, &data, &mut Progress::untold(size)).await?;
    Ok(FileRef {
        blob,
        key,
        size,
        name: String::new(),
        mime: String::new(),
        dims: None,
        duration_ms: None,
    })
}

/// Fetch what another of our devices left ([`give`]).
pub async fn take(net: &Net, f: &FileRef) -> Result<Vec<u8>, String> {
    if f.size > MAX_FILE {
        return Err("it is too large.".into());
    }
    download(net, f, &mut Progress::untold(f.size)).await
}

/// Start uploading; the result comes as [`Internal::Uploaded`].
pub fn spawn_upload(
    wallet: Wallet,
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
        let r = upload(&wallet, &key, &data, &mut p).await;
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
    pub async fn prune(dir: Option<PathBuf>, keep: std::collections::HashSet<BlobId>) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(dir) = dir {
            let _ = tokio::task::spawn_blocking(move || {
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
            })
            .await;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (dir, keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_crypto::token::{Grant, Issuer};
    use hearth_proto::TOKEN_BATCH;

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
        // an image without a width or a height has no dimensions
        let mut flat = png;
        flat[19] = 0;
        assert_eq!(sniff("x", &flat), ("image/png".into(), None));
        let mut thin = png;
        thin[23] = 0;
        assert_eq!(sniff("x", &thin), ("image/png".into(), None));
        let gif = *b"GIF89a\x05\x00\x04\x00\x00\x00\x00";
        assert_eq!(sniff("x", &gif), ("image/gif".into(), Some((5, 4))));
        let mut bmp = [0u8; 30];
        bmp[..2].copy_from_slice(b"BM");
        bmp[14] = 40; // BITMAPINFOHEADER
        bmp[18] = 7;
        bmp[22] = 6;
        assert_eq!(sniff("x", &bmp), ("image/bmp".into(), Some((7, 6))));
        let mut jpeg = [0u8; 16];
        jpeg[..4].copy_from_slice(&[0xff, 0xd8, 0xff, 0xe0]);
        assert_eq!(sniff("x", &jpeg).0, "image/jpeg");
        let webp = *b"RIFF\x00\x00\x00\x00WEBPVP8 ";
        assert_eq!(sniff("x", &webp).0, "image/webp");
        for (name, mime) in [
            ("a.txt", "text/plain"),
            ("a.log", "text/plain"),
            ("a.md", "text/plain"),
            ("a.zip", "application/zip"),
            ("a.json", "application/json"),
            ("a.mp3", "audio/mpeg"),
            ("a.ogg", "audio/ogg"),
            ("a.opus", "audio/ogg"),
            ("a.wav", "audio/wav"),
            ("a.mp4", "video/mp4"),
            ("a.webm", "video/webm"),
            ("a.svg", "image/svg+xml"),
        ] {
            assert_eq!(sniff(name, b"data").0, mime, "{name}");
        }
    }

    #[test]
    fn names_lose_directories_and_controls() {
        assert_eq!(clean_name("../../etc/passwd"), "passwd");
        assert_eq!(clean_name("C:\\Users\\a\\photo.jpg"), "photo.jpg");
        assert_eq!(clean_name("a\u{0}b\nc.txt"), "abc.txt");
        assert_eq!(clean_name(".hidden"), "hidden");
        assert_eq!(clean_name(" . .hidden "), "hidden");
        assert_eq!(clean_name("cod\u{202e}gpj.exe"), "codgpj.exe");
        assert_eq!(clean_name("///"), "file");
        assert_eq!(clean_name(&"x".repeat(500)).len(), 120);
    }

    #[test]
    fn the_largest_file_is_accepted() {
        let f = FileRef {
            blob: [1; 16],
            key: [2; 32],
            size: hearth_crypto::file::MAX_FILE,
            name: "big.bin".into(),
            mime: "application/octet-stream".into(),
            dims: None,
            duration_ms: None,
        };
        assert!(accept(f).is_some());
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
    fn memory_cache_fills_to_the_byte_and_counts_what_it_evicts() {
        let mut c = MemoryCache::default();
        let half = Arc::new(vec![0u8; MEMORY_CACHE / 2]);
        c.put([1; 16], half.clone());
        c.put([2; 16], half.clone());
        assert_eq!(c.bytes, MEMORY_CACHE, "two halves fit exactly");
        assert!(c.get(&[1; 16]).is_some() && c.get(&[2; 16]).is_some());
        c.put([3; 16], Arc::new(vec![0u8; 10]));
        assert!(c.get(&[1; 16]).is_none(), "the oldest went");
        assert_eq!(c.bytes, MEMORY_CACHE / 2 + 10);
        // already there: neither counted twice nor reordered
        c.put([3; 16], Arc::new(vec![0u8; 10]));
        assert_eq!(c.bytes, MEMORY_CACHE / 2 + 10);
    }

    fn progress() -> (Progress, async_channel::Receiver<Event>) {
        let (tx, rx) = async_channel::unbounded();
        let p = Progress {
            events: tx,
            conv: ConvId::Direct([3; 32]),
            id: [9; 16],
            total: 100,
            last: None,
        };
        (p, rx)
    }

    fn reported(rx: &async_channel::Receiver<Event>) -> Vec<u64> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|e| match e {
                Event::Transfer {
                    done, total: 100, ..
                } => done,
                e => panic!("{e:?}"),
            })
            .collect()
    }

    #[test]
    fn progress_is_reported_now_and_then_and_always_at_the_end() {
        let (mut p, rx) = progress();
        p.report(10);
        p.report(20);
        p.report(100);
        assert_eq!(reported(&rx), vec![10, 100]);
        p.last = Some(Instant::now() - PROGRESS_EVERY - Duration::from_millis(1));
        p.report(30);
        assert_eq!(reported(&rx), vec![30], "once the interval has passed");
    }

    #[tokio::test(start_paused = true)]
    async fn retries_wait_longer_each_time_and_give_up_when_stuck() {
        let mut b = Backoff::new();
        let mut waits = Vec::new();
        for _ in 0..7 {
            let t = tokio::time::Instant::now();
            b.wait().await.unwrap();
            waits.push(t.elapsed().as_millis());
        }
        assert_eq!(waits, [500, 1000, 2000, 4000, 8000, 10_000, 10_000]);
        b.moved();
        let t = tokio::time::Instant::now();
        b.wait().await.unwrap();
        assert_eq!(t.elapsed().as_millis(), 500, "progress starts over");
        tokio::time::advance(GIVE_UP + Duration::from_secs(1)).await;
        assert!(b.wait().await.is_err());
    }

    /// A relay's blob store, in memory, with failures on demand.
    #[derive(Default)]
    struct Relay {
        blobs: std::collections::HashMap<BlobId, Vec<Vec<u8>>>,
        created: u8,
        /// Answers to the next creations, before one succeeds.
        create_errors: VecDeque<ErrorCode>,
        issuer: Option<Issuer>,
        /// Tokens granted, spent.
        granted: usize,
        spent: usize,
        /// Refuses to grant any.
        exhausted: bool,
        /// The answer to the upload of this chunk, once (`NotFound` also
        /// forgets the blob, like a relay restarting without its data).
        put_error: Option<(u32, ErrorCode)>,
        get_error: Option<ErrorCode>,
        /// Most requests in flight at once.
        window: usize,
        /// Chunks asked for that the blob does not have.
        beyond: usize,
    }

    impl Relay {
        fn answer(&mut self, m: ClientMsg) -> (u32, ServerMsg) {
            let error = |req, code| (req, ServerMsg::Error { req, code });
            let issuer = self
                .issuer
                .get_or_insert_with(|| Issuer::generate().unwrap());
            match m {
                ClientMsg::GetTokenKey { req } => {
                    let key = issuer.public();
                    (req, ServerMsg::TokenKey { req, key })
                }
                ClientMsg::GetTokens { req, .. } if self.exhausted => {
                    error(req, ErrorCode::QuotaExceeded)
                }
                ClientMsg::GetTokens { req, blinded } => {
                    self.granted += blinded.len();
                    let Grant { evaluated, proof } = issuer.grant(&blinded).unwrap();
                    let tokens = ServerMsg::Tokens {
                        req,
                        evaluated,
                        proof,
                    };
                    (req, tokens)
                }
                ClientMsg::BlobCreate { req, size, tokens } => match self.create_errors.pop_front()
                {
                    Some(code) => error(req, code),
                    None if !tokens.iter().all(|t| issuer.granted(t)) => {
                        error(req, ErrorCode::BadToken)
                    }
                    None => {
                        assert_eq!(tokens.len(), blob_tokens(size));
                        self.spent += tokens.len();
                        self.created += 1;
                        let blob = [self.created; 16];
                        self.blobs.insert(blob, Vec::new());
                        (req, ServerMsg::BlobCreated { req, blob })
                    }
                },
                ClientMsg::BlobPut {
                    req,
                    blob,
                    index,
                    data,
                } => {
                    if let Some((i, code)) = self.put_error
                        && i == index
                    {
                        self.put_error = None;
                        if code == ErrorCode::NotFound {
                            self.blobs.remove(&blob);
                        }
                        return error(req, code);
                    }
                    let Some(chunks) = self.blobs.get_mut(&blob) else {
                        return error(req, ErrorCode::NotFound);
                    };
                    let i = index as usize;
                    if chunks.len() <= i {
                        chunks.resize(i + 1, Vec::new());
                    }
                    chunks[i] = data;
                    (req, ServerMsg::BlobStored { req })
                }
                ClientMsg::BlobGet { req, blob, index } => {
                    if let Some(code) = self.get_error.take() {
                        return error(req, code);
                    }
                    match self.blobs.get(&blob).and_then(|c| c.get(index as usize)) {
                        Some(data) => (
                            req,
                            ServerMsg::BlobData {
                                req,
                                data: data.clone(),
                            },
                        ),
                        None => {
                            self.beyond += 1;
                            error(req, ErrorCode::NotFound)
                        }
                    }
                }
                m => panic!("unexpected {m:?}"),
            }
        }
    }

    type Shared = Arc<std::sync::Mutex<Relay>>;

    fn relay(r: Relay) -> (Arc<Net>, Shared) {
        let (net, mut rx) = Net::fake();
        let (net, r) = (Arc::new(net), Arc::new(std::sync::Mutex::new(r)));
        let (n, relay) = (net.clone(), r.clone());
        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                let mut r = relay.lock().unwrap();
                r.window = r.window.max(n.in_flight());
                let (req, reply) = r.answer(m);
                n.answer(req, reply);
            }
        });
        (net, r)
    }

    const KEY: [u8; 32] = [7; 32];
    /// Twice the window's worth of chunks, and a bit.
    const SIZE: usize = 2 * WINDOW * hearth_proto::BLOB_CHUNK + 1000;

    fn wallet(net: &Arc<Net>) -> Wallet {
        Wallet::new(net.clone(), net.clone(), Arc::default())
    }

    async fn send(net: &Arc<Net>) -> (Result<BlobId, String>, Vec<u64>) {
        send_with(&wallet(net)).await
    }

    async fn send_with(wallet: &Wallet) -> (Result<BlobId, String>, Vec<u64>) {
        let (mut p, rx) = progress();
        p.total = SIZE as u64;
        let r = upload(wallet, &KEY, &content(), &mut p).await;
        let done = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|e| match e {
                Event::Transfer { done, .. } => done,
                e => panic!("{e:?}"),
            })
            .collect();
        (r, done)
    }

    async fn fetch(net: &Net, blob: BlobId) -> Result<Vec<u8>, String> {
        let f = FileRef {
            blob,
            key: KEY,
            size: SIZE as u64,
            name: "f".into(),
            mime: "application/octet-stream".into(),
            dims: None,
            duration_ms: None,
        };
        let (mut p, _rx) = progress();
        download(net, &f, &mut p).await
    }

    fn content() -> Vec<u8> {
        (0..SIZE).map(|i| (i % 251) as u8).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn files_go_up_and_down_a_window_at_a_time() {
        let (net, r) = relay(Relay::default());
        let (blob, done) = send(&net).await;
        let blob = blob.unwrap();
        assert_eq!(
            done.last(),
            Some(&(SIZE as u64)),
            "progress ends at the size"
        );
        assert_eq!(fetch(&net, blob).await.unwrap(), content());
        let r = r.lock().unwrap();
        assert_eq!(r.window, WINDOW, "never more than a window in flight");
        assert_eq!(r.beyond, 0, "no chunk past the end asked for");
        assert_eq!(net.in_flight(), 0);
    }

    #[test]
    fn requests_given_up_on_are_forgotten() {
        let (net, _sent) = Net::fake();
        let mut w = Window::new(&net);
        for index in 0..2 {
            let blob = [1; 16];
            assert!(w.push(index, |req| ClientMsg::BlobGet { req, blob, index }));
        }
        assert_eq!(net.in_flight(), 2);
        drop(w);
        assert_eq!(net.in_flight(), 0, "no answer is waited for any more");
    }

    #[tokio::test(start_paused = true)]
    async fn what_a_device_leaves_another_takes_unless_too_large() {
        let (net, _) = relay(Relay::default());
        let mut left = give(&wallet(&net), content()).await.unwrap();
        assert_eq!(take(&net, &left).await.unwrap(), content());
        for (size, says) in [(MAX_FILE, "no longer"), (MAX_FILE + 1, "too large")] {
            (left.size, left.blob) = (size, [9; 16]);
            assert!(take(&net, &left).await.unwrap_err().contains(says));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_upload_the_relay_forgot_starts_over() {
        let (net, r) = relay(Relay {
            put_error: Some((WINDOW as u32 + 2, ErrorCode::NotFound)),
            ..Default::default()
        });
        let blob = send(&net).await.0.unwrap();
        assert_eq!(blob, [2; 16], "a second blob");
        assert_eq!(fetch(&net, blob).await.unwrap(), content());
        assert_eq!(r.lock().unwrap().beyond, 0);
        assert_eq!(
            net.in_flight(),
            0,
            "the first attempt's requests are forgotten"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn transient_refusals_are_retried_and_final_ones_reported() {
        let (net, _) = relay(Relay {
            create_errors: [ErrorCode::RateLimited, ErrorCode::Internal].into(),
            put_error: Some((3, ErrorCode::RateLimited)),
            ..Default::default()
        });
        let blob = send(&net).await.0.unwrap();
        assert_eq!(fetch(&net, blob).await.unwrap(), content());
        for (code, says) in [
            (ErrorCode::TooLarge, "too large"),
            (ErrorCode::QuotaExceeded, "full"),
        ] {
            let (net, _) = relay(Relay {
                create_errors: [code].into(),
                ..Default::default()
            });
            assert!(send(&net).await.0.unwrap_err().contains(says), "{code:?}");
            let (net, _) = relay(Relay {
                put_error: Some((1, code)),
                ..Default::default()
            });
            assert!(send(&net).await.0.unwrap_err().contains(says), "{code:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn uploads_spend_tokens_and_get_more_when_short() {
        let (net, r) = relay(Relay::default());
        let wallet = wallet(&net);
        assert!(!wallet.used());
        // one batch does for several files
        for sent in 1..=2 {
            send_with(&wallet).await.0.unwrap();
            let r = r.lock().unwrap();
            assert_eq!((r.granted, r.spent), (TOKEN_BATCH, sent * 2));
        }
        assert!(wallet.used());
        // enough for the largest file: no need for more
        wallet.stock_up().await;
        assert_eq!(r.lock().unwrap().granted, TOKEN_BATCH);
        drop(wallet.take(TOKEN_BATCH - 4 - 100).await.unwrap());
        wallet.stock_up().await;
        assert_eq!(r.lock().unwrap().granted, 2 * TOKEN_BATCH);
        // a new day: the relay changed its key
        r.lock().unwrap().issuer = None;
        send_with(&wallet).await.0.unwrap();
        assert_eq!(r.lock().unwrap().granted, 3 * TOKEN_BATCH);
        r.lock().unwrap().issuer = None;
        wallet.stock_up().await;
        assert_eq!(wallet.take(TOKEN_BATCH).await.unwrap().len(), TOKEN_BATCH);
        r.lock().unwrap().exhausted = true;
        let refused = send_with(&wallet).await.0.unwrap_err();
        assert!(refused.contains("in a day"), "{refused}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_upload_the_relay_has_no_room_for_costs_nothing() {
        let (net, r) = relay(Relay {
            create_errors: [ErrorCode::QuotaExceeded].into(),
            ..Default::default()
        });
        let wallet = wallet(&net);
        assert!(send_with(&wallet).await.0.is_err());
        assert_eq!(wallet.take(TOKEN_BATCH).await.unwrap().len(), TOKEN_BATCH);
        assert_eq!(r.lock().unwrap().granted, TOKEN_BATCH);
    }

    #[tokio::test(start_paused = true)]
    async fn a_passing_failure_leaves_the_other_tokens() {
        let (net, r) = relay(Relay {
            create_errors: [ErrorCode::RateLimited].into(),
            ..Default::default()
        });
        send(&net).await.0.unwrap();
        assert_eq!(r.lock().unwrap().granted, TOKEN_BATCH);
    }

    #[tokio::test(start_paused = true)]
    async fn a_download_resumes_after_a_failure_and_stops_on_a_missing_file() {
        let (net, r) = relay(Relay::default());
        let blob = send(&net).await.0.unwrap();
        r.lock().unwrap().get_error = Some(ErrorCode::RateLimited);
        assert_eq!(fetch(&net, blob).await.unwrap(), content());
        r.lock().unwrap().get_error = Some(ErrorCode::NotFound);
        assert!(fetch(&net, blob).await.unwrap_err().contains("no longer"));
        assert!(fetch(&net, [9; 16]).await.is_err());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn the_disk_cache_keeps_referenced_files_up_to_its_size() {
        let dir = std::env::temp_dir().join(format!("hearth-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let t0 = std::time::SystemTime::now();
        // sparse files: sizes without the disk space
        let file = |b: u8, gib: u64, age: u64| {
            let f = std::fs::File::create(dir.join(disk_name(&[b; 16]))).unwrap();
            f.set_len(gib << 30).unwrap();
            f.set_modified(t0 - Duration::from_secs(age)).unwrap();
        };
        file(1, 1, 30); // oldest: over the limit
        file(2, 1, 20);
        file(3, 1, 10); // with 2, exactly the limit
        file(4, 0, 0); // no message refers to it
        let keep = [[1; 16], [2; 16], [3; 16]].into_iter().collect();
        disk::prune(Some(dir.clone()), keep).await;
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, [disk_name(&[2; 16]), disk_name(&[3; 16])]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn disk_name(b: &BlobId) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn transfer_requests_never_collide_with_the_engine() {
        for _ in 0..3 {
            assert!(next_req() & 0x8000_0000 != 0);
        }
    }
}
