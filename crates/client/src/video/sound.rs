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
use std::time::Duration;

/// Without a sample for this long, nothing plays.
const SILENT: Duration = Duration::from_millis(60);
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
    let mut encoder = SoundEncoder::new()?;
    let mut waiting = Samples::new();
    while on() {
        match from.recv_timeout(SILENT) {
            Ok(s) => waiting.extend(s),
            // the end of what was heard, and one packet to say so
            Err(RecvTimeoutError::Timeout) if !encoder.is_silent() || !waiting.is_empty() => {
                waiting.resize(waiting.len().next_multiple_of(FRAME) + 2 * FRAME, 0.0);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        let (frames, rest) = waiting.as_chunks::<FRAME>();
        for f in frames {
            // without a rate, there is no room for it
            let Some(bps) = media.video.sound_rate() else {
                continue;
            };
            if let Some((packet, frames)) = encoder.process(f, bps)? {
                media.video.send_sound(media, packet, frames as u64);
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

/// The A of a tuning fork.
fn tone(mut to: impl FnMut(&[f32]) + Send + 'static) -> Tone {
    let over = Arc::new(AtomicBool::new(false));
    let stop = over.clone();
    thread::spawn(move || {
        for n in 0usize.. {
            if stop.load(Ordering::Acquire) {
                return;
            }
            let at = |i: usize| ((n * FRAME + i) % RATE as usize) as f32 / RATE as f32;
            let wave = |i| (at(i) * 440.0 * std::f32::consts::TAU).sin() * 0.25;
            to(&std::array::from_fn::<f32, FRAME, _>(wave));
            thread::sleep(Duration::from_millis(20));
        }
    });
    Tone(over)
}
