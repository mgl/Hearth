//! The relay's metrics, read back through an in-memory OpenTelemetry
//! exporter. One per test binary: the meter provider is process-wide.

use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData};
use opentelemetry_sdk::metrics::{InMemoryMetricExporter, PeriodicReader, SdkMeterProvider};

pub struct Exported {
    exporter: InMemoryMetricExporter,
    provider: SdkMeterProvider,
}

impl Exported {
    /// Call it before starting the relay.
    pub fn new() -> Self {
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_reader(PeriodicReader::builder(exporter.clone()).build())
            .build();
        opentelemetry::global::set_meter_provider(provider.clone());
        Self { exporter, provider }
    }

    /// What the metric `name` is now: each of its values with its
    /// attributes, as `key=value` in order.
    pub fn now(&self, name: &str) -> Vec<(String, i64)> {
        self.exporter.reset();
        self.provider.force_flush().unwrap();
        let mut out = Vec::new();
        for rm in self.exporter.get_finished_metrics().unwrap() {
            let metrics = rm.scope_metrics().flat_map(|s| s.metrics());
            for m in metrics.filter(|m| m.name() == name) {
                match m.data() {
                    AggregatedMetrics::U64(MetricData::Sum(s)) => out.extend(
                        s.data_points()
                            .map(|p| (attributes(p.attributes()), p.value() as i64)),
                    ),
                    AggregatedMetrics::U64(MetricData::Gauge(g)) => out.extend(
                        g.data_points()
                            .map(|p| (attributes(p.attributes()), p.value() as i64)),
                    ),
                    AggregatedMetrics::I64(MetricData::Sum(s)) => out.extend(
                        s.data_points()
                            .map(|p| (attributes(p.attributes()), p.value())),
                    ),
                    // how many times something was measured
                    AggregatedMetrics::F64(MetricData::Histogram(h)) => out.extend(
                        h.data_points()
                            .map(|p| (attributes(p.attributes()), p.count() as i64)),
                    ),
                    _ => panic!("{name}: add its type here"),
                }
            }
        }
        out.sort();
        out
    }
}

fn attributes<'a>(a: impl Iterator<Item = &'a opentelemetry::KeyValue>) -> String {
    let mut a: Vec<_> = a.map(|kv| format!("{}={}", kv.key, kv.value)).collect();
    a.sort();
    a.join(" ")
}
