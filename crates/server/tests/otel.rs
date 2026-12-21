//! OTLP export: installed only with an endpoint, and shut down with the
//! relay. Its own test binary: the providers are process-wide.
#![cfg(feature = "otel")]

use hearth_server::otel::Otel;
use opentelemetry::trace::{Span, Tracer};

fn recording() -> bool {
    opentelemetry::global::tracer("test")
        .start("span")
        .is_recording()
}

#[tokio::test]
async fn export_starts_with_an_endpoint_and_stops_on_shutdown() {
    assert!(Otel::init(|_| None).unwrap().is_none(), "no endpoint");
    assert!(!recording(), "nothing installed");
    // the exporters read their endpoint themselves: the default one, where
    // nothing listens here, so the final export fails (and is reported)
    let otel =
        Otel::init(|k| (k == "OTEL_EXPORTER_OTLP_ENDPOINT").then(|| "http://127.0.0.1:9".into()))
            .unwrap()
            .expect("an endpoint");
    assert!(recording(), "spans are recorded for export");
    otel.shutdown();
    assert!(!recording(), "the providers are shut down");
}
