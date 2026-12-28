//! Writes the sounds of the app, struck on a bar or on wood.
//!
//!     cargo run -p hearth-voice --example sounds -- crates/client/assets

use hearth_voice::note::NoteEncoder;
use std::{f32::consts::TAU, path::PathBuf};

const RATE: f32 = 48_000.0;
const E4: f32 = 329.6;
const A4: f32 = 440.0;
const B4: f32 = 493.9;
const E5: f32 = 659.3;

/// What a note sounds like, `t` seconds after its start, for a pitch in Hz.
type Instrument = fn(f32, f32) -> f32;
/// Name, length (seconds), level, instrument, then the start (seconds), pitch
/// (Hz) and level of each note.
type Sound = (
    &'static str,
    f32,
    f32,
    Instrument,
    &'static [(f32, f32, f32)],
);
const SOUNDS: [Sound; 6] = [
    // the knock of a message, in rhythm, and a pause
    (
        "ringtone",
        3.0,
        0.44,
        wood,
        &[
            (0.0, 420.0, 1.0),
            (0.125, 560.0, 0.8),
            (0.375, 420.0, 0.7),
            (0.5, 560.0, 1.0),
            (0.75, 700.0, 0.9),
            (0.875, 560.0, 0.6),
            (1.25, 420.0, 0.8),
            (1.375, 560.0, 0.7),
            (1.5, 840.0, 1.0),
        ],
    ),
    // what the caller hears meanwhile
    ("calling", 3.0, 0.5, bar, &[(0.0, E4, 1.0), (0.22, B4, 1.0)]),
    ("joined", 0.6, 0.55, bar, &[(0.0, A4, 1.0), (0.09, E5, 1.0)]),
    ("left", 0.6, 0.55, bar, &[(0.0, E5, 1.0), (0.09, A4, 1.0)]),
    // the end of the call
    (
        "ended",
        0.8,
        0.6,
        bar,
        &[(0.0, E5, 1.0), (0.1, B4, 1.0), (0.2, E4, 1.0)],
    ),
    // two knocks
    (
        "message",
        0.5,
        0.33,
        wood,
        &[(0.0, 420.0, 0.8), (0.1, 560.0, 1.0)],
    ),
];

/// Overtones, each with its rank, its level and how fast it fades.
fn struck(t: f32, hz: f32, attack: f32, overtones: [(f32, f32, f32); 3]) -> f32 {
    if t < 0.0 {
        return 0.0;
    }
    let one =
        |(n, level, fade): (f32, f32, f32)| level * (-t * fade).exp() * (TAU * hz * n * t).sin();
    (t / attack).min(1.0) * overtones.map(one).iter().sum::<f32>()
}

fn bar(t: f32, hz: f32) -> f32 {
    struck(
        t,
        hz,
        0.004,
        [(1.0, 0.3, 5.0), (2.0, 0.08, 9.0), (4.0, 0.05, 18.0)],
    )
}

fn wood(t: f32, hz: f32) -> f32 {
    struck(
        t,
        hz,
        0.002,
        [(1.0, 0.55, 38.0), (2.7, 0.2, 70.0), (0.0, 0.0, 0.0)],
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir: PathBuf = std::env::args().nth(1).ok_or("usage: sounds DIR")?.into();
    for (name, length, level, instrument, notes) in SOUNDS {
        // no click where a short one is cut
        let end = |t: f32| ((length - t) / 0.05).min(1.0);
        let pcm: Vec<f32> = (0..(length * RATE) as usize)
            .map(|i| i as f32 / RATE)
            .map(|t| {
                let one = |(at, hz, level): &(f32, f32, f32)| level * instrument(t - at, *hz);
                level * end(t) * notes.iter().map(one).sum::<f32>()
            })
            .collect();
        let mut enc = match name {
            "ringtone" | "message" => NoteEncoder::for_sounds()?,
            // chosen by ear as the codec of voice makes them
            _ => NoteEncoder::new()?,
        };
        enc.push(&pcm)?;
        std::fs::write(dir.join(name).with_extension("ogg"), enc.finish()?)?;
    }
    Ok(())
}
