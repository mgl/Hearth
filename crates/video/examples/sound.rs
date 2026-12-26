//! What the capture of the computer's sound hears, second by second, while
//! this program plays a tone of its own, as a call plays its voices: the
//! tone must not be in it. Run it with music playing in another program.
//!
//! `cargo run --example sound --features capture -- [id of a window]`

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use hearth_video::capture;
use std::error::Error;
use std::f32::consts::TAU;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

const RATE: usize = 48_000;
const TONE: f32 = 440.0;

/// How loud the tone is, and all there is.
fn levels(samples: &[f32]) -> (f32, f32) {
    let (mut re, mut im, mut all) = (0.0, 0.0, 0.0);
    for (i, s) in samples.iter().enumerate() {
        let (sin, cos) = ((i % RATE) as f32 * TONE / RATE as f32 * TAU).sin_cos();
        (re, im, all) = (re + s * cos, im + s * sin, all + s * s);
    }
    let n = samples.len().max(1) as f32;
    (
        (re * re + im * im).sqrt() * 2f32.sqrt() / n,
        (all / n).sqrt(),
    )
}

fn main() -> Result<(), Box<dyn Error>> {
    for s in capture::screens()? {
        println!("{}: {}", s.id, s.name);
    }
    let of = std::env::args().nth(1);
    let speakers = (cpal::default_host().default_output_device()).ok_or("nothing plays here")?;
    let config: cpal::StreamConfig = speakers.default_output_config()?.into();
    let (step, channels) = (
        TONE / config.sample_rate as f32,
        usize::from(config.channels),
    );
    let mut at = 0.0f32;
    let ours = speakers.build_output_stream(
        config,
        move |out: &mut [f32], _: &_| {
            for frame in out.chunks_mut(channels) {
                at = (at + step).fract();
                frame.fill((at * TAU).sin() * 0.1);
            }
        },
        |e| eprintln!("our tone: {e}"),
        None,
    )?;
    ours.play()?;
    let (to, heard) = mpsc::channel();
    let to = move |s: &[f32]| drop(to.send(s.to_vec()));
    let _sound = capture::sound(of.as_deref(), Box::new(to))?;
    for _ in 0..8 {
        let (start, mut second) = (Instant::now(), Vec::new());
        while let Some(left) = Duration::from_secs(1).checked_sub(start.elapsed()) {
            match heard.recv_timeout(left) {
                Ok(s) => second.extend(s),
                Err(RecvTimeoutError::Timeout) => break,
                Err(e) => return Err(e.into()),
            }
        }
        let (tone, all) = levels(&second);
        println!(
            "{} samples, {all:.4} in all, {tone:.4} of our tone",
            second.len()
        );
    }
    Ok(())
}
