//! The sound that goes with our screen, on a thread of its own: captured,
//! encoded, and sent ahead of the pictures.

use crate::media::MediaShared;
use hearth_video::capture;
use hearth_voice::pipeline::SoundEncoder;
use hearth_voice::{FRAME, RATE, codec};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

/// Without a sample for this long, nothing plays.
const SILENT: Duration = Duration::from_millis(60);
/// Added to what was heard then: enough for a packet that says so.
const PAUSE: usize = 2 * FRAME;
/// Pieces of sound on their way: about half a second, more than is ever late.
const QUEUE: usize = 50;

type Samples = Vec<f32>;

/// Until it is dropped, which does not wait for it.
pub struct Sound(Arc<AtomicBool>);

impl Drop for Sound {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl Sound {
    /// Of a screen or a window, as named in the list of screens. Not `real`:
    /// a tone, for tests.
    pub fn start(media: Arc<MediaShared>, screen: Option<String>, real: bool) -> Self {
        let over = Arc::new(AtomicBool::new(false));
        let stop = over.clone();
        let open = move |to: SyncSender<Samples>| -> Result<Box<dyn std::any::Any>, String> {
            let to = move |s: &[f32]| drop(to.try_send(s.to_vec()));
            Ok(match real {
                true => Box::new(capture::sound(screen.as_deref(), Box::new(to))?),
                false => Box::new(tone(to)),
            })
        };
        let spawned = thread::Builder::new()
            .name("hearth-screen-sound".into())
            .spawn(move || {
                if let Err(e) = run(&media, &stop, open) {
                    tracing::warn!("the sound of the screen is not shared: {e}");
                }
            });
        if let Err(e) = spawned {
            tracing::warn!("no thread for the sound of the screen: {e}");
        }
        Self(over)
    }
}

fn run(
    media: &MediaShared,
    over: &AtomicBool,
    open: impl Fn(SyncSender<Samples>) -> Result<Box<dyn std::any::Any>, String>,
) -> Result<(), String> {
    while !over.load(Ordering::Acquire) {
        if !media.video.sound_wanted.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        let (to, samples) = mpsc::sync_channel(QUEUE);
        let _capture = open(to)?;
        let on =
            || !over.load(Ordering::Acquire) && media.video.sound_wanted.load(Ordering::Relaxed);
        send(media, &samples, on).map_err(|e| format!("opus: {e}"))?;
    }
    Ok(())
}

/// Encodes what comes, while `on`.
fn send(media: &MediaShared, from: &Receiver<Samples>, on: impl Fn() -> bool) -> codec::Result<()> {
    // the full version, and the light one
    let mut encoders = [SoundEncoder::new()?, SoundEncoder::new()?];
    let mut heard = 0;
    let mut waiting = Samples::new();
    while on() {
        match from.recv_timeout(SILENT) {
            Ok(s) => waiting.extend(s),
            // the end of what was heard; more silence costs nothing
            Err(RecvTimeoutError::Timeout) => {
                waiting.resize(waiting.len().next_multiple_of(FRAME) + PAUSE, 0.0);
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        let (frames, rest) = waiting.as_chunks::<FRAME>();
        for f in frames {
            heard += 1;
            for (encoder, light) in encoders.iter_mut().zip([false, true]) {
                // without a rate, there is no room for it
                let Some(bps) = media.video.sound_rate(light) else {
                    continue;
                };
                if let Some((packet, frames)) = encoder.process(f, bps)? {
                    let frames = frames as u64;
                    let from = (heard - frames, frames);
                    media.video.send_sound(media, packet, from, light);
                }
            }
        }
        let done = waiting.len() - rest.len();
        waiting.drain(..done);
    }
    Ok(())
}

/// Stops the tone when dropped.
struct Tone(Arc<AtomicBool>);

impl Drop for Tone {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// 400 Hz: eight periods per frame, which are all the same.
fn tone(mut to: impl FnMut(&[f32]) + Send + 'static) -> Tone {
    let over = Arc::new(AtomicBool::new(false));
    let stop = over.clone();
    thread::spawn(move || {
        let step = 400.0 * std::f32::consts::TAU / RATE as f32;
        let frame: [f32; FRAME] = std::array::from_fn(|i| (i as f32 * step).sin() * 0.25);
        // at the pace of the clock, like a device, however long a sleep takes
        let mut next = Instant::now();
        while !stop.load(Ordering::Acquire) {
            to(&frame);
            next += Duration::from_millis(20);
            thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    });
    Tone(over)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::tests::{Member, pair};
    use hearth_video::Source;

    const SOON: Duration = Duration::from_secs(10);

    /// Shows a screen, with room for it.
    fn sharing() -> (Member, Member) {
        let (a, b) = pair();
        a.media.video.set_sound(true);
        a.media.video.show(Source::Screen, true);
        a.media.video.set_budget(4_000_000);
        assert!(a.media.video.sound_rate(false).is_some());
        (a, b)
    }

    #[test]
    fn what_was_heard_is_sent_whole_and_then_its_end() {
        // at the first pause, and nothing more after it
        let sounds = [(4 * FRAME, 3), (5 * FRAME + 100, 4)];
        for (samples, packets, turns) in sounds.iter().flat_map(|(s, p)| [(*s, *p, 2), (*s, *p, 6)])
        {
            let (a, b) = sharing();
            let (to, from) = mpsc::sync_channel(QUEUE);
            to.send(vec![0.2; samples]).unwrap();
            let mut turns = 0..turns;
            let on = std::cell::RefCell::new(&mut turns);
            send(&a.media, &from, || on.borrow_mut().next().is_some()).unwrap();
            b.get(&std::mem::take(&mut *a.tap.0.lock()));
            let inbox = b.media.inbox.lock();
            assert!(inbox.iter().all(|f| f.sound));
            let sizes: Vec<_> = inbox.iter().map(|f| f.payload.len()).collect();
            assert_eq!(sizes.len(), packets, "{sizes:?}");
            let places: Vec<_> = inbox.iter().map(|f| f.counter).collect();
            // where each packet is in time: two frames after the one before
            let expected: Vec<_> = (0..packets as u64).map(|i| 2 * i).collect();
            assert_eq!(places, expected);
            let (end, heard) = sizes.split_last().unwrap();
            assert!(*end == 1 && heard.iter().all(|n| *n > 1), "{sizes:?}");
        }
    }

    #[test]
    fn it_is_captured_only_while_it_is_shared() {
        struct Told(mpsc::Sender<()>);
        impl Drop for Told {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let (a, _) = sharing();
        let (media, over) = (a.media, AtomicBool::new(false));
        let (opened, opens) = mpsc::channel();
        let (closed, closes) = mpsc::channel();
        let open = move |to| -> Result<Box<dyn std::any::Any>, String> {
            opened.send(to).unwrap();
            Ok(Box::new(Told(closed.clone())))
        };
        let seen = thread::scope(|s| {
            s.spawn(|| run(&media, &over, open));
            // kept: what is captured does not end by itself
            let first = opens.recv_timeout(SOON);
            media.video.set_sound(false);
            let paused = closes.recv_timeout(SOON);
            media.video.set_sound(true);
            let second = opens.recv_timeout(SOON);
            over.store(true, Ordering::Release);
            let ended = closes.recv_timeout(SOON);
            media.video.set_sound(false);
            [first.is_ok(), paused.is_ok(), second.is_ok(), ended.is_ok()]
        });
        assert_eq!(seen, [true; 4]);
    }

    #[test]
    fn the_tone_is_a_tone() {
        let (to, from) = mpsc::channel();
        let tone = tone(move |s| drop(to.send(s.to_vec())));
        let (a, b) = (from.recv().unwrap(), from.recv().unwrap());
        assert_eq!((a.len(), &a), (FRAME, &b));
        for (at, value) in [(0, 0.0), (30, 0.25), (60, 0.0), (90, -0.25), (930, -0.25)] {
            assert!((a[at] - value).abs() < 0.001, "{at}: {}", a[at]);
        }
        drop(tone);
        while from.recv().is_ok() {}
    }
}
