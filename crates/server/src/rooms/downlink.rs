//! The downlink of a member: what it can take, and how much may wait in it.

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
    pub(super) cap_sent: u32,
    pub(super) video_sent: u32,
    pub(super) loss_sent: u32,
}

impl Default for DownlinkRate {
    fn default() -> Self {
        Self {
            reported: None,
            counters: None,
            loss: LossMeter::default(),
            video: Some(MAX_VIDEOS),
            cap_sent: MAX_WIRE,
            video_sent: MAX_VIDEO,
            loss_sent: 0,
        }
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

    /// What is there for voice.
    pub(super) fn budget(&self, now: Instant) -> u32 {
        self.limit(now).map_or(MAX_WIRE, |bps| bps.min(MAX_WIRE))
    }

    /// What is there for videos, once voice has its share.
    pub(super) fn video_budget(&self, now: Instant) -> u32 {
        self.limit(now)
            .map_or(MAX_VIDEOS, |bps| bps.saturating_sub(MAX_WIRE))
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
    /// When this member last sent voice, and video, ms.
    pub(super) talked_ms: AtomicU64,
    pub(super) showed_ms: AtomicU64,
    /// Its downlink has no room for videos: it gets none, and does not hold
    /// back what the others get.
    pub(super) no_video: AtomicBool,
    /// It does not look at them: it gets their sound only.
    pub(super) looks_away: AtomicBool,
}

impl Pace {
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
