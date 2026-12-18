//! Encoder settings and the receive side (per-talker jitter buffer, loss
//! recovery, mixer, limiter), independent of how audio reaches the device:
//! audio threads on desktop, a Web Worker in the browser.

use crate::codec::{self, Decoder, Dred, DredDecoder, Encoder};
use crate::{FRAME, RATE, ctl};
use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::time::Duration;
use web_time::Instant;

/// Largest Opus payload that still fits a sealed media datagram.
pub const MAX_OPUS_BYTES: usize =
    hearth_proto::media::MAX_MEDIA_PACKET - hearth_proto::media::HEADER_LEN - 16;
/// Up to 1 s of Deep Redundancy (in 10 ms units); the encoder spends bits on
/// it according to the expected loss rate.
const DRED_FRAMES_10MS: i32 = 100;

pub fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// Expected-loss hint for the encoder: never below 5 % so a little FEC/DRED is
/// always there for the first lost packet, at most 30 %.
fn loss_hint(rx_loss_pct: u32) -> i32 {
    (5 + rx_loss_pct as i32 * 3 / 2).clamp(5, 30)
}

/// Microphone side: 20 ms of mono 48 kHz in, at most one Opus packet out.
pub struct VoiceEncoder {
    enc: Encoder,
    loss: i32,
    frames: u32,
    level: f32,
    packet: [u8; MAX_OPUS_BYTES],
}

impl VoiceEncoder {
    /// 48 kb/s VBR voice, in-band FEC, 1 s of DRED, DTX, full complexity.
    /// Returns the settings that the codec refused, if any (non fatal).
    pub fn new() -> codec::Result<(Self, Vec<(i32, codec::Error)>)> {
        let mut enc = Encoder::new_voip(RATE as i32)?;
        let loss = loss_hint(0);
        let mut refused = Vec::new();
        for (req, v) in [
            (ctl::BITRATE, 48_000),
            (ctl::VBR, 1),
            (ctl::INBAND_FEC, 1),
            (ctl::PACKET_LOSS_PERC, loss),
            (ctl::DRED_DURATION, DRED_FRAMES_10MS),
            (ctl::DTX, 1),
            (ctl::COMPLEXITY, 10),
            (ctl::SIGNAL, ctl::SIGNAL_VOICE),
        ] {
            if let Err(e) = enc.set(req, v) {
                refused.push((req, e));
            }
        }
        Ok((
            Self {
                enc,
                loss,
                frames: 0,
                level: 0.0,
                packet: [0; MAX_OPUS_BYTES],
            },
            refused,
        ))
    }

    /// Smoothed level of the last frames (RMS, 0..1).
    pub fn level(&self) -> f32 {
        self.level
    }

    /// Feed one captured frame. With `send` false (muted, no call) only the
    /// level is updated. `rx_loss_pct` is the loss we observe from the peers,
    /// a proxy for ours, which sizes the FEC/DRED redundancy. Returns the
    /// packet to send; DTX silence frames return nothing.
    pub fn process(
        &mut self,
        pcm: &[f32; FRAME],
        send: bool,
        rx_loss_pct: u32,
    ) -> codec::Result<Option<&[u8]>> {
        self.level = self.level * 0.6 + rms(pcm) * 0.4;
        if !send {
            return Ok(None);
        }
        self.frames = self.frames.wrapping_add(1);
        if self.frames.is_multiple_of(50) {
            // once a second: follow the observed network loss
            let hint = loss_hint(rx_loss_pct);
            if hint != self.loss && self.enc.set(ctl::PACKET_LOSS_PERC, hint).is_ok() {
                self.loss = hint;
            }
        }
        let n = self.enc.encode_float(pcm, &mut self.packet)?;
        // <= 2 bytes: DTX silence frame, nothing worth sending
        Ok((n > 2).then(|| &self.packet[..n]))
    }
}

/// Jitter buffer per talker. A missing frame is rebuilt, in order of quality,
/// from the in-band FEC of the next packet, from the Deep Redundancy of the
/// next packet that arrived (bursts up to 1 s), or by neural packet-loss
/// concealment. The playout delay grows with the observed loss (so DRED has
/// later packets to recover from) and only changes between talk spurts, never
/// mid-sentence.
struct Stream {
    dec: Decoder,
    dred: Dred,
    /// Packet whose DRED is currently decoded in `dred`, and how many samples
    /// before it that redundancy covers.
    dred_from: Option<(u64, i32)>,
    buf: BTreeMap<u64, Vec<u8>>,
    next: Option<u64>,
    playing: bool,
    last_rx: Instant,
    level: f32,
    /// Moving average of the fraction of frames missing at playout.
    loss: f32,
    /// Playout delay (frames) applied at the start of each talk spurt.
    target: usize,
    /// Quiet frames skipped to bring the delay back down.
    skipped: u64,
}

const MIN_DELAY: usize = 2; // 40 ms
const MAX_DELAY: usize = 6; // 120 ms under heavy loss
const MAX_EXTRA: usize = 6; // trim when > target + 120 ms is queued
const MAX_DRED_GAP: u64 = 50; // 1 s
/// RMS under which a decoded frame counts as silence (about -50 dBFS).
const QUIET: f32 = 0.003;

enum Outcome {
    Decoded,
    Fec,
    Dred,
    Concealed,
}

impl Stream {
    fn new(complexity: i32) -> Option<Self> {
        let mut dec = Decoder::new_mono(RATE as i32).ok()?;
        // >= 5: neural PLC, 6: LACE, 7: NoLACE speech enhancement
        let _ = dec.set(ctl::COMPLEXITY, complexity);
        // blind bandwidth extension of wideband speech to 48 kHz
        let _ = dec.set(ctl::OSCE_BWE, 1);
        Some(Self {
            dec,
            dred: Dred::new().ok()?,
            dred_from: None,
            buf: BTreeMap::new(),
            next: None,
            playing: false,
            last_rx: Instant::now(),
            level: 0.0,
            loss: 0.0,
            target: MIN_DELAY,
            skipped: 0,
        })
    }

    /// Store a packet; false if it came too late to be played.
    fn push(&mut self, counter: u64, p: Vec<u8>) -> bool {
        self.last_rx = Instant::now();
        if self.next.is_some_and(|n| counter < n) {
            return false;
        }
        self.buf.insert(counter, p);
        while self.buf.len() > 64 {
            self.buf.pop_first();
        }
        true
    }

    fn adapt_delay(&mut self) {
        self.target = (MIN_DELAY
            + (self.loss > 0.01) as usize
            + (self.loss > 0.03) as usize
            + (self.loss > 0.06) as usize
            + (self.loss > 0.12) as usize)
            .min(MAX_DELAY);
    }

    fn pull(&mut self, dred_dec: &mut DredDecoder, out: &mut [f32; FRAME]) -> Option<Outcome> {
        if !self.playing {
            // start a talk spurt once the delay is reached, or when a short
            // utterance has been waiting longer than the delay itself
            let waited = self.last_rx.elapsed() > Duration::from_millis(20 * self.target as u64);
            if self.buf.is_empty() || (self.buf.len() < self.target && !waited) {
                return None;
            }
            self.playing = true;
            self.next = self.buf.keys().next().copied();
        }
        if self.buf.len() > self.target + MAX_EXTRA {
            while self.buf.len() > self.target {
                self.buf.pop_first();
            }
            self.next = self.buf.keys().next().copied();
        }
        let n = self.next?;
        let r = if let Some(p) = self.buf.remove(&n) {
            self.loss *= 0.995;
            self.next = Some(n + 1);
            let r = self.dec.decode_float(Some(&p), out, false);
            // Above the target delay (after a network or scheduling stall),
            // catch up by skipping a near-silent frame: inaudible, unlike
            // trimming in the middle of a word.
            if r.is_ok()
                && self.buf.len() > self.target + 1
                && rms(out) < QUIET
                && let Some(p) = self.buf.remove(&(n + 1))
            {
                self.next = Some(n + 2);
                self.skipped += 1;
                return self
                    .dec
                    .decode_float(Some(&p), out, false)
                    .map(|_| Outcome::Decoded)
                    .ok();
            }
            r.map(|_| Outcome::Decoded)
        } else if self.buf.is_empty() {
            if self.last_rx.elapsed() > Duration::from_millis(250) {
                // talker went silent (DTX) or left: stop, re-tune the delay
                self.playing = false;
                self.next = None;
                self.dred_from = None;
                self.dec.reset();
                self.adapt_delay();
                return None;
            }
            // Underrun: nothing newer to rebuild frame `n` from, and it may
            // just be late (jitter, a stalled thread). Conceal without moving
            // past it: if it shows up it is played, a little later, rather
            // than dropped; if it was lost, the next packet's FEC/DRED rebuild
            // it. The delay grows by the stall and shrinks again in pauses.
            self.loss = self.loss * 0.995 + 0.005;
            self.dec
                .decode_float(None, out, false)
                .map(|_| Outcome::Concealed)
        } else {
            self.loss = self.loss * 0.995 + 0.005;
            self.next = Some(n + 1);
            self.recover(n, dred_dec, out)
        };
        r.ok()
    }

    fn recover(
        &mut self,
        n: u64,
        dred_dec: &mut DredDecoder,
        out: &mut [f32; FRAME],
    ) -> codec::Result<Outcome> {
        let Some((&t, p)) = self.buf.range(n + 1..).next() else {
            return self
                .dec
                .decode_float(None, out, false)
                .map(|_| Outcome::Concealed);
        };
        let gap = t - n; // frames between the lost one and the next packet we hold
        if gap == 1 && codec::packet_has_lbrr(p) {
            return self
                .dec
                .decode_float(Some(p), out, true)
                .map(|_| Outcome::Fec);
        }
        if gap <= MAX_DRED_GAP {
            let offset = (gap as usize * FRAME) as i32;
            let covered = match self.dred_from {
                Some((from, covered)) if from == t => covered,
                _ => {
                    // first frame of this gap: decode all the history we need at once
                    let covered = dred_dec
                        .parse(&mut self.dred, p, offset, RATE as i32)
                        .unwrap_or(0);
                    self.dred_from = Some((t, covered));
                    covered
                }
            };
            if covered >= offset {
                return self
                    .dec
                    .decode_dred(&self.dred, offset, out)
                    .map(|_| Outcome::Dred);
            }
        }
        self.dec
            .decode_float(None, out, false)
            .map(|_| Outcome::Concealed)
    }
}

/// What the jitter buffers did since the mixer started.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recovered {
    /// Lost frames rebuilt from the next packet's in-band FEC.
    pub fec: u64,
    /// Lost frames rebuilt from Deep Redundancy.
    pub dred: u64,
    /// Frames synthesized by packet-loss concealment (losses and underruns).
    pub concealed: u64,
    /// Packets that arrived after their playout time.
    pub late: u64,
    /// Silent frames skipped to reduce the delay after a stall.
    pub skipped: u64,
}

/// Every talker's stream, mixed into one output frame at a time.
pub struct Mixer<K> {
    streams: HashMap<K, Stream>,
    dred_dec: DredDecoder,
    tmp: [f32; FRAME],
    /// Decoder complexity for a call of `n` talkers.
    complexity: fn(usize) -> i32,
    pub recovered: Recovered,
    skipped_gone: u64,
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
            dred_dec: DredDecoder::new()?,
            tmp: [0.0; FRAME],
            complexity,
            recovered: Recovered::default(),
            skipped_gone: 0,
        })
    }

    /// A decrypted frame from `sender`.
    pub fn push(&mut self, sender: K, counter: u64, payload: Vec<u8>) {
        let s = match self.streams.get_mut(&sender) {
            Some(s) => s,
            None => {
                let Some(s) = Stream::new((self.complexity)(self.streams.len() + 1)) else {
                    return;
                };
                self.streams.entry(sender).or_insert(s)
            }
        };
        if !s.push(counter, payload) {
            self.recovered.late += 1;
        }
    }

    /// The next 20 ms of every talker, summed and soft-limited into `out`
    /// (silence when `deaf`, though the streams still advance).
    pub fn mix(&mut self, out: &mut [f32; FRAME], deaf: bool) {
        out.fill(0.0);
        for s in self.streams.values_mut() {
            let outcome = s.pull(&mut self.dred_dec, &mut self.tmp);
            match outcome {
                Some(Outcome::Fec) => self.recovered.fec += 1,
                Some(Outcome::Dred) => self.recovered.dred += 1,
                Some(Outcome::Concealed) => self.recovered.concealed += 1,
                _ => {}
            }
            if outcome.is_some() {
                s.level = s.level * 0.6 + rms(&self.tmp) * 0.4;
                if !deaf {
                    for (m, t) in out.iter_mut().zip(self.tmp.iter()) {
                        *m += *t;
                    }
                }
            } else {
                s.level *= 0.6;
            }
        }
        self.recovered.skipped =
            self.streams.values().map(|s| s.skipped).sum::<u64>() + self.skipped_gone;
        // soft limiter: transparent below ~0.5, never clips
        for m in out.iter_mut() {
            let x = *m;
            *m = if x.abs() <= 0.5 {
                x
            } else {
                x.signum() * (0.5 + 0.5 * ((x.abs() - 0.5) * 2.0).tanh())
            };
        }
        let mut gone = 0;
        self.streams.retain(|_, s| {
            let keep = s.last_rx.elapsed() < Duration::from_secs(10);
            if !keep {
                gone += s.skipped;
            }
            keep
        });
        self.skipped_gone += gone;
    }

    /// Worst loss over the talkers heard in the last 3 s, in percent.
    pub fn loss_pct(&self) -> u32 {
        let worst = self
            .streams
            .values()
            .filter(|s| s.last_rx.elapsed() < Duration::from_secs(3))
            .map(|s| s.loss)
            .fold(0f32, f32::max);
        (worst * 100.0).round() as u32
    }

    /// Smoothed level of each talker (RMS, 0..1).
    pub fn levels(&self) -> impl Iterator<Item = (K, f32)> + '_ {
        self.streams.iter().map(|(k, s)| (*k, s.level))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(t0: usize) -> [f32; FRAME] {
        std::array::from_fn(|i| {
            let t = (t0 + i) as f32 / RATE as f32;
            0.3 * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
        })
    }

    /// Encoder -> mixer round trip with a lost packet in the middle: audio
    /// comes out and the loss is recovered rather than played as a gap.
    #[test]
    fn round_trip_with_loss() {
        let (mut enc, refused) = VoiceEncoder::new().unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        let mut out = [0f32; FRAME];
        let mut heard = 0f32;
        for i in 0..60u64 {
            let p = enc
                .process(&tone(i as usize * FRAME), true, 10)
                .unwrap()
                .map(<[u8]>::to_vec);
            if let Some(p) = p
                && i != 30
            {
                mixer.push(1, i, p);
            }
            mixer.mix(&mut out, false);
            if i > 10 {
                heard += rms(&out);
            }
        }
        assert!(heard > 1.0, "mixed output too quiet: {heard}");
        assert_eq!(
            mixer.recovered.fec + mixer.recovered.dred + mixer.recovered.concealed,
            1,
            "{:?}",
            mixer.recovered
        );
        assert!(enc.level() > 0.1);
    }

    /// Packets held back for 120 ms then delivered at once (a stalled
    /// thread): nothing is dropped as late, the stall is concealed in place,
    /// and the extra delay is recovered in the next pause by skipping silence.
    #[test]
    fn stall_is_absorbed_not_dropped() {
        let (mut enc, _) = VoiceEncoder::new().unwrap();
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        let mut out = [0f32; FRAME];
        let mut held = Vec::new();
        let mut counter = 0u64;
        for i in 0..200usize {
            // 1.2 s of tone, then a quiet pause (low noise, not DTX silence)
            let pcm: [f32; FRAME] = if !(60..120).contains(&i) {
                tone(i * FRAME)
            } else {
                std::array::from_fn(|j| {
                    0.0005 * (((i * FRAME + j) * 7919 % 1000) as f32 / 1000.0 - 0.5)
                })
            };
            if let Some(p) = enc.process(&pcm, true, 0).unwrap() {
                held.push((counter, p.to_vec()));
                counter += 1;
            }
            if !(30..36).contains(&i) {
                for (c, p) in held.drain(..) {
                    mixer.push(1, c, p);
                }
            }
            mixer.mix(&mut out, false);
        }
        let r = mixer.recovered;
        assert_eq!(r.late, 0, "{r:?}");
        assert_eq!(r.fec + r.dred, 0, "{r:?}");
        assert!((3..=7).contains(&r.concealed), "{r:?}");
        assert!(r.skipped >= 3, "delay not recovered in the pause: {r:?}");
    }
}
