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
pub const MAX_OPUS_BYTES: usize = hearth_proto::media::MAX_FRAME;
/// Up to 1 s of Deep Redundancy (in 10 ms units); the encoder spends bits on
/// it according to the expected loss rate.
const DRED_FRAMES_10MS: i32 = 100;

pub fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// Encoder bitrate range and longest packet (60 ms), shared with the rate
/// control. Each datagram carries about 95 bytes of headers (media header and
/// tag, QUIC, UDP/IP): 38 kb/s at one packet per 20 ms, 13 kb/s at one per
/// 60 ms, which is what lets a call fit a 32 kb/s link.
pub use hearth_proto::rate::{MAX_BITRATE, MAX_PACKET_FRAMES, MIN_BITRATE};
/// Longest packet a receiver accepts (Opus allows up to 120 ms).
const MAX_RX_FRAMES: usize = 6;

/// Expected-loss hint for the encoder, from the loss seen on the path
/// (doubled: losses come in bursts, and at 30 % libopus spends on DRED even
/// at modest bitrates): never below 5 % so a little FEC is always there for
/// the first lost packet, at most 30 %. At full bitrate it is at least 15 %, the threshold above which
/// libopus 1.6 adds Deep Redundancy: when bits are cheap, a burst of losses
/// (the usual pattern on radio links) is always recoverable.
fn loss_hint(loss_pct: u32, bitrate: u32) -> i32 {
    let floor = if bitrate >= 40_000 { 15 } else { 5 };
    (5 + loss_pct.min(100) as i32 * 2).clamp(floor, 30)
}

/// Whether to keep in-band FEC. With it, libopus 1.6 gives Deep Redundancy
/// 70 % of the bitrate above 20 kb/s, too little for any below about
/// 32 kb/s; without it, 80 % above 12 kb/s. Under heavy loss (10 % or more)
/// between 20 and 32 kb/s, FEC goes so that DRED can rebuild the bursts
/// FEC cannot (it only carries the previous frame). Below 20 kb/s neither
/// would leave room for DRED, so FEC stays.
fn keep_fec(loss_pct: u32, bitrate: u32) -> bool {
    loss_pct < 10 || !(20_000..32_000).contains(&bitrate)
}

/// Microphone side: 20 ms of mono 48 kHz in, at most one Opus packet out
/// (of 20, 40 or 60 ms, see [`VoiceEncoder::set_packet_frames`]).
pub struct VoiceEncoder {
    enc: Encoder,
    loss: i32,
    loss_pct: u32,
    fec: bool,
    bitrate: u32,
    level: f32,
    /// Frames per packet: current, and requested for the next packet.
    per_packet: usize,
    want_per_packet: usize,
    pending: [f32; MAX_PACKET_FRAMES * FRAME],
    filled: usize,
    packet: [u8; MAX_OPUS_BYTES],
    /// Whether the last packet was DTX silence.
    dtx: bool,
}

impl VoiceEncoder {
    /// 48 kb/s VBR voice, in-band FEC, 1 s of DRED, DTX, full complexity.
    /// Returns the settings that the codec refused, if any (non fatal).
    pub fn new() -> codec::Result<(Self, Vec<(i32, codec::Error)>)> {
        let mut enc = Encoder::new_voip(RATE as i32)?;
        let loss = loss_hint(0, MAX_BITRATE);
        let mut refused = Vec::new();
        for (req, v) in [
            (ctl::BITRATE, MAX_BITRATE as i32),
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
                loss_pct: 0,
                fec: true,
                bitrate: MAX_BITRATE,
                level: 0.0,
                per_packet: 1,
                want_per_packet: 1,
                pending: [0.0; MAX_PACKET_FRAMES * FRAME],
                filled: 0,
                packet: [0; MAX_OPUS_BYTES],
                dtx: false,
            },
            refused,
        ))
    }

    /// Smoothed level of the last frames (RMS, 0..1).
    pub fn level(&self) -> f32 {
        self.level
    }

    /// Target bitrate in b/s, for the network path (adaptation): applied to
    /// the next packet, a no-op when unchanged.
    pub fn set_bitrate(&mut self, bps: u32) {
        let bps = bps.clamp(MIN_BITRATE, MAX_BITRATE);
        if bps != self.bitrate && self.enc.set(ctl::BITRATE, bps as i32).is_ok() {
            self.bitrate = bps;
            self.update_hint();
        }
    }

    pub fn bitrate(&self) -> u32 {
        self.bitrate
    }

    /// 20 ms frames per packet (1 to 3), from the next packet on.
    pub fn set_packet_frames(&mut self, n: usize) {
        self.want_per_packet = n.clamp(1, MAX_PACKET_FRAMES);
    }

    pub fn packet_frames(&self) -> usize {
        self.per_packet
    }

    fn update_hint(&mut self) {
        let hint = loss_hint(self.loss_pct, self.bitrate);
        if hint != self.loss && self.enc.set(ctl::PACKET_LOSS_PERC, hint).is_ok() {
            self.loss = hint;
        }
        let fec = keep_fec(self.loss_pct, self.bitrate);
        if fec != self.fec && self.enc.set(ctl::INBAND_FEC, fec as i32).is_ok() {
            self.fec = fec;
        }
    }

    /// Feed one captured frame. With `send` false (muted, no call) only the
    /// level is updated. `loss_pct` is the loss expected on our path (as
    /// measured by the transport, or seen from the peers), which sizes the
    /// FEC/DRED redundancy. Returns the packet to send and the number of
    /// 20 ms frames in it; frames waiting to fill a longer packet return
    /// nothing, and so does DTX silence after its first packet, which tells
    /// the receivers that the talker stopped.
    pub fn process(
        &mut self,
        pcm: &[f32; FRAME],
        send: bool,
        loss_pct: u32,
    ) -> codec::Result<Option<(&[u8], usize)>> {
        self.level = self.level * 0.6 + rms(pcm) * 0.4;
        if !send {
            self.filled = 0;
            return Ok(None);
        }
        if loss_pct != self.loss_pct {
            self.loss_pct = loss_pct;
            self.update_hint();
        }
        if self.filled == 0 {
            self.per_packet = self.want_per_packet;
        }
        self.pending[self.filled * FRAME..][..FRAME].copy_from_slice(pcm);
        self.filled += 1;
        if self.filled < self.per_packet {
            return Ok(None);
        }
        self.filled = 0;
        let n = self
            .enc
            .encode_float(&self.pending[..self.per_packet * FRAME], &mut self.packet)?;
        let dtx = is_dtx(&self.packet[..n]);
        let first = !std::mem::replace(&mut self.dtx, dtx);
        Ok((!dtx || first).then(|| (&self.packet[..n], self.per_packet)))
    }
}

/// Jitter buffer per talker. Packets are keyed by their media counter,
/// which counts 20 ms frames (a 60 ms packet advances it by three). A missing
/// frame is rebuilt, in order of quality, from the in-band FEC of the next
/// packet, from the Deep Redundancy of the next packet that arrived (bursts up
/// to 1 s), or by neural packet-loss concealment. The playout delay grows with
/// the observed loss (so DRED has later packets to recover from) and only
/// changes between talk spurts, never mid-sentence.
struct Stream {
    dec: Decoder,
    dred: Dred,
    /// Packet whose DRED is currently decoded in `dred`, and how many samples
    /// before it that redundancy covers.
    dred_from: Option<(u64, i32)>,
    /// Packets and their length in frames.
    buf: BTreeMap<u64, (Vec<u8>, usize)>,
    next: Option<u64>,
    playing: bool,
    last_rx: Instant,
    level: f32,
    /// Fraction of frames missing at playout: their mean over the first
    /// frames, a moving average after (see [`Stream::count`]).
    loss: f32,
    /// Frames counted in `loss`.
    counted: u32,
    /// Length of the longest recent gaps rebuilt (frames; a peak that
    /// decays with each gap), and the packet after the current gap.
    burst: f32,
    gap_end: Option<u64>,
    /// Playout delay (frames) applied at the start of each talk spurt.
    target: usize,
    /// Quiet frames skipped to bring the delay back down.
    skipped: u64,
    /// The decoded packet being played, when it holds more than one frame,
    /// and how many of its frames are left.
    pcm: Box<[f32; MAX_RX_FRAMES * FRAME]>,
    pcm_at: usize,
    pcm_left: usize,
    /// Length of the latest packet, in frames.
    pkt_frames: usize,
}

const MIN_DELAY: usize = 2; // 40 ms
const MAX_DELAY: usize = 6; // 120 ms under heavy loss
const MAX_BURST_DELAY: usize = 12; // 240 ms when losses come in long bursts
const MAX_EXTRA: usize = 6; // trim when > target + 120 ms is queued
const MAX_DRED_GAP: u64 = 50; // 1 s
/// Counts from zero never get there; a peer can claim more, and playing on
/// from it must not overflow.
const MAX_COUNTER: u64 = u64::MAX / 2;
/// Deep Redundancy is decoded in 40 ms chunks, the newest ending 15 ms before
/// its packet: asking for exactly the history a frame needs can stop one
/// chunk short (20 ms back yields only 15 ms). Ask for one chunk more.
const DRED_CHUNK: i32 = 1920; // 40 ms at 48 kHz

fn dred_request(offset: i32) -> i32 {
    offset + DRED_CHUNK
}
/// RMS under which a decoded frame counts as silence (about -50 dBFS).
/// A DTX packet: silence, 2 bytes or less.
fn is_dtx(p: &[u8]) -> bool {
    p.len() <= 2
}

const QUIET: f32 = 0.003;

fn quiet(pcm: &[f32]) -> bool {
    rms(pcm) < QUIET
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Decoded,
    Fec,
    Dred,
    /// A lost frame that nothing we hold could rebuild.
    Concealed,
    /// Played while waiting: nothing newer has arrived yet.
    Underrun,
}

impl Stream {
    fn new(complexity: i32, now: Instant) -> Option<Self> {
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
    fn push(&mut self, counter: u64, p: Vec<u8>, frames: usize, now: Instant) -> bool {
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
    fn span(&self, from: u64) -> usize {
        self.buf.last_key_value().map_or(0, |(&k, (_, n))| {
            (k + *n as u64).saturating_sub(from) as usize
        })
    }

    /// Frames of delay between playout and the newest audio held.
    fn queued(&self) -> usize {
        let from = self.next.or(self.buf.keys().next().copied()).unwrap_or(0);
        self.span(from) + self.pcm_left
    }

    /// Playout delay in frames: the target, plus the time a long packet
    /// takes to fill (the next one arrives only when this one is played out).
    fn delay(&self) -> usize {
        self.target + self.pkt_frames - 1
    }

    /// Delay for the loss seen; when losses are frequent and come in
    /// bursts, long enough to wait for the packet after a burst, whose DRED
    /// rebuilds it, rather than run dry and conceal.
    fn adapt_delay(&mut self) {
        let for_loss = (MIN_DELAY
            + (self.loss > 0.01) as usize
            + (self.loss > 0.03) as usize
            + (self.loss > 0.06) as usize
            + (self.loss > 0.12) as usize)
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
    fn decode(&mut self, p: &[u8], frames: usize, out: &mut [f32; FRAME]) -> codec::Result<()> {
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
    fn idle(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.last_rx)
    }

    fn pull(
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
    fn count(&mut self, lost: bool) {
        self.counted = self.counted.saturating_add(1);
        let a = (1.0 / self.counted as f32).max(0.005);
        self.loss += a * (lost as u8 as f32 - self.loss);
    }

    /// End of a talk spurt: wait for the next, with the delay re-tuned for
    /// the loss seen.
    fn stop(&mut self) {
        self.playing = false;
        self.next = None;
        self.dred_from = None;
        self.dec.reset();
        self.adapt_delay();
    }

    fn recover(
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
    streams: HashMap<K, Stream>,
    /// How much louder or quieter to play each talker, when not as sent.
    pub gains: HashMap<K, f32>,
    dred_dec: DredDecoder,
    tmp: [f32; FRAME],
    /// Decoder complexity for a call of `n` talkers.
    complexity: fn(usize) -> i32,
    pub recovered: Recovered,
    skipped_gone: u64,
}

/// Soft limiter: transparent below 0.5, never clips.
fn limit(x: f32) -> f32 {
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

    fn push_at(&mut self, now: Instant, sender: K, counter: u64, payload: Vec<u8>) {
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

    fn mix_at(&mut self, now: Instant, out: &mut [f32; FRAME], deaf: bool) {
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

    fn loss_pct_at(&self, now: Instant) -> u32 {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(t0: usize) -> [f32; FRAME] {
        std::array::from_fn(|i| {
            let t = (t0 + i) as f32 / RATE as f32;
            0.3 * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
        })
    }

    #[test]
    fn each_talker_has_their_volume() {
        let (mut enc, _) = VoiceEncoder::new().unwrap();
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        mixer.gains = HashMap::from([(1, 0.5), (2, 0.0)]);
        let mut loudness = |talker: u8| {
            let (mut out, mut sum) = ([0.0; FRAME], 0.0);
            for i in 0..50 {
                let packet = enc.process(&tone(i * FRAME), true, 0).unwrap();
                if let Some((p, _)) = packet {
                    mixer.push(talker, i as u64, p.to_vec());
                }
                mixer.mix(&mut out, false);
                sum += rms(&out);
            }
            mixer.streams.clear();
            sum
        };
        let (half, none, full) = (loudness(1), loudness(2), loudness(3));
        assert!((0.4..0.6).contains(&(half / full)), "{half} {full}");
        assert_eq!(none, 0.0);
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
        let t0 = Instant::now();
        for i in 0..60u64 {
            let now = ms(t0, 20 * i);
            let p = enc
                .process(&tone(i as usize * FRAME), true, 10)
                .unwrap()
                .map(|(p, _)| p.to_vec());
            if let Some(p) = p
                && i != 30
            {
                mixer.push_at(now, 1, i, p);
            }
            mixer.mix_at(now, &mut out, false);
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
        let t0 = Instant::now();
        for i in 0..200usize {
            let now = ms(t0, 20 * i as u64);
            // 1.2 s of tone, then a quiet pause (low noise, not DTX silence)
            let pcm: [f32; FRAME] = if !(60..120).contains(&i) {
                tone(i * FRAME)
            } else {
                std::array::from_fn(|j| {
                    0.0005 * (((i * FRAME + j) * 7919 % 1000) as f32 / 1000.0 - 0.5)
                })
            };
            if let Some((p, _)) = enc.process(&pcm, true, 0).unwrap() {
                held.push((counter, p.to_vec()));
                counter += 1;
            }
            if !(30..36).contains(&i) {
                for (c, p) in held.drain(..) {
                    mixer.push_at(now, 1, c, p);
                }
            }
            mixer.mix_at(now, &mut out, false);
        }
        let r = mixer.recovered;
        assert_eq!(r.late, 0, "{r:?}");
        assert_eq!(r.fec + r.dred, 0, "{r:?}");
        assert!((3..=7).contains(&r.concealed), "{r:?}");
        assert!(r.skipped >= 3, "delay not recovered in the pause: {r:?}");
    }

    /// The default encoder carries Deep Redundancy, so a burst of losses is
    /// rebuilt rather than concealed.
    #[test]
    fn full_rate_packets_carry_dred() {
        let (mut enc, _) = VoiceEncoder::new().unwrap();
        let mut dred_dec = DredDecoder::new().unwrap();
        let mut dred = Dred::new().unwrap();
        let mut covered = 0;
        for i in 0..100 {
            if let Some((p, _)) = enc.process(&tone(i * FRAME), true, 0).unwrap() {
                covered = dred_dec
                    .parse(&mut dred, p, 50 * FRAME as i32, RATE as i32)
                    .unwrap_or(0);
            }
        }
        assert!(covered >= 2 * FRAME as i32, "DRED covers {covered} samples");
    }

    /// DRED coverage of the last packet of `frames` 20 ms frames encoded at
    /// `bitrate` on a path losing `loss_pct` %.
    fn dred_after(frames: usize, bitrate: u32, loss_pct: u32) -> i32 {
        let (mut enc, _) = VoiceEncoder::new().unwrap();
        enc.set_bitrate(bitrate);
        let mut dred_dec = DredDecoder::new().unwrap();
        let mut dred = Dred::new().unwrap();
        let mut covered = 0;
        for i in 0..frames {
            if let Some((p, _)) = enc.process(&tone(i * FRAME), true, loss_pct).unwrap() {
                covered = dred_dec
                    .parse(&mut dred, p, 50 * FRAME as i32, RATE as i32)
                    .unwrap_or(0);
            }
        }
        covered
    }

    /// A call starts at 24 kb/s: on a lossy path, its packets carry Deep
    /// Redundancy from the first half second (in-band FEC gives way), and on
    /// a clean one they keep FEC and no DRED.
    #[test]
    fn heavy_loss_brings_dred_from_the_start() {
        let covered = dred_after(25, 24_000, 30);
        assert!(covered >= 2 * FRAME as i32, "DRED covers {covered} samples");
        assert_eq!(dred_after(25, 24_000, 0), 0);
    }

    #[test]
    fn fec_gives_way_to_dred_under_heavy_loss_at_mid_rates() {
        assert!(keep_fec(9, 24_000));
        assert!(!keep_fec(10, 24_000));
        assert!(!keep_fec(10, 20_000));
        assert!(keep_fec(10, 19_999));
        assert!(!keep_fec(10, 31_999));
        assert!(keep_fec(10, 32_000));
    }

    /// Long packets, one of them lost: 60 ms at clear-speech rates and 120 ms
    /// at the lifeline floor. The counter advances by the packet's frames,
    /// the receiver plays 20 ms at a time and rebuilds the missing frames.
    #[test]
    fn long_packets_round_trip_with_loss() {
        for (frames, bitrate) in [(3, 12_000), (MAX_PACKET_FRAMES, MIN_BITRATE)] {
            let (mut enc, _) = VoiceEncoder::new().unwrap();
            enc.set_bitrate(bitrate);
            enc.set_packet_frames(frames);
            let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
            let mut out = [0f32; FRAME];
            let (mut counter, mut packets, mut heard) = (0u64, 0, 0f32);
            let t0 = Instant::now();
            for i in 0..150usize {
                let now = ms(t0, 20 * i as u64);
                if let Some((p, n)) = enc.process(&tone(i * FRAME), true, 20).unwrap() {
                    assert_eq!(n, frames);
                    assert_eq!(codec::packet_frames(p), frames);
                    if packets != 10 {
                        mixer.push_at(now, 1, counter, p.to_vec());
                    }
                    packets += 1;
                    counter += n as u64;
                }
                mixer.mix_at(now, &mut out, false);
                if i > 20 {
                    heard += rms(&out);
                }
            }
            assert_eq!(packets, 150 / frames, "{frames} frames");
            let r = mixer.recovered;
            assert!(heard > 20.0, "{frames} frames: output too quiet: {heard}");
            assert_eq!(r.fec + r.dred + r.concealed, frames as u64, "{r:?}");
            assert_eq!(r.late, 0, "{r:?}");
        }
    }

    // ---- deterministic tests: the clock is injected ----

    fn ms(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    fn sine(t0: usize, amp: f32) -> [f32; FRAME] {
        std::array::from_fn(|i| {
            let t = (t0 + i) as f32 / RATE as f32;
            amp * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
        })
    }

    /// Quiet, but not silent enough for DTX.
    fn hiss(t0: usize) -> [f32; FRAME] {
        std::array::from_fn(|j| 0.0005 * (((t0 + j) * 7919 % 1000) as f32 / 1000.0 - 0.5))
    }

    /// One packet per frame of `pcm`, from the default encoder with the
    /// loss hint for `loss` %, in-band FEC on or off.
    fn encode(pcm: impl IntoIterator<Item = [f32; FRAME]>, loss: u32, fec: bool) -> Vec<Vec<u8>> {
        let (mut enc, _) = VoiceEncoder::new().unwrap();
        enc.loss_pct = loss;
        enc.update_hint();
        enc.enc.set(ctl::INBAND_FEC, fec as i32).unwrap();
        pcm.into_iter()
            .map(|f| enc.process(&f, true, loss).unwrap().unwrap().0.to_vec())
            .collect()
    }

    fn tones(n: usize) -> Vec<Vec<u8>> {
        encode((0..n).map(|i| sine(i * FRAME, 0.3)), 10, true)
    }

    /// Real-time playout of 20 ms packets, one push and one pull per 20 ms,
    /// `lost` never arriving, at the longest delay (bursts of up to 5 frames
    /// are rebuilt): what was played for each frame, and its level.
    fn play(packets: &[Vec<u8>], lost: &[usize]) -> (Stream, Vec<(Option<Outcome>, f32)>) {
        let t0 = Instant::now();
        let mut s = Stream::new(7, t0).unwrap();
        s.target = MAX_DELAY;
        let mut dred_dec = DredDecoder::new().unwrap();
        let mut out = [0f32; FRAME];
        let mut played = Vec::new();
        for (i, p) in packets.iter().enumerate() {
            let now = ms(t0, 20 * i as u64);
            if !lost.contains(&i) {
                s.push(i as u64, p.clone(), 1, now);
            }
            if let Some(o) = s.pull(now, &mut dred_dec, &mut out) {
                played.push((Some(o), rms(&out)));
            } else if !played.is_empty() {
                played.push((None, 0.0));
            }
        }
        (s, played)
    }

    fn outcomes(played: &[(Option<Outcome>, f32)]) -> Vec<Option<Outcome>> {
        played.iter().map(|(o, _)| *o).collect()
    }

    #[test]
    fn packet_budget_fits_a_media_datagram() {
        use hearth_proto::media::{HEADER_LEN, MAX_MEDIA_PACKET, MAX_PROOFS, PROOF_LEN};
        let around = HEADER_LEN + 16 + MAX_PROOFS * PROOF_LEN;
        assert_eq!(MAX_OPUS_BYTES + around, MAX_MEDIA_PACKET);
        // the full rate in the longest packets
        const { assert!(MAX_OPUS_BYTES > MAX_BITRATE as usize / 8 * 120 / 1000) };
    }

    #[test]
    fn rms_of_a_frame() {
        assert!((rms(&[3.0, 4.0]) - 12.5f32.sqrt()).abs() < 1e-6);
        assert!(quiet(&[0.002; 8]) && !quiet(&[0.004; 8]));
    }

    #[test]
    fn loss_hint_follows_the_path() {
        assert_eq!(loss_hint(0, MAX_BITRATE), 15);
        assert_eq!(loss_hint(0, 40_000), 15);
        assert_eq!(loss_hint(0, 39_999), 5);
        assert_eq!(loss_hint(3, MIN_BITRATE), 11);
        assert_eq!(loss_hint(12, MIN_BITRATE), 29);
        assert_eq!(loss_hint(13, MIN_BITRATE), 30);
        assert_eq!(loss_hint(u32::MAX, MIN_BITRATE), 30);
    }

    #[test]
    fn complexity_drops_with_the_number_of_talkers() {
        let c: Vec<i32> = [0, 1, 6, 7, 16, 17, 100]
            .into_iter()
            .map(desktop_complexity)
            .collect();
        assert_eq!(c, [7, 7, 7, 6, 6, 5, 5]);
    }

    #[test]
    fn limiter_is_transparent_then_soft() {
        assert_eq!(limit(0.3), 0.3);
        assert_eq!(limit(-0.5), -0.5);
        let one = 0.5 + 0.5 * 1f32.tanh();
        assert!((limit(1.0) - one).abs() < 1e-6, "{}", limit(1.0));
        assert!((limit(-1.0) + one).abs() < 1e-6);
        assert!(limit(100.0) <= 1.0 && limit(-100.0) >= -1.0);
    }

    #[test]
    fn encoder_level_is_smoothed() {
        let (mut enc, _) = VoiceEncoder::new().unwrap();
        assert_eq!(enc.level(), 0.0);
        enc.process(&[0.5; FRAME], false, 0).unwrap();
        assert!((enc.level() - 0.2).abs() < 1e-6, "{}", enc.level());
        enc.process(&[0.5; FRAME], false, 0).unwrap();
        assert!((enc.level() - 0.32).abs() < 1e-6, "{}", enc.level());
    }

    #[test]
    fn encoder_settings_reach_libopus() {
        const GET: i32 = 1; // OPUS_GET_x = OPUS_SET_x + 1
        let (mut enc, _) = VoiceEncoder::new().unwrap();
        assert_eq!(enc.bitrate(), MAX_BITRATE);
        assert_eq!(enc.enc.get(ctl::PACKET_LOSS_PERC + GET).unwrap(), 15);
        enc.set_bitrate(20_000);
        assert_eq!(enc.bitrate(), 20_000);
        assert_eq!(enc.enc.get(ctl::BITRATE + GET).unwrap(), 20_000);
        // below 40 kb/s the hint falls to its floor
        assert_eq!(enc.enc.get(ctl::PACKET_LOSS_PERC + GET).unwrap(), 5);
        enc.set_bitrate(1);
        assert_eq!(enc.bitrate(), MIN_BITRATE);
        enc.set_bitrate(u32::MAX);
        assert_eq!(enc.bitrate(), MAX_BITRATE);
        assert_eq!(enc.enc.get(ctl::BITRATE + GET).unwrap(), MAX_BITRATE as i32);
        // the observed loss is taken at once
        assert_eq!(enc.enc.get(ctl::INBAND_FEC + GET).unwrap(), 1);
        enc.process(&sine(0, 0.3), true, 10).unwrap();
        assert_eq!(enc.enc.get(ctl::PACKET_LOSS_PERC + GET).unwrap(), 25);
        assert_eq!(enc.enc.get(ctl::INBAND_FEC + GET).unwrap(), 1);
        // under heavy loss at mid rates, FEC gives way to DRED, and comes
        // back with the bitrate
        enc.set_bitrate(24_000);
        assert_eq!(enc.enc.get(ctl::INBAND_FEC + GET).unwrap(), 0);
        enc.set_bitrate(32_000);
        assert_eq!(enc.enc.get(ctl::INBAND_FEC + GET).unwrap(), 1);
    }

    #[test]
    fn packet_length_changes_between_packets() {
        let (mut enc, _) = VoiceEncoder::new().unwrap();
        assert_eq!(enc.packet_frames(), 1);
        enc.set_packet_frames(2);
        assert!(enc.process(&sine(0, 0.3), true, 0).unwrap().is_none());
        assert_eq!(enc.packet_frames(), 2);
        // a request mid-packet waits for the next one
        enc.set_packet_frames(3);
        let (_, n) = enc.process(&sine(FRAME, 0.3), true, 0).unwrap().unwrap();
        assert_eq!((n, enc.packet_frames()), (2, 2));
        // muting drops the frames waiting for a packet
        enc.process(&sine(2 * FRAME, 0.3), true, 0).unwrap();
        enc.process(&sine(3 * FRAME, 0.3), false, 0).unwrap();
        for i in 4..6 {
            assert!(
                enc.process(&sine(i * FRAME, 0.3), true, 0)
                    .unwrap()
                    .is_none()
            );
        }
        let (_, n) = enc
            .process(&sine(6 * FRAME, 0.3), true, 0)
            .unwrap()
            .unwrap();
        assert_eq!((n, enc.packet_frames()), (3, 3));
    }

    #[test]
    fn buffer_holds_at_most_64_packets() {
        let t0 = Instant::now();
        let mut s = Stream::new(7, t0).unwrap();
        for c in 0..64 {
            assert!(s.push(c, vec![0], 1, t0));
        }
        assert_eq!(s.buf.len(), 64);
        for c in 64..70 {
            s.push(c, vec![0], 1, t0);
        }
        assert_eq!(s.buf.len(), 64);
        assert_eq!(s.buf.keys().next(), Some(&6));
    }

    #[test]
    fn a_counter_near_its_end_is_refused() {
        let p = tones(1).remove(0);
        let t0 = Instant::now();
        let mut out = [0f32; FRAME];
        for (counter, talkers) in [(MAX_COUNTER, 1), (MAX_COUNTER + 1, 0), (u64::MAX, 0)] {
            let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
            mixer.push_at(t0, 1, counter, p.clone());
            mixer.mix_at(ms(t0, 1000), &mut out, false);
            assert_eq!(mixer.streams.len(), talkers, "{counter}");
        }
    }

    #[test]
    fn late_packets_are_refused() {
        let t0 = Instant::now();
        let mut s = Stream::new(7, t0).unwrap();
        s.next = Some(10);
        assert!(!s.push(9, vec![0], 1, t0));
        assert!(s.push(10, vec![0], 1, t0));
    }

    #[test]
    fn delay_grows_with_loss() {
        let mut s = Stream::new(7, Instant::now()).unwrap();
        let mut at = |loss: f32| {
            s.loss = loss;
            s.adapt_delay();
            s.target
        };
        let steps: Vec<usize> = [0.0, 0.01, 0.02, 0.03, 0.05, 0.06, 0.1, 0.12, 0.2, 1.0]
            .into_iter()
            .map(&mut at)
            .collect();
        assert_eq!(steps, [2, 2, 3, 3, 4, 4, 5, 5, 6, 6]);
    }

    #[test]
    fn delay_covers_the_bursts_seen() {
        let mut s = Stream::new(7, Instant::now()).unwrap();
        let mut at = |loss: f32, burst: f32| {
            (s.loss, s.burst) = (loss, burst);
            s.adapt_delay();
            s.target
        };
        // frequent losses in bursts: wait for the packet after one
        assert_eq!(at(0.2, 9.6), 11);
        assert_eq!(at(0.2, 30.0), MAX_BURST_DELAY);
        // short gaps: the delay for the loss
        assert_eq!(at(0.2, 2.0), MAX_DELAY);
        // rare losses: no longer delay for them
        assert_eq!(at(0.03, 9.6), 3);
    }

    #[test]
    fn each_gap_counts_once_in_the_burst_length() {
        let p = tones(40);
        let lost: Vec<usize> = (10..15).chain(25..30).collect();
        let (s, played) = play(&p, &lost);
        assert!(outcomes(&played).contains(&Some(Outcome::Dred)));
        // two gaps of 5 frames: 5, then the larger of 4.5 and 5
        assert_eq!(s.burst, 5.0);
    }

    #[test]
    fn talk_spurt_starts_at_the_delay_or_after_waiting_for_it() {
        let p = tones(2);
        let mut dred_dec = DredDecoder::new().unwrap();
        let mut out = [0f32; FRAME];
        // one packet: waits for the delay (2 frames, 40 ms), not longer
        let t0 = Instant::now();
        let mut s = Stream::new(7, t0).unwrap();
        s.push(0, p[0].clone(), 1, t0);
        assert_eq!(s.queued(), 1);
        assert!(s.pull(ms(t0, 40), &mut dred_dec, &mut out).is_none());
        assert_eq!(
            s.pull(ms(t0, 41), &mut dred_dec, &mut out),
            Some(Outcome::Decoded)
        );
        // two packets: the delay is reached at once
        let mut s = Stream::new(7, t0).unwrap();
        s.push(0, p[0].clone(), 1, t0);
        s.push(1, p[1].clone(), 1, t0);
        assert_eq!(s.pull(t0, &mut dred_dec, &mut out), Some(Outcome::Decoded));
    }

    #[test]
    fn a_backlog_is_trimmed_to_the_delay() {
        let p = tones(9);
        let mut dred_dec = DredDecoder::new().unwrap();
        let mut out = [0f32; FRAME];
        let t0 = Instant::now();
        let fill = |n: usize| {
            let mut s = Stream::new(7, t0).unwrap();
            for (c, p) in p[..n].iter().enumerate() {
                s.push(c as u64, p.clone(), 1, t0);
            }
            s
        };
        // delay + MAX_EXTRA queued: kept
        let mut s = fill(8);
        s.pull(t0, &mut dred_dec, &mut out).unwrap();
        assert_eq!(s.next, Some(1));
        // one more: dropped down to the delay
        let mut s = fill(9);
        s.pull(t0, &mut dred_dec, &mut out).unwrap();
        assert_eq!(s.next, Some(8));
        assert_eq!(s.buf.keys().copied().collect::<Vec<_>>(), [8]);
        // the last packet is kept even when it is longer than the delay
        let long = encode((0..3).map(|i| sine(i * FRAME, 0.3)), 0, true);
        let (mut enc, _) = VoiceEncoder::new().unwrap();
        enc.set_packet_frames(3);
        let mut three = None;
        for i in 0..3 {
            three = enc
                .process(&sine(i * FRAME, 0.3), true, 0)
                .unwrap()
                .map(|(p, _)| p.to_vec());
        }
        let mut s = Stream::new(7, t0).unwrap();
        s.push(20, three.unwrap(), 3, t0);
        s.push(0, long[0].clone(), 1, t0);
        assert_eq!(s.delay(), 2);
        assert_eq!(s.pull(t0, &mut dred_dec, &mut out), Some(Outcome::Decoded));
        assert_eq!(s.next, Some(23));
        assert_eq!(s.queued(), 2, "rest of the 60 ms packet");
    }

    #[test]
    fn loss_average_moves_with_each_frame() {
        let p = tones(3);
        let mut dred_dec = DredDecoder::new().unwrap();
        let mut out = [0f32; FRAME];
        let t0 = Instant::now();
        let mut s = Stream::new(7, t0).unwrap();
        s.push(0, p[0].clone(), 1, t0);
        s.push(2, p[2].clone(), 1, t0);
        // past the first frames
        s.counted = 1000;
        s.loss = 0.5;
        // played
        s.pull(t0, &mut dred_dec, &mut out).unwrap();
        assert!((s.loss - 0.4975).abs() < 1e-6, "{}", s.loss);
        // lost, rebuilt from the next packet
        s.loss = 0.5;
        s.pull(t0, &mut dred_dec, &mut out).unwrap();
        assert!((s.loss - 0.5025).abs() < 1e-6, "{}", s.loss);
        assert_eq!(s.next, Some(2));
        s.pull(t0, &mut dred_dec, &mut out).unwrap();
        // underrun: concealed in place, waiting for frame 3, which is not
        // lost (yet)
        s.loss = 0.5;
        assert_eq!(s.pull(t0, &mut dred_dec, &mut out), Some(Outcome::Underrun));
        assert_eq!(s.loss, 0.5);
        assert_eq!(s.next, Some(3));
    }

    /// What the encoder sends for each frame of `pcm`, `None` when nothing.
    fn sent(pcm: impl IntoIterator<Item = [f32; FRAME]>) -> Vec<Option<Vec<u8>>> {
        let (mut enc, _) = VoiceEncoder::new().unwrap();
        pcm.into_iter()
            .map(|f| enc.process(&f, true, 0).unwrap().map(|p| p.0.to_vec()))
            .collect()
    }

    #[test]
    fn silence_sends_only_its_first_dtx_packet() {
        let talk = |from: usize| (from..from + 25).map(|i| sine(i * FRAME, 0.3));
        let silence = || std::iter::repeat_n([0f32; FRAME], 50);
        let out = sent(talk(0).chain(silence()).chain(talk(75)));
        let dtx = |p: &Option<Vec<u8>>| p.as_ref().is_some_and(|p| is_dtx(p));
        // speech, libopus's hangover, then a DTX packet; in silence, libopus
        // refreshes the comfort noise every 400 ms, and the DTX packet after
        // that refresh is sent too: never two in a row
        let first = out.iter().position(dtx).unwrap();
        assert!((25..40).contains(&first), "{first}");
        let sent: Vec<&Vec<u8>> = out.iter().flatten().collect();
        assert!(sent.windows(2).all(|w| !(is_dtx(w[0]) && is_dtx(w[1]))));
        assert!(out[first + 1..75].iter().flatten().count() <= 6);
        assert!(out[75..].iter().all(Option::is_some));
    }

    #[test]
    fn a_dtx_packet_ends_the_talk_spurt_at_once() {
        let pcm = (0..10)
            .map(|i| sine(i * FRAME, 0.3))
            .chain(std::iter::repeat_n([0f32; FRAME], 20));
        let mut packets: Vec<Vec<u8>> = sent(pcm).into_iter().flatten().collect();
        assert!(is_dtx(packets.last().unwrap()));
        // then nothing for 200 ms
        let n = packets.len();
        packets.resize(n + 10, Vec::new());
        let (s, played) = play(&packets, &(n..n + 10).collect::<Vec<_>>());
        // played to the end, DTX included, then stopped: no concealment
        assert!(!s.playing && s.next.is_none());
        let o = outcomes(&played);
        assert!(!o.contains(&Some(Outcome::Underrun)), "{o:?}");
        assert_eq!(o.iter().flatten().count(), n);
    }

    #[test]
    fn the_first_frames_count_alike() {
        let mut s = Stream::new(7, Instant::now()).unwrap();
        // one lost in four, from the start: the mean
        for i in 0..200 {
            s.count(i % 4 == 0);
        }
        assert!((s.loss - 0.25).abs() < 1e-5, "{}", s.loss);
        // then each frame moves the average by 0.5 %
        s.count(true);
        assert!((s.loss - (0.25 + 0.005 * 0.75)).abs() < 1e-5, "{}", s.loss);
    }

    #[test]
    fn talker_stops_after_250_ms_without_packets() {
        let p = tones(2);
        let mut dred_dec = DredDecoder::new().unwrap();
        let mut out = [0f32; FRAME];
        let last = Instant::now();
        let mut s = Stream::new(7, last).unwrap();
        s.push(0, p[0].clone(), 1, last);
        s.push(1, p[1].clone(), 1, last);
        for _ in 0..2 {
            assert_eq!(
                s.pull(last, &mut dred_dec, &mut out),
                Some(Outcome::Decoded)
            );
        }
        s.loss = 0.2;
        let at = |ms| last + Duration::from_millis(ms);
        assert_eq!(
            s.pull(at(250), &mut dred_dec, &mut out),
            Some(Outcome::Underrun)
        );
        assert!(s.pull(at(251), &mut dred_dec, &mut out).is_none());
        assert!(!s.playing && s.next.is_none());
        assert_eq!(s.target, 6, "delay re-tuned for the loss seen");
    }

    #[test]
    fn quiet_frames_are_skipped_to_cut_the_delay() {
        let p = encode((0..5).map(|i| hiss(i * FRAME)), 0, true);
        let mut dred_dec = DredDecoder::new().unwrap();
        let mut out = [0f32; FRAME];
        let t0 = Instant::now();
        let fill = |n: usize| {
            let mut s = Stream::new(7, t0).unwrap();
            for (c, p) in p[..n].iter().enumerate() {
                s.push(c as u64, p.clone(), 1, t0);
            }
            s
        };
        // 3 frames left after this one: delay + 1, kept
        let mut s = fill(4);
        s.pull(t0, &mut dred_dec, &mut out).unwrap();
        assert!(quiet(&out));
        assert_eq!((s.next, s.skipped), (Some(1), 0));
        // 4 left: one quiet frame skipped
        let mut s = fill(5);
        s.pull(t0, &mut dred_dec, &mut out).unwrap();
        assert_eq!((s.next, s.skipped), (Some(2), 1));
        // never in the middle of a word
        let p = tones(5);
        let mut s = Stream::new(7, t0).unwrap();
        for (c, p) in p.iter().enumerate() {
            s.push(c as u64, p.clone(), 1, t0);
        }
        s.pull(t0, &mut dred_dec, &mut out).unwrap();
        assert_eq!((s.next, s.skipped), (Some(1), 0));
    }

    #[test]
    fn single_loss_is_rebuilt_from_fec() {
        let p = tones(30);
        assert!(!codec::packet_has_lbrr(&p[0]), "nothing before the first");
        assert!(codec::packet_has_lbrr(&p[2]) && codec::packet_has_lbrr(&p[22]));
        let (_, played) = play(&p, &[1]);
        assert_eq!(outcomes(&played)[1], Some(Outcome::Fec));
        // two in a row: DRED for the first, FEC for the second
        let (_, played) = play(&p, &[20, 21]);
        let o = outcomes(&played);
        assert_eq!(
            o[20..22],
            [Some(Outcome::Dred), Some(Outcome::Fec)],
            "{o:?}"
        );
    }

    #[test]
    fn without_fec_a_loss_is_rebuilt_from_dred() {
        let p = encode((0..30).map(|i| sine(i * FRAME, 0.3)), 10, false);
        assert!(p.iter().all(|p| !codec::packet_has_lbrr(p)));
        let (_, played) = play(&p, &[20]);
        let o = outcomes(&played);
        assert_eq!(o[20], Some(Outcome::Dred), "{o:?}");
    }

    /// DRED rebuilds each lost frame from its own point in the history,
    /// with the redundancy of the packet that follows that burst: a loud
    /// burst, then a quiet one ending on a loud frame, each come back at
    /// their own level.
    #[test]
    fn dred_rebuilds_each_frame_of_a_burst() {
        // loud, quiet 40..44, loud from 44 on
        let amp = |i: usize| if (40..44).contains(&i) { 0.01 } else { 0.3 };
        let p = encode((0..60).map(|i| sine(i * FRAME, amp(i))), 10, false);
        let lost = [30, 31, 32, 41, 42, 43, 44];
        let (_, played) = play(&p, &lost);
        for &i in &lost {
            assert_eq!(played[i].0, Some(Outcome::Dred), "frame {i}: {played:?}");
        }
        // levels from the neural decoder vary a little with the CPU: compare
        let loud = played[31].1.min(played[32].1);
        let quiet = played[42].1.max(played[43].1);
        assert!(quiet < 0.06, "quiet burst played loud: {played:?}");
        assert!(loud > 2.0 * quiet, "bursts at the same level: {played:?}");
    }

    // ---- mixer ----

    static TALKERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn counting(n: usize) -> i32 {
        TALKERS.store(n, std::sync::atomic::Ordering::Relaxed);
        7
    }

    #[test]
    fn mixer_sizes_complexity_for_the_new_talker_count() {
        let p = tones(1);
        let mut mixer = Mixer::<u8>::new(counting).unwrap();
        let t0 = Instant::now();
        mixer.push_at(t0, 1, 0, p[0].clone());
        assert_eq!(TALKERS.load(std::sync::atomic::Ordering::Relaxed), 1);
        mixer.push_at(t0, 2, 0, p[0].clone());
        assert_eq!(TALKERS.load(std::sync::atomic::Ordering::Relaxed), 2);
        // not a playable packet: no stream
        mixer.push_at(t0, 3, 0, vec![]);
        assert_eq!(mixer.streams.len(), 2);
    }

    #[test]
    fn mixer_counts_late_packets_and_recoveries() {
        let p = tones(8);
        let t0 = Instant::now();
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        let mut out = [0f32; FRAME];
        for (i, p) in p.iter().enumerate() {
            let now = ms(t0, 20 * i as u64);
            if i != 2 && i != 4 {
                mixer.push_at(now, 1, i as u64, p.clone());
            }
            mixer.mix_at(now, &mut out, false);
        }
        mixer.push_at(ms(t0, 160), 1, 2, p[2].clone());
        let r = mixer.recovered;
        assert_eq!((r.fec, r.dred, r.concealed, r.late), (2, 0, 0, 1), "{r:?}");

        let p = encode((0..30).map(|i| sine(i * FRAME, 0.3)), 10, false);
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        for (i, p) in p.iter().enumerate() {
            let now = ms(t0, 20 * i as u64);
            if i != 20 {
                mixer.push_at(now, 1, i as u64, p.clone());
            }
            mixer.mix_at(now, &mut out, false);
        }
        let r = mixer.recovered;
        assert_eq!((r.fec, r.dred, r.concealed), (0, 1, 0), "{r:?}");
        // nothing more arrives: once the buffer is played out, concealed
        // while waiting
        for i in 30..40 {
            mixer.mix_at(ms(t0, 20 * i), &mut out, false);
        }
        let r = mixer.recovered;
        assert!(r.underruns > 0 && r.concealed == r.underruns, "{r:?}");
    }

    #[test]
    fn mixer_output_and_levels() {
        let p = tones(4);
        let t0 = Instant::now();
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        let mut out = [0f32; FRAME];
        mixer.push_at(t0, 1, 0, p[0].clone());
        // waiting for the delay: the level decays
        mixer.streams.get_mut(&1).unwrap().level = 0.5;
        mixer.mix_at(t0, &mut out, false);
        assert_eq!(mixer.levels().collect::<Vec<_>>(), [(1, 0.3)]);
        assert!(out.iter().all(|&x| x == 0.0));
        mixer.streams.get_mut(&1).unwrap().level = 0.0;
        let mut expected = 0.0;
        for i in 1..4 {
            mixer.push_at(t0, 1, i, p[i as usize].clone());
            mixer.mix_at(t0, &mut out, false);
            assert_eq!(out, mixer.tmp, "under the limiter: the talker as is");
            expected = expected * 0.6 + rms(&out) * 0.4;
            let (_, level) = mixer.levels().next().unwrap();
            assert!((level - expected).abs() < 1e-6, "{level} != {expected}");
        }
        assert!(expected > 0.05);
        // deaf: silence, but the stream still plays
        mixer.mix_at(t0, &mut out, true);
        assert!(out.iter().all(|&x| x == 0.0));
        assert!(mixer.tmp.iter().any(|&x| x != 0.0));
    }

    #[test]
    fn mixer_writes_silence_without_talkers() {
        // the audio callback hands the frame on as is: a stale one would replay
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        let mut out = [1f32; FRAME];
        mixer.mix(&mut out, false);
        assert!(out.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn mixer_forgets_talkers_after_10_s_but_not_their_skips() {
        let p = tones(1);
        let t0 = Instant::now();
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        let mut out = [0f32; FRAME];
        mixer.push_at(t0, 1, 0, p[0].clone());
        mixer.push_at(t0, 2, 0, p[0].clone());
        mixer.streams.get_mut(&1).unwrap().skipped = 3;
        mixer.streams.get_mut(&2).unwrap().skipped = 2;
        mixer.push_at(ms(t0, 1), 2, 1, p[0].clone());
        mixer.mix_at(ms(t0, 9_999), &mut out, false);
        assert_eq!((mixer.streams.len(), mixer.skipped_gone), (2, 0));
        assert_eq!(mixer.recovered.skipped, 5);
        mixer.mix_at(ms(t0, 10_000), &mut out, false);
        assert_eq!((mixer.streams.len(), mixer.skipped_gone), (1, 3));
        mixer.mix_at(ms(t0, 10_000), &mut out, false);
        assert_eq!(mixer.recovered.skipped, 5);
    }

    #[test]
    fn mixer_loss_is_the_worst_recent_talker() {
        let p = tones(1);
        let t0 = Instant::now();
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        assert_eq!(mixer.loss_pct_at(t0), 0);
        mixer.push_at(t0, 1, 0, p[0].clone());
        mixer.push_at(ms(t0, 1_000), 2, 0, p[0].clone());
        mixer.streams.get_mut(&1).unwrap().loss = 0.123;
        mixer.streams.get_mut(&2).unwrap().loss = 0.05;
        assert_eq!(mixer.loss_pct_at(ms(t0, 2_999)), 12);
        // talker 1 not heard for 3 s: no longer counted
        assert_eq!(mixer.loss_pct_at(ms(t0, 3_000)), 5);
        // on the real clock, both were just heard
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        mixer.push(1, 0, p[0].clone());
        mixer.streams.get_mut(&1).unwrap().loss = 0.123;
        assert_eq!(mixer.loss_pct(), 12);
    }
}
