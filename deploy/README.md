# Deploying Hearth

| What | Where |
|---|---|
| Relay image (distroless, non-root) | `ghcr.io/mgl/hearth-relay`, built from [`Dockerfile`](../Dockerfile) target `relay` |
| Web client image (`hearth-web serve`) | `ghcr.io/mgl/hearth-web`, target `web` |
| Single host with monitoring | [`compose/`](compose/) |
| Kubernetes | Helm chart [`helm/hearth`](helm/hearth/) |
| Grafana dashboard | [`helm/hearth/dashboards/hearth-relay.json`](helm/hearth/dashboards/hearth-relay.json) |
| Prometheus alerts | [`helm/hearth/rules/hearth-relay.rules.yaml`](helm/hearth/rules/hearth-relay.rules.yaml) |

The relay only ever sees ciphertext. It needs UDP (QUIC and WebTransport)
and TCP (TLS fallback for networks that block UDP) on the same port, 7443
by default.

## Single host: Docker Compose

```bash
cd deploy/compose
GRAFANA_ADMIN_PASSWORD=change-me docker compose up -d
```

This starts the relay, an OpenTelemetry Collector, Prometheus (with the
alert rules) and Grafana (with the **Hearth relay** dashboard as its home
page). Grafana and Prometheus listen on localhost only:
<http://localhost:3000> and <http://localhost:9090>. Add
`--profile web` to also serve the browser client on port 8080 (put a TLS
reverse proxy in front: browsers only allow the microphone on HTTPS).

| Variable | Default | Meaning |
|---|---|---|
| `GRAFANA_ADMIN_PASSWORD` | (required) | Grafana's `admin` password |
| `HEARTH_RELAY_IMAGE` / `HEARTH_WEB_IMAGE` | `ghcr.io/mgl/hearth-{relay,web}:latest` | Images to run |
| `HEARTH_ENVIRONMENT` | `production` | `deployment.environment` label on the metrics |
| `HEARTH_WEB_RELAY` | page host, port 7443 | Relay address the web client uses |
| `HEARTH_FILES_STORAGE`, `HEARTH_LOG_LEVEL`, … | see [`relay.toml`](../crates/server/relay.toml) | Settings of the relay; `compose.yaml` lists those it passes on |
| `HEARTH_ALERTS_URL`, `HEARTH_ALERTS_FORMAT` | none, `text` | Where the relay [tells you](https://mgl.github.io/Hearth/relay/operate/#be-told-of-problems) of problems |
| `PROMETHEUS_RETENTION` | `30d` | How long Prometheus keeps metrics |

To try the dashboard with traffic, run the load generator against the relay:

```bash
cargo run --release -p hearth-client --example loadgen -- 127.0.0.1:7443 4 5 600
```

## Kubernetes: Helm

```bash
helm install hearth deploy/helm/hearth \
  --set relay.opentelemetry.endpoint=http://otel-collector.observability:4317 \
  --set grafana.dashboards.enabled=true \
  --set prometheusRule.enabled=true --set prometheusRule.labels.release=kube-prometheus-stack
```

The relay runs as a StatefulSet (its TLS identity, the
offline message queues and the encrypted files live on a persistent volume,
60 GiB by default; `relay.bucket.*` keeps the files in an S3 bucket
instead) behind a `LoadBalancer`
service with `externalTrafficPolicy: Local`, so the relay sees client
addresses (needed for per-address limits). To serve the web client too, set
`web.enabled=true` and `web.ingress.*`. Every option is documented in
[`values.yaml`](helm/hearth/values.yaml).

`relay.replicas=3` runs three relays as [one
service](https://mgl.github.io/Hearth/relay/cluster/): any one
of them can stop. The chart makes the secret they share, and Kubernetes updates
them one after the other. Decide it before clients connect: their certificate
is not the one of a single relay. With `externalTrafficPolicy: Local`, the load
balancer only sends clients to machines that run a relay.

`relay.config` holds the relay's own settings, as the text of its
[configuration file](../crates/server/relay.toml). After a `helm upgrade`
that changes them, the relay applies them without a restart, once Kubernetes
has updated the file (about a minute).

Browsers check the relay's certificate. Without a CA certificate, the relay
uses short-lived self-signed certificates that the page must pin
(`?pins=`, printed in the relay log); for a stable setup, give it a
certificate (for example from cert-manager) with
`relay.webCertificate.secretName` and `relay.webCertificate.hostNames`.

## Observability

The relay exports metrics and traces over OTLP/gRPC when
`OTEL_EXPORTER_OTLP_ENDPOINT` is set (the standard `OTEL_*` variables apply,
for example `OTEL_METRIC_EXPORT_INTERVAL` and `OTEL_EXPORTER_OTLP_HEADERS`).
Metrics carry aggregate counts only: no identity, room, address or message
size of a single user is ever an attribute. A trace is one connection: how it
came (QUIC, TCP...), when it opened and when it closed, not whose it was.

Logs go to stdout, as JSON in the images (`HEARTH_LOG_FORMAT=json`), one object
per line, crashes included. Without a collector they are enough to follow a
relay: every hour a `status` line has its connections, calls, waiting messages
and files, and a warning comes when something is full, slow or failing. The relay
can [send the same warnings](https://mgl.github.io/Hearth/relay/operate/) to a
phone or a messenger, and `hearth-server status` shows them, here with
`docker compose exec relay hearth-server status`. At `info` they name no client; `debug`
shows addresses.

| Metric (Prometheus name) | Type | Labels |
|---|---|---|
| `hearth_relay_connections` | gauge | `transport` (`quic`, `webtransport`, `tcp`) |
| `hearth_relay_connection_limit` | gauge | |
| `hearth_relay_handshakes_total` | counter | `transport`, `result` (`ok`, `failed`) |
| `hearth_relay_connections_rejected_total` | counter | `transport`, `reason` (`limit`, `ip_limit`, `tls`, `protocol`, `timeout`) |
| `hearth_relay_connections_misbehaved_total` | counter | connections closed for doing what no Hearth app does |
| `hearth_relay_messages_total` | counter | `delivery` (`online`, `queued`) |
| `hearth_relay_message_bytes_total` | counter | |
| `hearth_relay_refusals_total` | counter | `code` |
| `hearth_relay_queued_messages` | gauge | |
| `hearth_relay_queued_bytes`, `hearth_relay_queued_limit_bytes` | gauge | |
| `hearth_relay_rooms`, `hearth_relay_room_members` | gauge | |
| `hearth_relay_datagrams_received_total`, `hearth_relay_datagrams_forwarded_total` | counter | |
| `hearth_relay_datagrams_dropped_total` | counter | `reason` (`pacing`, `rate_limit`, `call_rate`, `oversize`, `malformed`) |
| `hearth_relay_blob_bytes_total` | counter | `direction` (`upload`, `download`) |
| `hearth_relay_blobs`, `hearth_relay_blob_stored_bytes` | gauge | |
| `hearth_relay_blob_storage_limit_bytes` | gauge | |
| `hearth_relay_request_duration_seconds` | histogram | `request` (`send`, `fetch_bundle`, `get_tokens`, `create_file`, `join_call`...) |
| `hearth_relay_storage_duration_seconds` | histogram | `operation` (`sync` and `file` on the disk, `bucket_read`, `bucket_write`), `result` (`ok`, `failed`) |
| `hearth_relay_storage_failing` | gauge | 1 while the disk refuses what the relay stores |
| `hearth_relay_slow` | gauge | 1 while people wait longer than they should |
| `hearth_relay_disk_used_bytes`, `hearth_relay_disk_size_bytes` | gauge | the disk of the data folder, whoever uses it; not on Windows |
| `hearth_relay_certificate_expires_seconds` | gauge | Unix time; only with a certificate of yours for browsers |
| `hearth_relay_logged_total` | counter | `level` (`warn`, `error`) |
| `process_uptime_seconds`, `process_memory_usage_bytes`, `process_open_file_descriptor_count` | gauge | the last two on Linux |
| `hearth_relay_cluster_relays`, `hearth_relay_cluster_reachable` | gauge | relays there should be, and those this one reaches |

`job` is the service name (`hearth-relay`) and `instance` the pod or
container name.

**Dashboard.** Overview (connections, call rooms, people in calls, queued
messages, media rate and drop ratio), connections by transport, handshakes
and rejections, rooms, media forwarding and drops by reason, message
delivery and throughput, refusals, how long requests and storage take, warnings
and errors logged, memory, and pod CPU and memory when cAdvisor
metrics are available. With the chart, `grafana.dashboards.enabled=true`
creates a ConfigMap that Grafana's dashboard sidecar loads; otherwise import
the JSON file.

**Alerts.** `HearthRelayAbsent` (no relay reports), `HearthRelayStoppedReporting`,
`HearthRelayRestarts` (more than twice in an hour), `HearthRelayStorageFailing`
(the disk refuses), `HearthRelayStorageSlow`, `HearthRelaySlow` (people wait),
`HearthRelayDiskNearlyFull`, `HearthRelayBucketFailing`,
`HearthRelayCertificateExpires` (in 2 days), `HearthRelayErrors` (any error
logged), `HearthRelayUnreachable` (a relay of several does not reach the others),
`HearthRelayFull` (clients turned away at the connection limit),
`HearthRelayConnectionsNearLimit` (over 90 %),
`HearthRelayMessageStorageNearLimit` (over 80 %), `HearthRelayHandshakeFailures`
and `HearthRelayMediaDrops` (over 5 % of media dropped).
