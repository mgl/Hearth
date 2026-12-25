//! Relay metrics, through the OpenTelemetry API. The binary installs an OTLP
//! exporter when built with the `otel` feature and given an endpoint
//! (`OTEL_EXPORTER_OTLP_ENDPOINT`); otherwise every instrument is a no-op.
//!
//! Only aggregate counts leave the relay: no identity, room, address or
//! message size of a single user is ever an attribute.

use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Meter, UpDownCounter};
use std::sync::{Arc, LazyLock, Weak};

pub(crate) struct Metrics {
    /// Connections open now (past the Hearth handshake, signed in or
    /// anonymous: a client holds one of each), by transport.
    pub connections: UpDownCounter<i64>,
    /// Handshakes, by transport and result (`ok`, `failed`).
    pub handshakes: Counter<u64>,
    /// Connections turned away before the Hearth handshake, by transport and
    /// reason (`limit`, `ip_limit`, `tls`, `protocol`, `webtransport`,
    /// `websocket`, `timeout`).
    pub rejected: Counter<u64>,
    /// End-to-end messages accepted, per recipient, by delivery
    /// (`online`: pushed to a connected recipient, `queued`: stored).
    pub messages: Counter<u64>,
    /// Bytes of end-to-end payload accepted (all recipients).
    pub message_bytes: Counter<u64>,
    /// Requests refused, by error code.
    pub refusals: Counter<u64>,
    /// Media datagrams received from talkers.
    pub datagrams_in: Counter<u64>,
    /// Media datagrams sent on to listeners.
    pub datagrams_out: Counter<u64>,
    /// Media datagrams dropped, by reason (`rate_limit`, `oversize`, `pacing`).
    pub datagrams_dropped: Counter<u64>,
    /// Attachment bytes, by direction (`upload`, `download`).
    pub blob_bytes: Counter<u64>,
}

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
        refusals: m
            .u64_counter("hearth.relay.refusals")
            .with_description("Requests refused, by error code")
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
    }
});

/// Gauges read from the relay's state at each export.
pub(crate) fn register_gauges(shared: &Arc<crate::Shared>) {
    let m = meter();
    let s: Weak<crate::Shared> = Arc::downgrade(shared);
    m.u64_observable_gauge("hearth.relay.rooms")
        .with_description("Call rooms with at least one member")
        .with_callback(move |o| {
            if let Some(s) = s.upgrade() {
                o.observe(s.rooms.counts().0 as u64, &[]);
            }
        })
        .build();
    type Count = fn((usize, usize)) -> usize;
    let relays: [(_, _, Count); 2] = [
        (
            "hearth.relay.cluster.relays",
            "Relays of the cluster, this one included",
            |(all, _)| all,
        ),
        (
            "hearth.relay.cluster.reachable",
            "Relays of the cluster that this one reaches, itself included",
            |(_, reached)| reached,
        ),
    ];
    for (name, description, count) in relays {
        let s: Weak<crate::Shared> = Arc::downgrade(shared);
        m.u64_observable_gauge(name)
            .with_description(description)
            .with_callback(move |o| {
                if let Some(s) = s.upgrade() {
                    o.observe(count(s.cluster.counts()) as u64, &[]);
                }
            })
            .build();
    }
    let s: Weak<crate::Shared> = Arc::downgrade(shared);
    m.u64_observable_gauge("hearth.relay.room_members")
        .with_description("Members of all call rooms")
        .with_callback(move |o| {
            if let Some(s) = s.upgrade() {
                o.observe(s.rooms.counts().1 as u64, &[]);
            }
        })
        .build();
    let s: Weak<crate::Shared> = Arc::downgrade(shared);
    m.u64_observable_gauge("hearth.relay.connection_limit")
        .with_description("Most connections open at once")
        .with_callback(move |o| {
            if let Some(s) = s.upgrade() {
                o.observe(s.config.read().connections.max as u64, &[]);
            }
        })
        .build();
    let s: Weak<crate::Shared> = Arc::downgrade(shared);
    m.u64_observable_gauge("hearth.relay.queued_messages")
        .with_description("Messages stored for offline recipients")
        .with_callback(move |o| {
            if let Some(s) = s.upgrade() {
                o.observe(s.store.queued().0, &[]);
            }
        })
        .build();
    let s: Weak<crate::Shared> = Arc::downgrade(shared);
    m.u64_observable_gauge("hearth.relay.queued_bytes")
        .with_description("Bytes of the messages stored for offline recipients")
        .with_unit("By")
        .with_callback(move |o| {
            if let Some(s) = s.upgrade() {
                o.observe(s.store.queued().1, &[]);
            }
        })
        .build();
    let s: Weak<crate::Shared> = Arc::downgrade(shared);
    m.u64_observable_gauge("hearth.relay.queued_limit_bytes")
        .with_description("Most bytes of messages the relay stores")
        .with_unit("By")
        .with_callback(move |o| {
            if let Some(s) = s.upgrade() {
                o.observe(s.config.read().messages.storage, &[]);
            }
        })
        .build();
    let s: Weak<crate::Shared> = Arc::downgrade(shared);
    m.u64_observable_gauge("hearth.relay.blobs")
        .with_description("Attachments stored")
        .with_callback(move |o| {
            if let Some(s) = s.upgrade() {
                o.observe(s.blobs.stored().0, &[]);
            }
        })
        .build();
    let s: Weak<crate::Shared> = Arc::downgrade(shared);
    m.u64_observable_gauge("hearth.relay.blob.stored_bytes")
        .with_description("Bytes of the attachments stored")
        .with_unit("By")
        .with_callback(move |o| {
            if let Some(s) = s.upgrade() {
                o.observe(s.blobs.stored().1, &[]);
            }
        })
        .build();
    let s: Weak<crate::Shared> = Arc::downgrade(shared);
    m.u64_observable_gauge("hearth.relay.blob.storage_limit_bytes")
        .with_description("Most bytes of attachments the relay stores")
        .with_unit("By")
        .with_callback(move |o| {
            if let Some(s) = s.upgrade() {
                o.observe(s.config.read().files.storage, &[]);
            }
        })
        .build();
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
