//! The microphone side: encoder settings, frames to packets.

use super::stream::is_dtx;
use super::{MAX_BITRATE, MAX_OPUS_BYTES, MAX_PACKET_FRAMES, MIN_BITRATE, rms};
use crate::codec::{self, Encoder};
use crate::{FRAME, RATE, ctl};

/// Up to 1 s of Deep Redundancy (in 10 ms units); the encoder spends bits on
/// it according to the expected loss rate.
const DRED_FRAMES_10MS: i32 = 100;

/// Expected-loss hint for the encoder, from the loss seen on the path
/// (doubled: losses come in bursts, and at 30 % libopus spends on DRED even
/// at modest bitrates): never below 5 % so a little FEC is always there for
/// the first lost packet, at most 30 %. At full bitrate it is at least 15 %, the threshold above which
/// libopus 1.6 adds Deep Redundancy: when bits are cheap, a burst of losses
/// (the usual pattern on radio links) is always recoverable.
pub(super) fn loss_hint(loss_pct: u32, bitrate: u32) -> i32 {
    let floor = if bitrate >= 40_000 { 15 } else { 5 };
    (5 + loss_pct.min(100) as i32 * 2).clamp(floor, 30)
}

/// Whether to keep in-band FEC. With it, libopus 1.6 gives Deep Redundancy
/// 70 % of the bitrate above 20 kb/s, too little for any below about
/// 32 kb/s; without it, 80 % above 12 kb/s. Under heavy loss (10 % or more)
/// between 20 and 32 kb/s, FEC goes so that DRED can rebuild the bursts
/// FEC cannot (it only carries the previous frame). Below 20 kb/s neither
/// would leave room for DRED, so FEC stays.
pub(super) fn keep_fec(loss_pct: u32, bitrate: u32) -> bool {
    loss_pct < 10 || !(20_000..32_000).contains(&bitrate)
}

/// Microphone side: 20 ms of mono 48 kHz in, at most one Opus packet out
/// (of 20, 40 or 60 ms, see [`VoiceEncoder::set_packet_frames`]).
pub struct VoiceEncoder {
    pub(super) enc: Encoder,
    pub(super) loss: i32,
    pub(super) loss_pct: u32,
    pub(super) fec: bool,
    pub(super) bitrate: u32,
    pub(super) level: f32,
    /// Frames per packet: current, and requested for the next packet.
    pub(super) per_packet: usize,
    pub(super) want_per_packet: usize,
    pub(super) pending: [f32; MAX_PACKET_FRAMES * FRAME],
    pub(super) filled: usize,
    pub(super) packet: [u8; MAX_OPUS_BYTES],
    /// Whether the last packet was DTX silence.
    pub(super) dtx: bool,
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

    pub(super) fn update_hint(&mut self) {
        let hint = loss_hint(self.loss_pct, self.bitrate);
        if hint != self.loss && self.enc.set(ctl::PACKET_LOSS_PERC, hint).is_ok() {
            self.loss = hint;
        }
        let fec = keep_fec(self.loss_pct, self.bitrate);
        if fec != self.fec && self.enc.set(ctl::INBAND_FEC, i32::from(fec)).is_ok() {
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
