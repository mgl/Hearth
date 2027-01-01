//! The sound of a file, to the device that plays it.

use super::reader::Samples;
use crate::api::AudioDevice;
use crate::audio;
use anyhow::{Result, bail};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;

/// What waits to be played, at the rate of the device.
pub(super) struct Waiting {
    pub samples: VecDeque<[f32; 2]>,
    /// How many were since it was last emptied.
    pub played: u64,
    pub playing: bool,
    /// What the samples are multiplied by.
    pub gain: f32,
    /// The time of the last samples read.
    pub read_to: u64,
    /// The last ones put, and how far between two of them the next is.
    before: [[f32; 2]; 3],
    between: f64,
}

impl Default for Waiting {
    fn default() -> Self {
        Self {
            samples: VecDeque::new(),
            played: 0,
            playing: false,
            gain: 1.,
            read_to: 0,
            before: Default::default(),
            between: 0.,
        }
    }
}

pub(super) type Queue = Arc<Mutex<Waiting>>;

impl Waiting {
    pub fn clear(&mut self) {
        self.samples.clear();
        self.played = 0;
        (self.before, self.between) = Default::default();
    }

    /// Add samples, at the rate of the device: a curve goes through them.
    pub fn put(&mut self, s: &Samples, rate: u32) {
        if s.rate == rate {
            self.samples.extend(&s.data);
            return;
        }
        let step = f64::from(s.rate) / f64::from(rate.max(1));
        for &next in &s.data {
            let [a, b, c] = self.before;
            while self.between < 1. {
                let t = self.between as f32;
                let made = [0, 1].map(|i| curve([a[i], b[i], c[i], next[i]], t));
                self.samples.push_back(made);
                self.between += step;
            }
            self.between -= 1.;
            self.before = [b, c, next];
        }
    }

    pub(super) fn take(&mut self) -> [f32; 2] {
        let next = self.playing.then(|| self.samples.pop_front()).flatten();
        self.played += u64::from(next.is_some());
        next.unwrap_or_default()
            .map(|s| (s * self.gain).clamp(-1., 1.))
    }
}

/// Between `b` and `c`, at `t` of the way (Catmull-Rom).
fn curve([a, b, c, d]: [f32; 4], t: f32) -> f32 {
    let (k1, k2, k3) = (
        (c - a) / 2.,
        a - 2.5 * b + 2. * c - d / 2.,
        (d - a) / 2. + 1.5 * (b - c),
    );
    (((k3 * t + k2) * t + k1) * t + b).clamp(-1., 1.)
}

/// An open device.
pub(super) struct Output {
    pub rate: u32,
    #[expect(dead_code, reason = "it plays until dropped")]
    stream: Option<cpal::Stream>,
}

impl Output {
    pub fn open(device: Option<&AudioDevice>, queue: Queue) -> Result<Self> {
        let device = audio::output(device)?;
        let config = device.default_output_config()?;
        let (format, config) = (config.sample_format(), config.config());
        let rate = config.sample_rate;
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, config, queue),
            SampleFormat::I16 => build::<i16>(&device, config, queue),
            SampleFormat::I32 => build::<i32>(&device, config, queue),
            SampleFormat::U8 => build::<u8>(&device, config, queue),
            other => bail!("samples of {other}"),
        }?;
        stream.play()?;
        Ok(Self {
            rate,
            stream: Some(stream),
        })
    }

    /// For the tests: whoever has the queue plays it.
    #[cfg(test)]
    pub fn fake(rate: u32) -> Self {
        Self { rate, stream: None }
    }
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    queue: Queue,
) -> Result<cpal::Stream> {
    let channels = usize::from(config.channels).max(1);
    let fill = move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
        let mut q = queue.lock();
        for frame in out.chunks_mut(channels) {
            play(&q.take(), frame);
        }
    };
    let failed = |e| tracing::warn!("player: output stream error: {e}");
    Ok(device.build_output_stream::<T, _, _>(config, fill, failed, None)?)
}

/// Two channels to as many as the device has: the others stay silent.
fn play<T: SizedSample + FromSample<f32>>([l, r]: &[f32; 2], frame: &mut [T]) {
    match frame {
        [one] => *one = T::from_sample((l + r) / 2.),
        [left, right, others @ ..] => {
            (*left, *right) = (T::from_sample(*l), T::from_sample(*r));
            others.fill(T::EQUILIBRIUM);
        }
        [] => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(rate: u32, data: Vec<[f32; 2]>) -> Samples {
        Samples {
            at_ms: 0,
            rate,
            data,
        }
    }

    #[test]
    fn a_sound_keeps_its_pitch_on_any_device() {
        let sine = |rate: u32, n: usize| {
            let at = |i: usize| (i as f32 * 440. * std::f32::consts::TAU / rate as f32).sin() / 2.;
            (0..n).map(|i| [at(i), -at(i)]).collect::<Vec<_>>()
        };
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (8_000, 48_000)] {
            let mut q = Waiting::default();
            // in pieces, as packets come
            for some in sine(from, from as usize / 2).chunks(1000) {
                q.put(&samples(from, some.to_vec()), to);
            }
            let made: Vec<_> = q.samples.iter().copied().collect();
            assert!(made.len().abs_diff(to as usize / 2) <= 1, "{}", made.len());
            // two samples late: the curve needs what comes after
            let late = (2. * f64::from(to) / f64::from(from)).round() as usize;
            let want = sine(to, made.len());
            for (i, (m, w)) in made[late + 9..].iter().zip(&want[9..]).enumerate() {
                assert!((m[0] - w[0]).abs() < 0.05, "{from} {to} {i} {m:?} {w:?}");
                assert_eq!(m[0], -m[1]);
            }
        }
    }

    #[test]
    fn a_point_is_made_once() {
        let mut q = Waiting::default();
        q.put(&samples(24_000, vec![[0.5; 2]; 4]), 48_000);
        assert_eq!(q.samples.len(), 8);
    }

    #[test]
    fn the_volume_makes_it_softer() {
        let mut q = Waiting {
            playing: true,
            gain: 0.5,
            ..Waiting::default()
        };
        q.samples.push_back([0.5, -1.]);
        assert_eq!(q.take(), [0.25, -0.5]);
    }

    #[test]
    fn a_curve_goes_through_its_points() {
        assert_eq!(curve([0., 0.2, 0.6, 0.1], 0.), 0.2);
        assert!((curve([0., 0.2, 0.6, 0.1], 1.) - 0.6).abs() < 1e-6);
        assert!((curve([0.1, 0.2, 0.3, 0.4], 0.5) - 0.25).abs() < 1e-6);
        assert_eq!(curve([-1., 1., 1., -1.], 0.5), 1., "no louder than can be");
    }

    #[test]
    fn what_is_stopped_plays_nothing_and_loses_nothing() {
        let mut q = Waiting::default();
        q.put(&samples(48_000, vec![[0.1, 0.2], [0.3, 0.4]]), 48_000);
        assert_eq!(q.take(), [0.; 2]);
        q.playing = true;
        assert_eq!(q.take(), [0.1, 0.2]);
        assert_eq!(q.take(), [0.3, 0.4]);
        assert_eq!(q.take(), [0.; 2]);
        assert_eq!(q.played, 2);
        q.clear();
        assert_eq!(q.played, 0);
    }

    #[test]
    fn a_device_has_any_number_of_channels() {
        let on = |n| {
            let mut frame = vec![9f32; n];
            play(&[0.2, 0.4], &mut frame);
            frame
        };
        assert_eq!(on(1), [0.3]);
        assert_eq!(on(2), [0.2, 0.4]);
        assert_eq!(on(4), [0.2, 0.4, 0., 0.]);
        assert!(on(0).is_empty());
    }
}
