//! Encoder settings from the send budget ([`hearth_proto::rate`]): the
//! budget counts what goes on the wire, so below a few tens of kb/s the
//! packets get longer (40, 60, then 120 ms), which divides the header
//! overhead.

pub use hearth_proto::rate::*;

/// Time worth of audio the local datagram queue may hold.
const QUEUE_BUDGET_MS: u32 = 100;

/// What the encoder should do, and how much the local queue may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tuning {
    /// Opus bitrate, b/s.
    pub bitrate: u32,
    /// 20 ms frames per packet.
    pub frames: u32,
    /// Packet loss measured on our path, percent.
    pub loss_pct: u32,
    /// Bytes the outgoing datagram queue may hold.
    pub max_queued: u32,
}

impl Default for Tuning {
    fn default() -> Self {
        Self::for_budget(MAX_WIRE, 0)
    }
}

impl Tuning {
    /// Split a wire budget into bitrate and packet length: 20 ms packets as
    /// long as they leave 24 kb/s for the voice, then 40 ms down to 16 kb/s,
    /// 60 ms down to 10 kb/s, then 120 ms.
    pub fn for_budget(budget: u32, loss_pct: u32) -> Self {
        let (bitrate, frames) = [(1, 24_000), (2, 16_000), (3, 10_000)]
            .into_iter()
            .find_map(|(frames, min)| {
                let rate = budget.saturating_sub(overhead_bps(frames));
                (rate >= min).then_some((rate, frames))
            })
            .unwrap_or_else(|| {
                let frames = MAX_PACKET_FRAMES as u32;
                (budget.saturating_sub(overhead_bps(frames)), frames)
            });
        Self {
            bitrate: bitrate.clamp(MIN_BITRATE, MAX_BITRATE),
            frames,
            loss_pct,
            max_queued: (budget / 8 * QUEUE_BUDGET_MS / 1000).max(400),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_split() {
        let full = Tuning::for_budget(MAX_WIRE, 0);
        assert_eq!((full.bitrate, full.frames), (MAX_BITRATE, 1));
        let floor = Tuning::for_budget(MIN_WIRE, 0);
        assert_eq!((floor.bitrate, floor.frames), (MIN_BITRATE, 6));
        assert_eq!(MIN_WIRE, 12_333); // fits a 16 kb/s link
        // a 32 kb/s uplink: 40 ms packets do not fit, 60 ms ones do
        let t = Tuning::for_budget(30_000, 0);
        assert_eq!(t.frames, 3);
        assert!(t.bitrate + overhead_bps(3) <= 30_000);
        assert_eq!(Tuning::for_budget(50_000, 0).frames, 2);
        // a severe queue lands on clear wideband speech in 60 ms packets
        let severe = Tuning::for_budget(SEVERE_WIRE, 0);
        assert_eq!((severe.bitrate, severe.frames), (12_000, 3));
        // 10 kb/s in 60 ms packets, the last budget before 120 ms
        let t = Tuning::for_budget(10_000 + overhead_bps(3), 0);
        assert_eq!((t.bitrate, t.frames), (10_000, 3));
        let t = Tuning::for_budget(10_000 + overhead_bps(3) - 1, 0);
        assert_eq!(t.frames, 6);
        assert_eq!(t.bitrate, 10_000 + overhead_bps(3) - 1 - overhead_bps(6));
    }
}
