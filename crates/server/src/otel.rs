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

/// Whether an endpoint is configured, and the SDK not disabled. `env`
/// reads an environment variable.
fn configured(env: &impl Fn(&str) -> Option<String>) -> bool {
    let set = |k: &str| env(k).is_some_and(|v| !v.is_empty());
    let disabled = env("OTEL_SDK_DISABLED").is_some_and(|v| v.eq_ignore_ascii_case("true"));
    !disabled
        && (set("OTEL_EXPORTER_OTLP_ENDPOINT")
            || set("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")
            || set("OTEL_EXPORTER_OTLP_METRICS_ENDPOINT"))
}

/// The relay's version, a service name and an instance name unless the
/// environment sets them (the SDK reads `OTEL_SERVICE_NAME` and
/// `OTEL_RESOURCE_ATTRIBUTES` itself).
fn resource(env: &impl Fn(&str) -> Option<String>) -> Resource {
    let mut resource = Resource::builder()
        .with_attribute(KeyValue::new("service.version", env!("CARGO_PKG_VERSION")));
    if env("OTEL_SERVICE_NAME").is_none() {
        resource = resource.with_service_name("hearth-relay");
    }
    // Prometheus turns `service.instance.id` into the `instance` label:
    // fall back on the host name (the container's, under Docker).
    let attrs = env("OTEL_RESOURCE_ATTRIBUTES").unwrap_or_default();
    if !attrs.contains("service.instance.id=")
        && let Some(host) = env("HOSTNAME")
    {
        resource = resource.with_attribute(KeyValue::new("service.instance.id", host));
    }
    resource.build()
}

impl Otel {
    /// Install the global meter and tracer providers, if an endpoint is
    /// configured. `env` reads an environment variable (`|k|
    /// std::env::var(k).ok()`). Call from within the Tokio runtime (the
    /// gRPC client needs it) and before [`crate::start`].
    pub fn init(env: impl Fn(&str) -> Option<String>) -> anyhow::Result<Option<Self>> {
        if !configured(&env) {
            return Ok(None);
        }
        let resource = resource(&env);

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

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry::Key;

    fn env<'a>(vars: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<String> + 'a {
        |k| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn export_needs_an_endpoint_and_the_sdk_enabled() {
        let url = "http://collector:4317";
        assert!(!configured(&env(&[])));
        assert!(!configured(&env(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "")])));
        for k in [
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
            "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
        ] {
            assert!(configured(&env(&[(k, url)])), "{k}");
            assert!(configured(&env(&[
                (k, url),
                ("OTEL_SDK_DISABLED", "false")
            ])));
            assert!(!configured(&env(&[
                (k, url),
                ("OTEL_SDK_DISABLED", "TRUE")
            ])));
        }
    }

    #[test]
    fn the_resource_names_the_relay_and_its_host() {
        let get =
            |r: &Resource, k: &'static str| r.get(&Key::from_static_str(k)).map(|v| v.to_string());
        let r = resource(&env(&[("HOSTNAME", "relay-0")]));
        assert_eq!(get(&r, "service.name").as_deref(), Some("hearth-relay"));
        assert_eq!(get(&r, "service.instance.id").as_deref(), Some("relay-0"));
        assert_eq!(
            get(&r, "service.version").as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        // what the environment sets is left to the SDK
        let r = resource(&env(&[
            ("HOSTNAME", "relay-0"),
            ("OTEL_SERVICE_NAME", "x"),
            ("OTEL_RESOURCE_ATTRIBUTES", "service.instance.id=y"),
        ]));
        assert_ne!(get(&r, "service.name").as_deref(), Some("hearth-relay"));
        assert_eq!(get(&r, "service.instance.id"), None);
    }
}
