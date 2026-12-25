//! This machine's cameras, screens and codec: a thread for each of our
//! videos, which captures and encodes it, and one for each we get, which
//! decodes it.

#[cfg(native_audio)]
#[path = "sound.rs"]
mod sound;

use super::{Decode, DecoderFactory, Picture, Pictures, Shown, What};
use crate::api::{AudioDevice, Event, ScreenView};
use crate::engine::Internal;
use crate::media::MediaShared;
use hearth_proto::IdentityKey;
use hearth_video::Source;
use hearth_video::capture::{self, Slot, Taken};
use hearth_video::codec::{self, Config};
use hearth_video::hardware::{self, DECODES, ENCODES, Player};
use hearth_video::ladder::{Ladder, largest};
use hearth_video::picture::{I420, Order, Pixels, Scaler, fit, to_bgra};
use hearth_video::receive::Frame;
use hearth_video::timing::Timing;
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// Frames a decoder may be late.
const BEHIND: usize = 24;
/// A decoder that is late skips pictures, but shows one this often: on a slow
/// machine it is always late.
const LATE: Duration = Duration::from_millis(100);

pub struct Devices {
    media: Arc<MediaShared>,
    pictures: Arc<Pictures>,
    internal: UnboundedSender<Internal>,
    /// Otherwise pictures are made up, for tests.
    real: bool,
    camera: Option<Sending>,
    screen: Option<Sending>,
    runs: u32,
    /// One at a time: many cameras refuse to be opened twice.
    pub(super) camera_in_use: Arc<Mutex<()>>,
}

/// One of our videos; what it says once stopped is void.
struct Sending {
    run: u32,
    stopped: Arc<Mutex<bool>>,
}

impl Devices {
    pub fn new(
        media: Arc<MediaShared>,
        pictures: Arc<Pictures>,
        internal: UnboundedSender<Internal>,
        real: bool,
    ) -> Self {
        Self {
            media,
            pictures,
            internal,
            real,
            camera: None,
            screen: None,
            runs: 0,
            camera_in_use: Arc::default(),
        }
    }

    fn slot(&mut self, s: Source) -> &mut Option<Sending> {
        match s {
            Source::Camera => &mut self.camera,
            Source::Screen => &mut self.screen,
        }
    }

    /// How many videos were started.
    #[cfg(test)]
    pub fn runs(&self) -> u32 {
        self.runs
    }

    pub fn on(&self, s: Source) -> bool {
        match s {
            Source::Camera => self.camera.is_some(),
            Source::Screen => self.screen.is_some(),
        }
    }

    /// Show something, in place of what was shown of the same kind. Ends with
    /// [`Internal::VideoEnded`], unless [stopped](Self::stop) before.
    pub fn start(&mut self, what: What) {
        let source = what.source();
        self.stop(source);
        self.runs += 1;
        let (run, stopped) = (self.runs, Arc::new(Mutex::new(false)));
        let job = Job {
            source,
            media: self.media.clone(),
            pictures: self.pictures.clone(),
            stopped: stopped.clone(),
        };
        *self.slot(source) = Some(Sending { run, stopped });
        let (real, internal) = (self.real, self.internal.clone());
        let camera_in_use = self.camera_in_use.clone();
        let spawned = thread::Builder::new()
            .name(format!("hearth-{source:?}").to_lowercase())
            .spawn(move || {
                let _alone = (source == Source::Camera).then(|| camera_in_use.lock());
                let error = job.run(&what, real).err();
                let _ = internal.send(Internal::VideoEnded { source, run, error });
            });
        if let Err(e) = spawned {
            let error = Some(e.to_string());
            let _ = (self.internal).send(Internal::VideoEnded { source, run, error });
        }
    }

    pub fn stop(&mut self, s: Source) {
        if let Some(sending) = self.slot(s).take() {
            let mut stopped = sending.stopped.lock();
            *stopped = true;
            self.media.video.show(s, false);
        }
    }

    /// A video ended by itself: whether it was the current one.
    pub fn ended(&mut self, s: Source, run: u32) -> bool {
        let current = self.slot(s).as_ref().is_some_and(|c| c.run == run);
        if current {
            self.stop(s);
        }
        current
    }
}

/// Encodes one format.
enum Encoder {
    Processor(Box<codec::Encoder>),
    Card(hardware::Encoder),
}

impl Encoder {
    fn new(c: Config, card: bool) -> Result<Self, String> {
        if card {
            match ENCODES.open(c) {
                Ok(e) => return Ok(Self::Card(e)),
                Err(e) => ENCODES.give_up(&e),
            }
        }
        codec::Encoder::new(c).map(|e| Self::Processor(Box::new(e)))
    }

    /// One frame, at `bps`; whether it is a key frame, which `key` asks for.
    /// `None` if there is none for this picture.
    fn encode(&mut self, p: &I420, bps: u32, key: bool) -> Result<Option<(Vec<u8>, bool)>, String> {
        match self {
            Self::Processor(e) => {
                e.set_rate(bps);
                e.encode(p, key)
            }
            Self::Card(e) => {
                e.set_rate(bps)?;
                e.encode(p, key).map(Some)
            }
        }
    }
}

/// What an encoder was made for: a size, a number of frames per second, and
/// the card or the processor.
type Made = ((u32, u32), u32, bool);

struct Job {
    source: Source,
    media: Arc<MediaShared>,
    pictures: Arc<Pictures>,
    stopped: Arc<Mutex<bool>>,
}

impl Job {
    /// Does it unless the video was stopped.
    fn unless_stopped(&self, f: impl FnOnce()) -> bool {
        let stopped = self.stopped.lock();
        if !*stopped {
            f();
        }
        !*stopped
    }

    fn run(&self, what: &What, real: bool) -> Result<(), String> {
        let most = largest(self.source);
        let slot = Arc::new(Slot::new((most.width, most.height)));
        let _capture: Box<dyn std::any::Any> = match what {
            _ if !real => Box::new(Pattern::start(self.source, slot.clone())),
            What::Camera(d) => {
                let id = d.as_ref().map(|d| d.id.as_str());
                Box::new(capture::camera(id, most, slot.clone())?)
            }
            What::Screen(id) => match capture::screen(id.as_deref(), most, slot.clone())? {
                Some(c) => Box::new(c),
                None => return Ok(()),
            },
        };
        if !self.unless_stopped(|| self.media.video.show(self.source, true)) {
            return Ok(());
        }
        #[cfg(native_audio)]
        let _sound = match what {
            What::Screen(id) => Some(sound::Sound::start(self.media.clone(), id.clone(), real)),
            What::Camera(_) => None,
        };
        self.encode(&slot)
    }

    fn encode(&self, slot: &Slot) -> Result<(), String> {
        let video = &self.media.video;
        let started = Instant::now();
        let mut ladder: Option<Ladder> = None;
        let mut encoder: Option<(Encoder, Made)> = None;
        // the processor was too slow for a format
        let mut slow = false;
        let (mut scaler, mut scaled) = (Scaler::default(), I420::default());
        let mut latest: Option<I420> = None;
        // not encoded yet, or not at this size
        let mut fresh = false;
        let mut timing = Timing::new(self.source, started);
        loop {
            if *self.stopped.lock() {
                return Ok(());
            }
            let now = Instant::now();
            let wait = timing.wait(now);
            let wait = wait.clamp(Duration::from_millis(1), Duration::from_millis(20));
            match slot.take(wait) {
                Taken::Picture(p) => {
                    if self.source == Source::Camera {
                        self.preview(&p);
                    }
                    if let Some(old) = latest.replace(p) {
                        slot.give_back(old);
                    }
                    fresh = true;
                }
                Taken::Ended(why) => return Err(why),
                Taken::Nothing => {}
            }
            let Some(bps) = video.encoder_rate(self.source) else {
                continue;
            };
            let Some(picture) = &latest else { continue };
            let now = Instant::now();
            let ladder = ladder.get_or_insert_with(|| Ladder::new(self.source, bps));
            fresh |= ladder.rate(bps, now);
            if !timing.is_time(now, fresh || video.key_wanted(self.source)) {
                continue;
            }

            let format = ladder.format();
            let size = fit(
                (picture.width, picture.height),
                (format.width, format.height),
            );
            let picture = if size == (picture.width, picture.height) {
                picture
            } else {
                scaler.shrink(picture, size, &mut scaled);
                &scaled
            };
            let config = Config {
                source: self.source,
                width: size.0,
                height: size.1,
                fps: format.fps,
                bps,
            };
            let card = video.card.load(Ordering::Relaxed)
                && (slow || hardware::worth_it(&config))
                && ENCODES.works();
            let made_for = (size, format.fps, card);
            let current = match &mut encoder {
                Some((e, made)) if *made == made_for => e,
                other => {
                    tracing::debug!(
                        "{:?}: {}x{}, {} frames/s, {} kb/s, {}",
                        self.source,
                        size.0,
                        size.1,
                        format.fps,
                        bps / 1000,
                        if card { "graphics card" } else { "processor" },
                    );
                    &mut other.insert((Encoder::new(config, card)?, made_for)).0
                }
            };
            let key = video.take_key_wanted(self.source);
            let frame = match current.encode(picture, bps, key) {
                Err(e) if card => {
                    // the processor goes on, with a key frame
                    ENCODES.give_up(&e);
                    encoder = None;
                    fresh = true;
                    continue;
                }
                made => made?,
            };
            let made = frame.as_ref().map(|(data, key)| (data.len(), *key));
            timing.made(now, format.fps, fresh, made);
            fresh = ladder.encoded(now.elapsed());
            slow |= fresh && !card;
            if let Some((data, key)) = frame {
                let time = started.elapsed().as_millis() as u32;
                self.unless_stopped(|| video.send(self.source, key, time, data.into()));
            }
        }
    }

    /// Like a mirror, as people know themselves.
    fn preview(&self, p: &I420) {
        self.pictures.put(
            (None, self.source),
            Picture {
                width: p.width,
                height: p.height,
                bgra: to_bgra(p.planes(), true),
            },
        );
    }
}

/// Made up pictures: a square of noise, which takes all the bits there are,
/// crosses a plain background.
struct Pattern(Arc<AtomicBool>);

const SIDE: usize = 160;

impl Drop for Pattern {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Pattern {
    fn start(source: Source, to: Arc<Slot>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (w, h, color) = match source {
            Source::Camera => (640usize, 360usize, [200, 90, 40, 255]),
            Source::Screen => (1280, 720, [30, 60, 160, 255]),
        };
        thread::spawn(move || {
            let mut noise = 1u32;
            for n in 0usize.. {
                if stopped.load(Ordering::Relaxed) {
                    return;
                }
                let mut rgba = color.repeat(w * h);
                let tiles: Vec<[u8; 4]> = (0..w * h / 64)
                    .map(|_| {
                        noise ^= noise << 13;
                        noise ^= noise >> 17;
                        noise ^= noise << 5;
                        noise.to_le_bytes()
                    })
                    .collect();
                let x = n * 8 % (w - SIDE);
                for (y, row) in rgba
                    .chunks_exact_mut(w * 4)
                    .skip(h / 2)
                    .take(SIDE)
                    .enumerate()
                {
                    let square = &mut row[x * 4..][..SIDE * 4];
                    for (i, px) in square.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        *px = tiles[y / 8 * (w / 8) + i / 8];
                    }
                }
                let px = Pixels::new(&rgba, w as u32, h as u32, w * 4, Order::Rgba);
                to.put(px.expect("whole"));
                thread::sleep(Duration::from_millis(33));
            }
        });
        Self(stop)
    }
}

/// Where the pictures go, and whether the graphics card may make them.
pub struct Decoders(pub Arc<Pictures>, pub Arc<AtomicBool>);

impl DecoderFactory for Decoders {
    fn open(&self, of: IdentityKey, source: Source) -> Box<dyn Decode> {
        let (frames, queue) = mpsc::sync_channel(BEHIND);
        let broken = Arc::new(AtomicBool::new(false));
        let (pictures, card, failed) = (self.0.clone(), self.1.clone(), broken.clone());
        let spawned = thread::Builder::new()
            .name("hearth-decoder".into())
            .spawn(move || decode((Some(of), source), &queue, &pictures, &card, &failed));
        if let Err(e) = spawned {
            tracing::warn!("no thread to decode a video: {e}");
        }
        Box::new(Decoding { frames, broken })
    }
}

struct Decoding {
    frames: mpsc::SyncSender<Frame>,
    /// It needs a key frame.
    broken: Arc<AtomicBool>,
}

impl Decode for Decoding {
    fn frame(&mut self, f: Frame) -> bool {
        if f.key {
            self.broken.store(false, Ordering::Relaxed);
        } else if self.broken.load(Ordering::Relaxed) {
            return false;
        }
        let taken = self.frames.try_send(f).is_ok();
        if !taken {
            self.broken.store(true, Ordering::Relaxed);
        }
        taken
    }
}

/// What a decoder did in the last second or so, for the log.
#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    frames: u32,
    shown: u32,
    busy: Duration,
}

impl Stats {
    fn decoded(&mut self, source: Source, took: Duration) {
        self.frames += 1;
        self.busy += took;
        if self.since.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(1) {
            return;
        }
        tracing::debug!(
            "{source:?}: decoded {} frames in {} ms, showed {}",
            self.frames,
            self.busy.as_millis(),
            self.shown,
        );
        *self = Self::default();
        self.since = Some(Instant::now());
    }
}

/// Whether to show a picture, the last one having been shown this long ago.
/// When late, the last in the queue is the one worth it, but is there one?
fn worth_showing(late: bool, since: Duration) -> bool {
    !late || since >= LATE
}

fn decode(
    of: Shown,
    queue: &mpsc::Receiver<Frame>,
    pictures: &Pictures,
    card: &AtomicBool,
    broken: &AtomicBool,
) {
    let mut player = Player::default();
    let mut shown = Instant::now();
    let mut stats = Stats::default();
    let mut next = queue.recv().ok();
    while let Some(f) = next {
        let waiting = queue.try_recv().ok();
        let show = worth_showing(waiting.is_some(), shown.elapsed());
        let start = Instant::now();
        let card = card.load(Ordering::Relaxed) && DECODES.works();
        let card = card.then(|| DECODES.opener()).flatten();
        let decoded = player.decode(&f.data, card.as_ref(), |p| {
            if show {
                stats.shown += 1;
                shown = Instant::now();
                pictures.put(
                    of,
                    Picture {
                        width: p.width,
                        height: p.height,
                        bgra: to_bgra(p, false),
                    },
                );
            }
        });
        if let Err(e) = decoded {
            tracing::debug!("{:?}: frame {}: {e}", of.1, f.number);
            broken.store(true, Ordering::Relaxed);
        }
        stats.decoded(of.1, start.elapsed());
        next = waiting.or_else(|| queue.recv().ok());
    }
}

/// Answers with [`Event::Cameras`].
pub fn list_cameras(events: async_channel::Sender<Event>) {
    list("hearth-cameras", events, || {
        let cameras = capture::cameras()?;
        Ok(Event::Cameras(
            (cameras.into_iter())
                .map(|c| AudioDevice {
                    id: c.id,
                    name: c.name,
                })
                .collect(),
        ))
    });
}

/// Answers with [`Event::Screens`].
pub fn list_screens(events: async_channel::Sender<Event>) {
    list("hearth-screens", events, || {
        let screens = capture::screens()?;
        Ok(Event::Screens(
            (screens.into_iter())
                .map(|s| ScreenView {
                    id: s.id,
                    name: s.name,
                    window: s.window,
                })
                .collect(),
        ))
    });
}

/// On a thread: it can take a while.
fn list(
    name: &str,
    events: async_channel::Sender<Event>,
    ask: impl FnOnce() -> Result<Event, String> + Send + 'static,
) {
    let run = move || {
        let _ = match ask() {
            Ok(e) => events.try_send(e),
            Err(e) => {
                tracing::warn!("{e}");
                events.try_send(Event::Error(e))
            }
        };
    };
    if let Err(e) = thread::Builder::new().name(name.into()).spawn(run) {
        tracing::warn!("cannot list devices: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_picture_is_shown_now_and_then() {
        let almost = LATE - Duration::from_millis(1);
        assert!(worth_showing(false, Duration::ZERO));
        assert!(!worth_showing(true, almost) && worth_showing(true, LATE));
    }

    #[test]
    fn a_decoder_too_far_behind_goes_on_with_a_key_frame() {
        let (frames, queue) = mpsc::sync_channel(1);
        let mut d = Decoding {
            frames,
            broken: Arc::default(),
        };
        let mut take = |key| {
            d.frame(Frame {
                key,
                number: 0,
                time_ms: 0,
                data: Vec::new(),
            })
        };
        assert!(take(true));
        assert!(!take(false), "the queue is full");
        queue.recv().unwrap();
        assert!(!take(false), "one is missing before it");
        assert!(take(true));
        queue.recv().unwrap();
        assert!(take(false));
    }

    #[test]
    fn a_list_or_why_there_is_none_is_told() {
        fn told(answer: Result<Event, String>) -> Event {
            let (tx, rx) = async_channel::bounded(1);
            list("test", tx, || answer);
            rx.recv_blocking().expect("an event")
        }
        let found = told(Ok(Event::Cameras(Vec::new())));
        assert!(matches!(found, Event::Cameras(_)));
        let refused = told(Err("no portal".into()));
        assert!(matches!(refused, Event::Error(e) if e == "no portal"));
    }

    #[test]
    fn a_decoder_that_is_always_late_still_shows_pictures() {
        let mut seed = &include_bytes!("../../../../fuzz/seeds/picture/camera")[..];
        let mut video = Vec::new();
        while let [a, b, rest @ ..] = seed {
            let (data, after) = rest.split_at(u16::from_be_bytes([*a, *b]).into());
            video.push(data.to_vec());
            seed = after;
        }
        let of = (Some([1; 32]), Source::Camera);
        let (frames, queue) = mpsc::sync_channel(BEHIND);
        let pictures = Arc::new(Pictures::default());
        let (to, card, broken) = (
            pictures.clone(),
            AtomicBool::new(true),
            AtomicBool::new(false),
        );
        let decoding = thread::spawn(move || decode(of, &queue, &to, &card, &broken));
        let start = Instant::now();
        let (mut sent, mut seen) = (0, 0);
        // waits when the queue is full: it hardly ever gets empty
        for data in video.iter().cycle() {
            if seen >= 3 || start.elapsed() > 200 * LATE {
                break;
            }
            let data = data.clone();
            let (key, number, time_ms) = (false, 0, 0);
            (frames.send(Frame {
                key,
                number,
                time_ms,
                data,
            }))
            .unwrap();
            sent += 1;
            // still some after a while, not only at first
            let new = !pictures.take().is_empty();
            seen += (new && start.elapsed() > 2 * (seen + 1) * LATE) as u32;
        }
        drop(frames);
        decoding.join().unwrap();
        assert!(seen >= 3, "{seen} pictures of {sent} frames");
    }
}
