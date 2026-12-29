//! Objective checks of the capture chain on synthetic signals.

use hearth_dsp::{CaptureProcessor, DENOISE_DELAY, Denoiser, FRAME, Networks, Settings};

const SR: f32 = 48_000.;

/// A voiced, speech-like signal: a glottal-ish harmonic series shaped by two
/// formants, with vibrato and a 4 Hz syllabic envelope.
fn voice(n: usize, f0: f32, seed: f32) -> Vec<f32> {
    let mut out = vec![0f32; n];
    let mut phase = 0f32;
    for (i, o) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        let f = f0 * (1. + 0.03 * (2. * std::f32::consts::PI * 5. * t + seed).sin());
        phase += 2. * std::f32::consts::PI * f / SR;
        let mut s = 0.;
        for h in 1..40 {
            let fh = f * h as f32;
            if fh > 8000. {
                break;
            }
            let formant = |c: f32, bw: f32| 1. / (1. + ((fh - c) / bw).powi(2));
            s += (formant(700., 150.) + 0.6 * formant(1200., 200.) + 0.2 * formant(2600., 300.))
                * (h as f32 * phase).sin()
                / h as f32;
        }
        let env = (0.5 - 0.5 * (2. * std::f32::consts::PI * 4. * t + seed).cos()).powf(0.7);
        *o = 0.25 * s * env;
    }
    out
}

fn noise(n: usize, amp: f32, mut seed: u64) -> Vec<f32> {
    (0..n)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            amp * ((seed >> 40) as f32 / (1u64 << 24) as f32 * 2. - 1.)
        })
        .collect()
}

fn db(x: &[f32]) -> f32 {
    10. * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32 + 1e-20).log10()
}

fn run_denoiser(x: &[f32]) -> Vec<f32> {
    let mut d = Denoiser::new(Networks::load().unwrap()).unwrap();
    let mut out = Vec::with_capacity(x.len());
    for c in x.as_chunks::<FRAME>().0 {
        let mut f = *c;
        d.process(&mut f).unwrap();
        out.extend_from_slice(&f);
    }
    out
}

#[test]
fn denoiser_removes_noise_and_keeps_voice() {
    let n = 48_000 * 4;
    let v = voice(n, 140., 0.);
    let w = noise(n, 0.05, 0x9e3779b97f4a7c15);
    let noisy: Vec<f32> = v.iter().zip(&w).map(|(a, b)| a + b).collect();

    // noise alone: almost all of it goes
    let only_noise = run_denoiser(&w);
    let removed = db(&w[n / 2..]) - db(&only_noise[n / 2..]);
    assert!(removed > 25., "noise attenuation {removed:.1} dB");

    // voice + noise: the output is much closer to the voice than the input was
    let out = run_denoiser(&noisy);
    let d = DENOISE_DELAY;
    let snr = |y: &[f32]| {
        let err: Vec<f32> = y[n / 2..n - d]
            .iter()
            .zip(&v[n / 2 - d..n - 2 * d])
            .map(|(a, b)| a - b)
            .collect();
        db(&v[n / 2 - d..n - 2 * d]) - db(&err)
    };
    let before = db(&v[n / 2..]) - db(&w[n / 2..]);
    let after = snr(&out);
    eprintln!("input SNR {before:.1} dB, output SDR {after:.1} dB, noise alone -{removed:.1} dB");
    assert!(after > before + 6., "SDR {before:.1} -> {after:.1} dB");
}

#[test]
fn denoiser_outputs_silence_for_silence() {
    let out = run_denoiser(&vec![0f32; 48_000]);
    assert!(out.iter().all(|&x| x == 0.));
}

/// Simulated room: the far end comes back to the microphone 40 ms later,
/// through a decaying multipath response, 6 dB down.
fn echo_of(far: &[f32]) -> Vec<f32> {
    let taps = [
        (1920usize, 0.5f32),
        (2050, -0.2),
        (2300, 0.12),
        (2900, -0.06),
        (3600, 0.03),
    ];
    let mut e = vec![0f32; far.len()];
    for (i, o) in e.iter_mut().enumerate() {
        for &(d, g) in &taps {
            if i >= d {
                *o += g * far[i - d];
            }
        }
    }
    e
}

fn run_chain(p: &mut CaptureProcessor, far: &[f32], mic: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(mic.len());
    for (f, m) in far
        .as_chunks::<FRAME>()
        .0
        .iter()
        .zip(mic.as_chunks::<FRAME>().0)
    {
        p.render(f);
        let mut frame = *m;
        p.capture(&mut frame, true).unwrap();
        out.extend_from_slice(&frame);
    }
    out
}

#[test]
fn echo_is_cancelled_and_near_end_survives() {
    let n = 48_000 * 8;
    let far = voice(n, 120., 1.3);
    let echo = echo_of(&far);
    let mut p = CaptureProcessor::new(Settings {
        noise_suppression: false,
        auto_gain: false,
        ..Settings::default()
    });
    p.set_delay_ms(0);

    // far end only for 6 s: after convergence the echo is gone
    let out = run_chain(&mut p, &far[..48_000 * 6], &echo[..48_000 * 6]);
    let tail = 48_000 * 3..48_000 * 6;
    let erle = db(&echo[tail.clone()]) - db(&out[tail]);
    let stats = p.stats();
    eprintln!("echo reduction {erle:.1} dB, AEC3 {stats:?}");
    assert!(erle > 25., "echo reduction {erle:.1} dB");

    // then double talk: the near-end voice must still get through
    let near = voice(n, 210., 2.1);
    let mic: Vec<f32> = echo.iter().zip(&near).map(|(a, b)| a + b).collect();
    let out = run_chain(&mut p, &far[48_000 * 6..], &mic[48_000 * 6..]);
    let kept = db(&out[24_000..]) - db(&near[48_000 * 6 + 24_000..]);
    eprintln!("near end level during double talk {kept:+.1} dB");
    assert!(kept > -6., "near end attenuated by {:.1} dB", -kept);
}

#[test]
fn full_chain_runs_in_real_time() {
    let n = 48_000 * 5;
    let far = voice(n, 120., 0.4);
    let near = voice(n, 200., 2.7);
    let w = noise(n, 0.03, 42);
    let echo = echo_of(&far);
    let mic: Vec<f32> = (0..n).map(|i| near[i] + echo[i] + w[i]).collect();
    let _networks = Networks::load().unwrap();
    let mut p = CaptureProcessor::new(Settings::default());
    let t = std::time::Instant::now();
    let out = run_chain(&mut p, &far, &mic);
    let rtf = t.elapsed().as_secs_f32() / (n as f32 / SR);
    eprintln!("full chain: real-time factor {rtf:.3}, {:?}", p.stats());
    assert!(out.iter().all(|x| x.is_finite()));
    // generous: debug builds are much slower than release
    assert!(
        rtf < if cfg!(debug_assertions) { 20. } else { 0.5 },
        "rtf {rtf}"
    );
}

#[test]
fn settings_change_between_frames() {
    let n = 48_000 * 2;
    let w = noise(n, 0.05, 7);
    let silence = vec![0f32; n];
    let mut p = CaptureProcessor::new(Settings {
        echo_cancellation: true,
        noise_suppression: false,
        auto_gain: false,
    });
    // noise suppression off: the noise goes through
    let out = run_chain(&mut p, &silence, &w);
    let passed = db(&out[n / 2..]) - db(&w[n / 2..]);
    assert!(
        passed > -3.,
        "without suppression the noise should pass ({passed:.1} dB)"
    );
    // turned on mid-stream: it goes away
    let _networks = Networks::load().unwrap();
    p.set_settings(Settings {
        noise_suppression: true,
        ..p.settings()
    });
    let out = run_chain(&mut p, &silence, &w);
    let removed = db(&w[n / 2..]) - db(&out[n / 2..]);
    assert!(removed > 25., "noise attenuation {removed:.1} dB");
    // and off again
    p.set_settings(Settings {
        noise_suppression: false,
        ..p.settings()
    });
    let out = run_chain(&mut p, &silence, &w);
    assert!(db(&out[n / 2..]) - db(&w[n / 2..]) > -3.);
}
