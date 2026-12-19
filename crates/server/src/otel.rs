//! OTLP export of the relay's traces and metrics (`otel` feature), to an
//! OpenTelemetry Collector or any OTLP/gRPC backend.
//!
//! Off unless an endpoint is configured. The standard variables apply:
//! `OTEL_EXPORTER_OTLP_ENDPOINT` (e.g. `http://otel-collector:4317`),
//! `OTEL_EXPORTER_OTLP_HEADERS`, `OTEL_EXPORTER_OTLP_COMPRESSION` (`gzip`),
//! the per-signal `OTEL_EXPORTER_OTLP_{TRACES,METRICS}_*` variants,
//! `OTEL_SERVICE_NAME` (default `hearth-relay`), `OTEL_RESOURCE_ATTRIBUTES`,
//! `OTEL_METRIC_EXPORT_INTERVAL` and `OTEL_SDK_DISABLED`.

use anyhow::Context;
use opentelemetry::KeyValue;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use opentelemetry_sdk::trace::{SdkTracerProvider, Tracer};

/// The installed providers; flushed by [`Otel::shutdown`].
pub struct Otel {
    traces: SdkTracerProvider,
    metrics: SdkMeterProvider,
}

fn configured() -> bool {
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    let disabled = std::env::var("OTEL_SDK_DISABLED").is_ok_and(|v| v.eq_ignore_ascii_case("true"));
    !disabled
        && (set("OTEL_EXPORTER_OTLP_ENDPOINT")
            || set("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")
            || set("OTEL_EXPORTER_OTLP_METRICS_ENDPOINT"))
}

impl Otel {
    /// Install the global meter provider and build the tracer provider, if
    /// an endpoint is configured. Call from within the Tokio runtime (the
    /// gRPC client needs it) and before [`crate::start`].
    pub fn init() -> anyhow::Result<Option<Self>> {
        if !configured() {
            return Ok(None);
        }
        let mut resource = Resource::builder()
            .with_attribute(KeyValue::new("service.version", env!("CARGO_PKG_VERSION")));
        if std::env::var_os("OTEL_SERVICE_NAME").is_none() {
            resource = resource.with_service_name("hearth-relay");
        }
        // Prometheus turns `service.instance.id` into the `instance` label:
        // fall back on the host name (the container's, under Docker).
        let attrs = std::env::var("OTEL_RESOURCE_ATTRIBUTES").unwrap_or_default();
        if !attrs.contains("service.instance.id=")
            && let Ok(host) = std::env::var("HOSTNAME")
        {
            resource = resource.with_attribute(KeyValue::new("service.instance.id", host));
        }
        let resource = resource.build();

        let spans = opentelemetry_otlp::SpanExporter::builder()
            .with_tonic()
            .build()
            .context("OTLP span exporter")?;
        let traces = SdkTracerProvider::builder()
            .with_resource(resource.clone())
            .with_batch_exporter(spans)
            .build();

        let metrics = opentelemetry_otlp::MetricExporter::builder()
            .with_tonic()
            .build()
            .context("OTLP metric exporter")?;
        let metrics = SdkMeterProvider::builder()
            .with_resource(resource)
            .with_periodic_exporter(metrics)
            .build();
        opentelemetry::global::set_meter_provider(metrics.clone());
        opentelemetry::global::set_tracer_provider(traces.clone());
        Ok(Some(Self { traces, metrics }))
    }

    /// The tracer behind the `tracing` bridge (`tracing-opentelemetry`).
    pub fn tracer(&self) -> Tracer {
        use opentelemetry::trace::TracerProvider as _;
        self.traces.tracer("hearth-relay")
    }

    /// Export what is still buffered.
    pub fn shutdown(self) {
        if let Err(e) = self.traces.shutdown() {
            eprintln!("otel: traces: {e}");
        }
        if let Err(e) = self.metrics.shutdown() {
            eprintln!("otel: metrics: {e}");
        }
    }
}
