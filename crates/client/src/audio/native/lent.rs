//! The microphone and the speaker of a phone. Its app opens them, since only
//! an app can choose the earpiece, a headset or the echo canceller of the
//! system, and passes the sound here: 48 kHz, one channel, 16 bits, in the
//! byte order of phones (the lowest first).
//!
//! They serve calls only: the phone plays the ringtone itself.

use super::*;
use parking_lot::Mutex;

/// What the app fills and empties during a call.
struct Ports {
    samples_in: rtrb::Producer<f32>,
    samples_out: rtrb::Consumer<f32>,
    encoder: Thread,
    mixer: Thread,
}

/// Only asked where this program could open them itself.
#[cfg(sound_devices)]
static USED: AtomicBool = AtomicBool::new(false);
static PORTS: Mutex<Option<Ports>> = Mutex::new(None);

/// The app lends its devices, from now on and for the whole program.
pub fn lend() {
    #[cfg(sound_devices)]
    USED.store(true, Ordering::Release);
}

#[cfg(sound_devices)]
pub(super) fn is_used() -> bool {
    USED.load(Ordering::Acquire)
}

/// What the microphone heard. Lost outside of a call.
pub fn heard(pcm: &[u8]) {
    let mut ports = PORTS.lock();
    let Some(p) = ports.as_mut() else { return };
    for s in pcm.as_chunks().0 {
        // full when the encoder stalls: what is new is lost
        let _ = p
            .samples_in
            .push(f32::from(i16::from_le_bytes(*s)) / 32768.0);
    }
    p.encoder.unpark();
}

/// What the speaker plays next: silence outside of a call.
pub fn play(pcm: &mut [u8]) {
    let mut ports = PORTS.lock();
    for s in pcm.as_chunks_mut().0 {
        let v = ports.as_mut().and_then(|p| p.samples_out.pop().ok());
        let v = (v.unwrap_or(0.0) * 32767.0).round() as i16;
        *s = v.to_le_bytes();
    }
    if let Some(p) = ports.as_ref() {
        p.mixer.unpark();
    }
}

/// Lets the app fill and empty the rings until the engine stops.
pub(super) fn run(w: Wanted, ready: std::sync::mpsc::Sender<Result<()>>) {
    if !w.mic {
        let _ = ready.send(Err(anyhow!("the app only plays calls")));
        return;
    }
    *PORTS.lock() = Some(Ports {
        samples_in: w.samples_in,
        samples_out: w.samples_out,
        encoder: w.encoder,
        mixer: w.mixer,
    });
    let _ = ready.send(Ok(()));
    while !w.stop.load(Ordering::Acquire) {
        std::thread::park();
    }
    *PORTS.lock() = None;
}
