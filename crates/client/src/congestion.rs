//! Send-rate adaptation for voice.
//!
//! A congested uplink (a mobile network's buffer, a saturated Wi-Fi) does
//! not drop packets at first: it queues them, and seconds of delay build up
//! before any loss. The signal to act on is the round-trip time rising above
//! the path's minimum. On that signal the send budget backs off
//! multiplicatively, or straight to the floor when the queue is already
//! large. Once the path is quiet again, it climbs back additively. The
//! budget counts what goes on the wire, headers included: each datagram
//! carries about 95 bytes besides the Opus payload. Below a few tens of kb/s
//! the packets get longer (40, then 60 ms), which divides that overhead.
//!
//! Inputs are polled every [`TICK`] during a call:
//! - the transport's RTT (QUIC's on the desktop, a ping over the control
//!   stream in the browser);
//! - its packet loss, which sizes the encoder's redundancy;
//! - datagrams refused because the local queue already held its budget.

use crate::rt::Instant;

/// The encoder's range (`hearth_voice::pipeline`, which this crate links
/// only with an audio backend; checked equal by a test).
pub const MAX_BITRATE: u32 = 48_000;
pub const MIN_BITRATE: u32 = 12_000;
pub const MAX_PACKET_FRAMES: usize = 3;
use std::collections::VecDeque;
use std::time::Duration;

pub const TICK: Duration = Duration::from_millis(250);

/// Bytes per datagram besides the Opus payload: media header (21) and
/// authentication tag (16), QUIC short header, datagram frame and tag
/// (about 30), UDP/IPv4 (28).
pub const OVERHEAD_BYTES: u32 = 95;

/// Header cost in b/s at one packet per `frames` × 20 ms.
pub const fn overhead_bps(frames: u32) -> u32 {
    OVERHEAD_BYTES * 8 * 50 / frames
}

/// Wire budget range: full quality at 20 ms packets, and the floor bitrate in
/// the longest packets.
pub const MAX_WIRE: u32 = MAX_BITRATE + overhead_bps(1);
pub const MIN_WIRE: u32 = MIN_BITRATE + overhead_bps(MAX_PACKET_FRAMES as u32);
/// Where a call on an unknown path starts: 24 kb/s voice in 20 ms packets,
/// already very good wideband speech, reaching full quality within about
/// 8 s on a path that has the room, without first flooding one that has not.
pub const START_WIRE: u32 = 24_000 + overhead_bps(1);

/// Queuing delay (RTT above the minimum) that means congestion, that means
/// the queue is already long (drop to the floor), and under which the rate
/// may grow again.
const QUEUE_HIGH_MS: u32 = 100;
const QUEUE_SEVERE_MS: u32 = 400;
const QUEUE_LOW_MS: u32 = 50;
/// Window of the minimum RTT: long enough to see through a standing queue,
/// short enough to follow a move to a slower path (Wi-Fi to cellular).
const MIN_RTT_WINDOW: Duration = Duration::from_secs(30);
/// Spacing of decreases (the RTT needs time to reflect the previous one) and
/// quiet time after a decrease before increasing again.
const DOWN_EVERY: Duration = Duration::from_secs(1);
const HOLD: Duration = Duration::from_secs(2);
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
    /// then 60 ms.
    pub fn for_budget(budget: u32, loss_pct: u32) -> Self {
        let (bitrate, frames) = [(1, 24_000), (2, 16_000)]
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

/// Transport counters, cumulative.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub rtt_ms: Option<u32>,
    pub sent_packets: u64,
    pub lost_packets: u64,
    /// Media datagrams refused by the local queue.
    pub drops: u64,
    /// Media datagrams sent.
    pub media_sent: u64,
}

pub struct RateControl {
    budget: u32,
    rtts: VecDeque<(Instant, u32)>,
    /// When the budget was last lowered, and the RTT then.
    last_down: Option<(Instant, u32)>,
    last_tick: Option<Instant>,
    prev: Option<Sample>,
    /// Packets sent and lost since the loss average was last updated.
    window: (u64, u64),
    /// Moving average of the path's loss, fraction.
    loss: f32,
}

impl Default for RateControl {
    fn default() -> Self {
        Self {
            budget: START_WIRE,
            rtts: VecDeque::new(),
            last_down: None,
            last_tick: None,
            prev: None,
            window: (0, 0),
            loss: 0.0,
        }
    }
}

impl RateControl {
    /// Between calls: counters restart, what was learnt about the path (the
    /// budget, the minimum RTT) is kept for the next call.
    pub fn pause(&mut self) {
        self.prev = None;
        self.last_tick = None;
    }

    #[cfg(test)]
    fn budget(&self) -> u32 {
        self.budget
    }

    /// Outside calls: learn the path's minimum RTT, so that a call starting
    /// on an already congested path sees the queue for what it is.
    pub fn observe(&mut self, now: Instant, rtt_ms: Option<u32>) {
        if let Some(rtt) = rtt_ms {
            self.push_rtt(now, rtt);
        }
    }

    /// Record an RTT sample; returns the queuing delay it shows.
    fn push_rtt(&mut self, now: Instant, rtt: u32) -> u32 {
        while self
            .rtts
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > MIN_RTT_WINDOW)
        {
            self.rtts.pop_front();
        }
        self.rtts.push_back((now, rtt));
        let base = self.rtts.iter().map(|(_, r)| *r).min().unwrap_or(rtt);
        rtt.saturating_sub(base)
    }

    pub fn update(&mut self, now: Instant, s: Sample) -> Tuning {
        let prev = self.prev.replace(s).unwrap_or(s);
        let dt = self
            .last_tick
            .replace(now)
            .map_or(Duration::ZERO, |t| now.duration_since(t).min(2 * TICK));
        self.window.0 += s.sent_packets.saturating_sub(prev.sent_packets);
        self.window.1 += s.lost_packets.saturating_sub(prev.lost_packets);
        if self.window.0 >= 20 {
            let (sent, lost) = std::mem::take(&mut self.window);
            self.loss = self.loss * 0.7 + 0.3 * (lost as f32 / sent as f32).min(1.0);
        }
        let queue_ms = s.rtt_ms.map_or(0, |rtt| self.push_rtt(now, rtt));
        let rtt = s.rtt_ms.unwrap_or(0);
        let refused = s.drops > prev.drops;
        if refused || queue_ms > QUEUE_HIGH_MS {
            // lower again once the previous decrease had time to show, or
            // at once if the queue is still growing fast
            let due = self.last_down.is_none_or(|(t, at)| {
                now.duration_since(t) >= DOWN_EVERY || rtt > at + QUEUE_HIGH_MS / 2
            });
            if due {
                self.budget = if queue_ms > QUEUE_SEVERE_MS {
                    MIN_WIRE
                } else {
                    self.budget / 4 * 3
                };
                self.last_down = Some((now, rtt));
            }
        } else if queue_ms < QUEUE_LOW_MS
            && s.media_sent > prev.media_sent
            && self
                .last_down
                .is_none_or(|(t, _)| now.duration_since(t) >= HOLD)
        {
            // +5 % (at least 2 kb/s) per second, only while sending: the
            // rate is never raised on a path it has not been tried on
            let step = (self.budget / 20).max(2_000) as f32 * dt.as_secs_f32();
            self.budget = self.budget.saturating_add(step as u32);
        }
        self.budget = self.budget.clamp(MIN_WIRE, MAX_WIRE);
        Tuning::for_budget(self.budget, (self.loss * 100.0).round() as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sim {
        rc: RateControl,
        now: Instant,
        s: Sample,
    }

    impl Sim {
        fn new() -> Self {
            Self {
                rc: RateControl::default(),
                now: Instant::now(),
                s: Sample::default(),
            }
        }
        fn tick(&mut self, rtt: u32) -> Tuning {
            self.now += TICK;
            self.s.rtt_ms = Some(rtt);
            self.s.sent_packets += 25;
            self.s.media_sent += 25;
            self.rc.update(self.now, self.s)
        }
        /// `secs` seconds of ticks at a steady RTT.
        fn run(&mut self, secs: f32, rtt: u32) -> Tuning {
            let mut t = Tuning::default();
            for _ in 0..(secs / TICK.as_secs_f32()).round() as usize {
                t = self.tick(rtt);
            }
            t
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn same_range_as_the_encoder() {
        use hearth_voice::pipeline as p;
        assert_eq!(
            (MAX_BITRATE, MIN_BITRATE, MAX_PACKET_FRAMES),
            (p::MAX_BITRATE, p::MIN_BITRATE, p::MAX_PACKET_FRAMES)
        );
    }

    #[test]
    fn budget_split() {
        let full = Tuning::for_budget(MAX_WIRE, 0);
        assert_eq!((full.bitrate, full.frames), (MAX_BITRATE, 1));
        let floor = Tuning::for_budget(MIN_WIRE, 0);
        assert_eq!((floor.bitrate, floor.frames), (MIN_BITRATE, 3));
        // a 32 kb/s uplink: 40 ms packets do not fit, 60 ms ones do
        let t = Tuning::for_budget(30_000, 0);
        assert_eq!(t.frames, 3);
        assert!(t.bitrate + overhead_bps(3) <= 30_000);
        assert_eq!(Tuning::for_budget(50_000, 0).frames, 2);
    }

    #[test]
    fn reaches_and_keeps_full_rate_on_a_quiet_path() {
        let mut sim = Sim::new();
        let t = sim.tick(40);
        assert_eq!((t.bitrate, t.frames), (24_000, 1));
        sim.run(10.0, 40);
        for i in 0..100 {
            let t = sim.tick(40 + (i % 3) * 10); // 20 ms of jitter
            assert_eq!(t.bitrate, MAX_BITRATE, "tick {i}");
        }
    }

    #[test]
    fn backs_off_on_queuing_then_recovers() {
        let mut sim = Sim::new();
        sim.run(10.0, 40);
        assert_eq!(sim.rc.budget(), MAX_WIRE);
        // 150 ms of queuing: -25 % per second, faster only while the queue
        // keeps growing
        let t1 = sim.tick(190);
        assert_eq!(sim.rc.budget(), MAX_WIRE / 4 * 3);
        let t2 = sim.run(0.75, 200);
        assert_eq!(t1, t2);
        sim.tick(190);
        assert_eq!(sim.rc.budget(), MAX_WIRE / 4 * 3 / 4 * 3);
        sim.tick(300); // growing: no wait
        assert!(sim.rc.budget() < MAX_WIRE / 2);
        // a long queue: straight to the floor
        sim.tick(40 + QUEUE_SEVERE_MS + 50);
        assert_eq!(sim.rc.budget(), MIN_WIRE);
        // quiet again: held for 2 s, then back to full rate within 30 s
        sim.run(1.75, 40);
        assert_eq!(sim.rc.budget(), MIN_WIRE);
        sim.run(30.0, 40);
        assert_eq!(sim.rc.budget(), MAX_WIRE);
    }

    #[test]
    fn refused_datagrams_count_as_congestion() {
        let mut sim = Sim::new();
        sim.tick(40);
        sim.s.drops += 3;
        sim.tick(40);
        assert!(sim.rc.budget() < START_WIRE);
    }

    #[test]
    fn measures_path_loss() {
        let mut sim = Sim::new();
        for _ in 0..20 {
            sim.s.lost_packets += 2; // 2 of 25: 8 %
            sim.tick(40);
        }
        assert_eq!(sim.tick(40).loss_pct, 6); // decaying after the last loss
        // a few packets per tick (60 ms packets) still count
        let mut sim = Sim::new();
        for _ in 0..20 {
            sim.now += TICK;
            sim.s.sent_packets += 8;
            sim.s.lost_packets += 1;
            sim.rc.update(sim.now, sim.s);
        }
        assert_eq!(sim.rc.update(sim.now, sim.s).loss_pct, 11); // 1 in 8, averaged
    }

    #[test]
    fn minimum_rtt_learnt_between_calls() {
        let mut sim = Sim::new();
        for _ in 0..10 {
            sim.now += TICK;
            sim.rc.observe(sim.now, Some(40));
        }
        // the call starts on a path whose queue is already 300 ms deep
        sim.tick(340);
        assert!(sim.rc.budget() < START_WIRE);
    }

    #[test]
    fn follows_a_slower_path_after_the_window() {
        let mut sim = Sim::new();
        sim.tick(20);
        // moved to a path with 200 ms more RTT: congested at first, then
        // that RTT becomes the new minimum
        sim.run(30.0, 220);
        assert_eq!(sim.rc.budget(), MIN_WIRE);
        sim.run(30.0, 220);
        assert_eq!(sim.rc.budget(), MAX_WIRE);
    }
}
