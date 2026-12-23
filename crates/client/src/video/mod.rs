//! The videos of a call, camera and screen, between what makes and shows the
//! pictures (this machine's codec, or the page's: [`platform`]) and the
//! network: encrypted, paced, asked for again when lost.
//!
//! Voice comes first. A video only gets what is left of the budget
//! ([`Video::set_budget`]), leaves in small batches so that no queue builds
//! ahead of the voice, and stops when too little is left.

#[cfg(native_video)]
#[path = "native.rs"]
pub(crate) mod platform;
#[cfg(target_arch = "wasm32")]
#[path = "web.rs"]
pub(crate) mod platform;
#[cfg(not(any(native_video, target_arch = "wasm32")))]
#[path = "disabled.rs"]
pub(crate) mod platform;
mod pictures;

pub use pictures::{Picture, Pictures, Shown};

use crate::media::MediaShared;
use crate::rt::{self, Instant};
use bytes::Bytes;
use hearth_crypto::media::MediaSender;
use hearth_proto::IdentityKey;
use hearth_proto::media::MediaKind;
use hearth_proto::rate::{MAX_VIDEO, MAX_WIRE, MIN_VIDEO, TRANSPORT_OVERHEAD_BYTES};
use hearth_video::Source;
use hearth_video::packet::{Control, Piece, split};
use hearth_video::receive::{Ask, Frame, Receiver};
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

/// How often packets leave, and lost ones are looked for.
const TICK: Duration = Duration::from_millis(5);
/// Time worth of video in the transport's queue, which voice shares.
const QUEUE_MS: u32 = 40;
/// What is sent stays at hand this long, to send it again.
const KEEP: Duration = Duration::from_millis(1500);
/// A piece is not sent again within this time: several members may have
/// asked for it at once.
const RESEND_EVERY: Duration = Duration::from_millis(40);
/// Nor is a key frame made more often, whoever asks.
const KEY_EVERY: Duration = Duration::from_millis(700);
const SAY_EVERY: Duration = Duration::from_secs(1);
/// A member who said nothing for this long shows nothing any more.
const SILENT: Duration = Duration::from_secs(5);
/// A video without a new picture for this long, though there are some, is
/// said to be interrupted.
const STALLED: Duration = Duration::from_secs(3);
/// Most video for a camera, and for a camera beside a screen.
const CAMERA_BPS: u32 = 1_500_000;
const CAMERA_BESIDE_BPS: u32 = 400_000;
/// Of a video's budget, what is not headers.
const PAYLOAD_PCT: u32 = 88;

/// Without a packet for this long, a video that is not said to be shown is
/// forgotten.
const UNANNOUNCED: Duration = Duration::from_secs(2);

/// Something to show.
#[derive(Debug, Clone)]
pub(crate) enum What {
    /// This camera, or the system's first.
    Camera(Option<crate::api::AudioDevice>),
    /// A screen or a window, or what the system lets the user pick.
    Screen(Option<String>),
}

impl What {
    pub fn source(&self) -> Source {
        match self {
            Self::Camera(_) => Source::Camera,
            Self::Screen(_) => Source::Screen,
        }
    }
}

/// What to do with the frames that arrive: decode them.
pub(crate) trait Decode: rt::MaybeSend {
    /// The next frame of a video. False when it cannot be taken: the video
    /// starts over with a key frame.
    fn frame(&mut self, f: Frame) -> bool;
}

/// Makes a [`Decode`] for each video that starts.
pub(crate) trait DecoderFactory: rt::MaybeSend + rt::MaybeSync {
    fn open(&self, of: IdentityKey, source: Source) -> Box<dyn Decode>;
}

/// Tells the engine that who shows what changed.
pub(crate) type OnChange = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Outgoing {
    sender: Option<MediaSender>,
    next_sender: Option<(Instant, MediaSender)>,
    queue: VecDeque<Queued>,
    queued: usize,
    /// Bytes that may leave now.
    allowance: f32,
    /// Sealed packets of recent frames, by source and frame.
    sent: BTreeMap<(Source, u32), Kept>,
}

impl Outgoing {
    /// To the next one, if it is time.
    fn change_key(&mut self, now: Instant) {
        if self.next_sender.as_ref().is_some_and(|(t, _)| now >= *t) {
            self.sender = self.next_sender.take().map(|(_, s)| s);
        }
    }
}

struct Queued {
    packet: Bytes,
    /// To note when it left.
    of: Option<(Source, u32, u16)>,
}

struct Kept {
    since: Instant,
    /// Each piece and when it last left.
    pieces: Vec<(Bytes, Option<Instant>)>,
}

/// One of our videos.
#[derive(Default)]
struct Ours {
    on: AtomicBool,
    /// What its encoder may use, b/s; 0: nothing for now.
    bps: AtomicU32,
    key_wanted: AtomicBool,
    /// Number of the next frame, over the whole call.
    next: AtomicU32,
    last_key: Mutex<Option<Instant>>,
}

/// A video of someone else.
struct Theirs {
    frames: Receiver,
    /// Started with its first frame.
    decoder: Option<Box<dyn Decode>>,
    /// Said to be shown.
    showing: bool,
    /// When its last packet came.
    heard: Instant,
    /// Since when we lack its next frame.
    lacking: Option<Instant>,
    stalled: bool,
}

#[derive(Default)]
struct Incoming {
    videos: HashMap<(IdentityKey, Source), Theirs>,
    heard: HashMap<IdentityKey, Instant>,
    decoders: Option<Arc<dyn DecoderFactory>>,
}

#[derive(Default)]
pub struct Video {
    me: Mutex<IdentityKey>,
    out: Mutex<Outgoing>,
    camera: Ours,
    screen: Ours,
    incoming: Mutex<Incoming>,
    /// For all our videos, headers included.
    budget: AtomicU32,
    /// What the relay says the others can take.
    cap: AtomicU32,
    said: Mutex<Option<Instant>>,
    on_change: Mutex<Option<OnChange>>,
    pub packets_sent: AtomicU64,
    pub packets_resent: AtomicU64,
    /// Bytes given to the transport, for the rate control.
    pub bytes_sent: AtomicU64,
    /// Frames handed to decoders.
    pub frames_received: AtomicU64,
}

impl Video {
    fn ours(&self, s: Source) -> &Ours {
        match s {
            Source::Camera => &self.camera,
            Source::Screen => &self.screen,
        }
    }

    pub(crate) fn wire(&self, decoders: Arc<dyn DecoderFactory>, on_change: OnChange) {
        self.incoming.lock().decoders = Some(decoders);
        *self.on_change.lock() = Some(on_change);
    }

    pub fn reset(&self) {
        *self.out.lock() = Outgoing::default();
        for s in Source::ALL {
            let o = self.ours(s);
            o.on.store(false, Ordering::Release);
            o.bps.store(0, Ordering::Relaxed);
            o.key_wanted.store(false, Ordering::Relaxed);
            o.next.store(0, Ordering::Relaxed);
            *o.last_key.lock() = None;
        }
        let mut i = self.incoming.lock();
        i.videos.clear();
        i.heard.clear();
        drop(i);
        self.budget.store(0, Ordering::Relaxed);
        self.cap.store(MAX_VIDEO, Ordering::Relaxed);
        *self.said.lock() = None;
    }

    /// Our new key, in use after `delay` like the voice's
    /// ([`MediaShared::set_sender`]).
    pub fn set_sender(&self, me: IdentityKey, s: MediaSender, delay: Option<Duration>) {
        *self.me.lock() = me;
        let mut out = self.out.lock();
        match delay {
            Some(d) if out.sender.is_some() => out.next_sender = Some((Instant::now() + d, s)),
            _ => {
                out.sender = Some(s);
                out.next_sender = None;
            }
        }
    }

    // -------------------------------------------------------------- our videos

    pub fn show(&self, s: Source, on: bool) {
        self.ours(s).on.store(on, Ordering::Release);
        if on {
            self.ours(s).key_wanted.store(true, Ordering::Relaxed);
        } else {
            let mut out = self.out.lock();
            let mut freed = 0;
            out.queue.retain(|q| {
                let keep = q.of.is_none_or(|(of, ..)| of != s);
                freed += if keep { 0 } else { q.packet.len() };
                keep
            });
            out.queued -= freed;
            out.sent.retain(|(of, _), _| *of != s);
        }
        self.share_budget();
        *self.said.lock() = None; // tell the others now
    }

    pub fn shows(&self, s: Source) -> bool {
        self.ours(s).on.load(Ordering::Acquire)
    }

    pub fn showing(&self) -> bool {
        Source::ALL.iter().any(|s| self.shows(*s))
    }

    /// What our uplink can take besides voice (0 without a video).
    pub fn set_budget(&self, call_budget: u32) {
        let left = call_budget.saturating_sub(MAX_WIRE);
        self.budget.store(left, Ordering::Relaxed);
        self.share_budget();
    }

    pub fn set_cap(&self, bps: u32) {
        self.cap.store(bps, Ordering::Relaxed);
        self.share_budget();
    }

    fn rate(&self) -> u32 {
        let r = (self.budget.load(Ordering::Relaxed)).min(self.cap.load(Ordering::Relaxed));
        if r < MIN_VIDEO { 0 } else { r }
    }

    /// The screen has most of it: it is what everyone looks at.
    fn share_budget(&self) {
        let rate = self.rate();
        let (camera, screen) = match (self.shows(Source::Camera), self.shows(Source::Screen)) {
            (true, false) => (rate.min(CAMERA_BPS), 0),
            (false, true) => (0, rate),
            (true, true) => {
                let camera = (rate / 4).min(CAMERA_BESIDE_BPS);
                (camera, rate - camera)
            }
            (false, false) => (0, 0),
        };
        for (s, bps) in [(Source::Camera, camera), (Source::Screen, screen)] {
            let bps = (bps as u64 * PAYLOAD_PCT as u64 / 100) as u32;
            let before = self.ours(s).bps.swap(bps, Ordering::Relaxed);
            if before == 0 && bps > 0 {
                self.ours(s).key_wanted.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Bytes our videos may keep in the transport's queue; the voice has
    /// them in front of it.
    pub fn queue_room(&self) -> usize {
        match self.rate() {
            0 => 0,
            r => (r / 8 * QUEUE_MS / 1000).max(4000) as usize,
        }
    }

    /// The rate for the encoder of `s`, or `None` when it should not make a
    /// frame now: nothing to use, or the last ones have not left yet.
    pub fn encoder_rate(&self, s: Source) -> Option<u32> {
        let bps = self.ours(s).bps.load(Ordering::Relaxed);
        // no more than an eighth of a second of video ahead of it
        let waiting = self.out.lock().queued as u64;
        (bps > 0 && waiting * 8 * 8 < bps as u64).then_some(bps)
    }

    /// Whether the next frame of `s` must be a key frame. Taken once.
    pub fn take_key_wanted(&self, s: Source) -> bool {
        let o = self.ours(s);
        let mut last = o.last_key.lock();
        if last.is_some_and(|t| t.elapsed() < KEY_EVERY) || !o.key_wanted.load(Ordering::Relaxed) {
            return false;
        }
        o.key_wanted.store(false, Ordering::Relaxed);
        *last = Some(Instant::now());
        true
    }

    /// Whether one was asked for (a still screen then has a frame to send).
    pub fn key_wanted(&self, s: Source) -> bool {
        self.ours(s).key_wanted.load(Ordering::Relaxed)
    }

    /// Seal an encoded frame, and queue it.
    pub fn send(&self, source: Source, key: bool, time_ms: u32, data: Bytes) {
        if !self.shows(source) {
            return;
        }
        let now = Instant::now();
        let mut out = self.out.lock();
        let out = &mut *out;
        out.change_key(now);
        let Some(sender) = out.sender.as_mut() else {
            return;
        };
        let number = self.ours(source).next.load(Ordering::Relaxed);
        let (mut plain, mut sealed) = (Vec::new(), Vec::new());
        let mut pieces = Vec::new();
        for p in split(source, key, number, time_ms, data) {
            p.write(&mut plain);
            sender.seal_as(MediaKind::Video, &plain, &mut sealed);
            let packet = Bytes::copy_from_slice(&sealed);
            out.queued += packet.len();
            out.queue.push_back(Queued {
                packet: packet.clone(),
                of: Some((source, number, p.index)),
            });
            pieces.push((packet, None));
        }
        if pieces.is_empty() {
            return; // nothing, or too much
        }
        self.ours(source).next.store(number + 1, Ordering::Relaxed);
        out.sent.retain(|_, k| now.duration_since(k.since) < KEEP);
        out.sent.insert((source, number), Kept { since: now, pieces });
    }

    fn resend(&self, source: Source, frame: u32, wanted: &[u16]) {
        let now = Instant::now();
        let mut out = self.out.lock();
        let out = &mut *out;
        let Some(kept) = out.sent.get_mut(&(source, frame)) else {
            // too old, or never sent: what follows cannot be decoded
            if frame < self.ours(source).next.load(Ordering::Relaxed) {
                self.ours(source).key_wanted.store(true, Ordering::Relaxed);
            }
            return;
        };
        let count = kept.pieces.len() as u16;
        let all: Vec<u16> = (0..count).collect();
        let wanted = if wanted.is_empty() { &all } else { wanted };
        // before what is new, which needs them
        for i in wanted.iter().rev() {
            let Some((packet, left)) = kept.pieces.get_mut(*i as usize) else {
                continue;
            };
            // still in the queue, or just gone
            if left.is_none_or(|t| now.duration_since(t) < RESEND_EVERY) {
                continue;
            }
            *left = None;
            out.queued += packet.len();
            out.queue.push_front(Queued {
                packet: packet.clone(),
                of: Some((source, frame, *i)),
            });
            self.packets_resent.fetch_add(1, Ordering::Relaxed);
        }
    }

    // ----------------------------------------------------------- what we get

    /// Whether anyone shows something.
    pub fn receiving(&self) -> bool {
        self.incoming.lock().videos.values().any(|v| v.showing)
    }

    /// Who shows what, and whether it is interrupted.
    pub fn theirs(&self) -> Vec<(IdentityKey, Source, bool)> {
        let i = self.incoming.lock();
        let mut v: Vec<_> = (i.videos.iter())
            .filter(|(_, v)| v.showing)
            .map(|((id, s), v)| (*id, *s, v.stalled))
            .collect();
        v.sort_unstable();
        v
    }

    fn changed(&self) {
        if let Some(f) = &*self.on_change.lock() {
            f();
        }
    }

    /// They left the call.
    pub fn remove(&self, who: &IdentityKey) {
        let mut i = self.incoming.lock();
        i.videos.retain(|(id, _), _| id != who);
        i.heard.remove(who);
    }

    /// A packet of someone in the call, opened.
    pub fn on_packet(&self, from: IdentityKey, kind: MediaKind, body: Vec<u8>) {
        let now = Instant::now();
        match kind {
            MediaKind::Voice => {}
            MediaKind::Video => {
                let Some(p) = Piece::parse(body.into()) else {
                    return;
                };
                let mut i = self.incoming.lock();
                let at = (from, p.source);
                let v = i.video(at);
                v.heard = now;
                v.frames.push(p, now);
                self.decode_ready(&mut i, at);
            }
            MediaKind::Control => match Control::parse(&body) {
                Some(Control::Showing { camera, screen }) => self.on_showing(
                    from,
                    [(Source::Camera, camera), (Source::Screen, screen)],
                    now,
                ),
                Some(Control::Again {
                    of,
                    source,
                    frame,
                    pieces,
                }) if of == *self.me.lock() => self.resend(source, frame, &pieces),
                Some(Control::Refresh { of, source }) if of == *self.me.lock() => {
                    self.ours(source).key_wanted.store(true, Ordering::Relaxed);
                }
                _ => {}
            },
        }
    }

    fn on_showing(&self, from: IdentityKey, shown: [(Source, Option<u32>); 2], now: Instant) {
        let mut i = self.incoming.lock();
        i.heard.insert(from, now);
        let mut changed = false;
        for (source, last) in shown {
            let at = (from, source);
            match last {
                Some(last) => {
                    let v = i.video(at);
                    changed |= !v.showing;
                    v.showing = true;
                    // one before its first frame: none yet
                    if last > 0 {
                        v.frames.expect(last - 1, now);
                    }
                }
                None => changed |= i.videos.remove(&at).is_some_and(|v| v.showing),
            }
        }
        drop(i);
        if changed {
            self.changed();
        }
    }

    fn decode_ready(&self, i: &mut Incoming, at: (IdentityKey, Source)) {
        let decoders = i.decoders.clone();
        let v = i.video(at);
        while let Some(f) = v.frames.take() {
            if v.decoder.is_none() {
                v.decoder = decoders.as_ref().map(|d| d.open(at.0, at.1));
            }
            self.frames_received.fetch_add(1, Ordering::Relaxed);
            if v.decoder.as_mut().is_some_and(|d| !d.frame(f)) {
                v.frames.start_over();
            }
        }
    }

    /// The decoder of a video failed after it took the frame.
    #[cfg(target_arch = "wasm32")]
    pub fn start_over(&self, who: IdentityKey, source: Source) {
        if let Some(v) = self.incoming.lock().videos.get_mut(&(who, source)) {
            v.frames.start_over();
        }
    }

    // -------------------------------------------------------------- every tick

    /// Send what is due; `rtt` is the round trip to the relay.
    fn tick(&self, media: &MediaShared, now: Instant, dt: Duration, rtt: Duration) {
        self.pace(media, dt, now);
        self.look_after_incoming(media, now, rtt);
        let shown = self.showing();
        let mut said = self.said.lock();
        // once more after the last video stopped, then nothing
        let due = match *said {
            None => true,
            Some(t) => shown && now.duration_since(t) >= SAY_EVERY,
        };
        if due {
            let last = |s: Source| {
                let next = self.ours(s).next.load(Ordering::Relaxed);
                self.shows(s).then_some(next)
            };
            let c = Control::Showing {
                camera: last(Source::Camera),
                screen: last(Source::Screen),
            };
            if self.say(media, &c) {
                *said = Some(now);
            }
        }
    }

    fn pace(&self, media: &MediaShared, dt: Duration, now: Instant) {
        let rate = self.rate();
        let mut out = self.out.lock();
        // somewhat faster than the average: frames are not all of one size
        let bytes = rate as f32 / 8.0 * 1.5;
        let burst = (bytes * 0.02).max(3000.0);
        out.allowance = (out.allowance + bytes * dt.as_secs_f32()).min(burst);
        let room = self.queue_room();
        while out.allowance > 0.0 {
            let Some(q) = out.queue.front() else { break };
            if !media.send_sealed(q.packet.clone(), room) {
                break;
            }
            let q = out.queue.pop_front().expect("just seen");
            out.queued -= q.packet.len();
            let wire = q.packet.len() + TRANSPORT_OVERHEAD_BYTES as usize;
            out.allowance -= wire as f32;
            self.packets_sent.fetch_add(1, Ordering::Relaxed);
            self.bytes_sent.fetch_add(wire as u64, Ordering::Relaxed);
            if let Some((source, frame, i)) = q.of
                && let Some(kept) = out.sent.get_mut(&(source, frame))
            {
                kept.pieces[i as usize].1 = Some(now);
            }
        }
    }

    fn look_after_incoming(&self, media: &MediaShared, now: Instant, rtt: Duration) {
        let mut asks = Vec::new();
        let mut changed = false;
        {
            let mut i = self.incoming.lock();
            let i = &mut *i;
            let heard = &i.heard;
            i.videos.retain(|(id, _), v| {
                let gone = match v.showing {
                    true => (heard.get(id)).is_none_or(|t| now.duration_since(*t) > SILENT),
                    // a packet that came after the last one of its video
                    false => now.duration_since(v.heard) > UNANNOUNCED,
                };
                changed |= gone && v.showing;
                !gone
            });
            for ((id, source), v) in &mut i.videos {
                if !v.showing {
                    continue;
                }
                // to the relay, to them, and back
                for ask in v.frames.ask(now, rtt * 2) {
                    let (of, source) = (*id, *source);
                    asks.push(match ask {
                        Ask::Again { frame, pieces } => Control::Again {
                            of,
                            source,
                            frame,
                            pieces,
                        },
                        Ask::Refresh => Control::Refresh { of, source },
                    });
                }
                let lacking = v.frames.lacking();
                let since = v.lacking.filter(|_| lacking);
                v.lacking = lacking.then(|| since.unwrap_or(now));
                let stalled = v.lacking.is_some_and(|t| now.duration_since(t) > STALLED);
                changed |= stalled != v.stalled;
                v.stalled = stalled;
            }
        }
        for c in asks {
            self.say(media, &c);
        }
        if changed {
            self.changed();
        }
    }

    /// Tell the others something, ahead of any video.
    fn say(&self, media: &MediaShared, c: &Control) -> bool {
        let mut sealed = Vec::new();
        {
            let mut out = self.out.lock();
            out.change_key(Instant::now());
            let Some(s) = out.sender.as_mut() else {
                return false;
            };
            s.seal_as(MediaKind::Control, &c.write(), &mut sealed);
        }
        media.send_sealed(sealed.into(), usize::MAX)
    }
}

impl Incoming {
    fn video(&mut self, at: (IdentityKey, Source)) -> &mut Theirs {
        self.videos.entry(at).or_insert_with(|| Theirs {
            frames: Receiver::default(),
            decoder: None,
            showing: false,
            heard: Instant::now(),
            lacking: None,
            stalled: false,
        })
    }
}

/// Moves the videos of the calls, until the client stops.
pub(crate) async fn run(net: Arc<crate::net::Net>, media: Arc<MediaShared>) {
    let mut last = Instant::now();
    while !net.is_stopped() {
        let idle = !media.active.load(Ordering::Acquire);
        rt::sleep(if idle { 20 * TICK } else { TICK }).await;
        let now = Instant::now();
        if !idle {
            let rtt = Duration::from_millis(net.path().rtt_ms.unwrap_or(100) as u64);
            media.video.tick(&media, now, now.duration_since(last), rtt);
        }
        last = now;
    }
}
