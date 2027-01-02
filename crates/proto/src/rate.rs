//! Send-rate control for voice, shared by the clients (their own uplink)
//! and the relay (each member's downlink, see `ServerMsg::RateCap`).
//!
//! A congested uplink (a mobile network's buffer, a saturated Wi-Fi) does
//! not drop packets at first: it queues them, and seconds of delay build up
//! before any loss. The signal to act on is the round-trip time rising above
//! the path's minimum. On that signal the send budget backs off
//! multiplicatively, or straight to a low rate when the queue is already
//! large. Once the path is quiet again, it climbs back additively. The
//! budget counts what goes on the wire, headers included: each datagram
//! carries about 95 bytes besides the Opus payload. Below a few tens of kb/s
//! the packets get longer (40, 60, then 120 ms), which divides that overhead.
//!
//! Inputs are polled every [`TICK`] during a call:
//! - the transport's RTT (QUIC's on the desktop and the relay, a ping over
//!   the control stream in the browser);
//! - its packet loss, which sizes the encoder's redundancy;
//! - datagrams refused because the send queue already held its budget.

use std::collections::VecDeque;
use std::time::Duration;
use web_time::Instant;

/// Opus bitrate range. 48 kb/s is transparent for voice; 12 kb/s is still
/// clear wideband speech. Below that, down to 6 kb/s in 120 ms packets, is a
/// lifeline for narrow links (2G, a cell at its edge): narrowband speech that
/// fits in about 12 kb/s on the wire.
pub const MAX_BITRATE: u32 = 48_000;
pub const MIN_BITRATE: u32 = 6_000;
/// Longest packet: 120 ms (six 20 ms frames).
pub const MAX_PACKET_FRAMES: usize = 6;

pub const TICK: Duration = Duration::from_millis(250);

/// Bytes per datagram besides the Opus payload: media header (21) and
/// authentication tag (16), QUIC short header, datagram frame and tag
/// (about 30), UDP/IPv4 (28).
pub const OVERHEAD_BYTES: u32 = 95;

/// Of [`OVERHEAD_BYTES`], what a receiver does not see in the datagram it
/// gets: QUIC (about 30) and UDP/IPv4 (28).
pub const TRANSPORT_OVERHEAD_BYTES: u32 = 58;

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
/// Range of a member's video, b/s on the wire. Under the minimum it is not
/// worth its cost to the voice, and stops.
pub const MIN_VIDEO: u32 = 100_000;
pub const MAX_VIDEO: u32 = 4_000_000;
/// What a member takes who hears a screen and does not look at it: less than
/// any video.
pub const SOUND_ONLY: u32 = 64_000;
/// Where a video starts, once voice has all it can use.
pub const START_VIDEO: u32 = 250_000;
/// Two versions are worth it when the full one has at least this many times the
/// rate of the light one: a percentage.
pub const TWO_VERSIONS_PCT: u32 = 150;
/// A room of more members than this is a crowd: the relay forwards the voices
/// of those who talk only, not the faint sound of every open microphone, and
/// [`VOICES`] of them at once.
pub const CROWD: usize = 8;
/// Most voices heard at once in a crowd: who has talked for the longest, and
/// the last ones who started. More at once are not understood anyway.
pub const VOICES: usize = 3;

/// What a video shown `height` pixels high is worth, b/s: the rate from which
/// its sender would make it larger than that, which nobody would see
/// ([`ClientMsg::VideoSizes`](crate::ClientMsg::VideoSizes)). 0 when it is not
/// shown, [`MAX_VIDEO`] when nothing is too much.
pub const fn worth(height: u16) -> u32 {
    match height {
        0 => 0,
        // 320 x 180
        1..=220 => 170_000,
        // 640 x 360
        221..=420 => 440_000,
        // 960 x 540
        421..=620 => 880_000,
        _ => MAX_VIDEO,
    }
}

/// Most a member sends: voice and video.
pub const MAX_CALL: u32 = MAX_WIRE + MAX_VIDEO;
/// Most a member receives: what it says it can take is no more.
pub const MAX_DOWNLINK: u32 = crate::MAX_ROOM_SIZE as u32 * MAX_WIRE + 2 * MAX_VIDEO;
/// Where a long queue drops the budget at once: 12 kb/s in 60 ms packets,
/// still clear wideband speech. The lifeline below is only reached step by
/// step, on a link that stays congested, so a passing queue on an ordinary
/// link does not cost seconds of narrowband voice.
pub const SEVERE_WIRE: u32 = 12_000 + overhead_bps(3);

/// Queuing delay (RTT above the minimum) that means congestion, that means
/// the queue is already long (drop to [`SEVERE_WIRE`]), and under which the rate
/// may grow again.
const QUEUE_HIGH_MS: u32 = 100;
const QUEUE_SEVERE_MS: u32 = 400;
const QUEUE_LOW_MS: u32 = 50;
/// Window of the minimum RTT: long enough to see through a standing queue,
/// short enough to follow a move to a slower path (Wi-Fi to cellular).
const MIN_RTT_WINDOW: Duration = Duration::from_secs(30);
/// While a controller is young, the minimum of its RTT samples may still be
/// inflated (a connection set up through the very queue to measure, a
/// smoothed RTT still converging). The base is then at most the transport's
/// own minimum RTT, measured since the connection opened, for as long as one
/// of our samples would count ([`MIN_RTT_WINDOW`]): what a new contact takes
/// can fill a narrow uplink until the call starts. Without such a minimum, it
/// is at most [`PRIOR_BASE_MS`] for the first [`PRIOR_PERIOD`], above what any
/// terrestrial path needs (a geostationary satellite path is then held at a
/// low rate for that time only).
const PRIOR_BASE_MS: u32 = 200;
const PRIOR_PERIOD: Duration = Duration::from_secs(10);
/// Spacing of decreases (the RTT needs time to reflect the previous one) and
/// quiet time after a decrease before increasing again.
const DOWN_EVERY: Duration = Duration::from_secs(1);
const HOLD: Duration = Duration::from_secs(2);
/// A video goes back to the budget that filled a queue after this long.
const TRY_AGAIN: Duration = Duration::from_secs(30);
/// The smallest budget that keeps a video beside a voice.
const MIN_WITH_VIDEO: u32 = MAX_WIRE + MIN_VIDEO;
/// A first queue that is gone this soon was not ours: we send almost as much
/// as before. What a new contact takes, or a file, can leave one when a call
/// starts, on a path with all the room for a video.
const PASSING: Duration = Duration::from_millis(1500);
/// A path that could not take video is not tried again before this long,
/// doubled each time up to the second one: each try costs the voice a queue.
const VIDEO_RETRY: Duration = Duration::from_secs(5);
const VIDEO_RETRY_MAX: Duration = Duration::from_secs(80);
/// A video that lasted this long shows that the path takes it.
const VIDEO_PROVEN: Duration = Duration::from_secs(30);
/// Transport counters, cumulative.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub rtt_ms: Option<u32>,
    /// The transport's own minimum RTT, if it keeps one.
    pub min_rtt_ms: Option<u32>,
    pub sent_packets: u64,
    pub lost_packets: u64,
    /// Media datagrams refused by the send queue.
    pub drops: u64,
    /// Media datagrams sent.
    pub media_sent: u64,
    /// Rate at which the measured path delivered to us lately (wire b/s),
    /// when we are its receiving end: while a queue builds, that is the
    /// bottleneck's capacity.
    pub delivered_bps: Option<u32>,
    /// What we sent lately (wire b/s), with a video: a budget far above it
    /// was not tried, and says nothing about the path.
    pub sent_bps: Option<u32>,
}

pub struct RateControl {
    budget: u32,
    /// [`MAX_WIRE`] for a voice alone, more with others or with video.
    max: u32,
    voices: u32,
    video: bool,
    /// With video, the budget that last proved too high: close to it, the
    /// climb is slow.
    ceiling: Option<u32>,
    /// Somewhat below the budget that a queue last came at with a video, and
    /// when.
    too_much: Option<(u32, Instant)>,
    /// When the video last (re)started, and how long to wait before the next
    /// try if it fails.
    video_since: Option<Instant>,
    video_retry: Duration,
    video_not_before: Option<Instant>,
    rtts: VecDeque<(Instant, u32)>,
    /// First RTT sample.
    born: Option<Instant>,
    /// Whether the young-controller prior applies (round-trip times; a
    /// one-way delay has an arbitrary offset).
    prior: bool,
    /// Queuing delay seen at the last sample, ms.
    queue_ms: u32,
    /// When the budget was last lowered, and the RTT then.
    last_down: Option<(Instant, u32)>,
    /// When it was first lowered for the queue that is there.
    queue_from: Option<Instant>,
    /// Whether a video was kept then, though little was delivered.
    kept: bool,
    /// What was delivered then, with a video.
    first: Option<u32>,
    /// Whether that was the only time, for a queue that is or was
    /// [`PASSING`]: it says nothing of the path.
    passing: bool,
    last_tick: Option<Instant>,
    prev: Option<Sample>,
    loss: LossMeter,
}

/// Packet loss on a path: a moving average over windows of at least 20
/// packets sent. The first window is taken as it is: averaged with an
/// assumed zero, a call on a lossy path would start with its loss
/// underestimated, and its redundancy too low, for seconds.
#[derive(Default)]
pub struct LossMeter {
    /// Packets sent and lost since the average was last updated.
    window: (u64, u64),
    /// Moving average, fraction; `None` before the first window.
    loss: Option<f32>,
}

impl LossMeter {
    /// Count `sent` more packets, `lost` of which were lost.
    pub fn add(&mut self, sent: u64, lost: u64) {
        self.window.0 += sent;
        self.window.1 += lost;
        if self.window.0 >= 20 {
            let (sent, lost) = std::mem::take(&mut self.window);
            let now = (lost as f32 / sent as f32).min(1.0);
            self.loss = Some(self.loss.map_or(now, |avg| avg * 0.7 + 0.3 * now));
        }
    }

    /// The average, percent.
    pub fn pct(&self) -> u32 {
        (self.loss.unwrap_or(0.0) * 100.0).round() as u32
    }
}

impl RateControl {
    /// A controller whose budget starts at `start` (wire b/s).
    pub fn new(start: u32) -> Self {
        Self {
            budget: start.clamp(MIN_WIRE, MAX_WIRE),
            max: MAX_WIRE,
            voices: 1,
            video: false,
            ceiling: None,
            too_much: None,
            video_since: None,
            video_retry: VIDEO_RETRY,
            video_not_before: None,
            rtts: VecDeque::new(),
            born: None,
            prior: true,
            queue_ms: 0,
            last_down: None,
            queue_from: None,
            kept: false,
            first: None,
            passing: false,
            last_tick: None,
            prev: None,
            loss: LossMeter::default(),
        }
    }

    /// Between calls: counters restart, what was learnt about the path (the
    /// budget, the minimum RTT) is kept for the next call.
    pub fn pause(&mut self) {
        self.prev = None;
        self.last_tick = None;
    }

    /// A controller fed with one-way delays (any offset) rather than RTTs.
    pub fn one_way(start: u32) -> Self {
        Self {
            prior: false,
            ..Self::new(start)
        }
    }

    /// Allow for video in the budget, or no longer. Our own budget
    /// ([`Self::new`]) still has to climb there; a downlink nothing limits
    /// ([`Self::one_way`]) stays without limit.
    pub fn set_video(&mut self, on: bool) {
        self.video = on;
        self.allow();
        if !on {
            self.ceiling = None;
            self.too_much = None;
            self.video_since = None;
        }
    }

    /// How many talk to us at once: a downlink has to take all of them.
    pub fn set_voices(&mut self, n: u32) {
        self.voices = n.clamp(1, crate::MAX_ROOM_SIZE as u32);
        self.allow();
    }

    fn allow(&mut self) {
        let max = self.voices * MAX_WIRE + if self.video { MAX_VIDEO } else { 0 };
        if !self.prior && self.budget == self.max {
            self.budget = max;
        }
        self.max = max;
        self.budget = self.budget.min(max);
    }

    /// Whether nothing was found to limit the path.
    pub fn unlimited(&self) -> bool {
        self.budget == self.max
    }

    /// Queuing delay (delay above its minimum) at the last sample, ms.
    pub fn queue_ms(&self) -> u32 {
        self.queue_ms
    }

    /// Current wire budget, b/s.
    pub fn budget(&self) -> u32 {
        self.budget
    }

    /// Packet loss measured on the path, percent (moving average).
    pub fn loss_pct(&self) -> u32 {
        self.loss.pct()
    }

    /// Outside calls: learn the path's minimum RTT, so that a call starting
    /// on an already congested path sees the queue for what it is.
    pub fn observe(&mut self, now: Instant, rtt_ms: Option<u32>) {
        if let Some(rtt) = rtt_ms {
            self.push_rtt(now, rtt, None);
        }
    }

    /// Record an RTT sample; returns the queuing delay it shows.
    fn push_rtt(&mut self, now: Instant, rtt: u32, min_rtt: Option<u32>) -> u32 {
        while self
            .rtts
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > MIN_RTT_WINDOW)
        {
            self.rtts.pop_front();
        }
        self.rtts.push_back((now, rtt));
        let mut base = self.rtts.iter().map(|(_, r)| *r).min().unwrap_or(rtt);
        let born = *self.born.get_or_insert(now);
        let (prior, period) = match min_rtt {
            Some(min) => (min, MIN_RTT_WINDOW),
            None => (PRIOR_BASE_MS, PRIOR_PERIOD),
        };
        if self.prior && now.duration_since(born) < period {
            base = base.min(prior);
        }
        rtt.saturating_sub(base)
    }

    /// One tick's sample; returns the new wire budget, b/s.
    pub fn update(&mut self, now: Instant, s: Sample) -> u32 {
        let prev = self.prev.replace(s).unwrap_or(s);
        let dt = self
            .last_tick
            .replace(now)
            .map_or(Duration::ZERO, |t| now.duration_since(t).min(2 * TICK));
        self.loss.add(
            s.sent_packets.saturating_sub(prev.sent_packets),
            s.lost_packets.saturating_sub(prev.lost_packets),
        );
        let queue_ms = s
            .rtt_ms
            .map_or(0, |rtt| self.push_rtt(now, rtt, s.min_rtt_ms));
        self.queue_ms = queue_ms;
        self.passing &= queue_ms < QUEUE_LOW_MS
            || self
                .last_down
                .is_some_and(|(t, _)| now.duration_since(t) <= PASSING);
        let rtt = s.rtt_ms.unwrap_or(0);
        let refused = s.drops > prev.drops;
        if refused || queue_ms > QUEUE_HIGH_MS {
            // lower again once the previous decrease had time to show, or
            // at once if the queue is still growing fast, or if a video was
            // kept on the first sign of it
            let due = self.kept
                || self.last_down.is_none_or(|(t, at)| {
                    now.duration_since(t) >= DOWN_EVERY || rtt > at + QUEUE_HIGH_MS / 2
                });
            if due {
                // below what the bottleneck delivers, so the queue drains,
                // in one step when that rate is known
                // in the same queue, the senders slow down before it is
                // gone: what came at first was the bottleneck's rate. Not for
                // long: that first measure may hold what came before the
                // queue, and a queue that lasts shows the rate by itself
                let same = (self.last_down).is_some_and(|(t, _)| now.duration_since(t) < HOLD);
                let from = *self.queue_from.insert(match self.queue_from {
                    Some(from) if same => from,
                    _ => now,
                });
                let fresh = now.duration_since(from) < HOLD;
                if !same {
                    // of this queue, not of one before
                    self.first = s.delivered_bps;
                }
                let first = self.first.filter(|_| same && fresh && self.video);
                let rate = s.delivered_bps.map(|d| d.max(first.unwrap_or(0)));
                if self.video && !same {
                    // a budget without a limit says nothing: then what came.
                    // Little may have come, from a sender that makes little:
                    // never so low that the next decrease ends the video
                    let below = (self.budget / 5 * 4).min(rate.map_or(u32::MAX, |d| d / 4 * 3));
                    let below = below.max(MIN_WITH_VIDEO / 3 * 4);
                    self.too_much = Some((below, now));
                }
                let delivered = rate.map_or(u32::MAX, |d| d / 20 * 17);
                let mut lower = (self.budget / 4 * 3).min(delivered);
                if queue_ms > QUEUE_SEVERE_MS {
                    // a video first gives way in steps: it holds most of
                    // the queue, and lowering it is enough to drain it
                    lower = lower.min(if self.budget > 2 * MAX_WIRE {
                        self.budget / 3
                    } else {
                        SEVERE_WIRE
                    });
                }
                // below SEVERE_WIRE only on evidence of a narrow link. With a
                // measured bottleneck (a downlink), down to its rate: the
                // queue keeps growing for a while after a decrease, until
                // the sender applies it, which is no evidence. Otherwise,
                // while the queue still grows a second after the last
                // decrease: a long path whose RTT merely looks like a queue
                // (a satellite hop while the prior holds) stays at clear
                // speech.
                let growing = self
                    .last_down
                    .is_some_and(|(_, at)| rtt > at + QUEUE_HIGH_MS / 2);
                let keep = self.video && !same && self.budget >= MIN_WITH_VIDEO;
                self.kept = keep && !matches!(delivered, MIN_WITH_VIDEO..);
                let floor = match rate {
                    // enough to empty the queue, and often to keep a video:
                    // the smallest one, when what comes has room for it.
                    // Without it for a moment is seconds without it. Nor does
                    // a queue that has just come end one: little may come
                    // because little is sent, and a queue that is still
                    // there at the next measure ends it
                    Some(d) if self.video => (d / 5 * 3).max(match delivered {
                        MIN_WITH_VIDEO.. => MIN_WITH_VIDEO,
                        _ if keep => MIN_WITH_VIDEO,
                        _ => delivered.min(SEVERE_WIRE),
                    }),
                    Some(_) => delivered.min(SEVERE_WIRE),
                    None if growing => 0,
                    None => SEVERE_WIRE.min(self.budget),
                };
                if self.video && self.budget > MAX_WIRE {
                    self.ceiling = Some(rate.unwrap_or(self.budget));
                }
                // lowered, not raised: the floor may be above it. Unless
                // it is too low for a video that what comes now has room for:
                // a first measure may have been of what came before the video
                let now_bps = s.delivered_bps.filter(|_| self.video).unwrap_or(0);
                let least = match now_bps / 20 * 17 {
                    MIN_WITH_VIDEO.. => MIN_WITH_VIDEO,
                    _ => 0,
                };
                self.budget = lower.max(floor).min(self.budget.max(least));
                self.passing = self.last_down.is_none() && !refused && queue_ms <= QUEUE_SEVERE_MS;
                self.last_down = Some((now, rtt));
                if self.budget < MIN_WITH_VIDEO
                    && let Some(since) = self.video_since.take()
                {
                    if now.duration_since(since) >= VIDEO_PROVEN {
                        self.video_retry = VIDEO_RETRY;
                    }
                    self.video_not_before = Some(now + self.video_retry);
                    self.video_retry = (2 * self.video_retry).min(VIDEO_RETRY_MAX);
                }
            }
        } else if queue_ms < QUEUE_LOW_MS
            // a first video does not wait for a microphone that is muted
            && (s.media_sent > prev.media_sent || self.video && self.video_since.is_none())
            && self
                .last_down
                .is_none_or(|(t, _)| now.duration_since(t) >= HOLD)
        {
            // +5 % (at least 2 kb/s) per second, only while sending: the
            // rate is never raised on a path it has not been tried on
            let mut per_second = (self.budget / 20).max(2_000);
            let mut limit = self.max;
            // tried at once on a path that never showed a limit
            let proven = self.budget >= MAX_WIRE || self.last_down.is_none() || self.passing;
            if self.video && proven {
                // video: +25 % per second, or it would take a minute to look
                // good; but +5 % near what was too much last time
                if self.ceiling.is_none_or(|c| self.budget < c / 5 * 4) {
                    per_second = self.budget / 4;
                }
                if self.ceiling.is_some_and(|c| self.budget > c / 5 * 6) {
                    self.ceiling = None;
                }
                // not further than twice what is really sent
                if let Some(sent) = s.sent_bps {
                    limit = limit.min((2 * sent).max(MAX_WIRE + START_VIDEO));
                }
                // nor back at once to what filled a queue: each try is heard
                match self.too_much {
                    Some((b, at)) if now.duration_since(at) < TRY_AGAIN => {
                        limit = limit.min(b);
                    }
                    _ => self.too_much = None,
                }
                if self.video_since.is_none() {
                    if self.video_not_before.is_none_or(|t| now >= t) {
                        self.video_since = Some(now);
                        // just below what was too much last time, if a video
                        // fits there
                        let below = self.ceiling.map(|c| c / 20 * 17);
                        let start = below
                            .filter(|b| *b >= MAX_WIRE + MIN_VIDEO)
                            .map_or(MAX_WIRE + START_VIDEO, |b| b.min(MAX_WIRE + START_VIDEO));
                        self.budget = self.budget.max(start);
                    } else {
                        limit = MAX_WIRE;
                    }
                }
            }
            let step = (per_second as f32 * dt.as_secs_f32()) as u32;
            // a limit lower than the budget stops the climb, no more
            self.budget = (self.budget + step).min(limit).max(self.budget);
        }
        self.budget = self.budget.clamp(MIN_WIRE, self.max);
        self.budget
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_is_worth_what_its_height_can_show() {
        let worths = [0, 1, 220, 221, 420, 421, 620, 621, u16::MAX].map(worth);
        let (small, medium, large) = (170_000, 440_000, 880_000);
        assert_eq!(
            worths,
            [
                0, small, small, medium, medium, large, large, MAX_VIDEO, MAX_VIDEO
            ]
        );
    }

    struct Sim {
        rc: RateControl,
        now: Instant,
        s: Sample,
    }

    impl Sim {
        fn new() -> Self {
            Self {
                rc: RateControl::new(START_WIRE),
                now: Instant::now(),
                s: Sample::default(),
            }
        }
        fn tick(&mut self, rtt: u32) -> u32 {
            self.now += TICK;
            self.s.rtt_ms = Some(rtt);
            self.s.sent_packets += 25;
            self.s.media_sent += 25;
            self.rc.update(self.now, self.s)
        }
        /// `secs` seconds of ticks at a steady RTT.
        fn run(&mut self, secs: f32, rtt: u32) -> u32 {
            let mut t = 0;
            for _ in 0..(secs / TICK.as_secs_f32()).round() as usize {
                t = self.tick(rtt);
            }
            t
        }
    }

    #[test]
    fn a_video_starts_at_once_even_muted_but_not_on_a_path_known_to_be_narrow() {
        let mut sim = Sim::new();
        sim.run(1.0, 40);
        assert!(sim.rc.budget() < MAX_WIRE);
        sim.rc.set_video(true);
        sim.now += TICK;
        let started = sim.rc.update(sim.now, sim.s);
        assert!(started >= MAX_WIRE + START_VIDEO);
        // and does not climb while nothing is sent
        sim.now += TICK;
        assert_eq!(sim.rc.update(sim.now, sim.s), started);

        let mut sim = Sim::new();
        sim.run(1.0, 40);
        sim.tick(600);
        let narrow = sim.run(5.0, 40);
        assert!(narrow < MAX_WIRE);
        sim.rc.set_video(true);
        assert!(sim.tick(40) < MAX_WIRE);
    }

    #[test]
    fn a_queue_that_soon_goes_away_does_not_keep_a_video_waiting() {
        // seconds until a video starts, after a queue of `ms` for `ticks`
        let wait = |ms: u32, ticks: usize| {
            let mut sim = Sim::new();
            sim.rc.set_video(true);
            sim.now += TICK;
            sim.rc.observe(sim.now, Some(40));
            for _ in 0..ticks {
                sim.tick(40 + ms);
            }
            let mut waited = 0;
            while sim.tick(40 + QUEUE_LOW_MS - 1) < MAX_WIRE + START_VIDEO {
                waited += 1;
                assert!(waited < 400);
            }
            (waited * TICK).as_secs_f32()
        };
        let hold = HOLD.as_secs_f32();
        assert!(wait(QUEUE_HIGH_MS + 1, 1) <= hold);
        assert!(wait(QUEUE_SEVERE_MS, 1) <= hold);
        // the path is narrow: voice first has all it can use
        let voice_first = 10.0;
        assert!(wait(QUEUE_SEVERE_MS + 1, 1) > voice_first);
        assert!(wait(QUEUE_HIGH_MS + 1, 5) > voice_first, "another cut");

        // a queue that a cut once stopped, but slow to go
        let after = |ticks: usize| {
            let mut sim = Sim::new();
            sim.run(0.5, 40);
            sim.tick(40 + QUEUE_HIGH_MS + 1);
            sim.rc.set_video(true);
            for _ in 0..ticks {
                sim.tick(40 + QUEUE_LOW_MS);
            }
            sim.run(HOLD.as_secs_f32(), 40);
            sim.rc.budget() > MAX_WIRE
        };
        let most = (PASSING.as_millis() / TICK.as_millis()) as usize;
        assert!(after(most) && !after(most + 1));

        // refused datagrams are our own queue
        let mut sim = Sim::new();
        sim.run(0.5, 40);
        sim.s.drops += 1;
        sim.tick(40);
        sim.rc.set_video(true);
        sim.run(HOLD.as_secs_f32() + 1.0, 40);
        assert!(sim.rc.budget() < MAX_WIRE);
    }

    #[test]
    fn reaches_and_keeps_full_rate_on_a_quiet_path() {
        let mut sim = Sim::new();
        assert_eq!(sim.tick(40), START_WIRE);
        sim.run(10.0, 40);
        for i in 0..100 {
            let b = sim.tick(40 + (i % 3) * 10); // 20 ms of jitter
            assert_eq!(b, MAX_WIRE, "tick {i}");
        }
    }

    #[test]
    fn video_starts_once_voice_has_its_share_then_climbs() {
        let mut sim = Sim::new();
        sim.rc.set_video(true);
        assert!((0..200).any(|_| sim.tick(40) >= MAX_WIRE));
        // the start of the video, at once
        assert!((MAX_WIRE + START_VIDEO..=MAX_CALL / 10).contains(&sim.tick(40)));
        sim.run(15.0, 40);
        assert_eq!(sim.rc.budget(), MAX_CALL);
        assert!(sim.rc.unlimited());
        // the video ends: voice alone
        sim.rc.set_video(false);
        assert_eq!(sim.rc.budget(), MAX_WIRE);
    }

    /// A downlink that took all falls to 350 kb/s. The senders take a second
    /// to slow down: meanwhile the queue grows, and less comes as it ends.
    #[test]
    fn a_downlink_that_narrows_keeps_a_light_video() {
        let mut rc = RateControl::one_way(MAX_WIRE);
        rc.set_video(true);
        let mut now = Instant::now();
        let mut tick = |rtt: u32, delivered| {
            now += TICK;
            let s = Sample {
                rtt_ms: Some(rtt),
                delivered_bps: Some(delivered),
                ..Sample::default()
            };
            rc.update(now, s);
            (rc.budget(), rc.ceiling)
        };
        tick(10, 1_500_000);
        let (least, rate) = (210_000, Some(350_000));
        assert_eq!(tick(150, 350_000), (297_500, rate));
        for (queue, delivered) in [(300, 350_000), (500, 300_000), (700, 250_000)] {
            let (budget, ceiling) = tick(queue, delivered);
            assert!(budget >= least, "{budget}");
            assert_eq!(ceiling, rate);
        }
        assert_eq!(tick(900, 226_000), (least, rate));
        assert!(least >= MAX_WIRE + MIN_VIDEO);
        // without a video, a voice goes lower
        rc.set_video(false);
        let s = Sample {
            rtt_ms: Some(1500),
            delivered_bps: Some(80_000),
            ..Sample::default()
        };
        assert!(rc.update(now + DOWN_EVERY, s) <= SEVERE_WIRE);
    }

    #[test]
    fn what_a_past_queue_showed_of_a_downlink_no_longer_counts() {
        let after = |wait| {
            let mut rc = RateControl::one_way(MAX_WIRE);
            rc.set_video(true);
            let start = Instant::now();
            let s = |rtt: u32, delivered| Sample {
                rtt_ms: Some(rtt),
                delivered_bps: Some(delivered),
                ..Sample::default()
            };
            rc.update(start, s(10, 900_000));
            rc.update(start + TICK, s(150, 900_000));
            rc.update(start + TICK + wait, s(250, 300_000));
            rc.ceiling
        };
        assert_eq!(after(HOLD - TICK), Some(900_000));
        assert_eq!(after(HOLD), Some(300_000));
    }

    /// A downlink with a video, measured at `ms` from the start.
    fn downlink() -> impl FnMut(u64, u32, u32) -> (u32, Option<u32>) {
        let mut rc = RateControl::one_way(MAX_WIRE);
        rc.set_video(true);
        let start = Instant::now();
        move |ms, queue, delivered| {
            let s = Sample {
                rtt_ms: Some(queue),
                delivered_bps: Some(delivered),
                ..Sample::default()
            };
            rc.update(start + Duration::from_millis(ms), s);
            (rc.budget(), rc.ceiling)
        }
    }

    #[test]
    fn a_first_measure_too_high_does_not_hold_a_downlink_up() {
        let mut at = downlink();
        at(0, 10, 900_000);
        // the link narrowed to 32 kb/s: the first measure still holds what
        // came before
        assert_eq!(at(250, 1000, 89_000), (MIN_WITH_VIDEO, Some(89_000)));
        assert_eq!(at(1250, 1060, 32_000), (62_000, Some(89_000)));
        assert_eq!(at(2249, 1060, 32_000), (62_000, Some(89_000)));
        // the queue is still there: what comes now is the rate
        assert_eq!(at(2250, 1060, 32_000).0, SEVERE_WIRE);
        assert_eq!(at(3250, 1060, 32_000).0, SEVERE_WIRE);
    }

    #[test]
    fn a_downlink_keeps_the_smallest_video_that_fits_in_what_comes() {
        let mut at = downlink();
        at(0, 10, 1_500_000);
        assert_eq!(at(250, 150, 350_000).0, 297_500);
        assert_eq!(at(1250, 150, 340_000).0, 223_125);
        // three quarters of it would be no video, on a link that has room
        // for one
        assert_eq!(at(2250, 180, 281_000).0, MIN_WITH_VIDEO);
        assert_eq!(at(3250, 180, 218_840).0, MIN_WITH_VIDEO);
        // no longer
        assert_eq!(at(4250, 180, 218_820).0, 139_500);
    }

    #[test]
    fn a_video_does_not_go_back_at_once_to_what_filled_a_queue() {
        // every tick from `from` to `to` ms, without a queue
        fn climb(rc: &mut RateControl, start: Instant, from: u64, to: u64) -> u32 {
            for ms in (from..=to).step_by(250) {
                let s = Sample {
                    rtt_ms: Some(10),
                    media_sent: ms,
                    delivered_bps: Some(300_000),
                    ..Sample::default()
                };
                rc.update(start + Duration::from_millis(ms), s);
            }
            rc.budget()
        }
        let queue = |delivered| Sample {
            rtt_ms: Some(150),
            delivered_bps: delivered,
            ..Sample::default()
        };
        let mut rc = RateControl::one_way(MAX_WIRE);
        rc.set_video(true);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        climb(&mut rc, start, 0, 0);
        // no limit yet: three quarters of what came
        rc.update(at(250), queue(Some(350_000)));
        rc.update(at(1250), queue(Some(340_000)));
        assert_eq!(climb(&mut rc, start, 1500, 30_000), 262_500);
        assert!(climb(&mut rc, start, 30_250, 33_000) > 270_000);
        // then four fifths of the budget, the lower of the two
        assert_eq!(rc.budget(), 335_528);
        rc.update(at(40_000), queue(Some(400_000)));
        assert_eq!(climb(&mut rc, start, 40_250, 69_750), 268_420);
        // forgotten with the video
        rc.set_video(false);
        rc.set_video(true);
        assert!(climb(&mut rc, start, 70_000, 75_000) > 400_000);
        // a first queue while little comes, from a slow machine: room is
        // left for a decrease that keeps the video
        rc.update(at(80_000), queue(Some(230_000)));
        rc.update(at(81_000), queue(Some(230_000)));
        assert_eq!(rc.budget(), MIN_WITH_VIDEO);
        assert_eq!(climb(&mut rc, start, 81_250, 100_000), 248_000);
        // nor does a queue that has just come end it
        rc.update(at(100_250), queue(Some(200_000)));
        assert_eq!(rc.budget(), MIN_WITH_VIDEO);
        // one that stays does
        rc.update(at(101_250), queue(Some(200_000)));
        assert_eq!(rc.budget(), 139_500);
        // without a measure of what comes, the budget alone
        let mut rc = RateControl::new(START_WIRE);
        rc.set_video(true);
        climb(&mut rc, start, 0, 0);
        rc.budget = 500_000;
        rc.update(at(250), queue(None));
        assert_eq!(climb(&mut rc, start, 500, 30_000), 400_000);
    }

    #[test]
    fn each_queue_of_a_downlink_has_a_first_measure() {
        let mut at = downlink();
        at(0, 10, 1_500_000);
        at(250, 150, 350_000);
        // the first queue lasted, and is gone
        assert_eq!(at(3250, 150, 300_000).0, 223_125);
        at(13_250, 10, 300_000);
        // the next one: what comes at first counts again
        assert_eq!(at(13_500, 150, 300_000).0, MIN_WITH_VIDEO);
        assert_eq!(at(14_500, 300, 200_000).0, MIN_WITH_VIDEO);
        // and of one that comes as the last one ends
        assert_eq!(at(16_500, 300, 200_000).0, MIN_WITH_VIDEO);
        assert_eq!(at(17_500, 300, 100_000).0, 139_500);
    }

    #[test]
    fn a_queue_raises_no_budget_but_for_a_video_that_fits() {
        let mut at = downlink();
        at(0, 10, 900_000);
        // a link of 32 kb/s, whose first queue showed 63 kb/s
        at(250, 300, 63_000);
        at(1250, 1000, 32_000);
        assert_eq!(at(3250, 1000, 32_000).0, SEVERE_WIRE);
        at(10_000, 10, 25_000);
        // the next queue: down from where it is
        assert_eq!(at(13_000, 120, 25_700).0, 21_845);
        assert_eq!(at(14_000, 130, 15_500).0, 21_845);
        assert_eq!(at(16_000, 130, 15_500).0, 13_175);
        // and what is delivered is no reason to go up
        assert_eq!(at(19_000, 150, 218_820).0, 13_175);
        // but to the smallest video, when there is room for it now
        assert_eq!(at(21_000, 150, 218_840).0, MIN_WITH_VIDEO);
    }

    #[test]
    fn a_video_that_starts_with_a_burst_is_not_ended_by_it() {
        let mut at = downlink();
        // a voice alone, then the first pictures fill a queue before they
        // show in what is delivered
        at(0, 10, 80_000);
        assert_eq!(at(250, 460, 80_000).0, MIN_WITH_VIDEO);
        assert_eq!(at(500, 570, 300_000).0, MIN_WITH_VIDEO);
        assert_eq!(at(1500, 300, 350_000).0, MIN_WITH_VIDEO);
        // kept on the first sign, seen again at the next measure: a link
        // that is as narrow as it looked
        let mut at = downlink();
        at(0, 10, 80_000);
        at(250, 460, 80_000);
        assert_eq!(at(500, 460, 32_000).0, 62_000);
        // not so soon when enough came for a video
        let mut at = downlink();
        at(0, 10, 1_500_000);
        assert_eq!(at(250, 150, 350_000).0, 297_500);
        assert_eq!(at(500, 150, 200_000).0, 297_500);
        // and one that the measure ended comes back with what is delivered
        let mut at = downlink();
        at(0, 10, 80_000);
        at(250, 460, 80_000);
        assert_eq!(at(500, 570, 80_000).0, 62_000);
        assert_eq!(at(1500, 300, 350_000).0, MIN_WITH_VIDEO);
    }

    #[test]
    fn a_video_starts_again_below_what_was_too_much() {
        let start = |ceiling| {
            let mut rc = RateControl::one_way(MAX_WIRE);
            rc.set_video(true);
            rc.budget = MAX_WIRE;
            rc.ceiling = ceiling;
            let s = Sample {
                rtt_ms: Some(10),
                ..Sample::default()
            };
            rc.update(Instant::now(), s)
        };
        assert_eq!(start(None), MAX_WIRE + START_VIDEO);
        assert_eq!(start(Some(300_000)), 255_000);
        assert_eq!(start(Some(3_000_000)), MAX_WIRE + START_VIDEO);
        // no video fits there: the path may have changed
        assert_eq!(start(Some(200_000)), MAX_WIRE + START_VIDEO);
    }

    #[test]
    fn a_downlink_takes_all_who_talk() {
        let mut rc = RateControl::one_way(MAX_WIRE);
        rc.set_voices(3);
        assert!(rc.unlimited());
        assert_eq!(rc.budget(), 3 * MAX_WIRE);
        // room for two of them: found, and kept once one is silent
        let mut s = Sample {
            rtt_ms: Some(10),
            delivered_bps: Some(200_000),
            ..Sample::default()
        };
        let now = Instant::now();
        rc.update(now, s);
        s.rtt_ms = Some(10 + QUEUE_HIGH_MS + 1);
        assert_eq!(rc.update(now + TICK, s), 170_000);
        assert!(!rc.unlimited() && rc.ceiling.is_none());
        rc.set_voices(2);
        assert_eq!((rc.budget(), rc.unlimited()), (170_000, false));
        rc.set_voices(0);
        assert_eq!((rc.budget(), rc.unlimited()), (MAX_WIRE, true));
        rc.set_video(true);
        assert_eq!(rc.budget(), MAX_CALL);
        rc.set_voices(1000);
        let all = crate::MAX_ROOM_SIZE as u32 * MAX_WIRE;
        assert_eq!(rc.budget(), all + MAX_VIDEO);
        assert_eq!(MAX_DOWNLINK, all + MAX_VIDEO + MAX_VIDEO);
    }

    #[test]
    fn a_budget_not_used_does_not_climb() {
        let mut sim = Sim::new();
        sim.rc.set_video(true);
        sim.s.sent_bps = Some(300_000);
        sim.run(60.0, 40);
        assert_eq!(sim.rc.budget(), 600_000);
        sim.s.sent_bps = Some(90_000);
        sim.run(5.0, 40);
        assert_eq!(sim.rc.budget(), 600_000, "nor does it fall");
    }

    #[test]
    fn video_gives_way_in_steps_and_climbs_slowly_near_what_was_too_much() {
        let mut sim = Sim::new();
        sim.rc.set_video(true);
        sim.run(60.0, 40);
        sim.tick(40 + QUEUE_SEVERE_MS + 1);
        assert_eq!(sim.rc.budget(), MAX_CALL / 3);
        let below = MAX_CALL / 5 * 4;
        let mut secs = 0.0;
        while sim.tick(40) < below {
            secs += TICK.as_secs_f32();
            assert!(secs < 60.0);
        }
        assert!((4.0..9.0).contains(&secs), "{secs}");
        let b = sim.rc.budget();
        sim.run(1.0, 40);
        assert!(sim.rc.budget() - b < b / 15);
    }

    /// In a video that has just started, with this budget.
    fn in_a_video(budget: u32, ceiling: Option<u32>) -> Sim {
        let mut sim = Sim::new();
        sim.rc.set_video(true);
        sim.tick(40);
        assert!(sim.rc.video_since.is_some());
        (sim.rc.budget, sim.rc.ceiling) = (budget, ceiling);
        sim
    }

    #[test]
    fn what_a_queue_takes_from_a_video() {
        let severe = 40 + QUEUE_SEVERE_MS + 1;
        // in steps only if voice alone does not explain the queue
        let mut sim = in_a_video(2 * MAX_WIRE, None);
        assert_eq!(sim.tick(severe), SEVERE_WIRE);
        assert_eq!(sim.rc.ceiling, Some(2 * MAX_WIRE));
        let mut sim = in_a_video(2 * MAX_WIRE + 3, None);
        assert_eq!(sim.tick(severe), (2 * MAX_WIRE + 3) / 3);
        // what is too much for voice says nothing of videos
        let mut sim = in_a_video(MAX_WIRE, None);
        sim.tick(severe);
        assert_eq!(sim.rc.ceiling, None);
        // the least a video needs is left, or not
        let least = MAX_WIRE + MIN_VIDEO;
        let mut sim = in_a_video(3 * least, None);
        assert_eq!(sim.tick(severe), least);
        assert!(sim.rc.video_since.is_some() && sim.rc.video_not_before.is_none());
        let mut sim = in_a_video(3 * least - 1, None);
        assert_eq!(sim.tick(severe), least - 1);
        assert!(sim.rc.video_since.is_none() && sim.rc.video_not_before.is_some());
    }

    #[test]
    fn what_was_too_much_is_remembered_for_a_while() {
        let step = |budget: u32| {
            let mut sim = in_a_video(budget, Some(500_000));
            (sim.tick(40) - budget, sim.rc.ceiling)
        };
        let of = |per_second: u32| (per_second as f32 * TICK.as_secs_f32()) as u32;
        assert_eq!(step(399_999), (of(399_999 / 4), Some(500_000)));
        assert_eq!(step(400_000), (of(400_000 / 20), Some(500_000)));
        assert_eq!(step(600_000), (of(600_000 / 20), Some(500_000)));
        assert_eq!(step(600_001).1, None, "it is no limit any more");
        // until the video ends
        let mut sim = in_a_video(400_000, Some(500_000));
        sim.rc.set_video(false);
        assert!(sim.rc.ceiling.is_none() && sim.rc.video_since.is_none());
    }

    #[test]
    fn a_path_too_narrow_for_video_is_tried_less_and_less() {
        let mut sim = Sim::new();
        sim.rc.set_video(true);
        let mut tries = Vec::new();
        let start = sim.now;
        let mut on = false;
        while sim.now - start < Duration::from_secs(300) {
            // a queue as soon as there is video
            let b = sim.tick(if on { 200 } else { 40 });
            if !on && b >= MAX_WIRE + MIN_VIDEO {
                tries.push((sim.now - start).as_secs());
            }
            on = b >= MAX_WIRE + MIN_VIDEO;
        }
        let gaps: Vec<u64> = tries.windows(2).map(|w| w[1] - w[0]).collect();
        assert!((4..=9).contains(&gaps.len()), "{gaps:?}");
        assert!(*gaps.last().unwrap() >= 80, "{gaps:?}");
    }

    #[test]
    fn a_downlink_without_limit_stays_so_with_video() {
        let mut rc = RateControl::one_way(MAX_WIRE);
        rc.set_video(true);
        assert_eq!((rc.budget(), rc.unlimited()), (MAX_CALL, true));
        let mut rc = RateControl::one_way(START_WIRE);
        rc.set_video(true);
        assert_eq!((rc.budget(), rc.unlimited()), (START_WIRE, false));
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
        // a long queue: straight down to clear speech in long packets
        sim.tick(40 + QUEUE_SEVERE_MS + 50);
        assert_eq!(sim.rc.budget(), SEVERE_WIRE);
        // quiet again: held for 2 s, then back to full rate within 30 s
        sim.run(1.75, 40);
        assert_eq!(sim.rc.budget(), SEVERE_WIRE);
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
        sim.tick(40);
        assert_eq!(sim.rc.loss_pct(), 6); // decaying after the last loss
        // a few packets per tick (60 ms packets) still count
        let mut sim = Sim::new();
        for _ in 0..20 {
            sim.now += TICK;
            sim.s.sent_packets += 8;
            sim.s.lost_packets += 1;
            sim.rc.update(sim.now, sim.s);
        }
        assert_eq!(sim.rc.loss_pct(), 13); // 1 in 8
    }

    #[test]
    fn the_first_window_counts_in_full() {
        let mut m = LossMeter::default();
        m.add(19, 6);
        assert_eq!(m.pct(), 0, "not a window yet");
        m.add(1, 0);
        assert_eq!(m.pct(), 30);
        m.add(20, 0);
        assert_eq!(m.pct(), 21);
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
    fn inflated_first_rtt_does_not_hide_a_queue() {
        let mut sim = Sim::new();
        // joined through a queue: the first samples are 400 ms, the path's
        // own RTT is 100 ms, and the queue keeps growing
        sim.tick(400);
        sim.tick(350);
        sim.tick(420);
        assert!(sim.rc.budget() < START_WIRE);
    }

    #[test]
    fn transport_minimum_reveals_a_queue_at_once() {
        let mut sim = Sim::new();
        sim.s.min_rtt_ms = Some(60);
        sim.tick(220);
        assert!(sim.rc.budget() < START_WIRE);
    }

    #[test]
    fn satellite_path_is_only_held_for_the_prior_period() {
        let mut sim = Sim::new();
        sim.run(10.0, 600);
        assert_eq!(sim.rc.budget(), SEVERE_WIRE);
        sim.run(30.0, 600);
        assert_eq!(sim.rc.budget(), MAX_WIRE);
    }

    #[test]
    fn one_way_delays_have_no_prior() {
        let mut rc = RateControl::one_way(START_WIRE);
        let mut now = Instant::now();
        let mut s = Sample::default();
        for _ in 0..10 {
            now += TICK;
            s.rtt_ms = Some(10_000); // arbitrary offset, no queue
            s.media_sent += 10;
            rc.update(now, s);
        }
        assert_eq!(rc.queue_ms(), 0);
        assert!(rc.budget() > START_WIRE);
        now += TICK;
        s.rtt_ms = Some(10_150);
        rc.update(now, s);
        assert_eq!(rc.queue_ms(), 150);
        assert!(rc.budget() < START_WIRE);
    }

    #[test]
    fn a_growing_queue_leads_down_to_the_lifeline() {
        // a 2G-class uplink: the queue keeps growing at clear-speech rates
        let mut sim = Sim::new();
        sim.run(10.0, 300);
        let mut rtt = 300;
        for _ in 0..12 {
            rtt += 100;
            sim.run(1.0, rtt);
        }
        assert_eq!(sim.rc.budget(), MIN_WIRE);
    }

    #[test]
    fn a_standing_queue_stays_at_clear_speech() {
        let mut sim = Sim::new();
        sim.run(10.0, 40);
        sim.tick(40 + QUEUE_SEVERE_MS + 1);
        assert_eq!(sim.rc.budget(), SEVERE_WIRE);
        // still there a second later, but no longer growing
        sim.run(1.0, 40 + QUEUE_SEVERE_MS + 1 + QUEUE_HIGH_MS / 2);
        assert_eq!(sim.rc.budget(), SEVERE_WIRE);
        // one ms more growth is a narrow link
        sim.run(1.0, 40 + QUEUE_SEVERE_MS + 2 + QUEUE_HIGH_MS);
        assert_eq!(sim.rc.budget(), SEVERE_WIRE / 4 * 3);
    }

    #[test]
    fn a_standing_queue_holds_a_budget_below_clear_speech() {
        let mut sim = Sim::new();
        sim.run(10.0, 40);
        sim.tick(600);
        sim.run(1.0, 700);
        let low = SEVERE_WIRE / 4 * 3;
        assert_eq!(sim.rc.budget(), low);
        sim.run(1.0, 700);
        assert_eq!(sim.rc.budget(), low);
    }

    #[test]
    fn a_downlink_queue_slow_to_drain_stays_above_its_bottleneck() {
        let mut rc = RateControl::one_way(MAX_WIRE);
        let mut now = Instant::now();
        let mut s = Sample {
            delivered_bps: Some(32_000),
            ..Sample::default()
        };
        // the queue keeps growing for seconds before the sender slows down
        for d in [
            10_000, 10_000, 10_200, 10_400, 10_600, 10_800, 11_000, 11_200,
        ] {
            for _ in 0..4 {
                now += TICK;
                s.rtt_ms = Some(d);
                s.media_sent += 10;
                rc.update(now, s);
            }
        }
        assert_eq!(rc.budget(), SEVERE_WIRE);
    }

    #[test]
    fn a_narrow_downlink_leads_below_clear_speech_at_once() {
        let mut rc = RateControl::one_way(START_WIRE);
        let mut now = Instant::now();
        let mut s = Sample {
            delivered_bps: Some(16_000),
            ..Sample::default()
        };
        for d in [10_000, 10_000, 10_150] {
            now += TICK;
            s.rtt_ms = Some(d);
            s.media_sent += 10;
            rc.update(now, s);
        }
        assert_eq!(rc.budget(), 16_000 / 20 * 17);
    }

    #[test]
    fn backs_off_to_the_delivered_rate_at_once() {
        let mut rc = RateControl::one_way(MAX_WIRE);
        let mut now = Instant::now();
        let mut s = Sample::default();
        for d in [10_000, 10_000, 10_150] {
            now += TICK;
            s.rtt_ms = Some(d);
            s.media_sent += 10;
            s.delivered_bps = Some(32_000);
            rc.update(now, s);
        }
        assert_eq!(rc.budget(), 32_000 / 20 * 17);
    }

    #[test]
    fn follows_a_slower_path_after_the_window() {
        let mut sim = Sim::new();
        sim.tick(20);
        // moved to a path with 200 ms more RTT: congested at first, then
        // that RTT becomes the new minimum
        sim.run(30.0, 220);
        assert_eq!(sim.rc.budget(), SEVERE_WIRE);
        sim.run(30.0, 220);
        assert_eq!(sim.rc.budget(), MAX_WIRE);
    }

    #[test]
    fn thresholds_are_exclusive() {
        let fresh = || {
            let mut sim = Sim::new();
            sim.run(12.0, 40);
            assert_eq!(sim.rc.budget(), MAX_WIRE);
            sim
        };
        // a queue of exactly QUEUE_HIGH_MS is tolerated, one ms more is not
        let mut sim = fresh();
        sim.tick(40 + QUEUE_HIGH_MS);
        assert_eq!(sim.rc.budget(), MAX_WIRE);
        let at = 40 + QUEUE_HIGH_MS + 1;
        sim.tick(at);
        let once = MAX_WIRE / 4 * 3;
        assert_eq!(sim.rc.budget(), once);
        // within DOWN_EVERY: growth of exactly QUEUE_HIGH_MS / 2 waits, more does not
        sim.tick(at + QUEUE_HIGH_MS / 2);
        assert_eq!(sim.rc.budget(), once);
        sim.tick(at + QUEUE_HIGH_MS / 2 + 1);
        assert_eq!(sim.rc.budget(), once / 4 * 3);

        // a queue of exactly QUEUE_SEVERE_MS steps down, one ms more drops
        let mut sim = fresh();
        sim.tick(40 + QUEUE_SEVERE_MS);
        assert_eq!(sim.rc.budget(), MAX_WIRE / 4 * 3);
        let mut sim = fresh();
        sim.tick(40 + QUEUE_SEVERE_MS + 1);
        assert_eq!(sim.rc.budget(), SEVERE_WIRE);

        // rises only below QUEUE_LOW_MS, and only while sending
        sim.run(2.5, 40);
        let b = sim.rc.budget();
        assert!(b > SEVERE_WIRE);
        sim.tick(40 + QUEUE_LOW_MS);
        assert_eq!(sim.rc.budget(), b);
        sim.tick(40 + QUEUE_LOW_MS - 1);
        let b = sim.rc.budget();
        sim.now += TICK;
        sim.s.sent_packets += 25; // pings, no media
        assert_eq!(sim.rc.update(sim.now, sim.s), b);
    }

    #[test]
    fn learnt_minimum_reveals_a_queue_the_prior_would_hide() {
        let mut sim = Sim::new();
        for _ in 0..10 {
            sim.now += TICK;
            sim.rc.observe(sim.now, Some(40));
        }
        // 160 ms of queue: under the prior alone (200 ms) it would read as none
        sim.tick(200);
        assert!(sim.rc.budget() < START_WIRE);
    }

    #[test]
    fn minimum_rtt_is_kept_for_its_window() {
        let mut rc = RateControl::one_way(START_WIRE);
        let t0 = Instant::now();
        rc.observe(t0, Some(1000));
        let s = Sample {
            rtt_ms: Some(1100),
            ..Default::default()
        };
        rc.update(t0 + MIN_RTT_WINDOW, s);
        assert_eq!(rc.queue_ms(), 100);
        rc.update(t0 + MIN_RTT_WINDOW + Duration::from_millis(1), s);
        assert_eq!(rc.queue_ms(), 0);
    }

    #[test]
    fn prior_lasts_its_period() {
        let mut rc = RateControl::new(START_WIRE);
        let t0 = Instant::now();
        let s = Sample {
            rtt_ms: Some(300),
            ..Default::default()
        };
        rc.update(t0, s);
        assert_eq!(rc.queue_ms(), 300 - PRIOR_BASE_MS);
        rc.update(t0 + PRIOR_PERIOD - Duration::from_millis(1), s);
        assert_eq!(rc.queue_ms(), 300 - PRIOR_BASE_MS);
        rc.update(t0 + PRIOR_PERIOD, s);
        assert_eq!(rc.queue_ms(), 0);
    }

    #[test]
    fn transport_minimum_counts_as_long_as_a_sample() {
        let mut rc = RateControl::new(START_WIRE);
        let t0 = Instant::now();
        // the uplink is full from the start until the call
        rc.observe(t0, Some(1900));
        let s = Sample {
            rtt_ms: Some(1900),
            min_rtt_ms: Some(700),
            ..Default::default()
        };
        rc.update(t0 + MIN_RTT_WINDOW - Duration::from_millis(1), s);
        assert_eq!(rc.queue_ms(), 1200);
        rc.update(t0 + MIN_RTT_WINDOW, s);
        assert_eq!(rc.queue_ms(), 0);
    }

    #[test]
    fn pause_forgets_the_counters_of_the_last_call() {
        let mut sim = Sim::new();
        sim.run(5.0, 40);
        sim.rc.pause();
        // between calls the connection lost half its packets (no call to blame)
        sim.now += Duration::from_secs(60);
        sim.s.sent_packets += 100;
        sim.s.lost_packets += 50;
        sim.tick(40);
        assert_eq!(sim.rc.loss_pct(), 0);
    }
}
