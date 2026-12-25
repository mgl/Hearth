//! What this machine's graphics card does with our videos:
//! `cargo run --release -p hearth-video --features hardware --example card`.

use hearth_video::Source;
use hearth_video::codec::Config;
use hearth_video::hardware::{Open, check, encoders};
use hearth_video::picture::I420;
use std::time::Instant;

const FRAMES: u32 = 60;

fn main() {
    let encoders = encoders();
    if encoders.is_empty() {
        println!("no card encodes AV1 here");
    }
    for (name, open) in encoders {
        match check(&*open) {
            Ok(()) => println!("{name}: encodes, and its frames are right"),
            Err(e) => println!("{name}: not used: {e}"),
        }
        for (width, height, fps) in [(1280, 720, 30), (1920, 1080, 15), (2560, 1440, 24)] {
            match encode(&open, width, height, fps) {
                Ok(took) => println!("  {width}x{height}: {took}"),
                Err(e) => println!("  {width}x{height}: {e}"),
            }
        }
    }
}

fn encode(open: &Open, width: u32, height: u32, fps: u32) -> Result<String, String> {
    let bps = 3_000_000;
    let mut encoder = open(Config {
        source: Source::Screen,
        width,
        height,
        fps,
        bps,
    })?;
    let (w, h) = (width as usize, height as usize);
    let mut picture = I420 {
        width,
        height,
        y: vec![0; w * h],
        u: vec![100; w * h / 4],
        v: vec![160; w * h / 4],
    };
    let (mut bytes, mut slowest, start) = (0, 0.0, Instant::now());
    let mut busy = 0.0;
    for n in 0..FRAMES as usize {
        for (i, y) in picture.y.iter_mut().enumerate() {
            *y = 16 + ((i % w + i / w + 6 * n) / 8 % 200) as u8;
        }
        let frame = Instant::now();
        bytes += encoder.encode(&picture, false)?.0.len();
        let ms = frame.elapsed().as_secs_f64() * 1000.0;
        busy += ms;
        slowest = f64::max(slowest, ms);
    }
    Ok(format!(
        "{:.1} ms per frame, {slowest:.1} at most, {} kb/s, {:.1} s in all",
        busy / f64::from(FRAMES),
        bytes as u32 * 8 / 1000 * fps / FRAMES,
        start.elapsed().as_secs_f64(),
    ))
}
