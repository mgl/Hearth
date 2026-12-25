//! What this machine's graphics card does with videos, and how fast:
//! `cargo run --release -p hearth-video --features hardware --example card`.

use hearth_video::Source;
use hearth_video::codec::{self, Config, Decoder};
use hearth_video::hardware::{Open, OpenDecoder, check, check_decoder, decoders, encoders};
use hearth_video::picture::I420;
use std::time::Instant;

const FRAMES: u32 = 60;

/// Those of screens, by size.
const SIZES: [(u32, u32, u32); 3] = [(1280, 720, 30), (1920, 1080, 15), (2560, 1440, 24)];

fn main() {
    let encoders = encoders();
    if encoders.is_empty() {
        println!("no card encodes AV1 here");
    }
    for (name, open) in encoders {
        match check(&*open) {
            Ok(()) => println!("{name}: encodes, and its frames are right"),
            Err(e) => println!("{name}: not used to encode: {e}"),
        }
        measure(|c| encode(&open, c));
    }
    let decoders = decoders();
    if decoders.is_empty() {
        println!("no card decodes AV1 here");
    }
    for (name, open) in decoders {
        match check_decoder(&*open) {
            Ok(()) => println!("{name}: decodes, and its pictures are right"),
            Err(e) => println!("{name}: not used to decode: {e}"),
        }
        measure(|c| decode(&open, c));
    }
}

fn measure(f: impl Fn(Config) -> Result<Times, String>) {
    for (width, height, fps) in SIZES {
        let took = f(Config {
            source: Source::Screen,
            width,
            height,
            fps,
            bps: 3_000_000,
        });
        match took {
            Ok(t) => println!("  {width}x{height}: {}", t.said()),
            Err(e) => println!("  {width}x{height}: {e}"),
        }
    }
}

/// How long each frame took, in ms.
#[derive(Default)]
struct Times(Vec<f64>);

impl Times {
    fn time<T>(&mut self, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let made = f();
        self.0.push(start.elapsed().as_secs_f64() * 1000.0);
        made
    }

    fn said(&self) -> String {
        let mean = self.0.iter().sum::<f64>() / self.0.len() as f64;
        let most = self.0.iter().copied().fold(0.0, f64::max);
        format!("{mean:.1} ms per frame, {most:.1} at most")
    }
}

/// Stripes that move.
fn picture(c: &Config, n: u32) -> I420 {
    let (w, h) = (c.width as usize, c.height as usize);
    let y = (0..w * h).map(|i| 16 + ((i % w + i / w + 6 * n as usize) / 8 % 200) as u8);
    I420 {
        width: c.width,
        height: c.height,
        y: y.collect(),
        u: vec![100; w * h / 4],
        v: vec![160; w * h / 4],
    }
}

fn encode(open: &Open, c: Config) -> Result<Times, String> {
    let (mut encoder, mut times) = (open(c)?, Times::default());
    for n in 0..FRAMES {
        let p = picture(&c, n);
        times.time(|| encoder.encode(&p, false))?;
    }
    Ok(times)
}

fn decode(open: &OpenDecoder, c: Config) -> Result<Times, String> {
    let mut encoder = codec::Encoder::new(c)?;
    let (mut card, mut ours) = (open(c.width, c.height)?, Decoder::new()?);
    let (mut times, mut before) = (Times::default(), Times::default());
    let mut made = I420::default();
    for n in 0..FRAMES {
        let Some((frame, _)) = encoder.encode(&picture(&c, n), false)? else {
            continue;
        };
        times.time(|| card.decode(&frame, &mut made))?;
        before.time(|| ours.decode(&frame, |_| ()))?;
    }
    println!("  on the processor: {}", before.said());
    Ok(times)
}
