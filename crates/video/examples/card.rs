//! What this machine's graphics card does with videos, and how fast:
//! `cargo run --release -p hearth-video --features hardware --example card`.

use hearth_video::codec::{self, Config, Decoder};
use hearth_video::hardware::{
    Film, Open, OpenDecoder, OpenFilm, check, check_decoder, check_film, decoders, encoders,
    film_decoders, start,
};
use hearth_video::picture::I420;
use hearth_video::{Codec, Source};
use std::time::{Duration, Instant};

const FRAMES: u32 = 60;
/// How often they are decoded.
const TIMES: u32 = 10;

/// Those of screens, by size.
const SIZES: [(u32, u32, u32); 3] = [(1280, 720, 30), (1920, 1080, 15), (2560, 1440, 24)];

fn main() {
    Codec::ALL.into_iter().for_each(tell);
}

fn tell(codec: Codec) {
    println!("{codec}");
    let encoders = encoders(codec);
    if encoders.is_empty() {
        println!("no card encodes it here");
    }
    for (name, open) in &encoders {
        match check(codec, &**open) {
            Ok(()) => println!("{name}: encodes, and its frames are right"),
            Err(e) => println!("{name}: not used to encode: {e}"),
        }
        measure(|c| encode(open, c));
    }
    let decoders = decoders(codec);
    if decoders.is_empty() {
        println!("no card decodes it here");
    }
    for (name, open) in decoders {
        match check_decoder(codec, &open) {
            Ok(()) => println!("{name}: decodes, and its pictures are right"),
            Err(e) => println!("{name}: not used to decode: {e}"),
        }
        match (codec, encoders.first()) {
            (Codec::Av1, _) => measure(|c| decode(&open, c)),
            (_, Some((_, from))) => measure(|c| decode_others(codec, &open, from, c)),
            _ => println!("  nothing here makes a video to decode"),
        }
    }
    for (name, open) in film_decoders(codec) {
        match check_film(codec, &open) {
            Ok(()) => println!("{name}: plays files, and its pictures are right"),
            Err(e) => println!("{name}: not used to play files: {e}"),
        }
        measure(|c| play(codec, &open, encoders.first().map(|e| &e.1), c));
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

/// How long each frame took, in ms, and how long the processor worked for it:
/// less than that if it waits for the card, more if several cores work.
#[derive(Default)]
struct Times {
    each: Vec<f64>,
    busy: Duration,
}

impl Times {
    fn time<T>(&mut self, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let made = f();
        self.each.push(start.elapsed().as_secs_f64() * 1000.0);
        made
    }

    /// Time several frames at once: the system counts the processor's time in
    /// steps of up to 16 ms.
    fn all<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let before = processor();
        let made = f(self);
        self.busy += processor().saturating_sub(before);
        made
    }

    fn said(&self) -> String {
        let count = self.each.len() as f64;
        let mean = self.each.iter().sum::<f64>() / count;
        let most = self.each.iter().copied().fold(0.0, f64::max);
        let busy = self.busy.as_secs_f64() * 1000.0 / count;
        format!("{mean:.1} ms per frame, {most:.1} at most, {busy:.1} of the processor's")
    }
}

/// How long the processor worked for this program, on all cores.
#[cfg(windows)]
#[expect(unsafe_code, reason = "calls Windows")]
fn processor() -> Duration {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(
            of: isize,
            start: *mut u64,
            end: *mut u64,
            system: *mut u64,
            user: *mut u64,
        ) -> i32;
    }
    let (mut start, mut end, mut system, mut user) = (0, 0, 0, 0);
    // SAFETY: four times of 8 bytes, as the system writes them.
    unsafe {
        let of = GetCurrentProcess();
        GetProcessTimes(of, &mut start, &mut end, &mut system, &mut user);
    }
    Duration::from_nanos((system + user) * 100)
}

/// How long the processor worked for this program, on all cores; zero where
/// this example does not know how to ask.
#[cfg(not(windows))]
fn processor() -> Duration {
    // in hundredths of a second, after the name, which may have spaces
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let fields = stat.rsplit(')').next().unwrap_or_default().split(' ');
    let ticks = fields
        .skip(12)
        .take(2)
        .filter_map(|f| f.parse::<u64>().ok());
    Duration::from_millis(ticks.sum::<u64>() * 10)
}

/// Stripes that move, a quarter of them under noise, which takes all the bits
/// there are.
fn picture(c: &Config, n: u32) -> I420 {
    let (w, h) = (c.width as usize, c.height as usize);
    let mut noise = n + 1;
    let y = (0..w * h).map(|i| {
        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        let (x, y) = (i % w, i / w);
        let stripes = 16 + ((x + y + 6 * n as usize) / 8 % 200) as u8;
        match x < w / 2 && y < h / 2 {
            true => stripes + (noise % 32) as u8,
            false => stripes,
        }
    });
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
    let pictures: Vec<_> = (0..FRAMES).map(|n| picture(&c, n)).collect();
    times.all(|t| {
        (pictures.iter()).try_for_each(|p| t.time(|| encoder.encode(p, false)).map(|_| ()))
    })?;
    Ok(times)
}

fn play(codec: Codec, open: &OpenFilm, from: Option<&Open>, c: Config) -> Result<Times, String> {
    let mut frames = Vec::new();
    if codec == Codec::Av1 {
        let mut encoder = codec::Encoder::new(c)?;
        for n in 0..FRAMES {
            frames.extend(encoder.encode(&picture(&c, n), false)?.map(|(f, _)| f));
        }
    } else {
        let mut encoder = from.ok_or("nothing here makes a video to decode")?(c)?;
        for n in 0..FRAMES {
            frames.push(encoder.encode(&picture(&c, n), false)?.0);
        }
    }
    let (mut film, mut times, mut made) = (Film::new(codec, open.clone()), Times::default(), 0);
    let mut video = (0..).zip((0..TIMES).flat_map(|_| &frames));
    times.all(|t| {
        video.try_for_each(|(n, f)| {
            t.time(|| film.decode(f, n * 33, &mut |_| true, &mut |_, _, _| made += 1))
        })
    })?;
    film.finish(&mut |_| true, &mut |_, _, _| made += 1)?;
    match made == times.each.len() {
        true => Ok(times),
        false => Err(format!("{made} pictures for {} frames", times.each.len())),
    }
}

/// Those that only cards make.
fn decode_others(
    codec: Codec,
    open: &OpenDecoder,
    from: &Open,
    c: Config,
) -> Result<Times, String> {
    let mut encoder = from(c)?;
    let frames = (0..FRAMES).map(|n| encoder.encode(&picture(&c, n), false).map(|(f, _)| f));
    let frames = frames.collect::<Result<Vec<_>, _>>()?;
    let mut card = open(&start(codec, &frames[0]).ok_or("no key frame")?)?;
    let (mut times, mut made) = (Times::default(), I420::default());
    let mut video = (0..TIMES).flat_map(|_| &frames);
    times.all(|t| video.try_for_each(|f| t.time(|| card.decode(f, &mut made))))?;
    Ok(times)
}

fn decode(open: &OpenDecoder, c: Config) -> Result<Times, String> {
    let mut encoder = codec::Encoder::new(c)?;
    let mut frames = Vec::new();
    for n in 0..FRAMES {
        frames.extend(encoder.encode(&picture(&c, n), false)?.map(|(f, _)| f));
    }
    // over and over: it starts with a key frame
    let video = || (0..TIMES).flat_map(|_| &frames);
    let mut ours = Decoder::new()?;
    let mut before = Times::default();
    before.all(|t| video().try_for_each(|f| t.time(|| ours.decode(f, |_| ()))))?;
    println!("  on the processor: {}", before.said());
    let mut card = open(&start(Codec::Av1, &frames[0]).ok_or("no key frame")?)?;
    let (mut times, mut made) = (Times::default(), I420::default());
    times.all(|t| video().try_for_each(|f| t.time(|| card.decode(f, &mut made))))?;
    Ok(times)
}
