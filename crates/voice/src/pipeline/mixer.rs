//! All talkers in one output.

use super::rms;
use super::stream::{MAX_COUNTER, MAX_RX_FRAMES, Outcome, Stream};
use crate::FRAME;
use crate::codec::{self, DredDecoder};
use std::collections::HashMap;
use std::hash::Hash;
use std::time::Duration;
use web_time::Instant;

/// What the jitter buffers did since the mixer started.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recovered {
    /// Lost frames rebuilt from the next packet's in-band FEC.
    pub fec: u64,
    /// Lost frames rebuilt from Deep Redundancy.
    pub dred: u64,
    /// Frames synthesized by packet-loss concealment (losses and underruns).
    pub concealed: u64,
    /// Of those, frames played while waiting for a packet, nothing newer
    /// having arrived (a playout delay too short for the gap); the others
    /// were lost and the next packet's redundancy did not reach them.
    pub underruns: u64,
    /// Packets that arrived after their playout time.
    pub late: u64,
    /// Silent frames skipped to reduce the delay after a stall.
    pub skipped: u64,
}

/// Every talker's stream, mixed into one output frame at a time.
pub struct Mixer<K> {
    pub(super) streams: HashMap<K, Stream>,
    /// How much louder or quieter to play each talker, when not as sent.
    pub gains: HashMap<K, f32>,
    pub(super) dred_dec: DredDecoder,
    pub(super) tmp: [f32; FRAME],
    /// Decoder complexity for a call of `n` talkers.
    pub(super) complexity: fn(usize) -> i32,
    pub recovered: Recovered,
    pub(super) skipped_gone: u64,
}

/// Soft limiter: transparent below 0.5, never clips.
pub(super) fn limit(x: f32) -> f32 {
    if x.abs() <= 0.5 {
        x
    } else {
        x.signum() * (0.5 + 0.5 * ((x.abs() - 0.5) * 2.0).tanh())
    }
}

/// NoLACE for small calls, lighter enhancement as the number of simultaneous
/// talkers grows.
pub fn desktop_complexity(streams: usize) -> i32 {
    match streams {
        0..=6 => 7,
        7..=16 => 6,
        _ => 5,
    }
}

impl<K: Hash + Eq + Copy> Mixer<K> {
    pub fn new(complexity: fn(usize) -> i32) -> codec::Result<Self> {
        Ok(Self {
            streams: HashMap::new(),
            gains: HashMap::new(),
            dred_dec: DredDecoder::new()?,
            tmp: [0.0; FRAME],
            complexity,
            recovered: Recovered::default(),
            skipped_gone: 0,
        })
    }

    /// A decrypted packet from `sender`; `counter` counts 20 ms frames.
    pub fn push(&mut self, sender: K, counter: u64, payload: Vec<u8>) {
        self.push_at(Instant::now(), sender, counter, payload);
    }

    pub(super) fn push_at(&mut self, now: Instant, sender: K, counter: u64, payload: Vec<u8>) {
        let frames = codec::packet_frames(&payload);
        if !(1..=MAX_RX_FRAMES).contains(&frames) || counter > MAX_COUNTER {
            return; // not a voice packet we can play
        }
        let s = match self.streams.get_mut(&sender) {
            Some(s) => s,
            None => {
                let Some(s) = Stream::new((self.complexity)(self.streams.len() + 1), now) else {
                    return;
                };
                self.streams.entry(sender).or_insert(s)
            }
        };
        if !s.push(counter, payload, frames, now) {
            self.recovered.late += 1;
        }
    }

    /// The next 20 ms of every talker, summed and soft-limited into `out`
    /// (silence when `deaf`, though the streams still advance).
    pub fn mix(&mut self, out: &mut [f32; FRAME], deaf: bool) {
        self.mix_at(Instant::now(), out, deaf);
    }

    pub(super) fn mix_at(&mut self, now: Instant, out: &mut [f32; FRAME], deaf: bool) {
        out.fill(0.0);
        for (k, s) in &mut self.streams {
            let outcome = s.pull(now, &mut self.dred_dec, &mut self.tmp);
            match outcome {
                Some(Outcome::Fec) => self.recovered.fec += 1,
                Some(Outcome::Dred) => self.recovered.dred += 1,
                Some(Outcome::Concealed) => self.recovered.concealed += 1,
                Some(Outcome::Underrun) => {
                    self.recovered.concealed += 1;
                    self.recovered.underruns += 1;
                }
                _ => {}
            }
            if outcome.is_some() {
                s.level = s.level * 0.6 + rms(&self.tmp) * 0.4;
                if !deaf {
                    let gain = self.gains.get(k).copied().unwrap_or(1.0);
                    for (m, t) in out.iter_mut().zip(self.tmp.iter()) {
                        *m += gain * *t;
                    }
                }
            } else {
                s.level *= 0.6;
            }
        }
        self.recovered.skipped =
            self.streams.values().map(|s| s.skipped).sum::<u64>() + self.skipped_gone;
        for m in out.iter_mut() {
            *m = limit(*m);
        }
        let mut gone = 0;
        self.streams.retain(|_, s| {
            let keep = s.idle(now) < Duration::from_secs(10);
            if !keep {
                gone += s.skipped;
            }
            keep
        });
        self.skipped_gone += gone;
    }

    /// Worst loss over the talkers heard in the last 3 s, in percent.
    pub fn loss_pct(&self) -> u32 {
        self.loss_pct_at(Instant::now())
    }

    pub(super) fn loss_pct_at(&self, now: Instant) -> u32 {
        let worst = self
            .streams
            .values()
            .filter(|s| s.idle(now) < Duration::from_secs(3))
            .map(|s| s.loss)
            .fold(0f32, f32::max);
        (worst * 100.0).round() as u32
    }

    /// Smoothed level of each talker (RMS, 0..1).
    pub fn levels(&self) -> impl Iterator<Item = (K, f32)> + '_ {
        self.streams.iter().map(|(k, s)| (*k, s.level))
    }
}
