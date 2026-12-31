//! A thread reads the file a
//! little ahead, and shows each picture when the sound gets there. Without
//! sound, or without a device to play it, a clock takes its place.

mod boxes;
mod coded;
mod draw;
mod reader;
mod sound;

use super::{At, Info, Unplayable};
use crate::api::AudioDevice;
use crate::video::Picture;
use hearth_video::Codec;
use hearth_video::hardware;
use parking_lot::Mutex;
use reader::{Cards, Item, Reader};
use sound::Output;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

/// Sound ready to be played.
const AHEAD_MS: u64 = 400;
/// Pictures ready to be shown: more only if the sound comes that much later
/// in the file.
const PICTURES: usize = 10;
const MOST_PICTURES: usize = 90;
/// With fewer ready, the decoder is getting late: it leaves out the pictures
/// from which no other is made, that much ahead.
const FEW: usize = 4;
const LEAD_MS: u64 = 150;
/// Between two looks at the clock.
const TICK: Duration = Duration::from_millis(5);

enum Ask {
    Volume(u8),
    Play(bool),
    Seek(u64),
    Within((u32, u32)),
}

/// The first video of each kind waits until the card was tried.
const TRIED: Duration = Duration::from_millis(700);
/// Longer for those that only a card decodes.
const TRIED_ALONE: Duration = Duration::from_secs(4);

/// The card's decoder, if it is worth it for this size.
fn film(codec: Codec, (w, h): (u32, u32)) -> Option<hardware::OpenFilm> {
    let wait = match codec {
        Codec::Hevc => TRIED_ALONE,
        _ if w * h < hardware::WORTH_IT => return None,
        _ => TRIED,
    };
    hardware::films(codec).wait(wait)
}

/// A video may be played soon: see what the card can do, once.
pub fn prepare() {
    static DONE: Once = Once::new();
    DONE.call_once(|| {
        for codec in Codec::ALL {
            hardware::films(codec).works();
        }
    });
}

#[derive(Default)]
struct Shared {
    at: At,
    picture: Option<Picture>,
    failed: Option<Unplayable>,
}

/// A file being played, until it is dropped.
pub struct Player {
    pub info: Info,
    ask: Sender<Ask>,
    shared: Arc<Mutex<Shared>>,
    changed: async_channel::Receiver<()>,
}

impl Player {
    /// Reads the start of the file: not on the thread of the interface. It
    /// plays at once, on this device or that of the system, at this volume in
    /// percent. `card`: whether the graphics card may decode it.
    pub async fn open(
        data: Arc<Vec<u8>>,
        device: Option<AudioDevice>,
        volume: u8,
        card: bool,
    ) -> Result<Self, Unplayable> {
        let cards: Cards = Box::new(move |codec, size| if card { film(codec, size) } else { None });
        let player = Self::start(data, cards, move |on| Output::open(device.as_ref(), on))?;
        player.set_volume(volume);
        Ok(player)
    }

    fn start(
        data: Arc<Vec<u8>>,
        cards: Cards,
        output: impl FnOnce(sound::Queue) -> anyhow::Result<Output> + Send + 'static,
    ) -> Result<Self, Unplayable> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (ask, asked) = channel();
        let (tell, changed) = async_channel::bounded(1);
        let (say, said) = channel();
        let run = {
            let shared = shared.clone();
            move || {
                // here, since a card's decoder stays on its thread; and one of
                // ours may panic on a file made for that
                let open = catch_unwind(AssertUnwindSafe(|| Reader::open(data, &cards)))
                    .unwrap_or_else(|_| Err(Unplayable::Broken("a panic".into())));
                let reader = match open {
                    Ok(reader) => reader,
                    Err(e) => {
                        let _ = say.send(Err(e));
                        return;
                    }
                };
                let info = reader.info;
                let _ = say.send(Ok(info));
                let queue = sound::Queue::default();
                let open = || output(queue.clone()).inspect_err(|e| tracing::warn!("player: {e}"));
                // held, to be heard
                let output = info.sound.then(open).and_then(Result::ok);
                Playing {
                    reader,
                    rate: output.as_ref().map(|o| o.rate),
                    output,
                    queue,
                    pictures: VecDeque::new(),
                    shown: 0,
                    read_all: false,
                    base: 0,
                    at: At {
                        playing: true,
                        ..At::default()
                    },
                    left: Duration::ZERO,
                    searches: false,
                    asked,
                    next: None,
                    shared,
                    tell,
                }
                .run();
            }
        };
        let thread = std::thread::Builder::new().name("hearth-player".into());
        (thread.spawn(run)).map_err(|e| Unplayable::Broken(e.to_string()))?;
        let gone = |_| Err(Unplayable::Broken("its thread is over".into()));
        let info = said.recv().unwrap_or_else(gone)?;
        Ok(Self {
            info,
            ask,
            shared,
            changed,
        })
    }

    /// In percent.
    pub fn set_volume(&self, percent: u8) {
        let _ = self.ask.send(Ask::Volume(percent));
    }

    pub fn play(&self, on: bool) {
        let _ = self.ask.send(Ask::Play(on));
    }

    pub fn seek(&self, ms: u64) {
        let _ = self.ask.send(Ask::Seek(ms));
    }

    /// The room there is for the pictures, in points of the screen: they are
    /// made no larger. Ask only when it changes.
    pub fn within(&self, room: (u32, u32)) {
        let _ = self.ask.send(Ask::Within(room));
    }

    pub fn at(&self) -> At {
        self.shared.lock().at
    }

    /// The picture to show, if there is a new one.
    pub fn picture(&self) -> Option<Picture> {
        self.shared.lock().picture.take()
    }

    /// Why it stopped before the end, if it did: it plays no more.
    pub fn failed(&self) -> Option<Unplayable> {
        self.shared.lock().failed.clone()
    }

    /// Told each time that something changes, until the player is dropped.
    pub fn changes(&self) -> async_channel::Receiver<()> {
        self.changed.clone()
    }
}

/// The thread of a player.
struct Playing {
    reader: Reader,
    #[expect(dead_code, reason = "it plays until dropped")]
    output: Option<Output>,
    /// Of the device; without one, time passes by itself.
    rate: Option<u32>,
    queue: sound::Queue,
    pictures: VecDeque<draw::Drawn>,
    /// When the last one that was shown is.
    shown: u64,
    read_all: bool,
    /// Where the sound that is played began.
    base: u64,
    at: At,
    /// Less than a millisecond, not counted yet.
    left: Duration,
    /// Until there is enough to play from there, nothing moves.
    searches: bool,
    asked: Receiver<Ask>,
    /// Asked, and not done yet.
    next: Option<Ask>,
    shared: Arc<Mutex<Shared>>,
    tell: async_channel::Sender<()>,
}

impl Playing {
    fn run(mut self) {
        self.searches = self.reader.info.size.is_some();
        self.play(true);
        let mut last = Instant::now();
        loop {
            let ask = match self.next.take() {
                Some(ask) => Ok(ask),
                None if self.searches => self.asked.recv_timeout(Duration::ZERO),
                // nothing moves while it is stopped
                None if !self.at.playing => self
                    .asked
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected),
                None if self.wants() => self.asked.recv_timeout(Duration::ZERO),
                None => self.asked.recv_timeout(TICK),
            };
            match ask {
                Ok(Ask::Play(on)) => {
                    if on && self.at.over {
                        self.seek(0);
                    }
                    self.play(on);
                }
                Ok(Ask::Seek(ms)) => self.seek(ms),
                Ok(Ask::Volume(percent)) => self.queue.lock().gain = f32::from(percent) / 100.,
                Ok(Ask::Within(room)) => {
                    // the one that shows is made again if it was too small
                    if self.reader.within(room) && !self.at.playing {
                        let at = self.at;
                        self.seek(if at.over { self.shown } else { at.ms });
                        self.at = at;
                    }
                }
                Err(RecvTimeoutError::Timeout) if self.searches => {}
                Err(RecvTimeoutError::Timeout) => {
                    let now = Instant::now();
                    self.advance(now - last);
                    last = now;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if ask.is_ok() || self.searches {
                // the time it was stopped, or searched, does not count
                last = Instant::now();
            }
            if self.at.playing || self.searches {
                self.fill();
            }
            if let Some(e) = self.reader.failed.take() {
                self.shared.lock().failed = Some(e);
                let _ = self.tell.try_send(());
                return;
            }
            self.show();
        }
    }

    /// Whether there is something else to do than to read. The one who asks
    /// may be gone: known at the next turn.
    fn is_asked(&mut self) -> bool {
        if self.next.is_none() {
            match self.asked.try_recv() {
                Ok(ask) => self.next = Some(ask),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => return true,
            }
        }
        self.next.is_some()
    }

    fn play(&mut self, on: bool) {
        self.at.playing = on;
        self.queue.lock().playing = on && !self.searches;
    }

    fn seek(&mut self, ms: u64) {
        let ms = match self.reader.info.duration_ms {
            0 => ms,
            end => ms.min(end),
        };
        self.reader.seek(ms);
        self.queue.lock().clear();
        self.pictures.clear();
        (self.read_all, self.at.over) = (false, false);
        (self.base, self.at.ms) = (ms, ms);
        self.searches = self.reader.info.size.is_some();
        self.play(self.at.playing);
    }

    /// Follow what was heard, or else the clock.
    fn advance(&mut self, passed: Duration) {
        let mut q = self.queue.lock();
        let heard = match self.rate {
            Some(rate) => q.played * 1000 / u64::from(rate),
            None => 0,
        };
        let sound = self.rate.is_some() && !(self.read_all && q.samples.is_empty());
        if sound {
            self.at.ms = self.base + heard;
        } else {
            self.left += passed;
            let ms = self.left.as_millis() as u64;
            self.left -= Duration::from_millis(ms);
            self.at.ms += ms;
            // if sound comes again, it is from here
            self.base = self.at.ms.saturating_sub(heard);
        }
        // without a device, the sound is read and goes nowhere
        if self.rate.is_none() {
            q.clear();
        }
    }

    /// Whether to read more, ahead.
    fn wants(&self) -> bool {
        if self.read_all {
            return false;
        }
        let sound = self.reader.info.sound && self.rate.is_some();
        let ready = match self.rate {
            Some(rate) => self.queue.lock().samples.len() as u64 * 1000 / u64::from(rate),
            None => 0,
        };
        let hears = !sound || ready >= AHEAD_MS;
        if self.reader.info.size.is_none() {
            // only a clock, and nothing to see: read as time passes
            return !hears || !sound && self.read_to() <= self.at.ms;
        }
        if self.searches && !self.at.playing {
            return self.pictures.is_empty();
        }
        let sees = self.pictures.len() >= PICTURES || ready >= 4 * AHEAD_MS;
        self.pictures.len() < MOST_PICTURES && !(hears && sees)
    }

    /// Read ahead: until there is enough to start, then one packet, so that
    /// what is ready shows in time.
    fn fill(&mut self) {
        while self.wants() && !self.is_asked() {
            self.read();
            if !self.searches && self.reader.info.size.is_some() {
                break;
            }
        }
    }

    /// Until when the sound was read, when no device plays it.
    fn read_to(&self) -> u64 {
        self.queue.lock().read_to
    }

    fn read(&mut self) {
        self.reader.late = match self.searches {
            true => (0, 0),
            // what nothing needs is left out before all is late
            false if self.pictures.len() < FEW => (self.at.ms, self.at.ms + LEAD_MS),
            false => (self.at.ms, self.at.ms),
        };
        let Some(items) = self.reader.next() else {
            self.read_all = true;
            return;
        };
        for i in items {
            match i {
                Item::Sound(s) => {
                    let mut q = self.queue.lock();
                    q.read_to = s.at_ms;
                    if let Some(rate) = self.rate {
                        q.put(&s, rate);
                    }
                }
                Item::Picture(p) => {
                    // at once: the rest may take longer
                    if self.searches && self.pictures.is_empty() {
                        self.shown = p.at_ms;
                        self.put(p.picture());
                    }
                    self.pictures.push_back(p);
                }
                Item::Early(p) => self.put(p.picture()),
            }
        }
    }

    /// The last picture whose time has come, and the end.
    fn show(&mut self) {
        if self.searches && !self.wants() {
            self.searches = false;
            self.play(self.at.playing);
        }
        if self.at.playing {
            let due = self.pictures.partition_point(|p| p.at_ms <= self.at.ms);
            let last = self.pictures.drain(..due).next_back();
            if let Some(p) = last {
                self.shown = p.at_ms;
                self.put(p.picture());
            }
        }
        let end = self.reader.info.duration_ms;
        let over =
            self.read_all && self.pictures.is_empty() && self.queue.lock().samples.is_empty();
        // what says no length ends with what it holds
        if self.at.playing && over && (self.at.ms >= end || self.rate.is_some()) {
            self.play(false);
            self.at.over = true;
            self.at.ms = self.at.ms.max(end);
        }
        if end > 0 {
            self.at.ms = self.at.ms.min(end);
        }
        let mut shared = self.shared.lock();
        // the interface shows seconds: no need to wake it more often
        let second = |at: At| (at.ms / 250, at.playing, at.over);
        let changed = second(shared.at) != second(self.at);
        shared.at = self.at;
        drop(shared);
        if changed {
            let _ = self.tell.try_send(());
        }
    }

    fn put(&self, p: Picture) {
        self.shared.lock().picture = Some(p);
        let _ = self.tell.try_send(());
    }
}

#[cfg(test)]
mod tests;
