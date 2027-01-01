//! Relay metrics, through the OpenTelemetry API. The binary installs an OTLP
//! exporter when built with the `otel` feature and given an endpoint
//! (`OTEL_EXPORTER_OTLP_ENDPOINT`); otherwise every instrument is a no-op.
//!
//! Only aggregate counts leave the relay: no identity, room, address or
//! message size of a single user is ever an attribute.

use crate::Shared;
use crate::health::Share;
use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Histogram, Meter, UpDownCounter};
use std::sync::{Arc, LazyLock, Weak};
use std::time::Instant;
use tracing::Level;
use tracing_subscriber::layer::{Context, Layer};

pub(crate) struct Metrics {
    /// Connections open now (past the Hearth handshake, signed in or
    /// anonymous: a client holds one of each), by transport.
    pub connections: UpDownCounter<i64>,
    /// Handshakes, by transport and result (`ok`, `failed`).
    pub handshakes: Counter<u64>,
    /// Connections turned away before the Hearth handshake, by transport and
    /// reason (`limit`, `ip_limit`, `tls`, `protocol`,
    /// `websocket`, `timeout`).
    pub rejected: Counter<u64>,
    /// End-to-end messages accepted, per recipient, by delivery
    /// (`online`: pushed to a connected recipient, `queued`: stored).
    pub messages: Counter<u64>,
    /// Bytes of end-to-end payload accepted (all recipients).
    pub message_bytes: Counter<u64>,
    /// Devices that were away and woken, or not, by what became of it.
    pub wakes: Counter<u64>,
    /// Requests refused, by error code.
    pub refusals: Counter<u64>,
    /// Connections closed for what no app of ours does.
    pub misbehaved: Counter<u64>,
    /// Media datagrams received from talkers.
    pub datagrams_in: Counter<u64>,
    /// Media datagrams sent on to listeners.
    pub datagrams_out: Counter<u64>,
    /// Media datagrams dropped, by reason (`rate_limit`, `call_rate`,
    /// `oversize`, `malformed`, `pacing`).
    pub datagrams_dropped: Counter<u64>,
    /// Attachment bytes, by direction (`upload`, `download`).
    pub blob_bytes: Counter<u64>,
    /// How long requests take, by kind, once their turn has come.
    pub request_time: Histogram<f64>,
    /// How long the disk (`sync`, `file`) and the bucket (`bucket_read`,
    /// `bucket_write`) take, by result.
    pub storage_time: Histogram<f64>,
    /// Warnings and errors logged, by level.
    pub problems: Counter<u64>,
}

/// Seconds: from what memory answers to what a client gives up on.
const TIMES: [f64; 15] = [
    0.00025, 0.0005, 0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

fn meter() -> Meter {
    opentelemetry::global::meter_with_scope(
        opentelemetry::InstrumentationScope::builder("hearth-relay")
            .with_version(env!("CARGO_PKG_VERSION"))
            .build(),
    )
}

/// Instruments are created on first use: an SDK must be installed before
/// [`crate::start`] for them to record anything.
pub(crate) static METRICS: LazyLock<Metrics> = LazyLock::new(|| {
    let m = meter();
    Metrics {
        connections: m
            .i64_up_down_counter("hearth.relay.connections")
            .with_description("Connections open, signed in or anonymous")
            .build(),
        handshakes: m
            .u64_counter("hearth.relay.handshakes")
            .with_description("Connection handshakes, by transport and result")
            .build(),
        rejected: m
            .u64_counter("hearth.relay.connections.rejected")
            .with_description("Connections turned away before the Hearth handshake, by reason")
            .build(),
        messages: m
            .u64_counter("hearth.relay.messages")
            .with_description("End-to-end messages accepted, per recipient")
            .build(),
        message_bytes: m
            .u64_counter("hearth.relay.message.bytes")
            .with_description("End-to-end payload bytes accepted, all recipients")
            .with_unit("By")
            .build(),
        wakes: m
            .u64_counter("hearth.relay.wakes")
            .with_description("Requests to push services to wake a device, by result")
            .build(),
        refusals: m
            .u64_counter("hearth.relay.refusals")
            .with_description("Requests refused, by error code")
            .build(),
        misbehaved: m
            .u64_counter("hearth.relay.connections.misbehaved")
            .with_description("Connections closed for doing what no Hearth app does")
            .build(),
        datagrams_in: m
            .u64_counter("hearth.relay.datagrams.received")
            .with_description("Media datagrams received from talkers")
            .build(),
        datagrams_out: m
            .u64_counter("hearth.relay.datagrams.forwarded")
            .with_description("Media datagrams forwarded to listeners")
            .build(),
        datagrams_dropped: m
            .u64_counter("hearth.relay.datagrams.dropped")
            .with_description("Media datagrams dropped, by reason")
            .build(),
        blob_bytes: m
            .u64_counter("hearth.relay.blob.bytes")
            .with_description("Attachment bytes uploaded and downloaded, by direction")
            .with_unit("By")
            .build(),
        request_time: m
            .f64_histogram("hearth.relay.request.duration")
            .with_description("Time to handle a request, by kind")
            .with_unit("s")
            .with_boundaries(TIMES.to_vec())
            .build(),
        storage_time: m
            .f64_histogram("hearth.relay.storage.duration")
            .with_description("Time the disk or the bucket took, by operation and result")
            .with_unit("s")
            .with_boundaries(TIMES.to_vec())
            .build(),
        problems: m
            .u64_counter("hearth.relay.logged")
            .with_description("Warnings and errors logged, by level")
            .build(),
    }
});

/// What the gauges say now, read from the relay at each export; nothing for
/// what does not apply to it.
type Read = fn(&crate::Shared) -> Option<u64>;

const GAUGES: [(&str, &str, &str, Read); 19] = [
    (
        "hearth.relay.rooms",
        "",
        "Call rooms with at least one member",
        |s| Some(s.rooms.counts().0 as u64),
    ),
    (
        "hearth.relay.room_members",
        "",
        "Members of all call rooms",
        |s| Some(s.rooms.counts().1 as u64),
    ),
    (
        "hearth.relay.cluster.relays",
        "",
        "Relays of the cluster, this one included",
        |s| Some(s.cluster.counts().0 as u64),
    ),
    (
        "hearth.relay.cluster.reachable",
        "",
        "Relays of the cluster that this one reaches, itself included",
        |s| Some(s.cluster.counts().1 as u64),
    ),
    (
        "hearth.relay.connection_limit",
        "",
        "Most connections open at once",
        |s| Some(s.config.read().connections.max as u64),
    ),
    (
        "hearth.relay.queued_messages",
        "",
        "Messages stored for offline recipients",
        |s| Some(s.store.queued().0),
    ),
    (
        "hearth.relay.queued_bytes",
        "By",
        "Bytes of the messages stored for offline recipients",
        |s| Some(s.store.queued().1),
    ),
    (
        "hearth.relay.queued_limit_bytes",
        "By",
        "Most bytes of messages the relay stores",
        |s| Some(s.config.read().messages.storage),
    ),
    ("hearth.relay.blobs", "", "Attachments stored", |s| {
        Some(s.blobs.stored().0)
    }),
    (
        "hearth.relay.blob.stored_bytes",
        "By",
        "Bytes of the attachments stored",
        |s| Some(s.blobs.stored().1),
    ),
    (
        "hearth.relay.blob.storage_limit_bytes",
        "By",
        "Most bytes of attachments the relay stores",
        |s| Some(s.config.read().files.storage),
    ),
    (
        "hearth.relay.storage.failing",
        "",
        "1 while the disk refuses what the relay stores, 0 otherwise",
        |s| Some(s.store.failing().into()),
    ),
    (
        "hearth.relay.slow",
        "",
        "1 while people wait longer than they should, 0 otherwise",
        |s| Some(s.health.is_slow().into()),
    ),
    (
        "hearth.relay.disk.used_bytes",
        "By",
        "Bytes used on the disk of the data folder, by anything",
        |s| s.health.disk().map(|d| d.used),
    ),
    (
        "hearth.relay.disk.size_bytes",
        "By",
        "Size of that disk",
        |s| s.health.disk().map(|d| d.max),
    ),
    (
        "hearth.relay.certificate.expires",
        "s",
        "When the operator's certificate for browsers expires, as a Unix time",
        |s| s.certs.expires(),
    ),
    ("process.uptime", "s", "Time since the relay started", |s| {
        Some(s.started.elapsed().as_secs())
    }),
    (
        "process.memory.usage",
        "By",
        "Physical memory in use (Linux)",
        |_| memory(),
    ),
    (
        "process.open_file_descriptor.count",
        "",
        "Files and sockets open (Linux)",
        |_| open_files().map(|f| f.used),
    ),
];

/// Gauges read from the relay's state at each export.
pub(crate) fn register_gauges(shared: &Arc<Shared>) {
    // from zero, or the first one would not show as an increase
    for level in ["warn", "error"] {
        METRICS.problems.add(0, &[KeyValue::new("level", level)]);
    }
    let m = meter();
    for (name, unit, description, read) in GAUGES {
        let s: Weak<Shared> = Arc::downgrade(shared);
        m.u64_observable_gauge(name)
            .with_description(description)
            .with_unit(unit)
            .with_callback(move |o| {
                if let Some(value) = s.upgrade().and_then(|s| read(&s)) {
                    o.observe(value, &[]);
                }
            })
            .build();
    }
}

pub(crate) fn memory() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let kib: u64 = line.trim().strip_suffix(" kB")?.parse().ok()?;
    Some(kib * 1024)
}

/// The memory of the machine (Linux).
pub(crate) fn memory_left() -> Option<Share> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kib = |name: &str| {
        let line = info.lines().find_map(|l| l.strip_prefix(name))?;
        line.trim().strip_suffix(" kB")?.parse::<u64>().ok()
    };
    let (max, left) = (kib("MemTotal:")? * 1024, kib("MemAvailable:")? * 1024);
    let used = max.saturating_sub(left);
    Some(Share { used, max })
}

/// Files and sockets open, of those the system allows (Linux).
pub(crate) fn open_files() -> Option<Share> {
    let used = std::fs::read_dir("/proc/self/fd").ok()?.count() as u64;
    let limits = std::fs::read_to_string("/proc/self/limits").ok()?;
    let max = limits
        .lines()
        .find_map(|l| l.strip_prefix("Max open files"));
    let max = max?.split_whitespace().next()?;
    // or "unlimited"
    let max = max.parse().unwrap_or(u64::MAX);
    Some(Share { used, max })
}

/// Count how long a use of the disk or of the bucket took since `started`.
pub(crate) fn stored(operation: &'static str, started: Instant, ok: bool) {
    METRICS.storage_time.record(
        started.elapsed().as_secs_f64(),
        &[
            KeyValue::new("operation", operation),
            KeyValue::new("result", if ok { "ok" } else { "failed" }),
        ],
    );
}

/// Counts the warnings and the errors that the relay logs.
pub struct CountProblems;

impl<S: tracing::Subscriber> Layer<S> for CountProblems {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        let level = match *event.metadata().level() {
            Level::ERROR => "error",
            Level::WARN => "warn",
            _ => return,
        };
        // not those of the export itself, which would count without end
        if event.metadata().target().starts_with("hearth") {
            METRICS.problems.add(1, &[KeyValue::new("level", level)]);
        }
    }
}

pub(crate) fn transport(web: bool, tcp: bool) -> KeyValue {
    KeyValue::new(
        "transport",
        match (web, tcp) {
            (true, true) => "websocket",
            (true, false) => "webtransport",
            (false, true) => "tcp",
            (false, false) => "quic",
        },
    )
}

/// Count a connection turned away before the Hearth handshake.
pub(crate) fn rejected(transport: &'static str, reason: &'static str) {
    METRICS.rejected.add(
        1,
        &[
            KeyValue::new("transport", transport),
            KeyValue::new("reason", reason),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_process_is_measured() {
        let before = memory().unwrap();
        assert!(before > 1 << 20, "{before}");
        let block = std::hint::black_box(vec![1u8; 64 << 20]);
        assert!(memory().unwrap() >= before + (48 << 20));
        drop(block);
        let some: Vec<_> = (0..200)
            .map(|_| std::fs::File::open("/dev/null").unwrap())
            .collect();
        assert!(open_files().unwrap().used > some.len() as u64);
        let all = memory_left().unwrap();
        assert!(all.used >= memory().unwrap() && all.max > all.used);
        assert!(open_files().unwrap().max >= 256);
    }
}
