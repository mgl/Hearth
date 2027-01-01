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

/// How a connection that carries files looks for the size of its packets: see
/// [`crate::MTU_TOP`].
pub fn mtu_discovery() -> quinn::MtuDiscoveryConfig {
    let mut config = quinn::MtuDiscoveryConfig::default();
    config
        .upper_bound(crate::MTU_TOP)
        .minimum_change(crate::MTU_STEP);
    config
}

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
    d.as_millis().clamp(1, u128::from(u32::MAX)) as u32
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
        Box::new(Self {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn milliseconds_never_read_as_unknown() {
        assert_eq!(to_ms(Duration::from_micros(300)), 1);
        assert_eq!(to_ms(Duration::from_millis(37)), 37);
        assert_eq!(to_ms(Duration::MAX), u32::MAX);
        let p = RttProbe {
            rtt_ms: AtomicU32::new(50),
            min_ms: AtomicU32::new(20),
        };
        assert_eq!((p.rtt_ms(), p.min_ms()), (Some(50), Some(20)));
        let unknown = RttProbe::default();
        assert_eq!((unknown.rtt_ms(), unknown.min_ms()), (None, None));
    }

    #[test]
    fn delegates_to_the_wrapped_controller() {
        let now = Instant::now();
        let reno = Arc::new(quinn::congestion::NewRenoConfig::default());
        let mut plain = reno.clone().build(now, 1200);
        let mut probed = Arc::new(ProbedFactory(reno)).build(now, 1200);
        let same = |a: &dyn Controller, b: &dyn Controller| {
            assert_eq!(a.window(), b.window());
            assert_eq!(a.initial_window(), b.initial_window());
            assert_eq!(a.metrics().congestion_window, b.metrics().congestion_window);
        };
        same(&*plain, &*probed);
        // a loss after the controller started: NewReno halves its window
        let later = now + Duration::from_millis(10);
        for c in [&mut plain, &mut probed] {
            c.on_sent(later, 1200, 1);
            c.on_mtu_update(1400);
            c.on_congestion_event(later, later, false, 1200);
            c.on_end_acks(later, 0, false, Some(1));
        }
        same(&*plain, &*probed);
        assert!(probed.window() < probed.initial_window());
        same(&*plain.clone_box(), &*probed.clone_box());
    }

    /// A real connection: the client's controller is probed, the server's is not.
    #[tokio::test]
    async fn probe_reads_the_rtt_of_a_live_connection() {
        crate::within(async {
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let key = rcgen::KeyPair::generate().unwrap();
            let cert = rcgen::CertificateParams::new(vec!["localhost".into()])
                .unwrap()
                .self_signed(&key)
                .unwrap();
            let der = cert.der().clone();
            let tls = rustls::ServerConfig::builder_with_provider(provider.clone())
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![der.clone()],
                    rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
                )
                .unwrap();
            let server_config = quinn::ServerConfig::with_crypto(Arc::new(
                quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap(),
            ));
            let server =
                quinn::Endpoint::server(server_config, "127.0.0.1:0".parse().unwrap()).unwrap();
            let addr = server.local_addr().unwrap();

            let mut roots = rustls::RootCertStore::empty();
            roots.add(der).unwrap();
            let tls = rustls::ClientConfig::builder_with_provider(provider)
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();
            let mut client_config = quinn::ClientConfig::new(Arc::new(
                quinn::crypto::rustls::QuicClientConfig::try_from(tls).unwrap(),
            ));
            let mut transport = quinn::TransportConfig::default();
            transport.congestion_controller_factory(Arc::new(ProbedFactory(Arc::new(
                quinn::congestion::BbrConfig::default(),
            ))));
            client_config.transport_config(Arc::new(transport));
            let mut client = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
            client.set_default_client_config(client_config);

            let accept = tokio::spawn(async move {
                let conn = server.accept().await.unwrap().await.unwrap();
                let (mut send, mut recv) = conn.accept_bi().await.unwrap();
                let data = recv.read_to_end(1 << 16).await.unwrap();
                send.write_all(&data).await.unwrap();
                send.finish().unwrap();
                let unprobed = probe(&conn).is_none();
                conn.closed().await;
                unprobed
            });
            let conn = client.connect(addr, "localhost").unwrap().await.unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(&[7; 4096]).await.unwrap();
            send.finish().unwrap();
            assert_eq!(recv.read_to_end(1 << 16).await.unwrap(), vec![7; 4096]);
            let p = probe(&conn).expect("probed controller");
            let (rtt, min) = (p.rtt_ms().unwrap(), p.min_ms().unwrap());
            assert!(min <= rtt && rtt < 1000, "rtt {rtt} min {min}");
            conn.close(0u32.into(), b"");
            assert!(
                accept.await.unwrap(),
                "the server's controller is not probed"
            );
        })
        .await
    }
}
