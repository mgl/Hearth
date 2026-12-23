//! Writes the ringtone: two rising notes, twice, and a pause.
//!
//!     cargo run -p hearth-voice --example ringtone -- crates/client/assets/ringtone.ogg

use hearth_voice::note::NoteEncoder;
use std::f32::consts::TAU;

const RATE: f32 = 48_000.0;
/// Start (seconds) and pitch (Hz) of each note.
const NOTES: [(f32, f32); 4] = [(0.0, 659.3), (0.18, 987.8), (0.6, 659.3), (0.78, 987.8)];
const LENGTH: f32 = 3.0;

/// A struck bar: its overtones fade faster than the note.
fn note(t: f32, hz: f32) -> f32 {
    if t < 0.0 {
        return 0.0;
    }
    let attack = (t / 0.004).min(1.0);
    let partial =
        |n: f32, level: f32, fade: f32| level * (-t * fade).exp() * (TAU * hz * n * t).sin();
    attack * (partial(1.0, 0.3, 5.0) + partial(2.0, 0.08, 9.0) + partial(4.0, 0.05, 18.0))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: ringtone FILE")?;
    let pcm: Vec<f32> = (0..(LENGTH * RATE) as usize)
        .map(|i| i as f32 / RATE)
        .map(|t| NOTES.iter().map(|(at, hz)| note(t - at, *hz)).sum())
        .collect();
    let mut enc = NoteEncoder::new()?;
    enc.push(&pcm)?;
    std::fs::write(path, enc.finish()?)?;
    Ok(())
}
