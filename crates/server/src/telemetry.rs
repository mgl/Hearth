//! Relay metrics, through the OpenTelemetry API. The binary installs an OTLP
//! exporter when built with the `otel` feature and given an endpoint
//! (`OTEL_EXPORTER_OTLP_ENDPOINT`); otherwise every instrument is a no-op.
//!
//! Only aggregate counts leave the relay: no identity, room, address or
//! message size of a single user is ever an attribute.

use crate::Shared;
use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Histogram, Meter, UpDownCounter};
use std::sync::{Arc, LazyLock, Weak};
use std::time::{Duration, Instant};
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

const GAUGES: [(&str, &str, &str, Read); 16] = [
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
        |_| open_files(),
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

fn memory() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let kib: u64 = line.trim().strip_suffix(" kB")?.parse().ok()?;
    Some(kib * 1024)
}

fn open_files() -> Option<u64> {
    Some(std::fs::read_dir("/proc/self/fd").ok()?.count() as u64)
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

/// How often limits are looked at.
const LOOK: Duration = Duration::from_secs(15);
/// How often the log says how the relay does, in looks: every hour.
const STATUS: u64 = 240;
/// What is left to a certificate when the log warns, in seconds: 2 days.
const EXPIRES_SOON: u64 = 172_800;

/// `expires` is in seconds, `now` in milliseconds.
fn soon(expires: u64, now: u64) -> bool {
    expires < now / 1000 + EXPIRES_SOON
}

/// Something to warn of once, until it is over.
#[derive(Default)]
struct Alarm(bool);

impl Alarm {
    /// Whether to warn now that `used` of `max` is in use: from 90 %, and not
    /// again before it went under 80 %.
    fn nearly_full(&mut self, used: u64, max: u64) -> bool {
        let share = used as f64 / max as f64;
        self.starts(share >= if self.0 { 0.8 } else { 0.9 })
    }

    fn starts(&mut self, on: bool) -> bool {
        !std::mem::replace(&mut self.0, on) && on
    }
}

/// Log how the relay does, for operators without metrics: every hour, and
/// when it comes near a limit.
pub(crate) async fn watch(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(LOOK);
    let [mut connections, mut messages, mut files, mut certificate] = <[Alarm; 4]>::default();
    let near = |alarm: &mut Alarm, used: u64, max: u64, what: &str, then: &str| {
        if alarm.nearly_full(used, max) {
            tracing::warn!(used, max, "nearly at the limit of {what}: {then}");
        }
    };
    let mut looks = 0u64;
    loop {
        tick.tick().await;
        looks += 1;
        let config = shared.config.read().clone();
        let open = shared.conns.len() as u64;
        near(
            &mut connections,
            open,
            config.connections.max as u64,
            "connections.max",
            "new clients will be turned away",
        );
        let (queued, queued_bytes) = shared.store.queued();
        near(
            &mut messages,
            queued_bytes,
            config.messages.storage,
            "messages.storage",
            "messages to people who are away will be refused",
        );
        let (stored, stored_bytes) = shared.blobs.stored();
        near(
            &mut files,
            stored_bytes,
            config.files.storage,
            "files.storage",
            "the oldest files will go early",
        );
        let now = hearth_proto::now_millis();
        let expires = shared.certs.expires();
        if certificate.starts(expires.is_some_and(|at| soon(at, now))) {
            tracing::warn!(
                "browsers.certificate expires in less than 2 days: browsers will not connect"
            );
        }
        if looks.is_multiple_of(STATUS) {
            let (calls, in_calls) = shared.rooms.counts();
            tracing::info!(
                connections = open,
                calls,
                in_calls,
                queued_messages = queued,
                queued_bytes,
                files = stored,
                files_bytes = stored_bytes,
                "status"
            );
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

    #[test]
    fn an_alarm_goes_off_once_until_it_is_over() {
        let mut a = Alarm::default();
        let said = [89, 90, 95, 85, 80, 90, 79, 89, 90].map(|used| a.nearly_full(used, 100));
        let expected = [false, true, false, false, false, false, false, false, true];
        assert_eq!(said, expected);
        assert!(
            !Alarm::default().nearly_full(0, 0),
            "nothing allowed or used"
        );
    }

    #[test]
    fn a_certificate_expires_soon_two_days_before() {
        assert!(soon(9, 10_000) && soon(172_809, 10_000));
        assert!(!soon(172_810, 10_000) && !soon(400_000, 10_000));
    }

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
        assert!(open_files().unwrap() > some.len() as u64);
    }
}
