//! Writes the sounds of the app, made of the notes of a struck bar.
//!
//!     cargo run -p hearth-voice --example sounds -- crates/client/assets

use hearth_voice::note::NoteEncoder;
use std::{f32::consts::TAU, path::PathBuf};

const RATE: f32 = 48_000.0;
const E4: f32 = 329.6;
const A4: f32 = 440.0;
const B4: f32 = 493.9;
const E5: f32 = 659.3;
const A5: f32 = 880.0;
const B5: f32 = 987.8;

/// Name, length (seconds), level, then the start (seconds) and pitch (Hz) of
/// each note.
type Sound = (&'static str, f32, f32, &'static [(f32, f32)]);
const SOUNDS: [Sound; 6] = [
    // two rising notes, twice, and a pause
    (
        "ringtone",
        3.0,
        1.0,
        &[(0.0, E5), (0.18, B5), (0.6, E5), (0.78, B5)],
    ),
    // what the caller hears meanwhile
    ("calling", 3.0, 0.5, &[(0.0, E4), (0.22, B4)]),
    ("joined", 0.6, 0.55, &[(0.0, A4), (0.09, E5)]),
    ("left", 0.6, 0.55, &[(0.0, E5), (0.09, A4)]),
    // the end of the call
    ("ended", 0.8, 0.6, &[(0.0, E5), (0.1, B4), (0.2, E4)]),
    ("message", 0.5, 0.45, &[(0.0, B5), (0.07, A5)]),
];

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
    let dir: PathBuf = std::env::args().nth(1).ok_or("usage: sounds DIR")?.into();
    for (name, length, level, notes) in SOUNDS {
        // no click where a short one is cut
        let end = |t: f32| ((length - t) / 0.05).min(1.0);
        let pcm: Vec<f32> = (0..(length * RATE) as usize)
            .map(|i| i as f32 / RATE)
            .map(|t| level * end(t) * notes.iter().map(|(at, hz)| note(t - at, *hz)).sum::<f32>())
            .collect();
        let mut enc = NoteEncoder::new()?;
        enc.push(&pcm)?;
        std::fs::write(dir.join(name).with_extension("ogg"), enc.finish()?)?;
    }
    Ok(())
}
