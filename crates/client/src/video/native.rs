//! This machine's cameras, screens and codec: a thread for each of our
//! videos, which captures and encodes it, and one for each we get, which
//! decodes it.

use super::{Decode, DecoderFactory, Picture, Pictures, Shown, What};
use crate::api::{AudioDevice, Event, ScreenView};
use crate::engine::Internal;
use crate::media::MediaShared;
use hearth_proto::IdentityKey;
use hearth_video::Source;
use hearth_video::capture::{self, Slot, Taken};
use hearth_video::codec::{Config, Decoder, Encoder};
use hearth_video::ladder::{Ladder, largest};
use hearth_video::picture::{I420, Order, Pixels, Scaler, fit, to_bgra};
use hearth_video::receive::Frame;
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// A screen that does not change is sent again this often, a few times: what
/// was made in haste gets sharp.
const SHARPEN_EVERY: Duration = Duration::from_millis(150);
const SHARPEN: u32 = 10;
/// Once a frame takes no more than this, there is nothing left to improve.
const SHARP: usize = 200;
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
    camera_in_use: Arc<Mutex<()>>,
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
        self.encode(&slot)
    }

    fn encode(&self, slot: &Slot) -> Result<(), String> {
        let video = &self.media.video;
        let started = Instant::now();
        let mut ladder: Option<Ladder> = None;
        let mut encoder: Option<(Encoder, (u32, u32), u32)> = None;
        let (mut scaler, mut scaled) = (Scaler::default(), I420::default());
        let mut latest: Option<I420> = None;
        // not encoded yet, or not at this size
        let mut fresh = false;
        let mut sharpen = 0;
        let (mut last, mut due) = (started, started);
        loop {
            if *self.stopped.lock() {
                return Ok(());
            }
            let now = Instant::now();
            let wait = due.saturating_duration_since(now);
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
            let still = !fresh && !video.key_wanted(self.source);
            if now < due || still && (sharpen == 0 || now < last + SHARPEN_EVERY) {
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
            let encoder = match &mut encoder {
                Some((e, s, fps)) if (*s, *fps) == (size, format.fps) => {
                    e.set_rate(bps);
                    e
                }
                other => {
                    tracing::debug!(
                        "{:?}: {}x{}, {} frames/s, {} kb/s",
                        self.source,
                        size.0,
                        size.1,
                        format.fps,
                        bps / 1000
                    );
                    let new = Encoder::new(config)?;
                    &mut other.insert((new, size, format.fps)).0
                }
            };
            let key = video.take_key_wanted(self.source);
            let frame = encoder.encode(picture, key)?;
            sharpen = match (fresh, &frame) {
                _ if self.source == Source::Camera => 0,
                (true, _) => SHARPEN,
                (false, Some((data, false))) if data.len() <= SHARP => 0,
                (false, _) => sharpen.saturating_sub(1),
            };
            // a quarter early will do: pictures do not come at even times
            let interval = Duration::from_secs(1) / format.fps;
            due = due.max(now.checked_sub(interval).unwrap_or(now)) + interval * 3 / 4;
            due = due.min(now + interval);
            last = now;
            fresh = ladder.encoded(now.elapsed());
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

pub struct Decoders(pub Arc<Pictures>);

impl DecoderFactory for Decoders {
    fn open(&self, of: IdentityKey, source: Source) -> Box<dyn Decode> {
        let (frames, queue) = mpsc::sync_channel(BEHIND);
        let broken = Arc::new(AtomicBool::new(false));
        let (pictures, failed) = (self.0.clone(), broken.clone());
        let spawned = thread::Builder::new()
            .name("hearth-decoder".into())
            .spawn(move || {
                if let Err(e) = decode((Some(of), source), &queue, &pictures, &failed) {
                    tracing::warn!("{e}");
                    failed.store(true, Ordering::Relaxed);
                }
            });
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
        *self = Self {
            since: Some(Instant::now()),
            ..Self::default()
        };
    }
}

fn decode(
    of: Shown,
    queue: &mpsc::Receiver<Frame>,
    pictures: &Pictures,
    broken: &AtomicBool,
) -> Result<(), String> {
    let mut decoder = Decoder::new()?;
    let mut shown = Instant::now();
    let mut stats = Stats::default();
    let mut next = queue.recv().ok();
    while let Some(f) = next {
        let waiting = queue.try_recv().ok();
        // late: the last picture is the one worth showing, but is there one?
        let show = waiting.is_none() || shown.elapsed() >= LATE;
        let start = Instant::now();
        let decoded = decoder.decode(&f.data, |p| {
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
    Ok(())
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
        let (to, broken) = (pictures.clone(), AtomicBool::new(false));
        let decoding = thread::spawn(move || decode(of, &queue, &to, &broken));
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
            seen += pictures.take().len();
        }
        drop(frames);
        decoding.join().unwrap().unwrap();
        assert!(seen >= 3, "{seen} pictures of {sent} frames");
    }
}
