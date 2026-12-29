//! Real-time cost of the desktop capture chain (AEC3 echo cancellation,
//! DeepFilterNet3 noise suppression, AGC2): CPU time per 10 ms frame. The
//! audio thread runs it on every captured frame, so it must stay well under
//! the frame length. Run in release:
//! `cargo test --release -p hearth-dsp --test realtime -- --ignored --nocapture`.
//! `HEARTH_BENCH_DIR=<dir>` writes `<dir>/dsp.json` for `scripts/perf-report.cjs`.

use hearth_dsp::{CaptureProcessor, FRAME, Networks, RATE, Settings};
use std::time::Instant;

const FRAMES: usize = 3000; // 30 s
const FRAME_US: f64 = 1e6 * FRAME as f64 / RATE as f64;

fn tone(frame: usize, f: f32, amp: f32, out: &mut [f32; FRAME]) {
    for (i, s) in out.iter_mut().enumerate() {
        let t = (frame * FRAME + i) as f32 / RATE as f32;
        let env = 0.4 + 0.4 * (std::f32::consts::TAU * 3.0 * t).sin().abs();
        *s = amp * env * (std::f32::consts::TAU * f * t).sin();
    }
}

fn cost(settings: Settings) -> (f64, f64) {
    let _networks = Networks::load().unwrap();
    let mut p = CaptureProcessor::new(settings);
    let (mut far, mut mic) = ([0.0; FRAME], [0.0; FRAME]);
    let mut seed = 0x9E37_79B9_u32;
    let mut times = Vec::with_capacity(FRAMES);
    for f in 0..FRAMES {
        tone(f, 220.0, 0.3, &mut far);
        tone(f, 165.0, 0.2, &mut mic);
        for (m, e) in mic.iter_mut().zip(&far) {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *m += 0.3 * e + 0.01 * ((seed >> 9) as f32 / (1 << 23) as f32 - 0.5);
        }
        let t = Instant::now();
        p.render(&far);
        p.capture(&mut mic, true).unwrap();
        times.push(t.elapsed().as_secs_f64() * 1e6);
    }
    // skip the first second: model warm-up
    let steady = &mut times[100..];
    steady.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = steady.iter().sum::<f64>() / steady.len() as f64;
    (mean, steady[((steady.len() - 1) as f64 * 0.99) as usize])
}

#[test]
#[ignore = "benchmark: run with --release -- --ignored"]
fn capture_chain_cost() {
    let off = Settings {
        echo_cancellation: true,
        noise_suppression: false,
        auto_gain: true,
    };
    let rows = [
        ("aec_agc", cost(off)),
        ("aec_denoise_agc", cost(Settings::default())),
    ];
    let mut body = Vec::new();
    for (n, (mean, p99)) in &rows {
        let rt = 100.0 * mean / FRAME_US;
        println!("{n:<16} mean {mean:>7.1} us  p99 {p99:>7.1} us  ({rt:.2}% of real time)");
        body.push(format!(
            "\"{n}\":{{\"mean_us\":{mean:.1},\"p99_us\":{p99:.1},\"realtime_pct\":{rt:.2}}}"
        ));
    }
    if let Some(dir) = std::env::var_os("HEARTH_BENCH_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            std::path::Path::new(&dir).join("dsp.json"),
            format!(
                "{{\"suite\":\"dsp\",\"results\":{{\n{}\n}}}}\n",
                body.join(",\n")
            ),
        )
        .unwrap();
    }
    // the full chain must leave the audio thread most of its 10 ms
    let full = rows[1].1.0;
    assert!(full < 0.5 * FRAME_US, "capture chain too slow: {rows:?}");
}
