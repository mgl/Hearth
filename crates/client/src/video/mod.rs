//! The videos of a call, camera and screen, between what makes and shows the
//! pictures (this machine's codec, or the page's: [`platform`]) and the
//! network: encrypted, paced, asked for again when lost.
//!
//! Voice comes first. A video only gets what is left of the budget
//! ([`Video::set_budget`]), leaves in small batches so that no queue builds
//! ahead of the voice, and stops when too little is left.

mod pictures;
#[cfg(native_video)]
#[path = "native.rs"]
pub(crate) mod platform;
#[cfg(target_arch = "wasm32")]
#[path = "web.rs"]
pub(crate) mod platform;
#[cfg(not(any(native_video, target_arch = "wasm32")))]
#[path = "disabled.rs"]
pub(crate) mod platform;
mod screens;

pub use pictures::{Picture, Pictures, Shown};
pub use screens::Watch;

use crate::congestion::versions;
use crate::media::{MediaShared, Timeline};
use crate::rt::{self, Instant};
use bytes::Bytes;
use clos_crypto::media::{MediaSender, OwnKey};
use clos_proto::IdentityKey;
use clos_proto::media::{HEADER_LEN, MAX_MEDIA_PACKET, MAX_PROOFS, MediaKind, PROOF_LEN, Version};
use clos_proto::rate::{MAX_VIDEO, MAX_WIRE, MIN_VIDEO, SOUND_ONLY, TRANSPORT_OVERHEAD_BYTES};
use clos_video::packet::{Control, Piece, Sent, Stream, split};
use clos_video::receive::{Ask, Frame, Receiver};
use clos_video::{Codec, Codecs, Source};
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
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
/// A member who asked for nothing this long starts with a full allowance.
const FORGET_RESENDS: Duration = Duration::from_secs(10);
/// Nor is a key frame made more often, whoever asks.
const KEY_EVERY: Duration = Duration::from_millis(700);
const SAY_EVERY: Duration = Duration::from_secs(1);
/// The codecs we read are said this often to those who show something, and no
/// more than so often when they send another.
const READ_EVERY: Duration = Duration::from_secs(5);
const READ_AGAIN: Duration = Duration::from_millis(200);
/// What a member reads no longer counts once not said for this long.
const READ_FOR: Duration = Duration::from_secs(16);
/// A member who said nothing for this long shows nothing any more.
const SILENT: Duration = Duration::from_secs(5);
/// A video without a new picture for this long, though there are some, is
/// said to be interrupted.
const STALLED: Duration = Duration::from_secs(3);
/// Most video for a camera, and for a camera beside a screen.
const CAMERA_BPS: u32 = 1_500_000;
const CAMERA_BESIDE_BPS: u32 = 400_000;
/// For the sound of a screen: an eighth of its rate, within these.
const MIN_SOUND_BPS: u32 = 24_000;
const MAX_SOUND_BPS: u32 = 64_000;
/// Its packets per second, of 40 ms each.
const SOUND_PACKETS: u32 = 25;
/// Of a video's budget, what is not headers.
const PAYLOAD_PCT: u32 = 88;

/// Without a packet for this long, a video that is not said to be shown is
/// forgotten.
const UNANNOUNCED: Duration = Duration::from_secs(2);

/// Whether `now` is less than `d` after `t`.
fn within(d: Duration, t: Instant, now: Instant) -> bool {
    now.duration_since(t) < d
}

/// Something to show.
#[derive(Debug, Clone)]
#[cfg_attr(not(native_video), allow(dead_code))]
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
    /// The codecs it decodes, which may change.
    fn reads(&self) -> Codecs;
}

/// Tells the engine that who shows what changed.
pub(crate) type OnChange = Box<dyn Fn() + Send + Sync>;

/// Seal under one of our keys.
struct Senders {
    video: MediaSender,
    /// The full version and the light one.
    #[cfg_attr(not(all(native_audio, native_video)), allow(dead_code))]
    sound: [MediaSender; 2],
}

#[derive(Default)]
struct Outgoing {
    sender: Option<Senders>,
    next_sender: Option<(Instant, Senders)>,
    /// Of the sound of our screen.
    timeline: Timeline,
    queue: VecDeque<Queued>,
    queued: usize,
    /// Bytes that may leave now.
    allowance: f32,
    /// Sealed packets of recent frames.
    sent: BTreeMap<(Stream, u32), Kept>,
    /// What each member may still have sent again.
    resent: HashMap<IdentityKey, Resends>,
}

/// The bytes that one member may ask for again: a second of the video at
/// once, then a quarter of its rate. More is not loss that sending again
/// mends, and whoever asks without end would keep the video from going on for
/// everyone.
struct Resends {
    at: Instant,
    left: f32,
}

impl Resends {
    /// Whether `bytes` more may leave for them at `now`, of a video of `bps`.
    fn take(&mut self, bytes: usize, bps: u32, now: Instant) -> bool {
        let second = bps.max(MIN_VIDEO) as f32 / 8.;
        let since = now.saturating_duration_since(self.at).as_secs_f32();
        self.left = (self.left + since * second / 4.).min(second);
        self.at = now;
        let may = self.left >= bytes as f32;
        if may {
            self.left -= bytes as f32;
        }
        may
    }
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
    of: Option<(Stream, u32, u16)>,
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
    full: Making,
    light: Making,
}

/// One version of it.
#[derive(Default)]
struct Making {
    /// What its encoder may use, b/s; 0: nothing for now.
    bps: AtomicU32,
    key_wanted: AtomicBool,
    /// Number of the next frame, over the whole call.
    next: AtomicU32,
    last_key: Mutex<Option<Instant>>,
}

/// Whether we make two versions. An uplink that turned out to have no room for
/// both is not tried again at once: each try costs the voice a queue.
#[derive(Default)]
struct Two {
    on: bool,
    since: Option<Instant>,
    not_before: Option<Instant>,
    wait: Duration,
}

impl Two {
    const WAIT: Duration = Duration::from_secs(10);
    const WAIT_MAX: Duration = Duration::from_secs(80);
    /// Both for this long show that there is room.
    const PROVEN: Duration = Duration::from_secs(30);

    fn may_start(&self, now: Instant) -> bool {
        self.not_before.is_none_or(|t| now >= t)
    }

    /// `wanted`: some still need the light one.
    fn set(&mut self, on: bool, wanted: bool, now: Instant) {
        if self.on && !on && wanted {
            let lasted = self.since.map_or(Duration::ZERO, |t| now.duration_since(t));
            self.wait = match lasted >= Self::PROVEN {
                true => Self::WAIT,
                false => (2 * self.wait).clamp(Self::WAIT, Self::WAIT_MAX),
            };
            self.not_before = Some(now + self.wait);
        }
        if on && !self.on {
            self.since = Some(now);
        }
        self.on = on;
    }
}

/// A video of someone else.
struct Theirs {
    /// The full version and the light one. The relay gives us one of them,
    /// and may change: the picture stays until the other has a key frame.
    versions: [Receiver; 2],
    /// The latest frame of each that we heard of.
    latest: [Option<u32>; 2],
    /// Whether it is the light one that comes now, and that is shown.
    coming: bool,
    shown: bool,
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

impl Theirs {
    fn new(now: Instant) -> Self {
        Self {
            versions: Default::default(),
            latest: [None; 2],
            coming: false,
            shown: false,
            decoder: None,
            showing: false,
            heard: now,
            lacking: None,
            stalled: false,
        }
    }

    fn push(&mut self, light: bool, p: Piece, now: Instant) {
        // a frame sent again does not tell which version comes now
        let latest = &mut self.latest[usize::from(light)];
        if latest.is_none_or(|n| p.frame > n) {
            *latest = Some(p.frame);
            self.coming = light;
        }
        self.versions[usize::from(light)].push(p, now);
    }

    /// The next frame to decode, if it is there.
    fn take(&mut self) -> Option<Frame> {
        if self.coming != self.shown
            && let Some(key) = self.versions[usize::from(self.coming)].take()
        {
            self.versions[usize::from(self.shown)].start_over();
            self.shown = self.coming;
            return Some(key);
        }
        self.versions[usize::from(self.shown)].take()
    }

    fn start_over(&mut self) {
        self.versions.iter_mut().for_each(Receiver::start_over);
    }

    /// The versions to ask for what is missing: the one that comes, or both
    /// when nothing came yet, if there are two.
    fn wanted(&self) -> impl Iterator<Item = bool> + use<> {
        let (coming, unknown) = (self.coming, self.latest == [None; 2]);
        [false, true]
            .into_iter()
            .filter(move |light| *light == coming || unknown)
    }

    /// They said how much they sent.
    fn expect(&mut self, sent: Sent, now: Instant) {
        for light in self.wanted() {
            let count = if light { sent.light } else { sent.full };
            // one before its first frame: none yet
            if let Some(last) = count.checked_sub(1) {
                self.versions[usize::from(light)].expect(last, now);
            }
        }
    }
}

#[derive(Default)]
struct Incoming {
    videos: HashMap<(IdentityKey, Source), Theirs>,
    heard: HashMap<IdentityKey, Instant>,
    /// The codecs that each decodes, and when they said so.
    reads: HashMap<IdentityKey, (Codecs, Instant)>,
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
    /// The same of those with a poor connection, who need a light version; 0:
    /// nobody does.
    light_cap: AtomicU32,
    /// And what all can take, them included, of a single version.
    one_cap: AtomicU32,
    two: Mutex<Two>,
    /// What the relay last said of the version it gives us.
    #[cfg(test)]
    gets_light: AtomicBool,
    /// What the user lets our videos take; 0 for no limit.
    most: AtomicU32,
    /// Bytes of proofs in each packet we send.
    proof_bytes: AtomicU32,
    /// Whether the sound of our screen is to be heard with it.
    pub sound_wanted: AtomicBool,
    /// Whether movement comes before what is written, in our screen.
    pub smooth: AtomicBool,
    /// Bits per second for that sound, headers aside; 0 when there is none to
    /// send. In the full version, and in the light one.
    sound_bps: [AtomicU32; 2],
    /// Whether the graphics card may encode and decode.
    pub card: Arc<AtomicBool>,
    /// Nobody looks: nothing is decoded.
    unseen: AtomicBool,
    /// The user is absent: nothing is decoded either, and our camera is
    /// paused.
    absent: AtomicBool,
    said: Mutex<Said>,
    /// The codecs that all who get our videos decode ([`Codecs::bits`]).
    read_by_all: AtomicU8,
    /// Those we were last said to decode.
    we_read: Mutex<(Codecs, Said)>,
    on_change: Mutex<Option<OnChange>>,
    pub packets_sent: AtomicU64,
    pub packets_resent: AtomicU64,
    /// Bytes given to the transport, for the rate control.
    pub bytes_sent: AtomicU64,
    /// Frames handed to decoders.
    pub frames_received: AtomicU64,
    /// Requests for something lost.
    pub asked: AtomicU64,
}

impl Video {
    fn ours(&self, s: Source) -> &Ours {
        match s {
            Source::Camera => &self.camera,
            Source::Screen => &self.screen,
        }
    }

    fn making(&self, s: Stream) -> &Making {
        let ours = self.ours(s.source);
        if s.light { &ours.light } else { &ours.full }
    }

    fn want_key(&self, s: Source) {
        for of in [s.full(), s.light()] {
            self.making(of).key_wanted.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn wire(&self, decoders: Arc<dyn DecoderFactory>, on_change: OnChange) {
        self.incoming.lock().decoders = Some(decoders);
        *self.on_change.lock() = Some(on_change);
    }

    pub fn reset(&self) {
        *self.out.lock() = Outgoing::default();
        for s in Source::ALL {
            self.ours(s).on.store(false, Ordering::Release);
        }
        for s in Stream::ALL {
            let m = self.making(s);
            m.bps.store(0, Ordering::Relaxed);
            m.key_wanted.store(false, Ordering::Relaxed);
            m.next.store(0, Ordering::Relaxed);
            *m.last_key.lock() = None;
        }
        let mut i = self.incoming.lock();
        i.videos.clear();
        i.heard.clear();
        i.reads.clear();
        drop(i);
        self.read_by_all
            .store(Codecs::AV1.bits(), Ordering::Relaxed);
        *self.we_read.lock() = Default::default();
        self.absent.store(false, Ordering::Relaxed);
        self.budget.store(0, Ordering::Relaxed);
        self.cap.store(MAX_VIDEO, Ordering::Relaxed);
        self.light_cap.store(0, Ordering::Relaxed);
        self.one_cap.store(0, Ordering::Relaxed);
        *self.two.lock() = Two::default();
        #[cfg(test)]
        self.gets_light.store(false, Ordering::Relaxed);
        *self.said.lock() = Said::default();
    }

    /// Our new key, in use after `delay` like the voice's
    /// ([`MediaShared::set_sender`]).
    pub fn set_key(&self, me: IdentityKey, epoch: u32, key: &OwnKey, delay: Option<Duration>) {
        let s = Senders {
            video: MediaSender::video(&me, epoch, key),
            sound: [
                MediaSender::sound(&me, epoch, key),
                MediaSender::light_sound(&me, epoch, key),
            ],
        };
        *self.me.lock() = me;
        self.proof_bytes
            .store(s.video.proof_bytes() as u32, Ordering::Relaxed);
        self.share_budget();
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
        self.ours_changed(s);
    }

    fn ours_changed(&self, s: Source) {
        if self.shows(s) {
            self.want_key(s);
        } else {
            let mut out = self.out.lock();
            let mut freed = 0;
            out.queue.retain(|q| {
                let keep = q.of.is_none_or(|(of, ..)| of.source != s);
                freed += if keep { 0 } else { q.packet.len() };
                keep
            });
            out.queued -= freed;
            out.sent.retain(|(of, _), _| of.source != s);
        }
        self.share_budget();
        self.said.lock().changed = true; // tell the others now
    }

    /// Whether it is on, though it may be paused.
    pub fn is_on(&self, s: Source) -> bool {
        self.ours(s).on.load(Ordering::Acquire)
    }

    /// Whether the others get it.
    pub fn shows(&self, s: Source) -> bool {
        self.is_on(s) && !(s == Source::Camera && self.absent.load(Ordering::Relaxed))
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

    /// What the relay says the others can take. Those with a poor connection,
    /// or who show our video small, are apart if there are some: what they
    /// take, and what all can if there is one version only.
    pub fn set_caps(&self, bps: u32, light: Option<(u32, u32)>) {
        let (light, one) = light.unwrap_or((0, bps));
        self.cap.store(bps, Ordering::Relaxed);
        self.light_cap.store(light, Ordering::Relaxed);
        self.one_cap.store(one, Ordering::Relaxed);
        self.share_budget();
    }

    /// Whether the relay gives us the light version of the videos.
    #[cfg(test)]
    pub fn gets_light(&self) -> bool {
        self.gets_light.load(Ordering::Relaxed)
    }

    /// Which version the relay gives us from now on: the light one of the
    /// videos of `light`, the full one of the others.
    pub fn set_version(&self, light: &[IdentityKey]) {
        #[cfg(test)]
        self.gets_light.store(!light.is_empty(), Ordering::Relaxed);
        let mut i = self.incoming.lock();
        for ((who, _), v) in i.videos.iter_mut() {
            v.coming = light.contains(who) && v.latest[1].is_some();
        }
    }

    pub fn set_most(&self, bps: u32) {
        self.most.store(bps, Ordering::Relaxed);
        self.share_budget();
    }

    #[cfg(test)]
    pub fn most(&self) -> u32 {
        self.most.load(Ordering::Relaxed)
    }

    /// Whether some need a light version, and our uplink never showed that it
    /// has room for both. What we send says nothing of it: it has to be tried.
    pub fn lacks_room(&self) -> bool {
        let two = self.two.lock();
        self.light_cap.load(Ordering::Relaxed) >= MIN_VIDEO
            && !two.on
            && two.may_start(Instant::now())
    }

    /// Of all our videos together.
    fn rate(&self) -> u32 {
        let (full, light) = self.rates();
        full + light
    }

    /// Of the full version and of the light one; 0 for none.
    fn rates(&self) -> (u32, u32) {
        let all = [&self.budget, &self.cap, &self.light_cap, &self.most];
        let [budget, cap, light, most] = all.map(|r| r.load(Ordering::Relaxed));
        let one = self.one_cap.load(Ordering::Relaxed);
        let most = if most == 0 { MAX_VIDEO } else { most };
        // less is no video
        let wanted = Some(light).filter(|bps| *bps >= MIN_VIDEO);
        let two = self.two.lock();
        let light = wanted.filter(|_| two.on || two.may_start(Instant::now()));
        let own = budget.min(most);
        let (full, light) = match versions(own, cap, light, two.on) {
            // without room for a second version, or until it may be tried
            // again, all get what suits the slowest of them: more than the
            // light one when it is only for who shows our video small
            (_, None) if wanted.is_some() => (own.min(one), None),
            both => both,
        };
        if full < MIN_VIDEO {
            return (0, 0);
        }
        let light = light.filter(|bps| *bps >= MIN_VIDEO);
        (full, light.unwrap_or(0))
    }

    /// The screen has most of it: it is what everyone looks at.
    fn share_budget(&self) {
        let (full, light) = self.rates();
        let wanted = self.light_cap.load(Ordering::Relaxed) >= MIN_VIDEO;
        let wanted = wanted && self.budget.load(Ordering::Relaxed) >= MIN_VIDEO;
        self.two.lock().set(light > 0, wanted, Instant::now());
        for (rate, light) in [(full, false), (light, true)] {
            self.share_version(rate, light);
        }
    }

    fn share_version(&self, rate: u32, light: bool) {
        let (camera, screen) = match (self.shows(Source::Camera), self.shows(Source::Screen)) {
            (true, false) => (rate.min(CAMERA_BPS), 0),
            (false, true) => (0, rate),
            (true, true) => {
                let camera = (rate / 4).min(CAMERA_BESIDE_BPS);
                (camera, rate - camera)
            }
            (false, false) => (0, 0),
        };
        let screen = self.share_with_sound(screen, light);
        // the proofs of a group call come on top of a full packet
        let packet = (MAX_MEDIA_PACKET - MAX_PROOFS * PROOF_LEN) as u64;
        let packet = packet + u64::from(TRANSPORT_OVERHEAD_BYTES);
        let proofs = u64::from(self.proof_bytes.load(Ordering::Relaxed));
        for (s, bps) in [(Source::Camera, camera), (Source::Screen, screen)] {
            let bps =
                (u64::from(bps) * u64::from(PAYLOAD_PCT) / 100 * packet / (packet + proofs)) as u32;
            let making = self.making(s.version(light));
            let before = making.bps.swap(bps, Ordering::Relaxed);
            if before == 0 && bps > 0 {
                making.key_wanted.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Of the screen's rate, what its sound leaves.
    fn share_with_sound(&self, screen: u32, light: bool) -> u32 {
        let headers = HEADER_LEN as u32 + 16 + TRANSPORT_OVERHEAD_BYTES;
        let headers = headers + self.proof_bytes.load(Ordering::Relaxed);
        let headers = headers * 8 * SOUND_PACKETS;
        // the others hear it, and none of them looks
        let alone = !light
            && self.shows(Source::Screen)
            && self.cap.load(Ordering::Relaxed) == SOUND_ONLY
            && self.budget.load(Ordering::Relaxed) >= SOUND_ONLY;
        let bps = match (self.sound_wanted.load(Ordering::Relaxed), screen) {
            (true, 0) if alone => SOUND_ONLY.saturating_sub(headers).max(MIN_SOUND_BPS),
            (true, 1..) => (screen / 8).clamp(MIN_SOUND_BPS, MAX_SOUND_BPS),
            _ => 0,
        };
        self.sound_bps[usize::from(light)].store(bps, Ordering::Relaxed);
        match bps {
            0 => screen,
            _ => screen.saturating_sub(bps + headers),
        }
    }

    /// How the packets of a version are marked.
    fn version(&self, light: bool) -> Version {
        match (light, self.two.lock().on) {
            (true, _) => Version::Light,
            (false, true) => Version::Full,
            (false, false) => Version::Only,
        }
    }

    pub fn set_sound(&self, on: bool) {
        self.sound_wanted.store(on, Ordering::Relaxed);
        self.share_budget();
    }

    /// The rate for the encoder of our screen's sound, in one version or the
    /// other, `None` when it is not to be sent.
    #[cfg_attr(not(all(native_audio, native_video)), allow(dead_code))]
    pub fn sound_rate(&self, light: bool) -> Option<u32> {
        match self.sound_bps[usize::from(light)].load(Ordering::Relaxed) {
            0 => None,
            bps => Some(bps),
        }
    }

    /// Send a packet of our screen's sound, of so many frames of 20 ms from
    /// this one on, ahead of the pictures, whose rate it is part of.
    #[cfg_attr(not(all(native_audio, native_video)), allow(dead_code))]
    pub fn send_sound(
        &self,
        media: &MediaShared,
        opus: &[u8],
        (at, frames): (u64, u64),
        light: bool,
    ) {
        let version = self.version(light);
        let mut sealed = Vec::new();
        {
            let mut out = self.out.lock();
            out.change_key(Instant::now());
            let out = &mut *out;
            let Some(s) = out.sender.as_mut() else {
                return;
            };
            let at = out.timeline.place(at, frames);
            s.sound[usize::from(light)].seal_at((version, at), opus, frames, &mut sealed);
            out.allowance -= (sealed.len() + TRANSPORT_OVERHEAD_BYTES as usize) as f32;
        }
        let wire = sealed.len() as u64 + u64::from(TRANSPORT_OVERHEAD_BYTES);
        if media.send_sealed(sealed.into(), self.queue_room()) {
            self.packets_sent.fetch_add(1, Ordering::Relaxed);
            self.bytes_sent.fetch_add(wire, Ordering::Relaxed);
        }
    }

    /// Bytes our videos may keep in the transport's queue; the voice has
    /// them in front of it.
    pub fn queue_room(&self) -> usize {
        match self.rate() {
            0 if self.sound_bps[0].load(Ordering::Relaxed) == 0 => 0,
            r => (r / 8 * QUEUE_MS / 1000).max(4000) as usize,
        }
    }

    /// Bytes made and not sent yet.
    pub fn waiting(&self) -> usize {
        self.out.lock().queued
    }

    /// The rate for the encoder of `s`, or `None` when it should not make a
    /// frame now: nothing to use, or the last ones have not left yet.
    pub fn encoder_rate(&self, s: Stream) -> Option<u32> {
        let bps = self.making(s).bps.load(Ordering::Relaxed);
        if bps == 0 {
            return None;
        }
        // no more than an eighth of a second of the same version ahead of it:
        // what waits of the full one says nothing of the light one
        let waiting = {
            let out = self.out.lock();
            let same = |q: &&Queued| q.of.is_some_and(|(of, ..)| of.light == s.light);
            let waiting = out.queue.iter().filter(same);
            waiting.map(|q| q.packet.len() as u64).sum::<u64>()
        };
        (waiting * 8 * 8 < u64::from(bps)).then_some(bps)
    }

    /// Whether the next frame of `s` must be a key frame. Taken once.
    pub fn take_key_wanted(&self, s: Stream) -> bool {
        let o = self.making(s);
        let mut last = o.last_key.lock();
        let now = Instant::now();
        if last.is_some_and(|t| within(KEY_EVERY, t, now)) || !o.key_wanted.load(Ordering::Relaxed)
        {
            return false;
        }
        o.key_wanted.store(false, Ordering::Relaxed);
        *last = Some(now);
        true
    }

    /// Whether one was asked for (a still screen then has a frame to send).
    #[cfg(native_video)]
    pub fn key_wanted(&self, s: Stream) -> bool {
        self.making(s).key_wanted.load(Ordering::Relaxed)
    }

    /// The codecs that all who get our videos decode. Until someone said it,
    /// AV1.
    pub fn read_by_all(&self) -> Codecs {
        Codecs::from_bits(self.read_by_all.load(Ordering::Relaxed))
    }

    /// Work it out again, once someone said something else or left.
    fn agree(&self, i: &Incoming) {
        // whoever decodes nothing is no reason to encode for nobody
        let all = i.reads.values().map(|(c, _)| *c);
        let all = all.filter(|c| !c.is_empty()).reduce(Codecs::and);
        let all = all.unwrap_or(Codecs::AV1).bits();
        if self.read_by_all.swap(all, Ordering::Relaxed) != all {
            // even for a screen that is still
            for s in Source::ALL {
                self.want_key(s);
            }
        }
    }

    /// Seal an encoded frame, and queue it; `what`: its codec, and whether it
    /// is a key frame.
    pub fn send(&self, stream: Stream, what: (Codec, bool), time_ms: u32, data: Bytes) {
        if !self.shows(stream.source) {
            return;
        }
        let version = self.version(stream.light);
        let now = Instant::now();
        let mut out = self.out.lock();
        let out = &mut *out;
        out.change_key(now);
        let Some(sender) = out.sender.as_mut() else {
            return;
        };
        let number = self.making(stream).next.load(Ordering::Relaxed);
        let (mut plain, mut sealed) = (Vec::new(), Vec::new());
        let mut pieces = Vec::new();
        for p in split(stream.source, what, number, time_ms, data) {
            p.write(&mut plain);
            let kind = (MediaKind::Video, version);
            sender.video.seal_as(kind, &plain, &mut sealed);
            let packet = Bytes::copy_from_slice(&sealed);
            out.queued += packet.len();
            out.queue.push_back(Queued {
                packet: packet.clone(),
                of: Some((stream, number, p.index)),
            });
            pieces.push((packet, None));
        }
        if pieces.is_empty() {
            return; // nothing, or too much
        }
        self.making(stream)
            .next
            .store(number + 1, Ordering::Relaxed);
        out.sent.retain(|_, k| within(KEEP, k.since, now));
        out.sent
            .insert((stream, number), Kept { since: now, pieces });
    }

    fn resend(&self, to: IdentityKey, stream: Stream, frame: u32, wanted: &[u16]) {
        let now = Instant::now();
        let bps = self.making(stream).bps.load(Ordering::Relaxed);
        let mut out = self.out.lock();
        let out = &mut *out;
        // also while no frame is made, which is when the queue is full
        out.sent.retain(|_, k| within(KEEP, k.since, now));
        out.resent.retain(|_, r| within(FORGET_RESENDS, r.at, now));
        let full = Resends {
            at: now,
            left: f32::MAX,
        };
        let theirs = out.resent.entry(to).or_insert(full);
        let Some(kept) = out.sent.get_mut(&(stream, frame)) else {
            // too old, or never sent: what follows cannot be decoded
            if frame < self.making(stream).next.load(Ordering::Relaxed) {
                self.making(stream)
                    .key_wanted
                    .store(true, Ordering::Relaxed);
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
            if left.is_none_or(|t| within(RESEND_EVERY, t, now)) {
                continue;
            }
            if !theirs.take(packet.len(), bps, now) {
                break;
            }
            *left = None;
            out.queued += packet.len();
            out.queue.push_front(Queued {
                packet: packet.clone(),
                of: Some((stream, frame, *i)),
            });
            self.packets_resent.fetch_add(1, Ordering::Relaxed);
        }
    }

    // ----------------------------------------------------------- what we get

    /// Whether someone looks at the videos. Otherwise they are neither
    /// decoded nor asked for again, and start over later with a key frame.
    pub fn watch(&self, on: bool) {
        let before = self.watched();
        self.unseen.store(!on, Ordering::Relaxed);
        self.start_over_if(before);
    }

    /// Whether the user is absent: the same then, and our camera is paused.
    pub fn set_absent(&self, on: bool) {
        let before = self.watched();
        if self.absent.swap(on, Ordering::Relaxed) != on {
            self.start_over_if(before);
            self.ours_changed(Source::Camera);
        }
    }

    /// Whether the videos of the others are of any use.
    pub fn watched(&self) -> bool {
        !self.unseen() && !self.absent.load(Ordering::Relaxed)
    }

    fn start_over_if(&self, watched_before: bool) {
        if self.watched() == watched_before {
            return;
        }
        for v in self.incoming.lock().videos.values_mut() {
            v.decoder = None;
            v.start_over();
        }
    }

    /// Whether no window shows them.
    pub fn unseen(&self) -> bool {
        self.unseen.load(Ordering::Relaxed)
    }

    /// Whether our own video shows beside the others: not the screen, which
    /// is there already.
    #[cfg(any(test, native_video))]
    pub fn shows_ours(&self, source: Source) -> bool {
        source == Source::Camera && !self.unseen()
    }

    /// Whether a video comes to us, or can: its first packets may come before
    /// we are told that someone shows it.
    pub fn receiving(&self) -> bool {
        let now = Instant::now();
        let comes = |v: &Theirs| now.duration_since(v.heard) < Duration::from_secs(1);
        let i = self.incoming.lock();
        i.videos.values().any(|v| v.showing || comes(v))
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
        i.reads.remove(who);
        self.agree(&i);
    }

    /// A packet of someone in the call, opened.
    pub fn on_packet(
        &self,
        from: IdentityKey,
        (kind, version): (MediaKind, Version),
        body: Vec<u8>,
    ) {
        let now = Instant::now();
        match kind {
            MediaKind::Voice | MediaKind::Sound => {}
            MediaKind::Video => {
                let Some(p) = Piece::parse(body.into()) else {
                    return;
                };
                let mut i = self.incoming.lock();
                let at = (from, p.source);
                let v = i.video(at);
                v.heard = now;
                if !self.watched() {
                    return;
                }
                v.push(version.is_light(), p, now);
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
                    stream,
                    frame,
                    pieces,
                }) if of == *self.me.lock() => self.resend(from, stream, frame, &pieces),
                Some(Control::Refresh { of, stream }) if of == *self.me.lock() => {
                    self.making(stream)
                        .key_wanted
                        .store(true, Ordering::Relaxed);
                }
                Some(Control::Decodes(codecs)) => {
                    let mut i = self.incoming.lock();
                    i.reads.insert(from, (codecs, now));
                    self.agree(&i);
                }
                _ => {}
            },
        }
    }

    fn on_showing(&self, from: IdentityKey, shown: [(Source, Option<Sent>); 2], now: Instant) {
        let mut i = self.incoming.lock();
        i.heard.insert(from, now);
        let (mut changed, watched) = (false, self.watched());
        for (source, sent) in shown {
            let at = (from, source);
            match sent {
                Some(sent) => {
                    let v = i.video(at);
                    changed |= !v.showing;
                    v.showing = true;
                    if watched {
                        v.expect(sent, now);
                    }
                }
                None => changed |= i.videos.remove(&at).is_some_and(|v| v.showing),
            }
        }
        drop(i);
        if changed {
            // they have to know what we read
            self.we_read.lock().1.changed = true;
            self.changed();
        }
    }

    fn decode_ready(&self, i: &mut Incoming, at: (IdentityKey, Source)) {
        let decoders = i.decoders.clone();
        let reads = decoders.as_ref().map_or_default(|d| d.reads());
        let v = i.video(at);
        while let Some(f) = v.take() {
            if !reads.has(f.codec) {
                self.we_read.lock().1.changed = true;
                v.start_over();
                return;
            }
            if v.decoder.is_none() {
                v.decoder = decoders.as_ref().map(|d| d.open(at.0, at.1));
            }
            self.frames_received.fetch_add(1, Ordering::Relaxed);
            if v.decoder.as_mut().is_some_and(|d| !d.frame(f)) {
                v.start_over();
            }
        }
    }

    /// The decoder of a video failed after it took the frame.
    #[cfg(target_arch = "wasm32")]
    pub fn start_over(&self, who: IdentityKey, source: Source) {
        if let Some(v) = self.incoming.lock().videos.get_mut(&(who, source)) {
            v.start_over();
        }
    }

    // -------------------------------------------------------------- every tick

    /// Send what is due; `rtt` is the round trip to the relay, asked for
    /// only when a video that is watched lacks something.
    fn tick(
        &self,
        media: &MediaShared,
        now: Instant,
        dt: Duration,
        rtt: impl FnOnce() -> Duration,
    ) {
        self.pace(media, dt, now);
        self.look_after_incoming(media, now, rtt);
        self.say_what_we_read(media, now);
        let shown = self.showing();
        let mut said = self.said.lock();
        // once more after the last video stopped, then nothing
        let due = said.changed || shown && now.duration_since(said.at.unwrap_or(now)) >= SAY_EVERY;
        if due {
            let sent = |s: Source| {
                let count = |s| self.making(s).next.load(Ordering::Relaxed);
                self.shows(s).then(|| Sent {
                    full: count(s.full()),
                    light: count(s.light()),
                })
            };
            let c = Control::Showing {
                camera: sent(Source::Camera),
                screen: sent(Source::Screen),
            };
            if self.say(media, &c) {
                *said = Said {
                    changed: false,
                    at: Some(now),
                };
            }
        }
    }

    /// To those who show something.
    fn say_what_we_read(&self, media: &MediaShared, now: Instant) {
        let reads = {
            let mut i = self.incoming.lock();
            let before = i.reads.len();
            i.reads.retain(|_, (_, t)| within(READ_FOR, *t, now));
            if i.reads.len() != before {
                self.agree(&i);
            }
            if !i.videos.values().any(|v| v.showing) {
                return;
            }
            i.decoders.as_ref().map_or_default(|d| d.reads())
        };
        let mut told = self.we_read.lock();
        let every = match told.1.changed {
            true => READ_AGAIN,
            false => READ_EVERY,
        };
        let due = told.0 != reads || told.1.at.is_none_or(|t| !within(every, t, now));
        if due && self.say(media, &Control::Decodes(reads)) {
            let at = Some(now);
            *told = (reads, Said { changed: false, at });
        }
    }

    fn pace(&self, media: &MediaShared, dt: Duration, now: Instant) {
        let rate = self.rate();
        let mut out = self.out.lock();
        // even with nothing to send: the key before is forgotten
        out.change_key(now);
        // somewhat faster than the average: frames are not all of one size
        let bytes = rate as f32 / 8.0 * 1.5;
        let burst = (bytes * 0.02).max(3000.0);
        // the sound of a screen may leave without any picture
        out.allowance = (out.allowance + bytes * dt.as_secs_f32()).clamp(-burst, burst);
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
            if let Some((stream, frame, i)) = q.of
                && let Some(kept) = out.sent.get_mut(&(stream, frame))
            {
                kept.pieces[i as usize].1 = Some(now);
            }
        }
    }

    fn look_after_incoming(
        &self,
        media: &MediaShared,
        now: Instant,
        rtt: impl FnOnce() -> Duration,
    ) {
        let rtt = std::cell::LazyCell::new(rtt);
        let mut asks = Vec::new();
        let mut changed = false;
        {
            let mut i = self.incoming.lock();
            let i = &mut *i;
            let heard = &i.heard;
            i.videos.retain(|(id, _), v| {
                let gone = match v.showing {
                    true => (heard.get(id)).is_none_or(|t| !within(SILENT, *t, now)),
                    // a packet that came after the last one of its video
                    false => !within(UNANNOUNCED, v.heard, now),
                };
                changed |= gone && v.showing;
                !gone
            });
            for ((id, source), v) in &mut i.videos {
                if !v.showing || !self.watched() {
                    continue;
                }
                // to the relay, to them, and back
                let mut lacking = false;
                for light in v.wanted() {
                    let frames = &mut v.versions[usize::from(light)];
                    let (of, stream) = (*id, source.version(light));
                    asks.extend(frames.ask(now, *rtt * 2).into_iter().map(|ask| match ask {
                        Ask::Again { frame, pieces } => Control::Again {
                            of,
                            stream,
                            frame,
                            pieces,
                        },
                        Ask::Refresh => Control::Refresh { of, stream },
                    }));
                    lacking |= frames.lacking();
                }
                let since = v.lacking.filter(|_| lacking);
                v.lacking = lacking.then(|| since.unwrap_or(now));
                let stalled = v.lacking.is_some_and(|t| !within(STALLED, t, now));
                changed |= stalled != v.stalled;
                v.stalled = stalled;
            }
        }
        self.asked.fetch_add(asks.len() as u64, Ordering::Relaxed);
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
            let kind = (MediaKind::Control, Version::Only);
            s.video.seal_as(kind, &c.write(), &mut sealed);
        }
        media.send_sealed(sealed.into(), usize::MAX)
    }
}

/// What the others were told: our videos, or the codecs we read.
#[derive(Default)]
struct Said {
    /// Something else is true since.
    changed: bool,
    at: Option<Instant>,
}

impl Incoming {
    fn video(&mut self, at: (IdentityKey, Source)) -> &mut Theirs {
        let new = || Theirs::new(Instant::now());
        self.videos.entry(at).or_insert_with(new)
    }
}

/// Moves the videos of the calls, until the client stops.
pub(crate) async fn run(net: Arc<crate::net::Net>, media: Arc<MediaShared>) {
    let mut last = Instant::now();
    while !net.is_stopped() {
        if !media.is_active() {
            media.rest().await;
            last = Instant::now();
            continue;
        }
        rt::sleep(TICK).await;
        let now = Instant::now();
        if media.is_active() {
            let rtt = || Duration::from_millis(u64::from(net.path().rtt_ms.unwrap_or(100)));
            media.video.tick(&media, now, now.duration_since(last), rtt);
        }
        last = now;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::net::{Net, Tap};
    use clos_crypto::media::OwnKey;
    use clos_crypto::prims::random;
    use clos_proto::media::{HEADER_LEN, stamp};
    use std::sync::atomic::AtomicUsize;

    type Seen = Arc<Mutex<Vec<(Source, u32, usize)>>>;

    /// Notes the frames: source, number, length.
    struct Notes {
        seen: Seen,
        source: Source,
        refuse: Arc<AtomicBool>,
    }

    impl Decode for Notes {
        fn frame(&mut self, f: Frame) -> bool {
            let refused = self.refuse.swap(false, Ordering::Relaxed);
            if !refused {
                (self.seen.lock()).push((self.source, f.number, f.data.len()));
            }
            !refused
        }
    }

    struct Factory(Seen, Arc<AtomicBool>, Arc<Mutex<Codecs>>);

    impl DecoderFactory for Factory {
        fn reads(&self) -> Codecs {
            *self.2.lock()
        }

        fn open(&self, _: IdentityKey, source: Source) -> Box<dyn Decode> {
            Box::new(Notes {
                seen: self.0.clone(),
                source,
                refuse: self.1.clone(),
            })
        }
    }

    pub(crate) struct Member {
        id: IdentityKey,
        pub media: Arc<MediaShared>,
        pub tap: Tap,
        seen: Seen,
        refuse: Arc<AtomicBool>,
        reads: Arc<Mutex<Codecs>>,
        changes: Arc<AtomicUsize>,
        now: Instant,
    }

    impl Member {
        fn new() -> Self {
            let (net, _) = Net::fake();
            let tap = net.tap();
            let media = MediaShared::new(Arc::new(net));
            let (seen, refuse, changes) = (Seen::default(), Arc::default(), Arc::default());
            let reads = Arc::new(Mutex::new(Codecs::AV1));
            media.video.reset();
            let told: Arc<AtomicUsize> = Arc::clone(&changes);
            media.video.wire(
                Arc::new(Factory(seen.clone(), Arc::clone(&refuse), reads.clone())),
                Box::new(move || {
                    told.fetch_add(1, Ordering::Relaxed);
                }),
            );
            media.set_active(true);
            Self {
                id: random(),
                media,
                tap,
                seen,
                refuse,
                reads,
                changes,
                now: Instant::now(),
            }
        }

        fn video(&self) -> &Video {
            &self.media.video
        }

        fn frame(&self, s: Source, key: bool, len: usize) {
            self.video()
                .send(s.full(), (Codec::Av1, key), 0, vec![1; len].into());
        }

        /// One tick, `ms` later: the packets that left.
        fn tick(&mut self, ms: u64) -> Vec<Bytes> {
            let dt = Duration::from_millis(ms);
            self.now += dt;
            (self.video()).tick(&self.media, self.now, dt, || Duration::from_millis(20));
            std::mem::take(&mut *self.tap.0.lock())
        }

        pub fn get(&self, packets: &[Bytes]) {
            for p in packets {
                self.media.on_datagram(stamp(0, p).into());
            }
        }

        fn seen(&self) -> Vec<(Source, u32, usize)> {
            std::mem::take(&mut *self.seen.lock())
        }
    }

    /// Two members of a call, with each other's key.
    pub(crate) fn pair() -> (Member, Member) {
        let (a, b) = (Member::new(), Member::new());
        for (from, to) in [(&a, &b), (&b, &a)] {
            let key = OwnKey::new(1);
            from.video().set_key(from.id, 1, &key, None);
            to.media
                .receiver
                .lock()
                .add_key(from.id, 1, &key.given_to(0));
        }
        (a, b)
    }

    fn kinds(packets: &[Bytes]) -> Vec<MediaKind> {
        packets.iter().filter_map(|p| MediaKind::of(p)).collect()
    }

    fn videos(packets: &[Bytes]) -> Vec<Bytes> {
        let mut v = packets.to_vec();
        v.retain(|p| MediaKind::of(p) == Some(MediaKind::Video));
        v
    }

    const CAMERA: Source = Source::Camera;
    const SCREEN: Source = Source::Screen;

    fn set(all: &[Codec]) -> Codecs {
        all.iter().copied().collect()
    }

    #[test]
    fn videos_take_no_more_than_the_user_lets_them() {
        let (a, _) = pair();
        let v = a.video();
        v.set_budget(MAX_WIRE + 3_000_000);
        v.set_caps(2_000_000, None);
        assert_eq!(v.rate(), 2_000_000, "no limit of ours");
        v.set_most(1_000_000);
        assert_eq!(v.rate(), 1_000_000);
        v.set_caps(500_000, None);
        assert_eq!(v.rate(), 500_000);
        v.show(CAMERA, true);
        let camera = || v.camera.full.bps.load(Ordering::Relaxed);
        let before = camera();
        v.set_most(MIN_VIDEO);
        assert_eq!(v.rate(), MIN_VIDEO);
        assert!(camera() < before, "at once");
    }

    #[test]
    fn members_agree_on_what_all_of_them_read() {
        let (mut a, mut b) = pair();
        let all = set(&Codec::ALL);
        *b.reads.lock() = all;
        assert!(b.tick(50).is_empty(), "nobody shows anything");
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + 800_000);
        b.get(&a.tick(5));
        assert_eq!(a.video().read_by_all(), Codecs::AV1, "not known yet");
        a.video()
            .camera
            .full
            .key_wanted
            .store(false, Ordering::Relaxed);
        let said = b.tick(5);
        assert_eq!(kinds(&said), [MediaKind::Control], "at once");
        a.get(&said);
        assert_eq!(a.video().read_by_all(), all);
        let key = |a: &Member| (a.video().camera.full.key_wanted).swap(false, Ordering::Relaxed);
        assert!(key(&a), "in the new codec");
        // when it changes, and now and then
        b.get(&a.tick(1000));
        assert!(b.tick(1000).is_empty());
        *b.reads.lock() = set(&[Codec::Av1, Codec::H264]);
        a.get(&b.tick(5));
        assert_eq!(a.video().read_by_all(), set(&[Codec::Av1, Codec::H264]));
        assert!(key(&a));
        let before = b.now - READ_EVERY + Duration::from_millis(10);
        b.video().we_read.lock().1.at = Some(before);
        assert!(b.tick(9).is_empty());
        let again = b.tick(1);
        assert_eq!(kinds(&again), [MediaKind::Control]);
        a.get(&again);
        assert!(!key(&a), "it is the same");
        // a third one, who reads nothing, then something else
        let third = |c| {
            let body = Control::Decodes(c).write();
            a.video()
                .on_packet([3; 32], (MediaKind::Control, Version::Only), body);
            a.video().read_by_all()
        };
        assert_eq!(third(Codecs::default()), set(&[Codec::Av1, Codec::H264]));
        assert_eq!(third(set(&[Codec::Hevc, Codec::H264])), set(&[Codec::H264]));
        assert!(key(&a));
        a.video().remove(&[3; 32]);
        assert_eq!(a.video().read_by_all(), set(&[Codec::Av1, Codec::H264]));
        assert!(key(&a));
        // b has gone without a word
        a.now = Instant::now();
        a.tick(15_000);
        assert_eq!(a.video().read_by_all(), set(&[Codec::Av1, Codec::H264]));
        a.tick(1100);
        assert_eq!(a.video().read_by_all(), Codecs::AV1);
        a.video().reset();
        assert_eq!(a.video().read_by_all(), Codecs::AV1);
    }

    #[test]
    fn a_frame_nobody_here_reads_is_answered() {
        let (mut a, mut b) = pair();
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + 800_000);
        b.get(&a.tick(5));
        a.get(&b.tick(5));
        let send = |a: &mut Member, codec| {
            a.video()
                .send(CAMERA.full(), (codec, true), 0, vec![1; 9].into());
            videos(&a.tick(50))
        };
        b.get(&send(&mut a, Codec::Hevc));
        assert!(b.seen().is_empty());
        assert!(!has_decodes(&mut b, &a, 100), "it was said just now");
        assert!(has_decodes(&mut b, &a, 100));
        b.get(&send(&mut a, Codec::Av1));
        assert_eq!(b.seen(), [(CAMERA, 1, 9)]);
    }

    /// What the relay forwards to a member that gets this version.
    fn relay(packets: &[Bytes], light: bool) -> Vec<Bytes> {
        let other = if light { Version::Full } else { Version::Light };
        let all = packets.iter().filter(|p| Version::of(p) != Some(other));
        all.cloned().collect()
    }

    #[test]
    fn two_versions_share_our_uplink_when_both_are_worth_it() {
        let (a, _) = pair();
        let v = a.video();
        v.show(CAMERA, true);
        v.set_budget(MAX_WIRE + 1_000_000);
        v.set_caps(MAX_VIDEO, Some((200_000, 200_000)));
        assert_eq!(v.rates(), (800_000, 200_000));
        assert_eq!(v.encoder_rate(CAMERA.full()), Some(704_000));
        assert_eq!(v.encoder_rate(CAMERA.light()), Some(176_000));
        v.set_most(600_000);
        assert_eq!(v.rates(), (400_000, 200_000));
        v.set_most(0);
        // it takes less to go on than to start
        v.set_budget(MAX_WIRE + 440_000);
        assert_eq!(v.rates(), (240_000, 200_000));
        v.set_budget(MAX_WIRE + 439_000);
        assert_eq!(v.rates(), (200_000, 0), "one for all");
        v.set_budget(MAX_WIRE + 440_000);
        assert_eq!(v.rates(), (200_000, 0));
        // once the wait after a failure is over
        v.two.lock().not_before = None;
        v.set_budget(MAX_WIRE + 500_000);
        assert_eq!(v.rates(), (300_000, 200_000));
        v.set_budget(MAX_WIRE + MIN_VIDEO - 1);
        assert_eq!(v.rates(), (0, 0));
        // the sound of a screen too
        v.two.lock().not_before = None;
        v.show(CAMERA, false);
        v.show(SCREEN, true);
        v.set_sound(true);
        v.set_budget(MAX_WIRE + 2_000_000);
        assert_eq!(v.sound_rate(false), Some(MAX_SOUND_BPS));
        assert_eq!(v.sound_rate(true), Some(25_000));
        v.set_caps(MAX_VIDEO, None);
        assert_eq!((v.rates(), v.sound_rate(true)), ((2_000_000, 0), None));
        v.reset();
        assert!(!v.two.lock().on);
    }

    #[test]
    fn what_waits_of_the_full_version_does_not_hold_back_the_light_one() {
        let (a, _) = pair();
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + 1_000_000);
        a.video().set_caps(MAX_VIDEO, Some((200_000, 200_000)));
        a.frame(CAMERA, true, 50_000);
        assert_eq!(a.video().encoder_rate(CAMERA.full()), None);
        assert!(a.video().encoder_rate(CAMERA.light()).is_some());
    }

    #[test]
    fn a_member_goes_from_one_version_to_the_other_at_a_key_frame() {
        let (mut a, mut b) = pair();
        let (full, light) = (CAMERA.full(), CAMERA.light());
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + MAX_VIDEO);
        let send = |a: &mut Member, stream, key, len| {
            let data = vec![1; len].into();
            a.video().send(stream, (Codec::Av1, key), 0, data);
            a.tick(20)
        };
        b.get(&send(&mut a, full, true, 50));
        assert_eq!(b.seen(), [(CAMERA, 0, 50)], "only one: for everyone");
        b.tick(1); // what it reads

        a.video().set_caps(MAX_VIDEO, Some((200_000, 200_000)));
        assert!(a.video().key_wanted(light));
        let packets = send(&mut a, full, false, 51);
        assert_eq!(Version::of(&videos(&packets)[0]), Some(Version::Full));
        b.get(&relay(&packets, true));
        assert!(b.seen().is_empty());
        // the key frame is lost: it asks for one of the light version
        send(&mut a, light, true, 10);
        for p in [light, full] {
            a.video()
                .making(p)
                .key_wanted
                .store(false, Ordering::Relaxed);
        }
        b.get(&relay(&send(&mut a, light, false, 11), true));
        assert!(b.seen().is_empty());
        a.get(&b.tick(20));
        assert!(a.video().key_wanted(light) && !a.video().key_wanted(full));
        let key = send(&mut a, light, true, 12);
        b.get(&relay(&key, true));
        b.get(&relay(&send(&mut a, light, false, 13), true));
        assert_eq!(b.seen(), [(CAMERA, 2, 12), (CAMERA, 3, 13)]);

        // it has room again, and the screen of the other is still
        b.video().set_version(&[]);
        b.get(&relay(&a.tick(1000), false));
        a.get(&b.tick(20));
        assert!(a.video().key_wanted(full) && b.seen().is_empty());
        // what is late of the light one still shows meanwhile
        b.get(&relay(&send(&mut a, full, true, 52), false));
        assert_eq!(b.seen(), [(CAMERA, 2, 52)]);
        b.get(&relay(&send(&mut a, full, false, 53), false));
        assert_eq!(b.seen(), [(CAMERA, 3, 53)]);
        // the light one of someone else is not that of this video
        b.video().set_version(&[b.id]);
        assert!(!b.video().incoming.lock().videos[&(a.id, CAMERA)].coming);
        // nobody makes a light one: nothing to change to
        b.video().set_version(&[a.id]);
        b.video().incoming.lock().videos.clear();
        b.video().set_version(&[a.id]);
        a.video().set_caps(MAX_VIDEO, None);
        b.get(&send(&mut a, full, true, 54));
        b.video().set_version(&[a.id]);
        b.get(&send(&mut a, full, false, 55));
        assert_eq!(b.seen(), [(CAMERA, 4, 54), (CAMERA, 5, 55)]);
    }

    #[test]
    fn a_frame_sent_again_does_not_change_the_version() {
        let mut v = Theirs::new(Instant::now());
        let mut push = |stream: Stream, key, number, now| {
            let what = (Codec::Av1, key);
            for p in split(stream.source, what, number, 0, vec![1; 9].into()) {
                v.push(stream.light, p, now);
            }
            (v.coming, v.take().map(|f| f.number))
        };
        let t = Instant::now();
        assert_eq!(push(CAMERA.full(), true, 5, t), (false, Some(5)));
        assert_eq!(push(CAMERA.light(), false, 2, t), (true, None));
        assert_eq!(push(CAMERA.full(), false, 6, t), (false, Some(6)));
        assert_eq!(push(CAMERA.light(), true, 3, t), (true, Some(3)));
        assert_eq!(push(CAMERA.full(), false, 6, t), (true, None));
        assert_eq!(push(CAMERA.light(), false, 4, t), (true, Some(4)));
    }

    #[test]
    fn an_uplink_without_room_for_both_is_not_tried_again_at_once() {
        let mut two = Two::default();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        assert!(two.may_start(start));
        two.set(true, true, start);
        two.set(true, true, at(3));
        two.set(false, true, at(4));
        assert!(!two.may_start(at(13)) && two.may_start(at(14)));
        // longer each time
        two.set(true, true, at(14));
        two.set(false, true, at(15));
        two.set(false, true, at(20));
        assert!(!two.may_start(at(34)) && two.may_start(at(35)));
        // unless it lasted
        two.set(true, true, at(40));
        two.set(true, true, at(65));
        two.set(false, true, at(70));
        assert!(!two.may_start(at(79)) && two.may_start(at(80)));
        // no longer needed: that says nothing of the uplink
        two.set(true, true, at(80));
        two.set(false, false, at(81));
        assert!(two.may_start(at(81)));
        // how long the last try lasted, not those before
        two.set(true, true, at(200));
        two.set(false, true, at(201));
        assert!(!two.may_start(at(220)) && two.may_start(at(221)));
    }

    #[test]
    fn room_for_both_versions_has_to_be_tried() {
        let (a, _) = pair();
        let v = a.video();
        v.show(CAMERA, true);
        assert!(!v.lacks_room());
        // one for all, at the light rate
        v.set_caps(MAX_VIDEO, Some((300_000, 300_000)));
        v.set_budget(MAX_WIRE + 700_000);
        assert!(v.lacks_room());
        assert_eq!(v.rates(), (300_000, 0));
        v.set_budget(MAX_WIRE + 800_000);
        assert!(!v.lacks_room());
        assert_eq!(v.rates(), (500_000, 300_000));
        // it does not fit after all: everyone gets the light one for a while
        v.set_budget(MAX_WIRE + 500_000);
        v.set_budget(MAX_WIRE + 800_000);
        assert!(!v.lacks_room());
        assert_eq!(v.rates(), (300_000, 0));
        v.set_caps(MAX_VIDEO, None);
        assert_eq!(v.rates().1, 0);
        assert!(v.rates().0 > 700_000);
        // nobody needs it any more, or we stop showing: that says nothing of
        // our uplink, and the next try does not wait
        v.set_budget(MAX_WIRE + 2_000_000);
        for stop in [false, true] {
            v.two.lock().not_before = None;
            v.set_caps(MAX_VIDEO, Some((300_000, 300_000)));
            assert_eq!(v.rates().1, 300_000);
            match stop {
                true => v.set_budget(0),
                false => v.set_caps(MAX_VIDEO, None),
            }
            v.set_budget(MAX_WIRE + 2_000_000);
            v.set_caps(MAX_VIDEO, Some((300_000, 300_000)));
            assert_eq!(v.rates().1, 300_000, "{stop}");
        }
        // the pace counts both versions
        let all = v.rates().0 + 300_000;
        assert_eq!(v.queue_room(), (all / 8 * QUEUE_MS / 1000) as usize);
        // the least a video takes, and less: no light version, and no limit
        v.set_caps(MAX_VIDEO, Some((MIN_VIDEO, MIN_VIDEO)));
        assert_eq!(v.rates().1, MIN_VIDEO);
        v.set_caps(MAX_VIDEO, Some((MIN_VIDEO - 1, MIN_VIDEO - 1)));
        assert_eq!(v.rates(), (2_000_000, 0));
    }

    #[test]
    fn a_light_version_for_who_shows_it_small_takes_nothing_from_the_others() {
        let (a, _) = pair();
        let v = a.video();
        v.show(CAMERA, true);
        // some show it small, and all could take the whole
        v.set_caps(MAX_VIDEO, Some((170_000, MAX_VIDEO)));
        v.set_budget(MAX_WIRE + 400_000);
        assert_eq!(v.rates(), (400_000, 0), "one version, as large as fits");
        assert!(v.lacks_room());
        v.set_budget(MAX_WIRE + 800_000);
        assert_eq!(v.rates(), (630_000, 170_000));
        // one of them has a slow connection too: no more than it takes
        v.set_caps(MAX_VIDEO, Some((170_000, 300_000)));
        v.set_budget(MAX_WIRE + 350_000);
        assert_eq!(v.rates(), (300_000, 0));
        v.set_budget(MAX_WIRE + 250_000);
        assert_eq!(v.rates(), (250_000, 0));
    }

    #[test]
    fn who_missed_the_start_asks_for_both_versions() {
        let (mut a, mut b) = pair();
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + MAX_VIDEO);
        a.video().set_caps(MAX_VIDEO, Some((200_000, 200_000)));
        for s in [CAMERA.full(), CAMERA.light()] {
            a.video().send(s, (Codec::Av1, true), 0, vec![1; 9].into());
        }
        let said: Vec<_> = a.tick(20);
        let said: Vec<_> = (said.into_iter())
            .filter(|p| MediaKind::of(p) == Some(MediaKind::Control))
            .collect();
        for s in [CAMERA.full(), CAMERA.light()] {
            a.video()
                .making(s)
                .key_wanted
                .store(false, Ordering::Relaxed);
        }
        b.get(&said);
        a.get(&b.tick(20));
        assert!(a.video().key_wanted(CAMERA.full()));
        assert!(a.video().key_wanted(CAMERA.light()));
    }

    #[test]
    fn videos_nobody_looks_at_are_not_decoded_and_start_over_later() {
        let (mut a, mut b) = pair();
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + 800_000);
        b.get(&a.tick(5));
        a.get(&b.tick(5));
        let send = |a: &mut Member, key| {
            a.frame(CAMERA, key, 9);
            videos(&a.tick(50))
        };
        b.get(&send(&mut a, true));
        assert_eq!(b.seen(), [(CAMERA, 0, 9)]);

        assert!(b.video().shows_ours(CAMERA) && !b.video().shows_ours(SCREEN));
        let decoders = |m: &Member| {
            let i = m.video().incoming.lock();
            i.videos.values().filter(|v| v.decoder.is_some()).count()
        };
        assert_eq!(decoders(&b), 1);
        b.video().watch(false);
        assert_eq!(decoders(&b), 0, "it takes memory for nothing");
        assert!(b.video().unseen() && !b.video().shows_ours(CAMERA));
        let missed = send(&mut a, false);
        b.get(&missed);
        b.get(&a.tick(1000));
        assert!(b.seen().is_empty());
        assert!(b.video().receiving(), "it is still shown to us");
        assert!(
            b.tick(500).is_empty() && b.tick(500).is_empty(),
            "nothing is asked again"
        );

        b.video().watch(true);
        assert!(!b.video().unseen());
        b.get(&send(&mut a, false));
        assert!(b.seen().is_empty(), "it needs a key frame");
        a.video()
            .camera
            .full
            .key_wanted
            .store(false, Ordering::Relaxed);
        for _ in 0..4 {
            a.get(&b.tick(500));
        }
        assert!(
            a.video().camera.full.key_wanted.load(Ordering::Relaxed),
            "asked for"
        );
        b.get(&send(&mut a, true));
        assert_eq!(b.seen(), [(CAMERA, 3, 9)]);
        b.video().watch(true);
        b.get(&send(&mut a, false));
        assert_eq!(b.seen(), [(CAMERA, 4, 9)], "nothing starts over");
    }

    /// Whether `b` tells `a` what it reads.
    fn has_decodes(b: &mut Member, a: &Member, ms: u64) -> bool {
        let said = b.tick(ms);
        a.video().incoming.lock().reads.clear();
        a.get(&said);
        !a.video().incoming.lock().reads.is_empty()
    }

    #[test]
    fn a_burst_is_bounded_and_nothing_leaves_without_a_rate() {
        let (mut a, _) = pair();
        a.video().show(CAMERA, true);
        a.frame(CAMERA, true, 60_000);
        let all = a.video().waiting();
        assert!(videos(&a.tick(5000)).is_empty(), "no budget");
        a.video().set_budget(MAX_WIRE + MAX_VIDEO);
        let len = |sent: &[Bytes]| sent.iter().map(|p| p.len()).sum::<usize>();
        // 20 ms at 4 Mb/s and a half, and the packet it ends with
        let sent = videos(&a.tick(5000));
        let wire = len(&sent) + sent.len() * TRANSPORT_OVERHEAD_BYTES as usize;
        assert_eq!(a.video().bytes_sent.load(Ordering::Relaxed), wire as u64);
        let sent = len(&sent);
        assert!((14_000..17_000).contains(&sent), "{sent}");
        assert_eq!(a.video().waiting(), all - sent);
    }

    #[test]
    fn the_sound_of_a_screen_takes_its_part_of_the_rate() {
        let (a, _) = pair();
        let v = a.video();
        v.set_budget(MAX_WIRE + 1_000_000);
        v.set_sound(true);
        v.show(CAMERA, true);
        assert_eq!(v.sound_rate(false), None, "a camera has none");
        assert_eq!(v.encoder_rate(CAMERA.full()), Some(880_000));
        v.show(CAMERA, false);
        v.show(SCREEN, true);
        // 64 kb/s, and 25 times per second the headers
        let headers = (HEADER_LEN as u32 + 16 + TRANSPORT_OVERHEAD_BYTES) * 200;
        let left = |rate, sound| (rate - sound - headers) / 100 * PAYLOAD_PCT;
        for (rate, sound) in [(1_000_000, 64_000), (400_000, 50_000), (120_000, 24_000)] {
            v.set_budget(MAX_WIRE + rate);
            assert_eq!(v.sound_rate(false), Some(sound));
            let video = v.encoder_rate(SCREEN.full()).unwrap();
            assert!(video.abs_diff(left(rate, sound)) < 100, "{video}");
        }
        v.set_sound(false);
        assert_eq!(v.sound_rate(false), None);
        assert_eq!(v.encoder_rate(SCREEN.full()), Some(105_600));
        v.set_sound(true);
        v.set_budget(0);
        assert_eq!(v.sound_rate(false), None, "no room");
    }

    #[test]
    fn the_sound_of_a_screen_goes_on_when_nobody_looks_at_it() {
        let (mut a, _) = pair();
        a.video().set_sound(true);
        a.video().set_budget(MAX_WIRE + 1_000_000);
        a.video().set_caps(SOUND_ONLY, None);
        assert_eq!(a.video().sound_rate(false), None, "nothing is shown");
        assert_eq!(a.video().queue_room(), 0);
        a.video().show(SCREEN, true);
        let headers = (HEADER_LEN as u32 + 16 + TRANSPORT_OVERHEAD_BYTES) * 200;
        assert_eq!(a.video().sound_rate(false), Some(SOUND_ONLY - headers));
        assert_eq!(a.video().encoder_rate(SCREEN.full()), None, "no picture");
        assert_eq!(a.video().queue_room(), 4000);
        // that sound is not to be made up for once pictures leave again
        for _ in 0..1000 {
            a.video().send_sound(&a.media, &[1; 200], (0, 2), false);
        }
        a.tick(20);
        assert_eq!(a.video().out.lock().allowance, -3000.0);
        a.video().set_budget(MAX_WIRE + SOUND_ONLY - 1);
        assert_eq!(a.video().sound_rate(false), None, "no room");
        a.video().set_budget(MAX_WIRE + SOUND_ONLY);
        assert!(a.video().sound_rate(false).is_some());
        a.video().set_sound(false);
        assert_eq!(a.video().sound_rate(false), None);
        a.video().set_sound(true);
        a.video().set_caps(0, None);
        assert_eq!(a.video().sound_rate(false), None, "nobody can take it");
    }

    #[test]
    fn the_camera_of_who_is_absent_is_paused_and_not_their_screen() {
        let (mut a, b) = pair();
        for s in Source::ALL {
            a.video().show(s, true);
        }
        a.video().set_budget(MAX_WIRE + 2_000_000);
        b.get(&a.tick(5));
        let shown = |b: &Member| -> Vec<Source> {
            let theirs = b.video().theirs();
            theirs.into_iter().map(|(_, s, _)| s).collect()
        };
        assert_eq!(shown(&b), Source::ALL);
        a.frame(CAMERA, true, 30_000);
        a.video().set_absent(true);
        assert_eq!(a.video().waiting(), 0);
        b.get(&a.tick(5));
        assert_eq!(shown(&b), [SCREEN], "at once");
        assert_eq!(a.video().encoder_rate(CAMERA.full()), None);
        assert!(a.video().is_on(CAMERA) && !a.video().shows(CAMERA));
        a.video()
            .camera
            .full
            .key_wanted
            .store(false, Ordering::Relaxed);
        a.video().set_absent(true);
        a.video().set_absent(false);
        assert!(a.video().camera.full.key_wanted.load(Ordering::Relaxed));
        b.get(&a.tick(5));
        assert_eq!(shown(&b), Source::ALL);
        a.video().set_absent(true);
        a.video().reset();
        assert!(a.video().watched(), "in the next call");
    }

    #[test]
    fn the_sound_of_a_screen_goes_to_the_mixer_and_counts_as_sent() {
        let (mut a, b) = pair();
        a.video().show(SCREEN, true);
        a.video().set_budget(MAX_WIRE + 1_000_000);
        a.tick(20);
        let before = a.video().bytes_sent.load(Ordering::Relaxed);
        let allowed = a.video().out.lock().allowance;
        a.video().send_sound(&a.media, b"opus", (0, 2), false);
        a.video().send_sound(&a.media, b"more", (2, 2), false);
        let sent = std::mem::take(&mut *a.tap.0.lock());
        assert_eq!(kinds(&sent), [MediaKind::Sound; 2]);
        let wire: usize = sent.iter().map(|p| p.len()).sum();
        let wire = wire as u64 + 2 * u64::from(TRANSPORT_OVERHEAD_BYTES);
        assert_eq!(a.video().bytes_sent.load(Ordering::Relaxed) - before, wire);
        assert_eq!(a.video().packets_sent.load(Ordering::Relaxed), 2);
        assert_eq!(allowed - a.video().out.lock().allowance, wire as f32);
        b.get(&sent);
        let inbox = b.media.inbox.lock();
        let got: Vec<_> = (inbox.iter())
            .map(|f| (f.sound, f.counter, &f.payload[..]))
            .collect();
        assert_eq!(got, [(true, 0, &b"opus"[..]), (true, 2, b"more")]);
    }

    #[test]
    fn a_moment_is_within_a_time_until_it_is_over() {
        let (t, ms) = (Instant::now(), Duration::from_millis);
        assert!(within(ms(2), t, t) && within(ms(2), t, t + ms(1)));
        assert!(!within(ms(2), t, t + ms(2)) && !within(ms(2), t, t + ms(3)));
    }

    #[test]
    fn a_video_that_stops_leaves_the_other_alone() {
        let (a, _) = pair();
        for s in Source::ALL {
            a.video().show(s, true);
        }
        a.frame(CAMERA, true, 3000);
        let camera = a.video().waiting();
        a.frame(SCREEN, true, 5000);
        let both = a.video().waiting();
        assert!(camera > 3000 && both > camera + 5000);
        a.video().show(CAMERA, false);
        assert_eq!(a.video().waiting(), both - camera);
        let out = a.video().out.lock();
        let left: usize = out.queue.iter().map(|q| q.packet.len()).sum();
        assert_eq!(left, both - camera);
        assert!(out.sent.keys().eq(&[(SCREEN.full(), 0)]));
    }

    #[test]
    fn a_video_with_room_again_starts_with_a_key_frame() {
        let v = Video::default();
        v.reset();
        v.show(CAMERA, true);
        let wanted = |budget: u32| {
            v.camera.full.key_wanted.store(false, Ordering::Relaxed);
            v.set_budget(budget);
            v.camera.full.key_wanted.load(Ordering::Relaxed)
        };
        assert!(!wanted(0), "still no room");
        assert!(wanted(MAX_WIRE + MIN_VIDEO));
        assert!(!wanted(MAX_WIRE + 2 * MIN_VIDEO), "it had some");
        assert!(!wanted(0));
        assert!(wanted(MAX_WIRE + MIN_VIDEO));
        #[cfg(native_video)]
        {
            assert!(v.key_wanted(CAMERA.full()) && !v.key_wanted(SCREEN.full()));
            assert!(v.take_key_wanted(CAMERA.full()) && !v.key_wanted(CAMERA.full()));
        }
    }

    #[test]
    fn a_screen_has_most_of_what_voice_leaves() {
        let v = Video::default();
        v.reset();
        let rates = || {
            let wire = |r| (u64::from(r) * 100).div_ceil(u64::from(PAYLOAD_PCT));
            Source::ALL.map(|s| v.encoder_rate(s.full()).map(wire))
        };
        v.set_budget(MAX_WIRE + 1_000_000);
        assert_eq!(rates(), [None, None], "nothing is shown");
        v.show(CAMERA, true);
        assert_eq!(rates(), [Some(1_000_000), None]);
        v.set_budget(MAX_WIRE + 3_000_000);
        assert_eq!(
            rates(),
            [Some(u64::from(CAMERA_BPS)), None],
            "enough for a camera"
        );
        v.show(SCREEN, true);
        assert_eq!(
            rates(),
            [Some(u64::from(CAMERA_BESIDE_BPS)), Some(2_600_000)]
        );
        v.set_caps(1_000_000, None); // what the others can take
        assert_eq!(rates(), [Some(250_000), Some(750_000)]);
        v.show(CAMERA, false);
        assert_eq!(rates(), [None, Some(1_000_000)]);
        v.set_caps(MIN_VIDEO, None);
        assert_eq!(rates(), [None, Some(u64::from(MIN_VIDEO))]);
        v.set_caps(MIN_VIDEO - 1, None);
        assert_eq!(rates(), [None, None], "too little for any");
        assert_eq!(v.queue_room(), 0);
        v.set_caps(MAX_VIDEO, None);
        v.set_budget(MAX_WIRE + 1_600_000);
        assert_eq!(v.queue_room(), 8000, "40 ms");
    }

    #[test]
    fn the_proofs_of_a_group_call_come_out_of_the_videos_rate() {
        let (a, _) = pair();
        let v = a.video();
        v.show(CAMERA, true);
        v.set_budget(MAX_WIRE + 1_000_000);
        let rate = |others| {
            v.set_key(a.id, 2, &OwnKey::new(others), None);
            v.encoder_rate(CAMERA.full()).unwrap()
        };
        assert_eq!(rate(1), 880_000);
        // full packets are 1034 bytes on the wire, and 4 more for each proof
        assert_eq!(rate(2), 873_243);
        assert_eq!(rate(MAX_PROOFS), 785_768);
    }

    #[test]
    fn frames_get_there_in_pieces_and_at_the_rate() {
        let (mut a, b) = pair();
        assert!(a.tick(5000).is_empty(), "nothing shown, nothing to say");
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + 800_000);
        a.frame(SCREEN, true, 100); // not shown
        a.frame(CAMERA, true, 12_500);
        assert!(
            a.video().encoder_rate(CAMERA.full()).is_none(),
            "more than 125 ms"
        );
        let (mut ms, mut left) = (0, 0);
        while !b.seen().contains(&(CAMERA, 0, 12_500)) {
            let packets = a.tick(5);
            left += packets.iter().map(|p| p.len()).sum::<usize>();
            b.get(&packets);
            ms += 5;
            assert!(ms < 200, "{left} bytes left");
        }
        // 100 kB/s, half as much again when there is something to send
        assert!((60..110).contains(&ms), "{ms} ms");
        assert!(a.video().encoder_rate(CAMERA.full()).is_some());
        assert_eq!(b.video().theirs(), [(a.id, CAMERA, false)]);
        assert!(b.video().receiving() && !b.video().showing());
        assert_eq!(b.changes.load(Ordering::Relaxed), 1);
        assert_eq!(b.media.frames_rejected.load(Ordering::Relaxed), 0);
        // said again each second, without telling the engine again
        assert_eq!(kinds(&a.tick(1000)), [MediaKind::Control]);
        // no longer shown
        a.video().show(CAMERA, false);
        b.get(&a.tick(5));
        assert!(b.video().theirs().is_empty());
        assert_eq!(b.changes.load(Ordering::Relaxed), 2);
        assert!(a.tick(5000).is_empty(), "said once");
    }

    #[test]
    fn what_is_lost_is_asked_for_and_sent_again() {
        let (mut a, mut b) = pair();
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + MAX_VIDEO);
        b.tick(5);
        a.frame(CAMERA, true, 100);
        b.get(&a.tick(5));
        b.tick(1); // what it reads
        a.frame(CAMERA, false, 2700);
        let lost = videos(&a.tick(5));
        assert_eq!(lost.len(), 3);
        b.get(&lost[..2]);
        a.frame(CAMERA, false, 200);
        b.get(&a.tick(5));
        assert_eq!(b.seen(), [(CAMERA, 0, 100)]);
        let asks = b.tick(30);
        assert_eq!(kinds(&asks), [MediaKind::Control]);
        a.get(&asks);
        assert!(videos(&a.tick(1)).is_empty(), "it has just left");
        std::thread::sleep(2 * RESEND_EVERY); // the ticks are ahead of time
        a.get(&asks);
        assert!(
            videos(&a.tick(1)).is_empty(),
            "the same request is a replay"
        );
        let asks = b.tick(70);
        a.get(&asks);
        a.get(&asks);
        let again = videos(&a.tick(5));
        assert_eq!(again.len(), 1, "only the piece that is missing, once");
        assert_eq!(a.video().packets_resent.load(Ordering::Relaxed), 1);
        b.get(&again);
        assert_eq!(b.seen(), [(CAMERA, 1, 2700), (CAMERA, 2, 200)]);
    }

    #[test]
    fn nobody_has_a_video_sent_again_without_end() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut r = Resends {
            at: t0,
            left: f32::MAX,
        };
        // 800 kb/s: 100 kB at once, then 25 kB a second
        assert!(r.take(60_000, 800_000, t0) && r.take(40_000, 800_000, t0));
        assert!(!r.take(1, 800_000, t0));
        assert!(!r.take(25_001, 800_000, at(1000)));
        assert!(r.take(25_000, 800_000, at(1000)));
        assert!(
            !r.take(100_001, 800_000, at(60_000)),
            "no more than a second"
        );
        assert!(r.take(100_000, 800_000, at(60_000)));
        // a video that has no rate yet has the least one
        let least = MIN_VIDEO as usize / 8;
        assert!(!r.take(least + 1, 0, at(120_000)) && r.take(least, 0, at(120_000)));

        // whoever asks for all of it again and again
        let (mut a, b) = pair();
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + MAX_VIDEO);
        a.frame(CAMERA, true, 30_000);
        a.tick(1000);
        let bps = a.video().camera.full.bps.load(Ordering::Relaxed);
        let waiting = a.video().out.lock().queued;
        let other = random();
        for round in 0..20 {
            let long_ago = Instant::now().checked_sub(Duration::from_secs(1));
            for k in a.video().out.lock().sent.values_mut() {
                k.since = Instant::now();
                k.pieces.iter_mut().for_each(|p| p.1 = long_ago);
            }
            a.video().resend(b.id, CAMERA.full(), 0, &[]);
            if round == 19 {
                // someone else still gets what they lack
                let before = a.video().out.lock().queued;
                a.video().resend(other, CAMERA.full(), 0, &[1]);
                assert!(a.video().out.lock().queued > before);
            }
        }
        let again = a.video().out.lock().queued - waiting;
        assert!(again > 30_000, "all of it once: {again}");
        // a second of it, and what little time the test took
        let second = bps as usize / 8;
        assert!(again < second + second / 20, "{again} of {second}");
    }

    #[test]
    fn an_answer_goes_through_the_relay_twice() {
        let (mut a, mut b) = pair();
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + MAX_VIDEO);
        a.frame(CAMERA, true, 100);
        b.get(&a.tick(5));
        b.tick(1); // what it reads
        a.frame(CAMERA, false, 100);
        a.tick(5); // lost
        a.frame(CAMERA, false, 100);
        b.get(&a.tick(5));
        let mut asks = |ms| {
            b.now += Duration::from_millis(ms);
            let dt = Duration::ZERO;
            // 100 ms to the relay and back: 200 to them, and a quarter more
            (b.media.video).tick(&b.media, b.now, dt, || Duration::from_millis(100));
            std::mem::take(&mut *b.tap.0.lock()).len()
        };
        assert_eq!([asks(20), asks(249), asks(1)], [1, 0, 1]);
    }

    #[test]
    fn a_key_frame_is_made_when_asked_for_but_not_too_often() {
        let (mut a, mut b) = pair();
        let wanted = |m: &Member| m.video().take_key_wanted(CAMERA.full());
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + MAX_VIDEO);
        assert!(wanted(&a), "a video starts with one");
        assert!(!wanted(&a));
        a.frame(CAMERA, true, 100);
        b.get(&a.tick(5));
        b.tick(1); // what it reads
        // the decoder fails: from there on, only a key frame will do
        b.refuse.store(true, Ordering::Relaxed);
        a.frame(CAMERA, false, 100);
        b.get(&a.tick(5));
        a.frame(CAMERA, false, 100);
        b.get(&a.tick(5));
        assert_eq!(b.seen(), [(CAMERA, 0, 100)]);
        let ask = b.tick(5);
        assert_eq!(kinds(&ask), [MediaKind::Control]);
        a.get(&ask);
        assert!(!wanted(&a), "one was just made");
        a.video().camera.full.last_key.lock().take();
        assert!(wanted(&a) && !wanted(&a));
        a.frame(CAMERA, true, 300);
        b.get(&a.tick(5));
        assert_eq!(b.seen(), [(CAMERA, 3, 300)]);

        // a request to someone else is none of ours
        let other = Control::Refresh {
            of: b.id,
            stream: CAMERA.full(),
        };
        (a.video()).on_packet(b.id, (MediaKind::Control, Version::Only), other.write());
        a.video().camera.full.last_key.lock().take();
        assert!(!wanted(&a));
        let other = Control::Again {
            of: b.id,
            stream: CAMERA.full(),
            frame: 0,
            pieces: Vec::new(),
        };
        let sent = std::mem::take(&mut a.video().out.lock().sent);
        (a.video()).on_packet(b.id, (MediaKind::Control, Version::Only), other.write());
        assert!(!wanted(&a), "it would be, for a frame we no longer have");
        a.video().out.lock().sent = sent;
        // pieces that are no longer there: a key frame instead
        for (frame, key) in [(99, false), (4, false), (3, false), (2, true)] {
            (a.video().out.lock().sent).retain(|(_, n), _| *n == 3);
            a.video().resend(b.id, CAMERA.full(), frame, &[]);
            assert_eq!(wanted(&a), key, "frame {frame}");
        }
    }

    #[test]
    fn a_video_that_stops_coming_is_said_to_be_interrupted_then_gone() {
        let (mut a, mut b) = pair();
        a.video().show(SCREEN, true);
        a.video().set_budget(MAX_WIRE + MAX_VIDEO);
        a.frame(SCREEN, true, 100);
        b.get(&a.tick(5));
        a.frame(SCREEN, false, 100);
        a.tick(5); // lost
        let changes = |m: &Member| m.changes.swap(0, Ordering::Relaxed);
        assert_eq!(changes(&b), 1);
        for (ms, stalled) in [(1000, false), (1990, false), (1020, true)] {
            // it says that there is more
            b.get(&a.tick(1000));
            b.tick(ms);
            assert_eq!(b.video().theirs(), [(a.id, SCREEN, stalled)], "{ms}");
        }
        assert_eq!(changes(&b), 1);
        b.tick(6000);
        assert!(b.video().theirs().is_empty(), "not a word any more");
        assert_eq!(changes(&b), 1);
    }

    #[test]
    fn packets_of_a_video_that_is_not_announced_are_forgotten() {
        let (mut a, mut b) = pair();
        b.tick(5);
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + MAX_VIDEO);
        a.frame(CAMERA, false, 100);
        b.get(&videos(&a.tick(5)));
        assert!(b.video().receiving(), "it takes room on our downlink");
        assert!(b.video().theirs().is_empty(), "but nobody sees it");
        assert!(b.tick(1000).is_empty(), "nothing is asked for");
        assert_eq!(b.video().incoming.lock().videos.len(), 1);
        b.tick(1100);
        assert!(b.video().incoming.lock().videos.is_empty());
        assert_eq!(b.changes.load(Ordering::Relaxed), 0);
        // who leaves takes everything along
        a.video().show(CAMERA, true);
        b.get(&a.tick(5));
        assert!(b.video().receiving());
        b.video().remove(&a.id);
        assert!(!b.video().receiving() && b.video().incoming.lock().heard.is_empty());
    }

    #[test]
    fn the_next_key_is_used_from_its_time_on() {
        let a = Member::new();
        a.video().show(CAMERA, true);
        a.video().set_budget(MAX_WIRE + MAX_VIDEO);
        let epoch = |m: &Member| {
            m.frame(CAMERA, true, 1);
            let sent = &m.video().out.lock().sent;
            sent.last_key_value()
                .map(|(_, k)| u32::from_be_bytes(k.pieces[0].0[1..5].try_into().unwrap()))
        };
        assert_eq!(epoch(&a), None, "no key, nothing sent");
        let key = |e, delay| a.video().set_key(a.id, e, &OwnKey::new(1), delay);
        let later = Some(Duration::from_secs(60));
        key(1, later);
        assert_eq!(epoch(&a), Some(1));
        key(2, later);
        assert_eq!(epoch(&a), Some(1));
        (a.video().out.lock().next_sender.as_mut().unwrap()).0 = Instant::now();
        assert_eq!(epoch(&a), Some(2));
        // even without a video
        key(3, later);
        (a.video().out.lock().next_sender.as_mut().unwrap()).0 = Instant::now();
        a.video()
            .tick(&a.media, Instant::now(), TICK, || Duration::ZERO);
        assert!(a.video().out.lock().next_sender.is_none());
        key(3, None);
        assert_eq!(epoch(&a), Some(3));
        const { assert!(HEADER_LEN > 5) };
        a.video().reset();
        assert!(!a.video().shows(CAMERA) && a.video().out.lock().sender.is_none());
    }

    /// Notes whether each frame is a key frame.
    #[cfg(native_video)]
    struct Keys(Arc<Mutex<Vec<bool>>>);

    #[cfg(native_video)]
    impl Decode for Keys {
        fn frame(&mut self, f: Frame) -> bool {
            self.0.lock().push(f.key);
            true
        }
    }

    #[cfg(native_video)]
    impl DecoderFactory for Keys {
        fn reads(&self) -> Codecs {
            Codecs::AV1
        }

        fn open(&self, _: IdentityKey, _: Source) -> Box<dyn Decode> {
            Box::new(Self(self.0.clone()))
        }
    }

    #[cfg(native_video)]
    #[test]
    fn a_video_is_made_until_it_is_stopped() {
        let (mut a, b) = pair();
        let keys = Arc::new(Mutex::new(Vec::new()));
        (b.video()).wire(Arc::new(Keys(keys.clone())), Box::new(|| {}));
        a.video().set_budget(MAX_WIRE + MAX_VIDEO);
        let (tx, mut ends) = tokio::sync::mpsc::unbounded_channel();
        let mut ours = platform::Devices::new(a.media.clone(), Arc::default(), tx, false);
        let start = Instant::now();
        let soon = || {
            assert!(start.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(5));
        };
        // a camera waits for the one before to be closed, not a screen
        let in_use = ours.camera_in_use.clone();
        let closing = in_use.lock();
        ours.start(What::Screen(None));
        while !a.video().shows(SCREEN) {
            soon();
        }
        ours.stop(SCREEN);
        assert!(!ours.on(SCREEN) && !a.video().shows(SCREEN));
        ours.start(What::Camera(None));
        assert!(ours.on(CAMERA) && !a.video().shows(CAMERA));
        drop(closing);
        while keys.lock().len() < 20 {
            soon();
            b.get(&a.tick(5));
        }
        // one encoder for all, not one for each
        let n = keys.lock().iter().filter(|k| **k).count();
        assert!((1..10).contains(&n), "{n} key frames");
        // each start has its number: the end of an earlier one is void
        ours.start(What::Camera(None));
        assert_eq!(ours.runs(), 3);
        assert!(!ours.ended(CAMERA, 2) && ours.on(CAMERA));
        assert!(ours.ended(CAMERA, 3) && !ours.on(CAMERA));
        assert!(!a.video().shows(CAMERA));
        let mut runs: Vec<u32> = (0..3)
            .map(|_| match ends.blocking_recv() {
                Some(crate::engine::Internal::VideoEnded { run, error, .. }) => {
                    assert_eq!(error, None);
                    run
                }
                _ => panic!("it says when it ends"),
            })
            .collect();
        runs.sort_unstable();
        assert_eq!(runs, [1, 2, 3]);
    }
}
