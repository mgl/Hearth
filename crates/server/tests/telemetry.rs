//! The relay's metrics, read back through an in-memory OpenTelemetry
//! exporter. Its own test binary: the meter provider is process-wide.

mod common;

use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData, ResourceMetrics};
use opentelemetry_sdk::metrics::{InMemoryMetricExporter, PeriodicReader, SdkMeterProvider};
use std::time::Duration;

/// Every data point of the metric `name`, as (attributes, value).
fn points(metrics: &[ResourceMetrics], name: &str) -> Vec<(Vec<(String, String)>, u64)> {
    let mut out = Vec::new();
    for rm in metrics {
        for sm in rm.scope_metrics() {
            for m in sm.metrics().filter(|m| m.name() == name) {
                let attrs = |a: &mut dyn Iterator<Item = &opentelemetry::KeyValue>| {
                    let mut v: Vec<_> = a
                        .map(|kv| (kv.key.to_string(), kv.value.to_string()))
                        .collect();
                    v.sort();
                    v
                };
                match m.data() {
                    AggregatedMetrics::U64(MetricData::Sum(s)) => out.extend(
                        s.data_points()
                            .map(|p| (attrs(&mut p.attributes()), p.value())),
                    ),
                    AggregatedMetrics::U64(MetricData::Gauge(g)) => out.extend(
                        g.data_points()
                            .map(|p| (attrs(&mut p.attributes()), p.value())),
                    ),
                    _ => {}
                }
            }
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusals_and_gauges_are_exported() {
    let exporter = InMemoryMetricExporter::default();
    let provider = SdkMeterProvider::builder()
        .with_reader(PeriodicReader::builder(exporter.clone()).build())
        .build();
    opentelemetry::global::set_meter_provider(provider.clone());

    tokio::time::timeout(Duration::from_secs(30), async {
        let server = hearth_server::start(hearth_server::Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            // every connection from this address is turned away
            connections: hearth_server::config::Connections { max: 77, per_ip: 0 },
            ..Default::default()
        })
        .await
        .unwrap();
        let mut tcp = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        // the relay closes it without a word
        let mut buf = [0u8; 1];
        let n = tokio::time::timeout(
            Duration::from_secs(3),
            tokio::io::AsyncReadExt::read(&mut tcp, &mut buf),
        )
        .await
        .expect("still open");
        assert!(matches!(n, Ok(0) | Err(_)), "{n:?}");
        assert!(common::quic(server.addr).await.is_err());

        provider.force_flush().unwrap();
        let metrics = exporter.get_finished_metrics().unwrap();
        let attrs = |t: &str, r: &str| {
            vec![
                ("reason".to_string(), r.to_string()),
                ("transport".to_string(), t.to_string()),
            ]
        };
        let mut rejected = points(&metrics, "hearth.relay.connections.rejected");
        rejected.sort();
        let [(quic, quic_n), (tcp, tcp_n)] = &rejected[..] else {
            panic!("{rejected:?}")
        };
        assert_eq!(
            (quic, tcp, *tcp_n),
            (&attrs("quic", "ip_limit"), &attrs("tcp", "ip_limit"), 1)
        );
        // a QUIC client may send its first packet again before the refusal
        // reaches it, and be refused again: at least once
        assert!(*quic_n >= 1, "{rejected:?}");
        assert_eq!(
            points(&metrics, "hearth.relay.connection_limit"),
            vec![(vec![], 77)]
        );
        for gauge in [
            "hearth.relay.rooms",
            "hearth.relay.room_members",
            "hearth.relay.queued_messages",
            "hearth.relay.blobs",
            "hearth.relay.blob.stored_bytes",
        ] {
            assert_eq!(points(&metrics, gauge), vec![(vec![], 0)], "{gauge}");
        }
        let limit = hearth_server::Config::default().files.storage;
        assert_eq!(
            points(&metrics, "hearth.relay.blob.storage_limit_bytes"),
            vec![(vec![], limit)]
        );
        server.shutdown().await;
    })
    .await
    .expect("timed out");
}
