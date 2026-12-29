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
use std::sync::{Arc, Mutex, PoisonError, TryLockError, Weak};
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
/// Algorithmic delay in samples: the STFT overlap.
pub const DELAY: usize = FFT_SIZE - HOP;
const _: () = assert!(SR == 48_000 && HOP == 480);
// The no-look-ahead variant of the model: the newest frame is the one being
// enhanced, and the deep filter only looks back.
const _: () = assert!(CONV_LOOKAHEAD == 0 && DF_LOOKAHEAD == 0);
// 50 % overlap, and a 1 s normalisation time constant (libDF's defaults).
const _: () = assert!(FFT_SIZE == 2 * HOP && NORM_TAU == 1.);

const N_FREQS: usize = FFT_SIZE / 2 + 1;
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

/// The networks in use. They take about 40 MB: the last one who needs them
/// gives the memory back.
static PLANS: Mutex<Weak<Plans>> = Mutex::new(Weak::new());

/// Keeps the networks in memory.
pub struct Networks(Arc<Plans>);

impl Networks {
    /// Those already in memory.
    pub(crate) fn loaded() -> Option<Self> {
        let plans = match PLANS.try_lock() {
            Ok(p) => p,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            // on their way
            Err(TryLockError::WouldBlock) => return None,
        };
        plans.upgrade().map(Self)
    }

    /// Parses and optimises the three networks (a few hundred ms), unless
    /// they are in memory.
    pub fn load() -> Result<Self> {
        let mut plans = PLANS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(p) = plans.upgrade() {
            return Ok(Self(p));
        }
        let t = std::time::Instant::now();
        let p = Arc::new(Plans::new()?);
        tracing::debug!("DeepFilterNet3 ready in {:?}", t.elapsed());
        *plans = Arc::downgrade(&p);
        Ok(Self(p))
    }
}

impl Plans {
    fn new() -> Result<Self> {
        let hidden = CONV_CH * NB_ERB / 4;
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
    }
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
    _networks: Networks,
}

impl Denoiser {
    /// A denoiser with fresh state.
    pub fn new(networks: Networks) -> Result<Self> {
        let plans = &networks.0;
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
            x: (0..DF_ORDER).map(|_| zero()).collect(),
            y: (0..DF_ORDER).map(|_| zero()).collect(),
            spec: zero(),
            feat_erb: vec![0.; NB_ERB],
            feat_spec: vec![0.; 2 * NB_DF],
            atten_lim: None,
            silent: 0,
            lsnr: 0.,
            _networks: networks,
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
        self.silent = if quiet(frame) { self.silent + 1 } else { 0 };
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

        let (gains, zero_gains, deep_filter) = stages(lsnr);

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
            let noisy = self.x.back().expect("DF_ORDER frames");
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

/// Mean power under which a frame counts as digital silence.
fn quiet(frame: &[f32]) -> bool {
    frame.iter().map(|x| x * x).sum::<f32>() / (frame.len() as f32) < 1e-7
}

/// Which stages run for a frame, from the model's local SNR estimate (dB):
/// (ERB gains, zero gains, deep filter). Pure noise gets zero gains, clean
/// speech is left untouched, slightly noisy speech gets the ERB gains only,
/// and the rest gains and the deep filter.
fn stages(lsnr: f32) -> (bool, bool, bool) {
    if lsnr < MIN_DB_THRESH {
        (false, true, false)
    } else if lsnr > MAX_DB_ERB_THRESH {
        (false, false, false)
    } else if lsnr > MAX_DB_DF_THRESH {
        (true, false, false)
    } else {
        (true, false, true)
    }
}

fn norm_alpha() -> f32 {
    // exp(-hop / (sr * tau)) with tau = 1 s, rounded as libDF does: to the
    // fewest decimals (from 3) that keep it below 1
    let a = (-(HOP as f32 / SR as f32)).exp();
    (3..9)
        .map(|p| (a * 10f32.powi(p)).round() / 10f32.powi(p))
        .find(|r| *r < 1.)
        .unwrap_or(a)
}

/// Width (in FFT bins) of each ERB band.
fn erb_bands() -> Vec<usize> {
    let freq2erb = |f: f32| 9.265 * (f / (24.7 * 9.265)).ln_1p();
    let erb2freq = |e: f32| 24.7 * 9.265 * ((e / 9.265).exp() - 1.);
    let width = SR as f32 / FFT_SIZE as f32;
    // the scale starts at 0 Hz, which is 0 ERB
    let step = freq2erb((SR / 2) as f32) / NB_ERB as f32;
    let mut erb = vec![0usize; NB_ERB];
    let (mut prev, mut over) = (0i32, 0i32);
    for (i, b) in erb.iter_mut().enumerate() {
        let fb = (erb2freq((i + 1) as f32 * step) / width).round() as i32;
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
    // the last band takes every bin left (one more: the Nyquist bin)
    erb[NB_ERB - 1] = N_FREQS - erb[..NB_ERB - 1].iter().sum::<usize>();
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
            analysis_mem: vec![0.; HOP],
            synthesis_mem: vec![0.; HOP],
            buf: vec![0.; FFT_SIZE],
            scratch,
        }
    }

    fn analysis(&mut self, input: &[f32; HOP], out: &mut [Complex32]) {
        // the previous hop, then this one
        let (old, new) = self.buf.split_at_mut(HOP);
        let (w_old, w_new) = self.window.split_at(HOP);
        for ((b, x), w) in old.iter_mut().zip(&self.analysis_mem).zip(w_old) {
            *b = x * w;
        }
        for ((b, x), w) in new.iter_mut().zip(input).zip(w_new) {
            *b = x * w;
        }
        self.analysis_mem.copy_from_slice(input);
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
        // overlap-add: this frame's first half plus the last one's second
        for ((o, b), m) in output.iter_mut().zip(&self.buf).zip(&self.synthesis_mem) {
            *o = b + m;
        }
        self.synthesis_mem.copy_from_slice(&self.buf[HOP..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Voiced, speech-like frames (harmonics shaped by two formants, a
    /// syllabic envelope) in light noise: the model keeps and cleans them.
    fn signal(frames: usize) -> Vec<[f32; HOP]> {
        let tau = 2. * std::f32::consts::PI;
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut noise = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1u64 << 24) as f32 * 2. - 1.
        };
        (0..frames)
            .map(|k| {
                std::array::from_fn(|i| {
                    let t = (k * HOP + i) as f32 / SR as f32;
                    let f0 = 140.;
                    let formant = |f: f32, c: f32, bw: f32| 1. / (1. + ((f - c) / bw).powi(2));
                    let voiced: f32 = (1..40)
                        .map(|h| {
                            let f = f0 * h as f32;
                            (formant(f, 700., 150.) + 0.6 * formant(f, 1200., 200.))
                                * (tau * f * t).sin()
                                / h as f32
                        })
                        .sum();
                    let env = 0.5 - 0.5 * (tau * 4. * t).cos();
                    0.25 * env * voiced + 0.01 * noise()
                })
            })
            .collect()
    }

    fn run(d: &mut Denoiser, input: &[[f32; HOP]]) -> Vec<f32> {
        let mut out = Vec::new();
        for f in input {
            let mut f = *f;
            d.process(&mut f).unwrap();
            out.extend_from_slice(&f);
        }
        out
    }

    #[test]
    fn model_constants() {
        assert_eq!(DELAY, 480, "10 ms");
        assert_eq!(norm_alpha(), 0.99);
        let erb = erb_bands();
        assert_eq!(erb.iter().sum::<usize>(), N_FREQS);
        assert_eq!(
            erb,
            [
                2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 5, 5, 7, 7, 8, 10, 12, 13, 15, 18, 20, 24,
                28, 31, 37, 42, 50, 56, 67
            ]
        );
    }

    #[test]
    fn digital_silence_test() {
        assert!(quiet(&[0.; HOP]));
        assert!(quiet(&[3e-4; HOP]), "-70 dBFS");
        assert!(!quiet(&[4e-4; HOP]));
        assert!(!quiet(&[-4e-4; HOP]));
    }

    #[test]
    fn stages_follow_the_local_snr() {
        let (zero, full, erb, none) = (
            (false, true, false),
            (true, false, true),
            (true, false, false),
            (false, false, false),
        );
        assert_eq!(stages(-10.1), zero);
        assert_eq!(stages(-10.), full);
        assert_eq!(stages(20.), full);
        assert_eq!(stages(20.1), erb);
        assert_eq!(stages(30.), erb);
        assert_eq!(stages(30.1), none);
    }

    #[test]
    fn attenuation_limit_in_db() {
        let mut d = Denoiser::new(Networks::load().unwrap()).unwrap();
        assert_eq!(d.atten_lim, None);
        d.set_attenuation_limit(Some(6.));
        let six = 10f32.powf(-0.3);
        assert!((d.atten_lim.unwrap() - six).abs() < 1e-6);
        d.set_attenuation_limit(Some(-6.));
        assert!((d.atten_lim.unwrap() - six).abs() < 1e-6);
        d.set_attenuation_limit(None);
        assert_eq!(d.atten_lim, None);
    }

    #[test]
    fn denoisers_share_the_networks() {
        let a = Networks::load().unwrap();
        let b = Networks::load().unwrap();
        assert!(Arc::ptr_eq(&a.0, &b.0));
        let d = Denoiser::new(a).unwrap();
        drop(b);
        let plans = Arc::downgrade(&d._networks.0);
        assert!(plans.upgrade().is_some(), "kept by who uses them");
    }

    /// With a 0 dB limit the denoiser lets the input through, delayed by
    /// [`DELAY`]: the STFT reconstructs it exactly.
    #[test]
    fn zero_db_limit_is_transparent() {
        let input = signal(20);
        let mut d = Denoiser::new(Networks::load().unwrap()).unwrap();
        d.set_attenuation_limit(Some(0.));
        let out = run(&mut d, &input);
        let flat: Vec<f32> = input.concat();
        for (i, (o, x)) in out[DELAY..].iter().zip(&flat).enumerate() {
            assert!((o - x).abs() < 1e-4, "sample {i}: {o} != {x}");
        }
    }

    /// The limit mixes the denoised and the noisy spectra linearly, so the
    /// output is the same mix of the unlimited and the transparent outputs.
    #[test]
    fn attenuation_limit_mixes_linearly() {
        let input = signal(20);
        let with = |db: Option<f32>| {
            let mut d = Denoiser::new(Networks::load().unwrap()).unwrap();
            d.set_attenuation_limit(db);
            run(&mut d, &input)
        };
        let (denoised, noisy, mixed) = (with(None), with(Some(0.)), with(Some(6.)));
        let lim = 10f32.powf(-0.3);
        let mut differs = 0f32;
        for i in 0..mixed.len() {
            let want = denoised[i] * (1. - lim) + noisy[i] * lim;
            assert!((mixed[i] - want).abs() < 1e-4, "sample {i}");
            differs = differs.max((denoised[i] - noisy[i]).abs());
        }
        assert!(differs > 1e-2, "the networks changed nothing");
    }

    /// Five quiet frames still go through the networks (and must not poison
    /// the running normalisation); from the sixth, the output is silence and
    /// the networks are skipped.
    #[test]
    fn digital_silence_skips_the_networks() {
        let mut input = signal(10);
        input.extend(std::iter::repeat_n([0.; HOP], 6));
        input.extend(signal(10));
        let mut d = Denoiser::new(Networks::load().unwrap()).unwrap();
        d.set_attenuation_limit(Some(0.));
        let mut out = Vec::new();
        for (k, f) in input.iter().enumerate() {
            let mut f = *f;
            d.process(&mut f).unwrap();
            assert!(f.iter().all(|x| x.is_finite()), "frame {k}");
            assert!(d.mean_norm.iter().all(|x| x.is_finite()), "frame {k}");
            out.push((f, d.silent, d.lsnr));
        }
        // the fifth quiet frame still goes through the networks
        assert_eq!(out[14].1, 5);
        assert!(out[14].2 > -14., "SNR from the model: {}", out[14].2);
        assert_eq!(out[15].1, 6);
        assert!(out[15].0.iter().all(|x| *x == 0.));
        assert_eq!(out[15].2, -15.);
        // speech again: the counter resets
        assert_eq!(out[16].1, 0);
        assert!(out[20].0.iter().any(|x| *x != 0.));
    }
}
