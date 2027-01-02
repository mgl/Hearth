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
        Self::for_budget(MAX_WIRE, 0, 0)
    }
}

impl Tuning {
    /// Split a wire budget into bitrate and packet length: 20 ms packets as
    /// long as they leave 24 kb/s for the voice, then 40 ms down to 16 kb/s,
    /// 60 ms down to 10 kb/s, then 120 ms. `proofs` is what each packet has
    /// besides the usual headers: the bytes that prove to each member of a
    /// group call who sent it.
    pub fn for_budget(budget: u32, loss_pct: u32, proofs: u32) -> Self {
        let overhead_bps = |frames| overhead_bps(frames) + proofs * 8 * 50 / frames;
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

    /// Worth a log line: another packet length, or a step of 4 kb/s or
    /// more (not every tick of a ramp).
    pub fn notable_change(&self, last: &Self) -> bool {
        self.frames != last.frames || self.bitrate.abs_diff(last.bitrate) >= 4_000
    }
}

/// What to send of a voice or a video, when our uplink can take `own` and the
/// others can take `full` of it, those with poor connections `light`: the rate
/// of the version for all, or of the full one and the light one. Two only if
/// there is room for both and it is worth it; `two`: there are two at present,
/// which takes less to go on.
pub fn versions(own: u32, full: u32, light: Option<u32>, two: bool) -> (u32, Option<u32>) {
    let Some(light) = light else {
        return (own.min(full), None);
    };
    let light = light.min(own);
    let rest = full.min(own - light);
    let least = if two { 120 } else { TWO_VERSIONS_PCT };
    if u64::from(rest) * 100 >= u64::from(light) * u64::from(least) {
        (rest, Some(light))
    } else {
        (light.min(full), None)
    }
}

/// A one-way delay relative to the first of the call (`base`), kept
/// positive: the relay's clock and ours have an arbitrary offset. `None`
/// when `d` is a minute or more away from it, a new relay clock after a
/// reconnection, which becomes the base.
pub fn relative_owd(base: &mut Option<u32>, d: u32) -> Option<u32> {
    let rel = d.wrapping_sub(*base.get_or_insert(d)) as i32;
    if rel.unsigned_abs() > 60_000 {
        *base = Some(d);
        return None;
    }
    Some((rel + 10_000).max(0) as u32)
}

/// Whether a new downlink budget is worth telling the relay: a change of
/// 2 kb/s or more, or into or out of no limit.
pub fn worth_reporting(budget: u32, reported: u32) -> bool {
    budget.abs_diff(reported) >= 2_000 || (budget == MAX_WIRE) != (reported == MAX_WIRE)
}

/// Audio concealed over the last second, percent, from the 20 ms frames
/// concealed in it.
pub fn concealed_pct(frames: u64) -> u32 {
    (frames * 20 / 10).min(100) as u32
}

/// The rate media is delivered at, from the received counters sampled
/// every [`TICK`].
#[derive(Default)]
pub struct Delivered(std::collections::VecDeque<(u64, u64)>);

impl Delivered {
    /// Add this tick's (bytes, datagrams) received; the rate over the last
    /// two ticks as it went on the wire (each datagram also carried QUIC
    /// and UDP/IP headers), once there are two.
    pub fn push(&mut self, bytes: u64, datagrams: u64) -> Option<u32> {
        self.0.push_back((bytes, datagrams));
        if self.0.len() > 3 {
            self.0.pop_front();
        }
        let (a, b) = (self.0.front()?, self.0.back()?);
        if self.0.len() < 3 {
            return None;
        }
        let bytes =
            b.0.saturating_sub(a.0) + b.1.saturating_sub(a.1) * u64::from(TRANSPORT_OVERHEAD_BYTES);
        Some((bytes as f64 * 8.0 / (2.0 * TICK.as_secs_f64())) as u32)
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_versions_when_our_uplink_has_room_and_it_is_worth_it() {
        // nobody needs a light one: what we and the others can take
        assert_eq!(versions(900, 500, None, false), (500, None));
        assert_eq!(versions(300, 500, None, true), (300, None));
        // the light one first, the full one has the rest
        assert_eq!(versions(900, 800, Some(200), false), (700, Some(200)));
        assert_eq!(versions(2000, 800, Some(200), false), (800, Some(200)));
        // worth it from one and a half times the light one
        assert_eq!(versions(500, 800, Some(200), false), (300, Some(200)));
        assert_eq!(versions(499, 800, Some(200), false), (200, None));
        assert_eq!(versions(900, 299, Some(200), false), (200, None));
        // and a little less to go on
        assert_eq!(versions(440, 800, Some(200), true), (240, Some(200)));
        assert_eq!(versions(439, 800, Some(200), true), (200, None));
        // an uplink below the light one: one version, as it can
        assert_eq!(versions(150, 800, Some(200), false), (150, None));
        assert_eq!(versions(150, 100, Some(200), true), (100, None));
    }

    #[test]
    fn proofs_are_paid_from_the_same_budget() {
        // four others, 16 bytes per packet
        let (alone, five) = (
            Tuning::for_budget(MAX_WIRE, 0, 0),
            Tuning::for_budget(MAX_WIRE, 0, 16),
        );
        assert_eq!((alone.bitrate, alone.frames), (MAX_BITRATE, 1));
        assert_eq!((five.bitrate, five.frames), (MAX_BITRATE - 6400, 1));
        // a full room: longer packets rather than a poorer voice
        let full = Tuning::for_budget(MAX_WIRE, 0, 124);
        assert_eq!((full.bitrate, full.frames), (42_200, 2));
    }

    #[test]
    fn notable_tuning_changes() {
        let t = Tuning::for_budget(MAX_WIRE, 0, 0);
        assert!(!t.notable_change(&t));
        let step = |d: i64| Tuning {
            bitrate: (i64::from(t.bitrate) + d) as u32,
            ..t
        };
        assert!(!step(3_999).notable_change(&t));
        assert!(step(4_000).notable_change(&t));
        assert!(step(-4_000).notable_change(&t));
        assert!(Tuning { frames: 2, ..t }.notable_change(&t));
    }

    #[test]
    fn one_way_delays_are_relative_to_the_first_and_restart_on_a_new_clock() {
        let mut base = None;
        assert_eq!(relative_owd(&mut base, 5_000), Some(10_000));
        assert_eq!(base, Some(5_000));
        assert_eq!(relative_owd(&mut base, 5_030), Some(10_030));
        // earlier than the first: still positive, down to zero
        assert_eq!(relative_owd(&mut base, 4_000), Some(9_000));
        assert_eq!(
            relative_owd(&mut base, 5_000u32.wrapping_sub(20_000)),
            Some(0)
        );
        // a minute away, either way, is a new clock
        assert_eq!(relative_owd(&mut base, 65_000), Some(70_000));
        assert_eq!(relative_owd(&mut base, 65_001), None);
        assert_eq!(base, Some(65_001));
        assert_eq!(relative_owd(&mut base, 65_001), Some(10_000));
        assert_eq!(relative_owd(&mut base, 65_001 - 60_001), None);
        assert_eq!(base, Some(5_000));
    }

    #[test]
    fn downlink_budgets_are_reported_on_steps_of_2_kbps_and_around_no_limit() {
        assert!(!worth_reporting(50_000, 51_999));
        assert!(worth_reporting(50_000, 52_000));
        assert!(worth_reporting(52_000, 50_000));
        assert!(worth_reporting(MAX_WIRE, MAX_WIRE - 1));
        assert!(worth_reporting(MAX_WIRE - 1, MAX_WIRE));
        assert!(!worth_reporting(MAX_WIRE, MAX_WIRE));
    }

    #[test]
    fn concealment_is_a_share_of_the_second() {
        assert_eq!(concealed_pct(0), 0);
        assert_eq!(concealed_pct(1), 2);
        assert_eq!(concealed_pct(25), 50);
        assert_eq!(concealed_pct(50), 100);
        assert_eq!(concealed_pct(80), 100);
    }

    #[test]
    fn delivered_rate_over_the_last_two_ticks_counts_headers() {
        let mut d = Delivered::default();
        let per = u64::from(TRANSPORT_OVERHEAD_BYTES);
        assert_eq!(d.push(1_000, 10), None);
        assert_eq!(d.push(2_000, 20), None);
        // 2 000 bytes and 20 datagrams in two ticks
        let secs = 2.0 * TICK.as_secs_f64();
        let want = |bytes: u64| Some((bytes as f64 * 8.0 / secs) as u32);
        assert_eq!(d.push(3_000, 30), want(2_000 + 20 * per));
        // the oldest leaves the window
        assert_eq!(d.push(3_000, 30), want(1_000 + 10 * per));
        assert_eq!(d.push(3_000, 30), want(0));
        d.clear();
        assert_eq!(d.push(9_000, 90), None);
    }

    #[test]
    fn budget_split() {
        let full = Tuning::for_budget(MAX_WIRE, 0, 0);
        assert_eq!((full.bitrate, full.frames), (MAX_BITRATE, 1));
        let floor = Tuning::for_budget(MIN_WIRE, 0, 0);
        assert_eq!((floor.bitrate, floor.frames), (MIN_BITRATE, 6));
        assert_eq!(MIN_WIRE, 12_333); // fits a 16 kb/s link
        // a 32 kb/s uplink: 40 ms packets do not fit, 60 ms ones do
        let t = Tuning::for_budget(30_000, 0, 0);
        assert_eq!(t.frames, 3);
        assert!(t.bitrate + overhead_bps(3) <= 30_000);
        assert_eq!(Tuning::for_budget(50_000, 0, 0).frames, 2);
        // a severe queue lands on clear wideband speech in 60 ms packets
        let severe = Tuning::for_budget(SEVERE_WIRE, 0, 0);
        assert_eq!((severe.bitrate, severe.frames), (12_000, 3));
        // 10 kb/s in 60 ms packets, the last budget before 120 ms
        let t = Tuning::for_budget(10_000 + overhead_bps(3), 0, 0);
        assert_eq!((t.bitrate, t.frames), (10_000, 3));
        let t = Tuning::for_budget(10_000 + overhead_bps(3) - 1, 0, 0);
        assert_eq!(t.frames, 6);
        assert_eq!(t.bitrate, 10_000 + overhead_bps(3) - 1 - overhead_bps(6));
        // 100 ms of the budget may wait to be sent, or one packet at least
        assert_eq!(Tuning::for_budget(80_000, 0, 0).max_queued, 1000);
        assert_eq!(Tuning::for_budget(MIN_WIRE, 0, 0).max_queued, 400);
    }
}
