//! File transfers with the relay's blob store.
//!
//! A file is cut in parts of [`PART`] bytes. Each is sealed chunk by chunk
//! with [`FileCipher`] under a fresh random key and uploaded as an opaque
//! blob; the keys, the blob ids and what the UI shows (name, type, size,
//! image dimensions) travel in the end-to-end encrypted message that
//! announces the file. Several chunk requests
//! are in flight at once, fewer on a slow network ([`Pace`]). A dropped connection resumes where the
//! relay stopped acknowledging; a part the relay forgot (restart without a
//! data directory, idle timeout) starts over. Both ways, files go over the
//! anonymous session; tokens pay for uploads ([`Wallet`]).
//!
//! Each transfer runs as its own task, outside the engine actor, and reports
//! back through [`Internal`]. Files the user sent or opened are kept in
//! memory (bounded) and, on the desktop, sealed on disk in `files/` next to
//! the state so they open without the network and outlive the relay's
//! retention.

pub mod disk;
mod memory;
mod pace;
mod save;
mod source;

pub use memory::MemoryCache;
pub use pace::Pace;
use pace::Room;
use save::Partial;
pub use save::{Origin, partial};
pub use source::{OnDisk, OutFile, Source};

use crate::antivirus::{Scan, Scanner};
use crate::api::{AttachmentView, ConvId, Event, MAX_FILE, MAX_IN_MEMORY, MsgId};
use crate::clean::{blank, clean};
use crate::content::{FileRef, Part};
use crate::engine::Internal;
use crate::net::Net;
use crate::rt::{self, Clock, Instant, Scoped};
use crate::text::{Text, text};
use crate::wallet::{Short, Wallet};
use clos_crypto::file::{CHUNK, FileCipher, chunk_range, sealed_size};
use clos_crypto::prims::random;
use clos_proto::{BlobId, ClientMsg, ErrorCode, ServerMsg, blob_tokens, hex};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// A transfer that makes no progress for this long fails.
const GIVE_UP: Duration = Duration::from_secs(600);
const PROGRESS_EVERY: Duration = Duration::from_millis(150);
/// Longest voice message (`clos_voice::note::MAX_MS`).
pub(crate) const MAX_VOICE_MS: u32 = 10 * 60 * 1000;

/// Bytes in each part of a file but the last: a part takes 64 MiB on the
/// relay, a blob and its key each.
pub const PART: u64 = 1024 * CHUNK as u64;

/// Parts of a file of `size` bytes.
fn part_count(size: u64) -> usize {
    size.div_ceil(PART).max(1) as usize
}

/// Bytes in part `n` of a file of `size` bytes.
fn part_len(size: u64, n: usize) -> u64 {
    (size - n as u64 * PART).min(PART)
}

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
        .map_or_default(|(_, e)| e.to_ascii_lowercase());
    let mime = match ext.as_str() {
        "txt" | "log" | "md" => "text/plain",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "json" => "application/json",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    };
    (mime.into(), None)
}

/// A file name without directories, nor characters that nobody sees, and
/// that names a file of its folder on every system: on Windows `C:a` is
/// elsewhere, `a:b` is inside another file and `NUL` is no file at all.
pub fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let n = clean(base, 120, false);
    let n: String = n
        .chars()
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    // Windows leaves out the dots and spaces at the end
    let n = n
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    match n {
        n if blank(n) => "file".into(),
        n if is_device(n) => format!("_{n}"),
        n => n.into(),
    }
}

/// Whether Windows takes this name for a device, whatever comes after its
/// first dot: `NUL`, `con.txt`, `COM1`.
fn is_device(name: &str) -> bool {
    let first = name.split('.').next().unwrap_or_default().trim_end();
    let first = first.to_ascii_uppercase();
    let numbered = |port: &str| {
        let n = first.strip_prefix(port).unwrap_or_default();
        matches!(
            n,
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
    };
    matches!(
        first.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || numbered("COM")
        || numbered("LPT")
}

/// The attachment of a received message, or `None` when it is unusable.
pub fn accept(mut f: FileRef) -> Option<(FileRef, AttachmentView)> {
    if f.size > MAX_FILE || f.parts.len() != part_count(f.size) {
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
    /// The message it is of, or none for the copy of a profile.
    of: Option<(ConvId, MsgId)>,
    total: u64,
    last: Option<Instant>,
}

impl Progress {
    /// Of the copy of a profile, for another of our devices.
    fn of_copy(events: async_channel::Sender<Event>, total: u64) -> Self {
        Self {
            events,
            of: None,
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
        let total = self.total;
        let _ = self.events.try_send(match self.of {
            Some((conv, id)) => Event::Transfer {
                conv,
                id,
                done,
                total,
            },
            None => Event::Copied { done, total },
        });
    }

    /// The antivirus looks at it now.
    fn scans(&self) {
        if let Some((conv, id)) = self.of {
            let scan = Scan::Started;
            let _ = self.events.try_send(Event::FileScan { conv, id, scan });
        }
    }
}

/// Waits between retries, longer each time; fails once nothing moved for
/// [`GIVE_UP`].
struct Backoff {
    /// Never fails.
    patient: bool,
    tries: u32,
    progress: Clock,
}

impl Backoff {
    fn new(patient: bool) -> Self {
        Self {
            patient,
            tries: 0,
            progress: Clock::now(),
        }
    }

    fn moved(&mut self) {
        self.tries = 0;
        self.progress = Clock::now();
    }

    async fn wait(&mut self) -> Result<(), Text> {
        if !self.patient && self.progress.elapsed() > GIVE_UP {
            return Err(text!("The relay is unreachable."));
        }
        let ms = (500u64 << self.tries.min(5)).min(10_000);
        self.tries += 1;
        rt::sleep(Duration::from_millis(ms)).await;
        Ok(())
    }
}

/// Requests of a transfer in flight, in the order they were sent.
struct Window<'a> {
    net: &'a Net,
    pace: &'a Pace,
    q: VecDeque<Asked>,
}

struct Asked {
    index: u32,
    req: u32,
    sent: Instant,
    room: Room,
    answer: oneshot::Receiver<ServerMsg>,
}

enum Reply {
    Ok(ServerMsg),
    /// Offline, timed out or refused for a transient reason: retry.
    Retry,
}

impl<'a> Window<'a> {
    fn new(net: &'a Net, pace: &'a Pace) -> Self {
        let q = VecDeque::new();
        Self { net, pace, q }
    }

    /// Room for one more request. Without any in flight, waits for that of
    /// the other transfers.
    async fn room(&self) -> Option<Room> {
        match self.pace.try_take() {
            None if self.q.is_empty() => Some(self.pace.take().await),
            room => room,
        }
    }

    /// Send a request for chunk `index`; false when offline.
    fn push(&mut self, room: Room, index: u32, msg: impl FnOnce(u32) -> ClientMsg) -> bool {
        let req = next_req();
        let Some(answer) = self.net.begin(req, msg(req)) else {
            return false;
        };
        self.q.push_back(Asked {
            index,
            req,
            sent: Instant::now(),
            room,
            answer,
        });
        true
    }

    /// The reply to the oldest request, with its chunk index.
    async fn next(&mut self) -> Option<(u32, Reply)> {
        let asked = self.q.pop_front()?;
        let r = match rt::timeout(RESPONSE_TIMEOUT, asked.answer).await {
            Ok(Ok(m)) => {
                self.pace.answered(asked.room, asked.sent.elapsed());
                Reply::Ok(m)
            }
            _ => {
                self.net.forget(asked.req);
                Reply::Retry
            }
        };
        Some((asked.index, r))
    }

    fn clear(&mut self) {
        for asked in self.q.drain(..) {
            self.net.forget(asked.req);
        }
    }
}

impl Drop for Window<'_> {
    fn drop(&mut self) {
        self.clear();
    }
}

fn refusal(code: ErrorCode) -> Option<Text> {
    match code {
        ErrorCode::TooLarge => Some(text!("The file is too large for this relay.")),
        ErrorCode::QuotaExceeded => {
            Some(text!("The relay's storage for files is full; try later."))
        }
        _ => None,
    }
}

/// What a part of a file is sealed with.
fn cipher(key: &[u8; 32], size: u64, part: usize) -> (FileCipher, u64) {
    let len = part_len(size, part);
    (FileCipher::new(key, len), len)
}

/// Upload what `parts` lacks of a file; tells each new part to `sent`.
async fn upload(
    wallet: &Wallet,
    file: &OutFile,
    mut parts: Vec<Part>,
    progress: &mut Progress,
    sent: impl Fn(&Part),
) -> Result<Vec<Part>, Text> {
    // one that goes on after a restart also waits for the network
    let mut backoff = Backoff::new(file.on_disk.is_some());
    for n in parts.len()..part_count(file.source.size()) {
        let part = upload_part(wallet, &file.source, n, &mut backoff, progress).await?;
        if let Some(on_disk) = &file.on_disk {
            on_disk.unchanged().await?;
        }
        sent(&part);
        parts.push(part);
    }
    Ok(parts)
}

/// Seal and upload part `n` of a file.
async fn upload_part(
    wallet: &Wallet,
    source: &Source,
    n: usize,
    backoff: &mut Backoff,
    progress: &mut Progress,
) -> Result<Part, Text> {
    let (size, start) = (source.size(), n as u64 * PART);
    let net = &*wallet.anon;
    'create: loop {
        // A new one each time: the file may change between two attempts, and
        // a key must not seal two contents.
        let key = random();
        let (cipher, len) = cipher(&key, size, n);
        let count = cipher.chunks();
        let size_sealed = sealed_size(len);
        let tokens = match wallet.take(blob_tokens(size_sealed)).await {
            Ok(tokens) => tokens,
            Err(Short::Today) => {
                return Err(text!(
                    "You, or your network, sent as much as this relay allows in a day."
                ));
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
            Some(ServerMsg::Error { code, .. }) if let Some(why) = refusal(code) => {
                wallet.put_back(tokens);
                return Err(why);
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
        // the chunks from `acked` on, sealed once and sent as often as needed
        let mut sealed = VecDeque::new();
        loop {
            let mut w = Window::new(net, &net.uploads);
            let mut next = acked;
            let restart = loop {
                while next < count
                    && let Some(room) = w.room().await
                {
                    let at = (next - acked) as usize;
                    if at == sealed.len() {
                        let range = chunk_range(len, next);
                        let plain = source.read(start + range.start as u64, range.len());
                        sealed.push_back(cipher.seal(next, &plain.await?));
                    }
                    let data = sealed[at].clone();
                    if !w.push(room, next, |req| ClientMsg::BlobPut {
                        req,
                        blob,
                        index: next,
                        data,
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
                        sealed.pop_front();
                        backoff.moved();
                        progress.report(start + chunk_range(len, index).end as u64);
                        if acked == count {
                            return Ok(Part { blob, key });
                        }
                    }
                    Reply::Ok(ServerMsg::Error {
                        code: ErrorCode::NotFound,
                        ..
                    }) => break true,
                    Reply::Ok(ServerMsg::Error { code, .. }) if let Some(why) = refusal(code) => {
                        return Err(why);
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

/// Where a download goes.
enum Sink<'a> {
    Memory(&'a mut Vec<u8>),
    Disk(&'a Partial),
}

/// Download and open part `n` of a file.
async fn download(
    net: &Net,
    f: &FileRef,
    n: usize,
    to: &mut Sink<'_>,
    backoff: &mut Backoff,
    progress: &mut Progress,
) -> Result<(), Text> {
    let Part { blob, key } = &f.parts[n];
    let (cipher, len) = cipher(key, f.size, n);
    let count = cipher.chunks();
    let mut got = 0u32;
    loop {
        let mut w = Window::new(net, &net.downloads);
        let mut next = got;
        loop {
            while next < count
                && let Some(room) = w.room().await
            {
                if !w.push(room, next, |req| ClientMsg::BlobGet {
                    req,
                    blob: *blob,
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
                    let range = chunk_range(len, index);
                    let plain = cipher
                        .open(index, &data)
                        .ok()
                        .filter(|p| p.len() == range.len())
                        .ok_or_else(|| text!("The file is damaged."))?;
                    match to {
                        Sink::Memory(out) => out.extend_from_slice(&plain),
                        Sink::Disk(file) => file.write(plain).await?,
                    }
                    got = index + 1;
                    backoff.moved();
                    progress.report(n as u64 * PART + range.end as u64);
                    if got == count {
                        return Ok(());
                    }
                }
                Reply::Ok(ServerMsg::Error {
                    code: ErrorCode::NotFound,
                    ..
                }) => return Err(text!("The file is no longer on the relay.")),
                _ => break,
            }
        }
        drop(w);
        backoff.wait().await?;
    }
}

/// Download and open a file, in memory.
async fn fetch(net: &Net, f: &FileRef, progress: &mut Progress) -> Result<Vec<u8>, Text> {
    let mut out = Vec::with_capacity(f.size as usize);
    let mut backoff = Backoff::new(false);
    for n in 0..f.parts.len() {
        let mut to = Sink::Memory(&mut out);
        download(net, f, n, &mut to, &mut backoff, progress).await?;
    }
    Ok(out)
}

/// Seal `data` for another of our devices and leave it on the relay.
pub async fn give(
    wallet: &Wallet,
    data: Vec<u8>,
    events: async_channel::Sender<Event>,
) -> Result<FileRef, Text> {
    let (size, file) = (data.len() as u64, OutFile::from_bytes("", data));
    let mut progress = Progress::of_copy(events, size);
    let parts = upload(wallet, &file, Vec::new(), &mut progress, |_| {}).await?;
    Ok(FileRef {
        parts,
        size,
        name: String::new(),
        mime: String::new(),
        dims: None,
        duration_ms: None,
    })
}

/// Fetch what another of our devices left ([`give`]).
pub async fn take(
    net: &Net,
    f: &FileRef,
    events: async_channel::Sender<Event>,
) -> Result<Vec<u8>, Text> {
    if f.size > MAX_IN_MEMORY || f.parts.len() != part_count(f.size) {
        return Err("it is too large.".to_string().into());
    }
    fetch(net, f, &mut Progress::of_copy(events, f.size)).await
}

/// What a transfer needs to run and to tell how it goes.
#[derive(Clone)]
pub struct Context {
    pub wallet: Wallet,
    pub events: async_channel::Sender<Event>,
    pub tx: mpsc::UnboundedSender<Internal>,
    pub cache: Option<std::path::PathBuf>,
}

impl Context {
    fn progress(&self, of: (ConvId, MsgId), total: u64) -> Progress {
        Progress {
            events: self.events.clone(),
            of: Some(of),
            total,
            last: None,
        }
    }

    fn tell(&self, i: Internal) {
        let _ = self.tx.send(i);
    }

    /// Upload what `parts` lacks of a file; each part comes as
    /// [`Internal::PartSent`], the result as [`Internal::Uploaded`].
    pub fn upload(self, (conv, id): (ConvId, MsgId), file: OutFile, parts: Vec<Part>) -> Scoped {
        let task = rt::spawn(async move {
            let mut p = self.progress((conv, id), file.source.size());
            let sent = |part: &Part| {
                let part = part.clone();
                self.tell(Internal::PartSent { id, part });
            };
            let result = upload(&self.wallet, &file, parts, &mut p, sent).await;
            self.tell(Internal::Uploaded { id, result });
        });
        task.scoped()
    }

    /// Fetch a file: from the disk cache, else from the relay; the result
    /// comes as [`Internal::Fetched`].
    pub fn fetch(self, (conv, id): (ConvId, MsgId), file: FileRef) -> Scoped {
        let task = rt::spawn(async move {
            let cached = disk::read(self.cache.clone(), file.clone()).await;
            let from_disk = cached.is_some();
            let result = match cached {
                Some(data) => Ok(data),
                None => {
                    let mut p = self.progress((conv, id), file.size);
                    fetch(&self.wallet.anon, &file, &mut p).await
                }
            };
            self.tell(Internal::Fetched {
                conv,
                id,
                blob: file.id(),
                result,
                from_disk,
            });
        });
        task.scoped()
    }

    /// Save a file as `to`, once `scanner` looked at it; the result comes as [`Internal::FileSaved`].
    pub fn save(
        self,
        at: (ConvId, MsgId),
        origin: Origin,
        to: std::path::PathBuf,
        scanner: Option<Scanner>,
    ) -> Scoped {
        let task = rt::spawn(async move {
            let size = match &origin {
                Origin::Here(source) => source.size(),
                Origin::Relay(file) => file.size,
            };
            let mut p = self.progress(at, size);
            let net = &self.wallet.anon;
            let cache = self.cache.clone();
            let result = save::save(net, cache, origin, to, at.1, scanner, &mut p).await;
            self.tell(Internal::FileSaved {
                conv: at.0,
                id: at.1,
                result,
            });
        });
        task.scoped()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clos_crypto::token::{Grant, Issuer};
    use clos_proto::TOKEN_BATCH;
    use parking_lot::Mutex;

    /// The start of a picture, 3 by 2.
    const PNG: [u8; 29] = [
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0,
        0, 3, 0, 0, 0, 2, 8, 6, 0, 0, 0,
    ];

    #[test]
    fn sniffs_images_and_extensions() {
        let png = PNG;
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
            ("a.m4a", "audio/mp4"),
            ("a.flac", "audio/flac"),
            ("a.mov", "video/quicktime"),
            ("a.mkv", "video/x-matroska"),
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
        assert_eq!(clean_name(".\u{200c}"), "file", "nobody would see it");
        assert_eq!(clean_name(&"x".repeat(500)).len(), 120);
    }

    #[test]
    fn a_name_is_a_file_of_its_folder_on_every_system() {
        for (name, kept) in [
            ("C:evil.dll", "C_evil.dll"),
            ("photo.jpg:more.exe", "photo.jpg_more.exe"),
            ("a<b>c\"d|e?f*.txt", "a_b_c_d_e_f_.txt"),
            ("report.pdf. . ", "report.pdf"),
            ("... ", "file"),
            ("NUL", "_NUL"),
            ("con.txt", "_con.txt"),
            ("Aux .tar.gz", "_Aux .tar.gz"),
            ("COM1", "_COM1"),
            ("lpt9.log", "_lpt9.log"),
            ("COM²", "_COM²"),
            // these are files like any other
            ("COM0", "COM0"),
            ("COM10.txt", "COM10.txt"),
            ("console.log", "console.log"),
            ("nul-terminated.c", "nul-terminated.c"),
        ] {
            assert_eq!(clean_name(name), kept, "{name}");
            assert_eq!(clean_name(kept), kept, "cleaned once, {name}");
        }
    }

    #[test]
    fn the_largest_file_is_accepted() {
        let f = FileRef {
            parts: vec![MISSING; 1025],
            size: MAX_FILE,
            name: "big.bin".into(),
            mime: "application/octet-stream".into(),
            dims: None,
            duration_ms: None,
        };
        assert!(accept(f.clone()).is_some());
        let refused = |f| assert!(accept(f).is_none());
        // parts and size do not agree
        for parts in [0, 1, 1024, 1026] {
            let parts = vec![MISSING; parts];
            refused(FileRef { parts, ..f.clone() });
        }
        let size = MAX_FILE + 1;
        refused(FileRef { size, ..f });
    }

    #[test]
    fn accept_sanitises_received_files() {
        let f = FileRef {
            parts: vec![Part {
                blob: [1; 16],
                key: [2; 32],
            }],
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
            ..f
        };
        assert_eq!(accept(bad).unwrap().0.mime, "application/octet-stream");
    }

    #[test]
    fn only_voice_messages_have_a_length_of_ten_minutes_at_most() {
        let voice = FileRef {
            parts: vec![Part {
                blob: [1; 16],
                key: [2; 32],
            }],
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

    fn progress() -> (Progress, async_channel::Receiver<Event>) {
        let (tx, rx) = async_channel::unbounded();
        let p = Progress {
            events: tx,
            of: Some((ConvId::Direct([3; 32]), [9; 16])),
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
        let mut b = Backoff::new(false);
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
        b.patient = true;
        assert!(b.wait().await.is_ok());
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
        /// Chunks asked for.
        gets: usize,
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
                    self.gets += 1;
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

    const MISSING: Part = Part {
        blob: [9; 16],
        key: [9; 32],
    };
    /// Twice the largest window's worth of chunks, and a bit.
    const SIZE: usize = 2 * pace::MOST * clos_proto::BLOB_CHUNK + 1000;
    /// What it costs: 4 MiB, and a bit.
    const TOKENS: usize = 5;

    fn wallet(net: &Arc<Net>) -> Wallet {
        Wallet::new(net.clone(), net.clone(), Arc::default())
    }

    async fn send(net: &Arc<Net>) -> (Result<Vec<Part>, Text>, Vec<u64>) {
        send_with(&wallet(net)).await
    }

    async fn send_with(wallet: &Wallet) -> (Result<Vec<Part>, Text>, Vec<u64>) {
        let (mut p, rx) = progress();
        p.total = SIZE as u64;
        let file = OutFile::from_bytes("f", content());
        let r = upload(wallet, &file, Vec::new(), &mut p, |_| {}).await;
        let done = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|e| match e {
                Event::Transfer { done, .. } => done,
                e => panic!("{e:?}"),
            })
            .collect();
        (r, done)
    }

    fn file(parts: Vec<Part>, size: usize) -> FileRef {
        FileRef {
            parts,
            size: size as u64,
            name: "f".into(),
            mime: "application/octet-stream".into(),
            dims: None,
            duration_ms: None,
        }
    }

    async fn get(net: &Net, parts: &[Part]) -> Result<Vec<u8>, Text> {
        fetch(net, &file(parts.to_vec(), SIZE), &mut progress().0).await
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
        assert_eq!(get(&net, &blob).await.unwrap(), content());
        // one file alone is too short to fill the connection
        send(&net).await.0.unwrap();
        let r = r.lock().unwrap();
        assert_eq!(r.window, pace::MOST, "it grew, and no further");
        assert_eq!(r.beyond, 0, "no chunk past the end asked for");
        assert_eq!(net.in_flight(), 0);
    }

    #[test]
    fn requests_given_up_on_are_forgotten() {
        let (net, _sent) = Net::fake();
        let mut w = Window::new(&net, &net.downloads);
        for index in 0..2 {
            let blob = [1; 16];
            let room = net.downloads.try_take().unwrap();
            assert!(w.push(room, index, |req| ClientMsg::BlobGet { req, blob, index }));
        }
        assert_eq!(net.in_flight(), 2);
        drop(w);
        assert_eq!(net.in_flight(), 0, "no answer is waited for any more");
    }

    /// Several transfers at once: one with nothing on its way waits for its
    /// turn, another goes on with what it has.
    #[tokio::test(start_paused = true)]
    async fn transfers_share_the_room() {
        let (net, _sent) = Net::fake();
        let mut w = Window::new(&net, &net.downloads);
        let first = w.room().await.unwrap();
        let _others: Vec<_> = std::iter::from_fn(|| net.downloads.try_take()).collect();
        let second = Duration::from_secs(1);
        assert!(rt::timeout(second, w.room()).await.is_err(), "it waits");
        let (blob, index) = ([1; 16], 0);
        assert!(w.push(first, index, |req| ClientMsg::BlobGet { req, blob, index }));
        let more = rt::timeout(second, w.room()).await;
        assert!(more.expect("it does not wait").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn what_a_device_leaves_another_takes_unless_too_large() {
        let (net, _) = relay(Relay::default());
        let (tx, told) = async_channel::unbounded();
        let mut left = give(&wallet(&net), content(), tx.clone()).await.unwrap();
        let size = content().len() as u64;
        let last = |told: &async_channel::Receiver<Event>| {
            let all: Vec<_> = std::iter::from_fn(|| told.try_recv().ok()).collect();
            match all.last() {
                Some(Event::Copied { done, total }) => (*done, *total),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(last(&told), (size, size), "how far it is");
        assert_eq!(take(&net, &left, tx.clone()).await.unwrap(), content());
        assert_eq!(last(&told), (size, size));
        let max = MAX_IN_MEMORY;
        for (size, says) in [(max, "no longer"), (max + 1, "too large")] {
            (left.size, left.parts) = (size, vec![MISSING; 2]);
            assert!(
                take(&net, &left, tx.clone())
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains(says)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_upload_the_relay_forgot_starts_over() {
        let (net, r) = relay(Relay {
            put_error: Some((10, ErrorCode::NotFound)),
            ..Default::default()
        });
        let blob = send(&net).await.0.unwrap();
        assert_eq!(blob[0].blob, [2; 16], "a second blob");
        assert_eq!(get(&net, &blob).await.unwrap(), content());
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
        assert_eq!(get(&net, &blob).await.unwrap(), content());
        for (code, says) in [
            (ErrorCode::TooLarge, "too large"),
            (ErrorCode::QuotaExceeded, "full"),
        ] {
            let (net, _) = relay(Relay {
                create_errors: [code].into(),
                ..Default::default()
            });
            assert!(
                send(&net).await.0.unwrap_err().to_string().contains(says),
                "{code:?}"
            );
            let (net, _) = relay(Relay {
                put_error: Some((1, code)),
                ..Default::default()
            });
            assert!(
                send(&net).await.0.unwrap_err().to_string().contains(says),
                "{code:?}"
            );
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
            assert_eq!((r.granted, r.spent), (TOKEN_BATCH, sent * TOKENS));
        }
        assert!(wallet.used());
        // enough for the largest file: no need for more
        wallet.stock_up().await;
        assert_eq!(r.lock().unwrap().granted, TOKEN_BATCH);
        drop(wallet.take(TOKEN_BATCH - 2 * TOKENS - 100).await.unwrap());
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
        let refused = send_with(&wallet).await.0.unwrap_err().to_string();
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
        assert_eq!(get(&net, &blob).await.unwrap(), content());
        r.lock().unwrap().get_error = Some(ErrorCode::NotFound);
        assert!(
            get(&net, &blob)
                .await
                .unwrap_err()
                .to_string()
                .contains("no longer")
        );
        assert!(get(&net, &[MISSING]).await.is_err());
    }

    #[test]
    fn a_part_is_64_mib_on_the_relay() {
        assert_eq!(sealed_size(PART), 64 << 20);
        let sizes = [0, 1, PART, PART + 1, 2 * PART, MAX_FILE];
        assert_eq!(sizes.map(part_count), [1, 1, 1, 2, 2, 1025]);
        assert_eq!((part_len(0, 0), part_len(PART, 0)), (0, PART));
        assert_eq!([0, 1].map(|n| part_len(PART + 5, n)), [PART, 5]);
    }

    /// A folder of its own for a test.
    fn folder(name: &str) -> std::path::PathBuf {
        let name = format!("clos-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A little more than one part.
    fn large() -> Vec<u8> {
        let size = PART as usize + 3 * CHUNK + 5;
        (0..size).map(|i| (i % 251) as u8).collect()
    }

    #[tokio::test]
    async fn a_large_file_goes_from_disk_to_disk_and_on_where_it_stopped() {
        // a file on disk is sent for as long as it takes
        let limit = Duration::from_secs(60);
        let done = tokio::time::timeout(limit, from_disk_to_disk()).await;
        done.expect("a transfer without end");
    }

    async fn from_disk_to_disk() {
        let (dir, data) = (folder("parts"), large());
        let (from, to) = (dir.join("a.mov"), dir.join("b.mov"));
        std::fs::write(&from, &data).unwrap();
        let (net, r) = relay(Relay::default());
        let wallet = wallet(&net);
        let out = OutFile::at(from.clone(), false).await.unwrap();
        assert_eq!(
            (&*out.name, out.source.size()),
            ("a.mov", data.len() as u64)
        );
        let (told, mut p) = (Mutex::new(Vec::new()), progress().0);
        let sent = |part: &Part| told.lock().push(part.clone());
        let all = upload(&wallet, &out, Vec::new(), &mut p, sent).await;
        let all = all.unwrap();
        assert_eq!((all.len(), &all), (2, &*told.lock()));
        assert_ne!(all[0].key, all[1].key);
        // after a restart, only what the relay lacks
        let was = out.on_disk.clone().unwrap();
        let again = OutFile::again(was.clone(), false).await.unwrap();
        let first = all[..1].to_vec();
        let parts = upload(&wallet, &again, first, &mut p, |_| {}).await;
        let parts = parts.unwrap();
        assert_eq!((&parts[0], r.lock().unwrap().created), (&all[0], 3));

        let id = [4; 16];
        let part = partial(&to, &id);
        let f = file(parts, data.len());
        let gets = || r.lock().unwrap().gets;
        // the last part of a file under way may have holes: it comes again
        let full = PART as usize;
        for (has, chunks) in [(0, 1028), (full, 1028), (full + 9, 4), (data.len(), 4)] {
            std::fs::write(&part, &data[..has]).unwrap();
            let before = gets();
            let origin = Origin::Relay(f.clone());
            let saved = save::save(&net, None, origin, to.clone(), id, None, &mut p).await;
            saved.unwrap();
            assert_eq!(gets() - before, chunks, "{has}");
            assert!(std::fs::read(&to).unwrap() == data);
            assert!(!part.exists());
        }
        // the sender has it already
        let origin = Origin::Here(out.source.clone());
        std::fs::write(&part, [1; 9]).unwrap();
        let before = gets();
        let saved = save::save(&net, None, origin, to.clone(), id, None, &mut p).await;
        saved.unwrap();
        assert!(std::fs::read(&to).unwrap() == data && gets() == before);
        // nothing is left of one that cannot come
        r.lock().unwrap().blobs.clear();
        let saved = save::save(&net, None, Origin::Relay(f), to, id, None, &mut p).await;
        assert!(saved.unwrap_err().to_string().contains("no longer") && !part.exists());

        // another content is not mixed with what was sent
        std::fs::write(&from, &data[1..]).unwrap();
        let other = upload(&wallet, &out, Vec::new(), &mut p, |_| {}).await;
        assert!(other.unwrap_err().to_string().contains("changed"));
        let other = OutFile::again(was, false).await.err().unwrap().to_string();
        assert!(other.contains("changed"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_file_in_parts_is_cached_whole() {
        let (dir, data) = (folder("cache"), large());
        let key = |n| Part {
            blob: [n; 16],
            key: [n; 32],
        };
        let f = file(vec![key(1), key(2)], data.len());
        disk::write(Some(dir.clone()), f.clone(), Arc::new(data.clone()));
        let read = async {
            loop {
                if let Some(read) = disk::read(Some(dir.clone()), f.clone()).await {
                    break read;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let read = tokio::time::timeout(Duration::from_secs(20), read).await;
        assert!(read.unwrap() == data);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn small_files_are_read_at_once_and_folders_not_at_all() {
        let dir = folder("open");
        let path = dir.join("a.txt");
        std::fs::write(&path, "hello").unwrap();
        let out = OutFile::at(path, false).await.unwrap();
        assert_eq!(out.mime, "text/plain");
        assert!(matches!(out.source, Source::Memory(d) if **d == *b"hello"));
        assert!(out.on_disk.is_some(), "it can go on after a restart");
        for (size, at_once) in [(16 << 20, true), ((16 << 20) + 1, false)] {
            let path = dir.join("b");
            std::fs::write(&path, PNG).unwrap();
            let file = std::fs::File::options().write(true).open(&path);
            file.unwrap().set_len(size).unwrap();
            // read whole, whatever its size, to be made lighter
            let light = OutFile::at(path.clone(), false).await;
            let damaged = light.err().unwrap().to_string();
            assert!(damaged.starts_with("The hidden information of b"));
            let out = OutFile::at(path, true).await.unwrap();
            assert_eq!((&*out.mime, out.dims), ("image/png", Some((3, 2))));
            assert_eq!(out.source.size(), size);
            assert_eq!(matches!(out.source, Source::Memory(_)), at_once);
        }
        for path in [dir.join("missing"), dir.clone()] {
            let e = OutFile::at(path, false).await.err().unwrap().to_string();
            assert!(e.starts_with("Could not read"), "{e}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn transfer_requests_never_collide_with_the_engine() {
        for _ in 0..3 {
            assert!(next_req() & 0x8000_0000 != 0);
        }
    }
}
