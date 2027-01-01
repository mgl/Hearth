//! The downlink of a member: what it can take, and how much may wait in it.

use hearth_proto::LightVoice;
use hearth_proto::rate::{LossMeter, MAX_VIDEO, MAX_WIRE};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

/// What a member's downlink can take, as it reported it
/// ([`ClientMsg::DownlinkBudget`](hearth_proto::ClientMsg)), the loss we
/// measure on it, and the cap and loss last sent to it as a sender.
pub struct DownlinkRate {
    pub(super) reported: Option<(u32, Instant)>,
    /// The connection's packet counters at the last measure.
    pub(super) counters: Option<(u64, u64)>,
    pub(super) loss: LossMeter,
    /// What it can take of each video sent to it, [`SOUND_ONLY`](hearth_proto::rate::SOUND_ONLY) if it does
    /// not look; `None`: it gets none.
    pub(super) video: Option<u32>,
    pub(super) sent: Caps,
}

impl Default for DownlinkRate {
    fn default() -> Self {
        Self {
            reported: None,
            counters: None,
            loss: LossMeter::default(),
            video: Some(MAX_VIDEOS),
            sent: Caps::default(),
        }
    }
}

/// What a sender is told of the others
/// ([`RateCap`](hearth_proto::ServerMsg::RateCap)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Caps {
    pub(super) voice: LightVoice,
    pub(super) light: Option<LightVoice>,
    pub(super) video: u32,
    pub(super) light_video: Option<u32>,
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            voice: LightVoice {
                bps: MAX_WIRE,
                loss_pct: 0,
            },
            light: None,
            video: MAX_VIDEO,
            light_video: None,
        }
    }
}

impl Caps {
    /// Whether it is worth a message after `sent`: one per real change, not
    /// per tick of a ramp.
    pub(super) fn worth_telling(&self, sent: &Self) -> bool {
        fn far<T>(a: Option<T>, b: Option<T>, far: impl Fn(T, T) -> bool) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => far(a, b),
                (a, b) => a.is_some() != b.is_some(),
            }
        }
        let voice = |a: LightVoice, b: LightVoice| {
            a.bps.abs_diff(b.bps) >= 2_000
                || (a.bps == MAX_WIRE) != (b.bps == MAX_WIRE)
                || a.loss_pct.abs_diff(b.loss_pct) >= 3
                || (a.loss_pct == 0) != (b.loss_pct == 0)
        };
        let video =
            |a: u32, b: u32| a.abs_diff(b) >= 20_000 || (a == MAX_VIDEO) != (b == MAX_VIDEO);
        voice(self.voice, sent.voice)
            || video(self.video, sent.video)
            || far(self.light, sent.light, voice)
            || far(self.light_video, sent.light_video, video)
    }
}

/// A budget not refreshed for this long no longer holds (the member's
/// client reports changes, and at least every few seconds while capped).
pub(super) const BUDGET_TTL: std::time::Duration = std::time::Duration::from_secs(10);

impl DownlinkRate {
    /// Feed the connection's packet counters (sent, lost) so far; the
    /// first ones are only a reference (the connection may predate the
    /// call).
    pub(super) fn measure(&mut self, (sent, lost): (u64, u64)) {
        if let Some((s, l)) = self.counters.replace((sent, lost)) {
            self.loss
                .add(sent.saturating_sub(s), lost.saturating_sub(l));
        }
    }

    /// `None` when nothing limits it.
    pub(super) fn limit(&self, now: Instant) -> Option<u32> {
        self.reported
            .filter(|(bps, at)| *bps != MAX_WIRE && now.duration_since(*at) < BUDGET_TTL)
            .map(|(bps, _)| bps)
    }

    /// What is there for all who talk, [`u32::MAX`] when nothing limits it.
    /// `videos`: it gets some too, which have most of it when there is room.
    pub(super) fn budget(&self, now: Instant, videos: bool) -> u32 {
        self.limit(now).map_or(u32::MAX, |bps| match videos {
            true => bps.min(MAX_WIRE.max(bps / 4)),
            false => bps,
        })
    }

    /// What is there for videos, once `voices` have their share.
    pub(super) fn video_budget(&self, now: Instant, voices: u32) -> u32 {
        let share = self.budget(now, true).min(voices.max(1) * MAX_WIRE);
        self.limit(now)
            .map_or(MAX_VIDEOS, |bps| bps.saturating_sub(share))
    }
}

/// Most video forwarded to one member, whoever sends it, b/s: what many
/// senders share.
pub(super) const MAX_VIDEOS: u32 = 2 * MAX_VIDEO;

/// Most audio a member's datagram queue may hold, in time: on a congested
/// downlink, newer packets are dropped (and rebuilt by the receiver's
/// FEC/DRED) instead of waiting for seconds behind older ones.
pub(super) const QUEUE_MS: u64 = 150;
/// Floor of the queue budget, bytes: a few packets, whatever the rate.
pub(super) const MIN_QUEUE: u64 = 1500;

/// Rate of what is forwarded to one member, measured over 1 s windows, to
/// turn [`QUEUE_MS`] into bytes. Relaxed atomics: an approximate rate is fine.
#[derive(Default)]
pub struct Pace {
    pub(super) window_start_ms: AtomicU64,
    pub(super) bytes: AtomicU64,
    /// Bytes per second over the last full window.
    pub(super) rate: AtomicU64,
    pub dropped: AtomicU64,
    /// When this member last sent voice, and how many packets followed each
    /// other without a silence.
    pub(super) voice_ms: AtomicU64,
    pub(super) followed: AtomicU64,
    /// When it last talked, and sent video, ms.
    pub(super) talked_ms: AtomicU64,
    pub(super) showed_ms: AtomicU64,
    /// Its downlink has no room for videos: it gets none, and does not hold
    /// back what the others get.
    pub(super) no_video: AtomicBool,
    /// It does not look at them: it gets their sound only.
    pub(super) looks_away: AtomicBool,
    /// Which version of the voices, and of the videos, it gets when there are
    /// two.
    pub(super) light_voice: AtomicBool,
    pub(super) light_video: AtomicBool,
}

/// Packets of someone who talks follow each other within this. A microphone
/// that is open in a silent room sends two now and then, 400 ms apart.
const SILENCE_MS: u64 = 200;

impl Pace {
    /// A packet of its voice came at `now`, in ms.
    pub(super) fn voice(&self, now: u64) {
        let before = self.voice_ms.swap(now, Ordering::Relaxed);
        if now.saturating_sub(before) > SILENCE_MS {
            self.followed.store(0, Ordering::Relaxed);
        } else if self.followed.fetch_add(1, Ordering::Relaxed) >= 1 {
            self.talked_ms.store(now, Ordering::Relaxed);
        }
    }

    /// Whether `len` more bytes fit the member's queue budget, with
    /// `queued` bytes already waiting; `now` in ms. Video only gets half of
    /// the queue, so that there is always room for voice, and little ahead
    /// of it.
    pub(super) fn admit(&self, video: bool, queued: usize, len: usize, now: u64) -> bool {
        let bytes = self.bytes.fetch_add(len as u64, Ordering::Relaxed) + len as u64;
        let start = self.window_start_ms.load(Ordering::Relaxed);
        let elapsed = now.saturating_sub(start);
        if elapsed >= 1000 {
            self.window_start_ms.store(now, Ordering::Relaxed);
            self.bytes.store(0, Ordering::Relaxed);
            self.rate.store(bytes * 1000 / elapsed, Ordering::Relaxed);
        }
        // until a window is measured, a burst-sized budget
        // (or the current window's, once long enough, when a talker joins)
        let mut rate = match self.rate.load(Ordering::Relaxed) {
            0 => 16_000,
            r => r,
        };
        if (200..1000).contains(&elapsed) {
            rate = rate.max(bytes * 1000 / elapsed);
        }
        let share = if video { 2 } else { 1 };
        let budget = (rate * QUEUE_MS / 1000 / share).max(MIN_QUEUE) as usize;
        if queued + len > budget {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }
}
