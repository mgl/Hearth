//! Rate adaptation: during calls, turn the transport's statistics into
//! encoder settings ([`congestion`]).

use crate::api::{CallQuality, Event};
use crate::congestion::{self, Delivered, MAX_WIRE, RateControl, Sample, Tuning};
use crate::media::MediaShared;
use crate::net::{Net, PathStats};
use crate::rt;
use hearth_proto::ClientMsg;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// How many ticks apart the UI hears of the call's quality: a second.
const REPORT_EVERY: u32 = 4;

/// What a call takes with videos of this rate: they come after the voice's.
fn with_voice(video_bps: u32) -> u32 {
    MAX_WIRE + video_bps
}

/// What to tell the relay of our downlink: [`MAX_WIRE`] is how it knows that
/// nothing limits it, also when videos have more than that.
fn budget_to_report(unlimited: bool, measured: u32) -> u32 {
    match measured {
        _ if unlimited => MAX_WIRE,
        MAX_WIRE => MAX_WIRE - 1,
        b => b,
    }
}

/// Our downlink, from the one-way delay of what the relay forwards.
struct Downlink {
    control: RateControl,
    /// The lowest delay seen, which the others are relative to.
    base: Option<u32>,
    /// The budget the relay knows of: it caps the senders.
    reported: u32,
    reported_at: Option<rt::Instant>,
    received: Delivered,
}

impl Downlink {
    fn new() -> Self {
        Self {
            control: RateControl::one_way(MAX_WIRE),
            base: None,
            reported: MAX_WIRE,
            reported_at: None,
            received: Delivered::default(),
        }
    }

    /// Takes the last measures, and gives the budget they lead to.
    fn update(&mut self, now: rt::Instant, media: &MediaShared) -> u32 {
        let receiving = media.video.receiving();
        let voices = media.voices();
        self.control.set_video(receiving);
        self.control.set_voices(voices);
        let delay = media.one_way_delay().and_then(|d| {
            let delay = congestion::relative_owd(&mut self.base, d);
            if delay.is_none() {
                // a new relay clock: start over
                self.control = RateControl::one_way(MAX_WIRE);
                self.control.set_video(receiving);
                self.control.set_voices(voices);
            }
            delay
        });
        let frames = media.frames_received.load(Ordering::Relaxed);
        let bytes = media.bytes_received.load(Ordering::Relaxed);
        let sample = Sample {
            rtt_ms: delay,
            media_sent: frames,
            delivered_bps: self.received.push(bytes, frames),
            ..Sample::default()
        };
        let measured = self.control.update(now, sample);
        budget_to_report(self.control.unlimited(), measured)
    }

    /// The relay forgets a limit that is not repeated.
    fn tell_relay(&mut self, budget: u32, now: rt::Instant, net: &Net) {
        const AGAIN: std::time::Duration = std::time::Duration::from_secs(4);
        let old = budget != MAX_WIRE
            && (self.reported_at).is_none_or(|at| now.duration_since(at) >= AGAIN);
        if (old || congestion::worth_reporting(budget, self.reported))
            && net.send(ClientMsg::DownlinkBudget { bps: budget })
        {
            self.reported = budget;
            self.reported_at = Some(now);
        }
    }
}

/// What our uplink proved to take, which our budget does not go far beyond,
/// while we show a video. Unless the budget has to, to try a second version.
fn proven_bps(video_bps: Option<u32>, showing: bool, lacks_room: bool) -> Option<u32> {
    video_bps.filter(|_| showing && !lacks_room).map(with_voice)
}

/// What a tick measured and decided.
struct Measured {
    path: PathStats,
    /// Our uplink's budget.
    uplink: u32,
    /// Our downlink's, and how late what it carries is.
    downlink: u32,
    downlink_queue_ms: u32,
    video_bps: Option<u32>,
    /// What the others' downlinks can take.
    cap: Option<u32>,
    tuning: Tuning,
    /// Of the light version of our voice; 0 without one.
    light_bps: u32,
}

struct Adapter {
    net: Arc<Net>,
    media: Arc<MediaShared>,
    events: async_channel::Sender<Event>,
    /// Our uplink, from round-trip times.
    up: RateControl,
    down: Downlink,
    video_sent: Delivered,
    in_call: bool,
    /// Ticks of this call, and the frames concealed at the last report.
    ticks: u32,
    concealed: u64,
    /// As last logged.
    logged: Tuning,
}

/// Runs until the connection `net` stops.
pub async fn run(net: Arc<Net>, media: Arc<MediaShared>, events: async_channel::Sender<Event>) {
    let mut adapter = Adapter {
        net,
        media,
        events,
        up: RateControl::new(congestion::START_WIRE),
        down: Downlink::new(),
        video_sent: Delivered::default(),
        in_call: false,
        ticks: 0,
        concealed: 0,
        logged: Tuning::default(),
    };
    let mut tick = rt::Interval::new(congestion::TICK);
    while !adapter.net.is_stopped() {
        tick.tick().await;
        adapter.tick();
        if !adapter.in_call {
            adapter.media.rest().await;
        }
    }
}

impl Adapter {
    fn tick(&mut self) {
        let active = self.media.is_active();
        self.net.set_fast_ping(active);
        if active {
            self.in_call = true;
            let measured = self.adapt();
            self.report(&measured);
        } else {
            self.idle();
        }
    }

    /// Outside of calls, only the round-trip time is followed.
    fn idle(&mut self) {
        if std::mem::take(&mut self.in_call) {
            self.up.pause();
            self.down = Downlink::new();
            self.video_sent.clear();
        }
        self.ticks = 0;
        self.concealed = self.media.frames_concealed.load(Ordering::Relaxed);
        self.up.observe(rt::Instant::now(), self.net.path().rtt_ms);
    }

    fn adapt(&mut self) -> Measured {
        let (media, video) = (&self.media, &self.media.video);
        let path = self.net.path();
        let now = rt::Instant::now();
        let downlink = self.down.update(now, media);
        self.down.tell_relay(downlink, now, &self.net);

        // videos need a budget of another size
        let showing = video.showing();
        self.up.set_video(showing);
        // the RTT also holds our downlink's queue (the ACKs wait in it):
        // what is left is our uplink's
        let downlink_queue_ms = self.down.control.queue_ms();
        let video_bps = self
            .video_sent
            .push(video.bytes_sent.load(Ordering::Relaxed), 0);
        let sample = Sample {
            rtt_ms: path
                .rtt_ms
                .map(|r| r.saturating_sub(downlink_queue_ms).max(1)),
            min_rtt_ms: path.min_rtt_ms,
            sent_packets: path.sent_packets,
            lost_packets: path.lost_packets,
            drops: media.frames_refused.load(Ordering::Relaxed),
            media_sent: media.packets_sent(),
            delivered_bps: None,
            sent_bps: proven_bps(video_bps, showing, video.lacks_room()),
        };
        let uplink = self.up.update(now, sample);
        // our uplink, and what the others' downlinks can take (the relay's cap)
        let cap = media.rate_cap();
        let tuning = media.apply_budgets(uplink, u64::from(self.up.loss_pct()));
        // after both versions of our voice
        let left = uplink.saturating_sub(media.light_bps());
        video.set_budget(if showing { left } else { 0 });
        Measured {
            path,
            uplink,
            downlink,
            downlink_queue_ms,
            video_bps,
            cap,
            tuning,
            light_bps: media.light_bps(),
        }
    }

    /// Tells the UI, and the log.
    fn report(&mut self, m: &Measured) {
        self.ticks += 1;
        if self.ticks.is_multiple_of(REPORT_EVERY) {
            let quality = self.quality(m);
            let video = &self.media.video;
            if !video.unseen() {
                let _ = self.events.try_send(Event::CallQuality(quality));
            }
            if video.showing() || video.receiving() {
                self.log_video(m);
            }
        }
        if m.tuning.notable_change(&self.logged) {
            log_voice(m);
            self.logged = m.tuning;
        }
    }

    fn quality(&mut self, m: &Measured) -> CallQuality {
        let concealed = self.media.frames_concealed.load(Ordering::Relaxed);
        let before = std::mem::replace(&mut self.concealed, concealed);
        CallQuality {
            bitrate: m.tuning.bitrate,
            packet_ms: m.tuning.frames * 20,
            rtt_ms: m.path.rtt_ms,
            loss_pct: self.media.rx_loss_pct.load(Ordering::Relaxed),
            concealed_pct: congestion::concealed_pct(concealed.saturating_sub(before)),
            downlink_queue_ms: m.downlink_queue_ms,
            capped: m.cap.is_some_and(|c| c < m.uplink),
            video_bps: m.video_bps.unwrap_or(0),
        }
    }

    fn log_video(&self, m: &Measured) {
        let video = &self.media.video;
        tracing::debug!(
            "video: sending {} kb/s (budget {} kb/s, relay cap {}, {} bytes waiting, rtt {} ms, downlink {} kb/s, {} ms late), {} pieces sent again, {} frames received, {} requests",
            m.video_bps.unwrap_or(0) / 1000,
            m.uplink / 1000,
            or_none(m.cap),
            video.waiting(),
            or_dash(m.path.rtt_ms),
            m.downlink / 1000,
            m.downlink_queue_ms,
            video.packets_resent.load(Ordering::Relaxed),
            video.frames_received.load(Ordering::Relaxed),
            video.asked.load(Ordering::Relaxed),
        );
    }
}

fn log_voice(m: &Measured) {
    tracing::debug!(
        "voice: sending {} kb/s in {} ms packets (rtt {} ms, loss {} %, relay cap {}, light version {} kb/s, downlink {} kb/s)",
        m.tuning.bitrate / 1000,
        m.tuning.frames * 20,
        or_dash(m.path.rtt_ms),
        m.tuning.loss_pct,
        or_none(m.cap),
        m.light_bps / 1000,
        m.downlink / 1000,
    );
}

fn or_none(cap: Option<u32>) -> String {
    cap.map_or("none".into(), |c| format!("{} kb/s", c / 1000))
}

fn or_dash(ms: Option<u32>) -> String {
    ms.map_or("-".into(), |ms| ms.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::congestion::START_WIRE;
    use hearth_crypto::media::{MediaSender, OwnKey};
    use hearth_crypto::prims::random;
    use std::time::Duration;

    #[test]
    fn a_downlink_at_the_limit_of_voice_is_still_a_limit() {
        let max = MAX_WIRE;
        assert_eq!(budget_to_report(true, 5 * max), max);
        assert_eq!(budget_to_report(true, max), max);
        assert_eq!(budget_to_report(false, max), max - 1);
        assert_eq!(budget_to_report(false, max + 1), max + 1);
        assert_eq!((with_voice(0), with_voice(5)), (max, max + 5));
    }

    /// A call in progress, with its rate adaptation running.
    struct Call {
        net: Arc<Net>,
        media: Arc<MediaShared>,
        events: async_channel::Receiver<Event>,
        sent: tokio::sync::mpsc::UnboundedReceiver<ClientMsg>,
    }

    impl Call {
        fn start() -> Self {
            let (net, sent) = Net::fake();
            let net = Arc::new(net);
            let media = MediaShared::new(net.clone());
            media.set_active(true);
            let (tx, events) = async_channel::unbounded();
            rt::spawn(run(net.clone(), media.clone(), tx));
            Self {
                net,
                media,
                events,
                sent,
            }
        }

        async fn quality(&self) -> CallQuality {
            let told = tokio::time::timeout(Duration::from_secs(5), self.events.recv());
            match told.await {
                Ok(Ok(Event::CallQuality(q))) => q,
                e => panic!("{e:?}"),
            }
        }
    }

    #[test]
    fn a_second_version_is_tried_beyond_what_we_send() {
        assert_eq!(proven_bps(Some(9), true, false), Some(with_voice(9)));
        assert_eq!(proven_bps(Some(9), true, true), None);
        assert_eq!(proven_bps(Some(9), false, false), None);
        assert_eq!(proven_bps(None, true, false), None);
    }

    /// The relay forgets a limit after 10 s.
    #[tokio::test]
    async fn a_limit_that_stays_the_same_is_repeated() {
        let (net, mut sent) = Net::fake();
        let mut down = Downlink::new();
        let start = rt::Instant::now();
        let mut told = |bps, ms| {
            down.tell_relay(bps, start + Duration::from_millis(ms), &net);
            sent.try_recv().is_ok()
        };
        assert!(!told(MAX_WIRE, 0) && !told(MAX_WIRE, 9000), "no limit");
        assert!(told(30_000, 9000));
        assert!(!told(30_000, 12_999) && told(30_000, 13_000));
        assert!(told(40_000, 13_100), "a change: at once");
        assert!(!told(40_000, 17_000) && told(40_000, 17_100));
        assert!(told(MAX_WIRE, 17_200) && !told(MAX_WIRE, 30_000));
    }

    #[tokio::test(start_paused = true)]
    async fn the_call_quality_tells_what_is_sent_and_whether_a_peer_limits_it() {
        let call = Call::start();
        call.media.set_rate_cap(20_000, 0, None);
        let q = call.quality().await;
        let t = congestion::Tuning::for_budget(20_000, 0, 0);
        assert!(t.frames > 1);
        assert_eq!((q.bitrate, q.packet_ms), (t.bitrate, t.frames * 20));
        assert!(q.capped, "our uplink could take more");
        let said = tokio::time::Instant::now();
        call.media.set_rate_cap(START_WIRE, 0, None);
        assert!(!call.quality().await.capped, "no less than our uplink");
        assert_eq!(said.elapsed().as_secs(), 1, "once a second");
        call.net.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn what_was_lost_before_a_call_does_not_count_in_it() {
        let call = Call::start();
        call.media.frames_concealed.store(3, Ordering::Relaxed);
        assert_eq!(
            call.quality().await.concealed_pct,
            congestion::concealed_pct(3)
        );
        call.media.set_active(false);
        call.media.frames_concealed.store(9, Ordering::Relaxed);
        tokio::time::sleep(2 * congestion::TICK).await;
        call.media.set_active(true);
        let resumed = tokio::time::Instant::now();
        assert_eq!(call.quality().await.concealed_pct, 0);
        let ticks = resumed.elapsed().as_millis() / congestion::TICK.as_millis();
        assert_eq!(ticks as u32, REPORT_EVERY - 1, "a second of its own");
        call.net.shutdown().await;
    }

    /// What the relay forwards starts to queue on our downlink, then no
    /// longer: the budget told to the relay falls below what gets through,
    /// then rises again.
    #[tokio::test]
    async fn the_relay_is_told_what_our_downlink_can_take() {
        let mut call = Call::start();
        let (peer, key) = (random(), OwnKey::new(1));
        let mut talker = MediaSender::new(&peer, 1, &key);
        call.media
            .receiver
            .lock()
            .add_key(peer, 1, &key.given_to(0));
        let start = rt::Instant::now();
        let mut packet = Vec::new();
        let mut told = Vec::new();
        // about 20 kb/s on the wire, headers included
        let mut pace = tokio::time::interval(Duration::from_millis(50));
        pace.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        while told.len() < 2 {
            pace.tick().await;
            let at = start.elapsed();
            assert!(at < Duration::from_secs(20), "told {told:?}");
            // 200 ms late from the second second on, until the relay knows
            let late = if at.as_secs() >= 1 && told.is_empty() {
                200
            } else {
                0
            };
            let relay_ms = (at.as_millis() as u32).wrapping_sub(late);
            talker.seal(&[0; 30], &mut packet);
            let d = hearth_proto::media::stamp(relay_ms, &packet);
            call.media.on_datagram(d.into());
            while let Ok(m) = call.sent.try_recv() {
                if let ClientMsg::DownlinkBudget { bps } = m {
                    assert!(at.as_secs() >= 1, "nothing queues yet");
                    told.push(bps);
                }
            }
        }
        assert!(told[0] < MAX_WIRE / 2, "{told:?}");
        assert!(told[1] > told[0], "{told:?}");
        call.net.shutdown().await;
    }
}
