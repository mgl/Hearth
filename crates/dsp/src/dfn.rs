//! DeepFilterNet3 (low-latency variant) neural noise suppression, 48 kHz
//! full band, 10 ms hops, no look-ahead: 10 ms of algorithmic delay (the STFT
//! overlap).
//!
//! The model is the one published by its authors (Schröter et al.,
//! "DeepFilterNet: Perceptually Motivated Real-Time Speech Enhancement",
//! Interspeech 2023; MIT/Apache-2.0). The signal path around the three networks
//! (Vorbis-window STFT, ERB features, exponential normalisation, ERB gains and
//! deep filtering of the low band) follows the reference implementation, libDF,
//! reduced to the mono real-time case and to the current `tract`. The networks
//! are "pulsed" by tract: each call runs one 10 ms frame and keeps the
//! recurrent and convolution state inside the model.

use anyhow::{Context, Result};
use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use tract_onnx::prelude::*;
use tract_onnx::tract_core::internal::SimpleState;
use tract_onnx::tract_hir::shapefactoid;
use tract_pulse::model::{PulsedModel, PulsedModelExt};

mod params {
    include!(concat!(env!("OUT_DIR"), "/dfn_params.rs"));
}
use params::*;

const ENC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/enc.onnx"));
const ERB_DEC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/erb_dec.onnx"));
const DF_DEC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/df_dec.onnx"));

/// Samples per call (10 ms at 48 kHz).
pub const HOP_SIZE: usize = HOP;
/// Algorithmic delay in samples: STFT overlap plus the model's look-ahead.
pub const DELAY: usize = FFT_SIZE - HOP + HOP * LOOKAHEAD;
const _: () = assert!(SR == 48_000 && HOP == 480);

const N_FREQS: usize = FFT_SIZE / 2 + 1;
const LOOKAHEAD: usize = max(CONV_LOOKAHEAD, DF_LOOKAHEAD);
const X_FRAMES: usize = max(DF_ORDER, LOOKAHEAD);
const fn max(a: usize, b: usize) -> usize {
    if a > b { a } else { b }
}
const Y_FRAMES: usize = DF_ORDER + CONV_LOOKAHEAD;
const MEAN_NORM_INIT: [f32; 2] = [-60., -90.];
const UNIT_NORM_INIT: [f32; 2] = [0.001, 0.0001];
// Per-frame stage selection on the model's local SNR estimate (libDF defaults).
const MIN_DB_THRESH: f32 = -10.;
const MAX_DB_ERB_THRESH: f32 = 30.;
const MAX_DB_DF_THRESH: f32 = 20.;

type Net = TypedSimpleState;
type Plan = Arc<TypedRunnableModel>;

struct Plans {
    enc: Plan,
    erb_dec: Plan,
    df_dec: Plan,
}

static PLANS: OnceLock<Result<Plans, String>> = OnceLock::new();

/// Parses and optimises the three networks (a few hundred ms), once per
/// process. Call it early from a background thread so the first call does not
/// wait for it.
pub fn preload() -> Result<()> {
    plans().map(|_| ())
}

fn plans() -> Result<&'static Plans> {
    PLANS
        .get_or_init(|| {
            let t = std::time::Instant::now();
            let hidden = CONV_CH * NB_ERB / 4;
            let p = (|| -> Result<Plans> {
                let enc = load(ENC, |m, s| {
                    m.with_input_fact(0, f32_fact(shapefactoid!(1, 1, s, NB_ERB)))?
                        .with_input_fact(1, f32_fact(shapefactoid!(1, 2, s, NB_DF)))?
                        .with_input_names(["feat_erb", "feat_spec"])?
                        .with_outputs_by_name(["e0", "e1", "e2", "e3", "emb", "c0", "lsnr"])
                })
                .context("DeepFilterNet encoder")?;
                let erb_dec = load(ERB_DEC, |m, s| {
                    m.with_input_fact(0, f32_fact(shapefactoid!(1, s, hidden)))?
                        .with_input_fact(1, f32_fact(shapefactoid!(1, CONV_CH, s, { NB_ERB / 4 })))?
                        .with_input_fact(2, f32_fact(shapefactoid!(1, CONV_CH, s, { NB_ERB / 4 })))?
                        .with_input_fact(3, f32_fact(shapefactoid!(1, CONV_CH, s, { NB_ERB / 2 })))?
                        .with_input_fact(4, f32_fact(shapefactoid!(1, CONV_CH, s, NB_ERB)))?
                        .with_input_names(["emb", "e3", "e2", "e1", "e0"])
                })
                .context("DeepFilterNet ERB decoder")?;
                let df_dec = load(DF_DEC, |m, s| {
                    m.with_input_fact(0, f32_fact(shapefactoid!(1, s, hidden)))?
                        .with_input_fact(1, f32_fact(shapefactoid!(1, CONV_CH, s, NB_DF)))?
                        .with_input_names(["emb", "c0"])?
                        .with_outputs_by_name(["coefs"])
                })
                .context("DeepFilterNet DF decoder")?;
                Ok(Plans {
                    enc,
                    erb_dec,
                    df_dec,
                })
            })();
            tracing::debug!("DeepFilterNet3 ready in {:?}", t.elapsed());
            p.map_err(|e| format!("{e:#}"))
        })
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e}"))
}

pub struct Denoiser {
    enc: Net,
    erb_dec: Net,
    df_dec: Net,
    stft: Stft,
    erb: Vec<usize>,
    alpha: f32,
    mean_norm: Vec<f32>,
    unit_norm: Vec<f32>,
    /// Noisy spectra, oldest first (deep-filter history).
    x: VecDeque<Vec<Complex32>>,
    /// Spectra the ERB gains are applied to, oldest first.
    y: VecDeque<Vec<Complex32>>,
    spec: Vec<Complex32>,
    feat_erb: Vec<f32>,
    feat_spec: Vec<f32>,
    /// Linear gain floor (`None`: unlimited attenuation).
    atten_lim: Option<f32>,
    silent: usize,
    /// Local SNR estimate of the last frame, in dB.
    pub lsnr: f32,
}

impl Denoiser {
    /// A denoiser with fresh state. The networks are parsed and optimised
    /// once per process (see [`preload`]); later calls are cheap.
    pub fn new() -> Result<Self> {
        let plans = plans()?;
        let enc = SimpleState::new(&plans.enc)?;
        let erb_dec = SimpleState::new(&plans.erb_dec)?;
        let df_dec = SimpleState::new(&plans.df_dec)?;
        let lin = |n: usize, [a, b]: [f32; 2]| -> Vec<f32> {
            (0..n)
                .map(|i| a + i as f32 * (b - a) / (n - 1) as f32)
                .collect()
        };
        let zero = || vec![Complex32::default(); N_FREQS];
        Ok(Self {
            enc,
            erb_dec,
            df_dec,
            stft: Stft::new(),
            erb: erb_bands(),
            alpha: norm_alpha(),
            mean_norm: lin(NB_ERB, MEAN_NORM_INIT),
            unit_norm: lin(NB_DF, UNIT_NORM_INIT),
            x: (0..X_FRAMES).map(|_| zero()).collect(),
            y: (0..Y_FRAMES).map(|_| zero()).collect(),
            spec: zero(),
            feat_erb: vec![0.; NB_ERB],
            feat_spec: vec![0.; 2 * NB_DF],
            atten_lim: None,
            silent: 0,
            lsnr: 0.,
        })
    }

    /// Caps the noise attenuation (in dB); `None` lets the model remove noise
    /// completely.
    pub fn set_attenuation_limit(&mut self, db: Option<f32>) {
        self.atten_lim = db.map(|d| 10f32.powf(-d.abs() / 20.));
    }

    /// Denoises one 10 ms frame in place. The output lags the input by
    /// [`DELAY`] samples.
    pub fn process(&mut self, frame: &mut [f32; HOP_SIZE]) -> Result<()> {
        let energy = frame.iter().map(|x| x * x).sum::<f32>() / HOP as f32;
        self.silent = if energy < 1e-7 { self.silent + 1 } else { 0 };
        if self.silent > 5 {
            // digital silence (muted or idle input): skip the networks
            frame.fill(0.);
            self.lsnr = -15.;
            return Ok(());
        }

        let mut x = self.x.pop_front().unwrap();
        let mut y = self.y.pop_front().unwrap();
        self.stft.analysis(frame, &mut x);
        y.copy_from_slice(&x);
        self.x.push_back(x);
        self.y.push_back(y);
        let cur = self.x.back().unwrap();

        // features: normalised ERB band energies (dB) and the normalised
        // complex low band, real parts then imaginary parts
        band_energy(cur, &self.erb, &mut self.feat_erb);
        for (f, s) in self.feat_erb.iter_mut().zip(self.mean_norm.iter_mut()) {
            let db = (*f + 1e-10).log10() * 10.;
            *s = db * (1. - self.alpha) + *s * self.alpha;
            *f = (db - *s) / 40.;
        }
        let (re, im) = self.feat_spec.split_at_mut(NB_DF);
        for (i, (c, s)) in cur[..NB_DF]
            .iter()
            .zip(self.unit_norm.iter_mut())
            .enumerate()
        {
            *s = c.norm() * (1. - self.alpha) + *s * self.alpha;
            let k = s.sqrt();
            re[i] = c.re / k;
            im[i] = c.im / k;
        }

        let enc = self.enc.run(tvec!(
            Tensor::from_shape(&[1, 1, 1, NB_ERB], &self.feat_erb)?.into(),
            Tensor::from_shape(&[1, 2, 1, NB_DF], &self.feat_spec)?.into(),
        ))?;
        let [e0, e1, e2, e3, emb, c0, lsnr] = <[TValue; 7]>::try_from(enc.into_vec())
            .map_err(|_| anyhow::anyhow!("encoder outputs"))?;
        let lsnr = lsnr.try_as_plain_ram()?.as_slice::<f32>()?[0];
        self.lsnr = lsnr;

        // stage selection: pure noise -> zero gains; clean speech -> untouched;
        // slightly noisy -> ERB gains only; otherwise gains + deep filter
        let (gains, zero_gains, deep_filter) = if lsnr < MIN_DB_THRESH {
            (false, true, false)
        } else if lsnr > MAX_DB_ERB_THRESH {
            (false, false, false)
        } else if lsnr > MAX_DB_DF_THRESH {
            (true, false, false)
        } else {
            (true, false, true)
        };

        let target = &mut self.y[DF_ORDER - 1];
        if gains {
            let m = self.erb_dec.run(tvec!(emb.clone(), e3, e2, e1, e0))?;
            apply_band_gains(
                target,
                m[0].try_as_plain_ram()?.as_slice::<f32>()?,
                &self.erb,
            );
        } else if zero_gains {
            target.fill(Complex32::default());
        }
        self.spec.copy_from_slice(target);

        if deep_filter {
            let coefs = self.df_dec.run(tvec!(emb, c0))?;
            // [NB_DF][DF_ORDER] complex coefficients over the last DF_ORDER frames
            let c = coefs[0].try_as_plain_ram()?.as_slice::<f32>()?;
            let out = &mut self.spec[..NB_DF];
            out.fill(Complex32::default());
            for (t, frame) in self.x.iter().take(DF_ORDER).enumerate() {
                for (f, (o, s)) in out.iter_mut().zip(frame.iter()).enumerate() {
                    let k = 2 * (f * DF_ORDER + t);
                    *o += s * Complex32::new(c[k], c[k + 1]);
                }
            }
        }

        if let Some(lim) = self.atten_lim {
            let noisy = &self.x[X_FRAMES - LOOKAHEAD - 1];
            for (e, n) in self.spec.iter_mut().zip(noisy.iter()) {
                *e = *e * (1. - lim) + n * lim;
            }
        }
        self.stft.synthesis(&mut self.spec, frame);
        Ok(())
    }
}

fn f32_fact(shape: tract_onnx::tract_hir::infer::ShapeFactoid) -> InferenceFact {
    InferenceFact::dt_shape(f32::datum_type(), shape)
}

/// Parses an ONNX network, fixes its inputs (time axis symbolic), and pulses it
/// to one frame per run.
fn load(
    bytes: &[u8],
    io: impl FnOnce(InferenceModel, Symbol) -> TractResult<InferenceModel>,
) -> Result<Plan> {
    let m = tract_onnx::onnx()
        .with_ignore_output_shapes(true)
        .model_for_read(&mut &bytes[..])?;
    let s = m.sym("S");
    let mut m = io(m, s.clone())?;
    m.analyse(true)?;
    let mut m = m.into_typed()?;
    m.declutter()?;
    let pulsed = PulsedModel::new(&m, s, &1.to_dim())?;
    pulsed.into_typed()?.into_optimized()?.into_runnable()
}

fn norm_alpha() -> f32 {
    // libDF rounds alpha to the fewest decimals that keep it below 1
    let a = (-(HOP as f32 / SR as f32) / NORM_TAU).exp();
    let mut p = 3;
    loop {
        let r = (a * 10f32.powi(p)).round() / 10f32.powi(p);
        if r < 1. {
            return r;
        }
        p += 1;
    }
}

/// Width (in FFT bins) of each ERB band.
fn erb_bands() -> Vec<usize> {
    let freq2erb = |f: f32| 9.265 * (f / (24.7 * 9.265)).ln_1p();
    let erb2freq = |e: f32| 24.7 * 9.265 * ((e / 9.265).exp() - 1.);
    let width = SR as f32 / FFT_SIZE as f32;
    let (lo, hi) = (freq2erb(0.), freq2erb((SR / 2) as f32));
    let step = (hi - lo) / NB_ERB as f32;
    let mut erb = vec![0usize; NB_ERB];
    let (mut prev, mut over) = (0i32, 0i32);
    for (i, b) in erb.iter_mut().enumerate() {
        let fb = (erb2freq(lo + (i + 1) as f32 * step) / width).round() as i32;
        let mut n = fb - prev - over;
        if n < MIN_NB_ERB_FREQS as i32 {
            over = MIN_NB_ERB_FREQS as i32 - n;
            n = MIN_NB_ERB_FREQS as i32;
        } else {
            over = 0;
        }
        *b = n as usize;
        prev = fb;
    }
    erb[NB_ERB - 1] += 1;
    let excess = erb.iter().sum::<usize>() - N_FREQS;
    erb[NB_ERB - 1] -= excess;
    erb
}

fn band_energy(x: &[Complex32], erb: &[usize], out: &mut [f32]) {
    let mut i = 0;
    for (&w, o) in erb.iter().zip(out.iter_mut()) {
        *o = x[i..i + w].iter().map(|c| c.norm_sqr()).sum::<f32>() / w as f32;
        i += w;
    }
}

fn apply_band_gains(x: &mut [Complex32], gains: &[f32], erb: &[usize]) {
    let mut i = 0;
    for (&w, &g) in erb.iter().zip(gains) {
        x[i..i + w].iter_mut().for_each(|c| *c *= g);
        i += w;
    }
}

/// Vorbis-window STFT with 50 % overlap, normalised in analysis.
struct Stft {
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
    norm: f32,
    analysis_mem: Vec<f32>,
    synthesis_mem: Vec<f32>,
    buf: Vec<f32>,
    scratch: Vec<Complex32>,
}

impl Stft {
    fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(FFT_SIZE);
        let inv = planner.plan_fft_inverse(FFT_SIZE);
        let half = (FFT_SIZE / 2) as f64;
        let window = (0..FFT_SIZE)
            .map(|i| {
                let s = (0.5 * std::f64::consts::PI * (i as f64 + 0.5) / half).sin();
                (0.5 * std::f64::consts::PI * s * s).sin() as f32
            })
            .collect();
        let scratch = vec![Complex32::default(); fwd.get_scratch_len().max(inv.get_scratch_len())];
        Self {
            fwd,
            inv,
            window,
            norm: (2 * HOP) as f32 / (FFT_SIZE * FFT_SIZE) as f32,
            analysis_mem: vec![0.; FFT_SIZE - HOP],
            synthesis_mem: vec![0.; FFT_SIZE - HOP],
            buf: vec![0.; FFT_SIZE],
            scratch,
        }
    }

    fn analysis(&mut self, input: &[f32; HOP], out: &mut [Complex32]) {
        let keep = FFT_SIZE - HOP;
        for i in 0..keep {
            self.buf[i] = self.analysis_mem[i] * self.window[i];
        }
        for i in 0..HOP {
            self.buf[keep + i] = input[i] * self.window[keep + i];
        }
        self.analysis_mem.rotate_left(HOP.min(keep));
        let n = self.analysis_mem.len();
        self.analysis_mem[n - HOP..].copy_from_slice(input);
        self.fwd
            .process_with_scratch(&mut self.buf, out, &mut self.scratch)
            .expect("forward FFT sizes");
        out.iter_mut().for_each(|c| *c *= self.norm);
    }

    fn synthesis(&mut self, spec: &mut [Complex32], output: &mut [f32; HOP]) {
        // DC and Nyquist must be real for a real inverse FFT
        spec[0].im = 0.;
        spec[N_FREQS - 1].im = 0.;
        self.inv
            .process_with_scratch(spec, &mut self.buf, &mut self.scratch)
            .expect("inverse FFT sizes");
        for (x, w) in self.buf.iter_mut().zip(&self.window) {
            *x *= w;
        }
        for i in 0..HOP {
            output[i] = self.buf[i] + self.synthesis_mem[i];
        }
        let keep = FFT_SIZE - HOP;
        let split = keep - HOP.min(keep);
        self.synthesis_mem.rotate_left(HOP.min(keep));
        for i in 0..split {
            self.synthesis_mem[i] += self.buf[HOP + i];
        }
        for i in split..keep {
            self.synthesis_mem[i] = self.buf[HOP + i];
        }
    }
}
