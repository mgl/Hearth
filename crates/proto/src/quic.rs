//! Raw RTT signals of a quinn connection, for rate control.
//!
//! quinn only exposes the smoothed RTT, which trails a growing queue by
//! about a second at voice packet rates (few ACKs, each weighing 1/8). Its
//! congestion controller, though, sees the whole RTT estimator on every
//! ACK: [`ProbedFactory`] wraps a controller to keep the latest RTT and the
//! connection's minimum, readable with [`probe`].

use quinn::congestion::{Controller, ControllerFactory, ControllerMetrics};
use quinn_proto::RttEstimator;
use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

/// RTT signals, written on each ACK.
#[derive(Debug, Default)]
pub struct RttProbe {
    /// Max of the smoothed and the latest RTT: rises with the first delayed
    /// ACK, falls back with the average. ms, 0 when unknown.
    rtt_ms: AtomicU32,
    /// Lowest RTT of the path (ack delay excluded). ms, 0 when unknown.
    min_ms: AtomicU32,
}

fn ms(v: &AtomicU32) -> Option<u32> {
    match v.load(Ordering::Relaxed) {
        0 => None,
        m => Some(m),
    }
}

impl RttProbe {
    pub fn rtt_ms(&self) -> Option<u32> {
        ms(&self.rtt_ms)
    }
    pub fn min_ms(&self) -> Option<u32> {
        ms(&self.min_ms)
    }
}

fn to_ms(d: std::time::Duration) -> u32 {
    d.as_millis().clamp(1, u32::MAX as u128) as u32
}

/// A congestion controller that also records the RTT signals.
struct Probed {
    inner: Box<dyn Controller>,
    probe: Arc<RttProbe>,
}

impl Controller for Probed {
    fn on_sent(&mut self, now: Instant, bytes: u64, last_packet_number: u64) {
        self.inner.on_sent(now, bytes, last_packet_number)
    }
    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        app_limited: bool,
        rtt: &RttEstimator,
    ) {
        self.probe
            .rtt_ms
            .store(to_ms(rtt.conservative()), Ordering::Relaxed);
        self.probe.min_ms.store(to_ms(rtt.min()), Ordering::Relaxed);
        self.inner.on_ack(now, sent, bytes, app_limited, rtt)
    }
    fn on_end_acks(
        &mut self,
        now: Instant,
        in_flight: u64,
        app_limited: bool,
        largest_packet_num_acked: Option<u64>,
    ) {
        self.inner
            .on_end_acks(now, in_flight, app_limited, largest_packet_num_acked)
    }
    fn on_congestion_event(
        &mut self,
        now: Instant,
        sent: Instant,
        is_persistent_congestion: bool,
        lost_bytes: u64,
    ) {
        self.inner
            .on_congestion_event(now, sent, is_persistent_congestion, lost_bytes)
    }
    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.inner.on_mtu_update(new_mtu)
    }
    fn window(&self) -> u64 {
        self.inner.window()
    }
    fn metrics(&self) -> ControllerMetrics {
        self.inner.metrics()
    }
    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(Probed {
            inner: self.inner.clone_box(),
            probe: self.probe.clone(),
        })
    }
    fn initial_window(&self) -> u64 {
        self.inner.initial_window()
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

/// Wraps the controllers `F` builds (e.g. `BbrConfig`) with an RTT probe.
pub struct ProbedFactory<F>(pub Arc<F>);

impl<F: ControllerFactory + Send + Sync + 'static> ControllerFactory for ProbedFactory<F> {
    fn build(self: Arc<Self>, now: Instant, current_mtu: u16) -> Box<dyn Controller> {
        Box::new(Probed {
            inner: self.0.clone().build(now, current_mtu),
            probe: Arc::default(),
        })
    }
}

/// The RTT probe of a connection whose transport uses [`ProbedFactory`].
pub fn probe(c: &quinn::Connection) -> Option<Arc<RttProbe>> {
    c.congestion_state()
        .into_any()
        .downcast::<Probed>()
        .ok()
        .map(|p| p.probe.clone())
}
