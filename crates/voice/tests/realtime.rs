//! Real-time cost of the voice pipeline (libopus 1.6 with DRED, jitter
//! buffer, decoder, mixer): CPU time per 20 ms frame, which must stay a small
//! fraction of the frame on any supported machine. Run in release:
//! `cargo test --release -p hearth-voice --test realtime -- --ignored --nocapture`.
//! `HEARTH_BENCH_DIR=<dir>` writes `<dir>/voice.json` for `scripts/perf-report.cjs`.
#![cfg(not(target_arch = "wasm32"))]

use hearth_voice::pipeline::{Mixer, VoiceEncoder};
use hearth_voice::{FRAME, RATE};
use std::time::Instant;

/// Speech-like test signal: a voiced harmonic series with a syllable-rate
/// envelope and some noise, so DTX never kicks in.
fn signal(frame: usize, out: &mut [f32; FRAME]) {
    let mut seed = (frame as u32).wrapping_mul(2_654_435_761);
    for (i, s) in out.iter_mut().enumerate() {
        let t = (frame * FRAME + i) as f32 / RATE as f32;
        let f0 = 140.0 + 30.0 * (t * 1.3).sin();
        let voiced: f32 = (1..8)
            .map(|h| (std::f32::consts::TAU * f0 * h as f32 * t).sin() / h as f32)
            .sum();
        let env = 0.35 + 0.3 * (std::f32::consts::TAU * 4.0 * t).sin().abs();
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (seed >> 9) as f32 / (1 << 23) as f32 - 0.5;
        *s = 0.3 * env * voiced + 0.02 * noise;
    }
}

/// Per-frame CPU times, µs.
struct Timing(Vec<f64>);

impl Timing {
    fn summary(mut self) -> (f64, f64) {
        self.0.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mean = self.0.iter().sum::<f64>() / self.0.len() as f64;
        (mean, self.0[((self.0.len() - 1) as f64 * 0.99) as usize])
    }
}

const FRAMES: usize = 1500; // 30 s of audio
const FRAME_US: f64 = 20_000.0;

#[test]
#[ignore = "benchmark: run with --release -- --ignored"]
fn voice_pipeline_cost() {
    let (mut enc, refused) = VoiceEncoder::new().unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let mut pcm = [0.0; FRAME];
    let mut packets = Vec::with_capacity(FRAMES);
    let mut t_enc = Timing(Vec::with_capacity(FRAMES));
    for f in 0..FRAMES {
        signal(f, &mut pcm);
        let t = Instant::now();
        let out = enc.process(&pcm, true, 5).unwrap();
        t_enc.0.push(t.elapsed().as_secs_f64() * 1e6);
        if let Some((p, _)) = out {
            packets.push((f as u64, p.to_vec()));
        }
    }
    assert!(packets.len() > FRAMES * 9 / 10, "speech went silent (DTX)");

    // one talker, then four (a group call), decoded and mixed per frame
    let mix_cost = |talkers: u8| {
        let mut mixer = Mixer::<u8>::new(|n| if n > 2 { 5 } else { 10 }).unwrap();
        let mut out = [0.0; FRAME];
        let mut t = Timing(Vec::with_capacity(FRAMES));
        for (counter, p) in &packets {
            for k in 0..talkers {
                mixer.push(k, *counter, p.clone());
            }
            let s = Instant::now();
            mixer.mix(&mut out, false);
            t.0.push(s.elapsed().as_secs_f64() * 1e6);
        }
        t
    };
    let rows = [
        ("encode", t_enc.summary()),
        ("decode_mix_1", mix_cost(1).summary()),
        ("decode_mix_4", mix_cost(4).summary()),
    ];
    report("voice", &rows, FRAME_US);
    // a group call's audio work (encode + four talkers) fits in a few % of a core
    let group = rows[0].1.0 + rows[2].1.0;
    assert!(group < 0.25 * FRAME_US, "voice pipeline too slow: {rows:?}");
}

/// Print the timings, and write them under `HEARTH_BENCH_DIR` if set.
fn report(suite: &str, rows: &[(&str, (f64, f64))], frame_us: f64) {
    let mut body = Vec::new();
    for (n, (mean, p99)) in rows {
        let rt = 100.0 * mean / frame_us;
        println!("{n:<14} mean {mean:>7.1} us  p99 {p99:>7.1} us  ({rt:.2}% of real time)");
        body.push(format!(
            "\"{n}\":{{\"mean_us\":{mean:.1},\"p99_us\":{p99:.1},\"realtime_pct\":{rt:.2}}}"
        ));
    }
    if let Some(dir) = std::env::var_os("HEARTH_BENCH_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            std::path::Path::new(&dir).join(format!("{suite}.json")),
            format!(
                "{{\"suite\":\"{suite}\",\"results\":{{\n{}\n}}}}\n",
                body.join(",\n")
            ),
        )
        .unwrap();
    }
}
