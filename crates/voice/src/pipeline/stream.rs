//! What one talker sends: jitter buffer and loss recovery.

use super::rms;
use crate::codec::{self, Decoder, Dred, DredDecoder};
use crate::{FRAME, RATE, ctl};
use std::collections::BTreeMap;
use std::time::Duration;
use web_time::Instant;

/// Longest packet a receiver accepts (Opus allows up to 120 ms).
pub(super) const MAX_RX_FRAMES: usize = 6;

/// Jitter buffer per talker. Packets are keyed by their media counter,
/// which counts 20 ms frames (a 60 ms packet advances it by three). A missing
/// frame is rebuilt, in order of quality, from the in-band FEC of the next
/// packet, from the Deep Redundancy of the next packet that arrived (bursts up
/// to 1 s), or by neural packet-loss concealment. The playout delay grows with
/// the observed loss (so DRED has later packets to recover from) and only
/// changes between talk spurts, never mid-sentence.
pub(super) struct Stream {
    pub(super) dec: Decoder,
    pub(super) dred: Dred,
    /// Packet whose DRED is currently decoded in `dred`, and how many samples
    /// before it that redundancy covers.
    pub(super) dred_from: Option<(u64, i32)>,
    /// Packets and their length in frames.
    pub(super) buf: BTreeMap<u64, (Vec<u8>, usize)>,
    pub(super) next: Option<u64>,
    pub(super) playing: bool,
    pub(super) last_rx: Instant,
    pub(super) level: f32,
    /// Fraction of frames missing at playout: their mean over the first
    /// frames, a moving average after (see [`Stream::count`]).
    pub(super) loss: f32,
    /// Frames counted in `loss`.
    pub(super) counted: u32,
    /// Length of the longest recent gaps rebuilt (frames; a peak that
    /// decays with each gap), and the packet after the current gap.
    pub(super) burst: f32,
    pub(super) gap_end: Option<u64>,
    /// Playout delay (frames) applied at the start of each talk spurt.
    pub(super) target: usize,
    /// Quiet frames skipped to bring the delay back down.
    pub(super) skipped: u64,
    /// The decoded packet being played, when it holds more than one frame,
    /// and how many of its frames are left.
    pub(super) pcm: Box<[f32; MAX_RX_FRAMES * FRAME]>,
    pub(super) pcm_at: usize,
    pub(super) pcm_left: usize,
    /// Length of the latest packet, in frames.
    pub(super) pkt_frames: usize,
}

pub(super) const MIN_DELAY: usize = 2; // 40 ms
pub(super) const MAX_DELAY: usize = 6; // 120 ms under heavy loss
pub(super) const MAX_BURST_DELAY: usize = 12; // 240 ms when losses come in long bursts
pub(super) const MAX_EXTRA: usize = 6; // trim when > target + 120 ms is queued
pub(super) const MAX_DRED_GAP: u64 = 50; // 1 s
/// Counts from zero never get there; a peer can claim more, and playing on
/// from it must not overflow.
pub(super) const MAX_COUNTER: u64 = u64::MAX / 2;
/// Deep Redundancy is decoded in 40 ms chunks, the newest ending 15 ms before
/// its packet: asking for exactly the history a frame needs can stop one
/// chunk short (20 ms back yields only 15 ms). Ask for one chunk more.
pub(super) const DRED_CHUNK: i32 = 1920; // 40 ms at 48 kHz

pub(super) fn dred_request(offset: i32) -> i32 {
    offset + DRED_CHUNK
}

/// A DTX packet: silence, 2 bytes or less.
pub(super) fn is_dtx(p: &[u8]) -> bool {
    p.len() <= 2
}

/// RMS under which a decoded frame counts as silence (about -50 dBFS).
pub(super) const QUIET: f32 = 0.003;

pub(super) fn quiet(pcm: &[f32]) -> bool {
    rms(pcm) < QUIET
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    Decoded,
    Fec,
    Dred,
    /// A lost frame that nothing we hold could rebuild.
    Concealed,
    /// Played while waiting: nothing newer has arrived yet.
    Underrun,
}

impl Stream {
    pub(super) fn new(complexity: i32, now: Instant) -> Option<Self> {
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
            last_rx: now,
            level: 0.0,
            loss: 0.0,
            counted: 0,
            burst: 0.0,
            gap_end: None,
            target: MIN_DELAY,
            skipped: 0,
            pcm: Box::new([0.0; MAX_RX_FRAMES * FRAME]),
            pcm_at: 0,
            pcm_left: 0,
            pkt_frames: 1,
        })
    }

    /// Store a packet of `frames` frames, received at `now`; false if it
    /// came too late to be played.
    pub(super) fn push(&mut self, counter: u64, p: Vec<u8>, frames: usize, now: Instant) -> bool {
        self.last_rx = now;
        if self.next.is_some_and(|n| counter < n) {
            return false;
        }
        self.pkt_frames = frames;
        // one packet in at a time, so at most one out
        self.buf.insert(counter, (p, frames));
        if self.buf.len() > 64 {
            self.buf.pop_first();
        }
        true
    }

    /// Frames of audio waiting, from `from` to the end of the last packet
    /// held (gaps included: they will be rebuilt).
    pub(super) fn span(&self, from: u64) -> usize {
        self.buf.last_key_value().map_or(0, |(&k, (_, n))| {
            (k + *n as u64).saturating_sub(from) as usize
        })
    }

    /// Frames of delay between playout and the newest audio held.
    pub(super) fn queued(&self) -> usize {
        let from = self.next.or(self.buf.keys().next().copied()).unwrap_or(0);
        self.span(from) + self.pcm_left
    }

    /// Playout delay in frames: the target, plus the time a long packet
    /// takes to fill (the next one arrives only when this one is played out).
    pub(super) fn delay(&self) -> usize {
        self.target + self.pkt_frames - 1
    }

    /// Delay for the loss seen; when losses are frequent and come in
    /// bursts, long enough to wait for the packet after a burst, whose DRED
    /// rebuilds it, rather than run dry and conceal.
    pub(super) fn adapt_delay(&mut self) {
        let for_loss = (MIN_DELAY
            + usize::from(self.loss > 0.01)
            + usize::from(self.loss > 0.03)
            + usize::from(self.loss > 0.06)
            + usize::from(self.loss > 0.12))
        .min(MAX_DELAY);
        let for_bursts = if self.loss > 0.03 {
            (self.burst.round() as usize + 1).min(MAX_BURST_DELAY)
        } else {
            0
        };
        self.target = for_loss.max(for_bursts);
    }

    /// Decode packet `p` of `frames` frames into `out`, keeping the frames
    /// after the first one for the next pulls.
    pub(super) fn decode(
        &mut self,
        p: &[u8],
        frames: usize,
        out: &mut [f32; FRAME],
    ) -> codec::Result<()> {
        if frames == 1 {
            return self.dec.decode_float(Some(p), out, false).map(drop);
        }
        let n = frames * FRAME;
        self.dec.decode_float(Some(p), &mut self.pcm[..n], false)?;
        out.copy_from_slice(&self.pcm[..FRAME]);
        self.pcm_at = FRAME;
        self.pcm_left = frames - 1;
        Ok(())
    }

    /// Time since the last packet arrived.
    pub(super) fn idle(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.last_rx)
    }

    pub(super) fn pull(
        &mut self,
        now: Instant,
        dred_dec: &mut DredDecoder,
        out: &mut [f32; FRAME],
    ) -> Option<Outcome> {
        if self.pcm_left > 0 {
            // the rest of a 40/60 ms packet
            out.copy_from_slice(&self.pcm[self.pcm_at..][..FRAME]);
            self.pcm_at += FRAME;
            self.pcm_left -= 1;
            return Some(Outcome::Decoded);
        }
        if !self.playing {
            // start a talk spurt once the delay is reached, or when a short
            // utterance has been waiting longer than the delay itself
            let waited = self.idle(now) > Duration::from_millis(20 * self.delay() as u64);
            if self.buf.is_empty() || (self.queued() < self.delay() && !waited) {
                return None;
            }
            self.playing = true;
            self.next = self.buf.keys().next().copied();
        }
        if self.queued() > self.delay() + MAX_EXTRA {
            while self.buf.len() > 1
                && let Some(&first) = self.buf.keys().next()
                && self.span(first) > self.delay()
            {
                self.buf.pop_first();
            }
            self.next = self.buf.keys().next().copied();
        }
        let n = self.next?;
        // packets of the two versions of a voice do not start at the same
        // frames: one that starts in what was played is of no more use
        while self.buf.first_key_value().is_some_and(|(at, _)| *at < n) {
            self.buf.pop_first();
        }
        let r = if let Some((p, frames)) = self.buf.remove(&n) {
            self.count(false);
            self.next = Some(n + frames as u64);
            let r = self.decode(&p, frames, out);
            if is_dtx(&p) {
                // the talker stopped: no need to wait for more
                self.stop();
                return r.map(|_| Outcome::Decoded).ok();
            }
            // Above the target delay (after a network or scheduling stall),
            // catch up by skipping a near-silent frame: inaudible, unlike
            // trimming in the middle of a word.
            if r.is_ok()
                && frames == 1
                && self.queued() > self.delay() + 1
                && quiet(out)
                && self.buf.get(&(n + 1)).is_some_and(|(_, f)| *f == 1)
                && let Some((p, _)) = self.buf.remove(&(n + 1))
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
            if self.idle(now) > Duration::from_millis(250) {
                // the talker left, or its DTX packet was lost
                self.stop();
                return None;
            }
            // Underrun: nothing newer to rebuild frame `n` from, and it may
            // just be late (jitter, a stalled thread). Conceal without moving
            // past it: if it shows up it is played, a little later, rather
            // than dropped; if it was lost, the next packet's FEC/DRED rebuild
            // it. The delay grows by the stall and shrinks again in pauses.
            // Not a loss (yet): the frame counts once it is played or not.
            self.dec
                .decode_float(None, out, false)
                .map(|_| Outcome::Underrun)
        } else {
            self.count(true);
            self.next = Some(n + 1);
            self.recover(n, dred_dec, out)
        };
        r.ok()
    }

    /// Count a frame in the loss rate: the mean of the first 200 frames,
    /// so that the delay fits the network from the first sentences, then a
    /// moving average over about as many.
    pub(super) fn count(&mut self, lost: bool) {
        self.counted = self.counted.saturating_add(1);
        let a = (1.0 / self.counted as f32).max(0.005);
        self.loss += a * (f32::from(u8::from(lost)) - self.loss);
    }

    /// End of a talk spurt: wait for the next, with the delay re-tuned for
    /// the loss seen.
    pub(super) fn stop(&mut self) {
        self.playing = false;
        self.next = None;
        self.dred_from = None;
        self.dec.reset();
        self.adapt_delay();
    }

    pub(super) fn recover(
        &mut self,
        n: u64,
        dred_dec: &mut DredDecoder,
        out: &mut [f32; FRAME],
    ) -> codec::Result<Outcome> {
        // `n` itself is missing: the first packet from it on is the next one
        let Some((&t, (p, frames))) = self.buf.range(n..).next() else {
            return self
                .dec
                .decode_float(None, out, false)
                .map(|_| Outcome::Concealed);
        };
        let gap = t - n; // frames between the lost one and the next packet we hold
        if self.gap_end.replace(t) != Some(t) {
            self.burst = (self.burst * 0.9).max(gap as f32);
        }
        // LBRR of a 20 ms packet is the 20 ms before it (libopus only decodes
        // FEC for a frame as long as the packet carrying it)
        if gap == 1 && *frames == 1 && codec::packet_has_lbrr(p) {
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
                        .parse(&mut self.dred, p, dred_request(offset), RATE as i32)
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
