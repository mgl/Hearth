---
title: Deploy a relay
description: Run a Hearth relay for people on other networks; ports, storage, certificates, limits, monitoring and upgrades.
---

Everyone in a conversation connects to the same relay. The relay routes
encrypted messages and voice, keeps messages for contacts who are offline,
and stores encrypted files until they expire. It cannot read any of them, but
it is the one service your group depends on: run it somewhere that stays up.

## What it needs

| | |
|---|---|
| **Network** | One public port, 7443 by default, open for **UDP** (QUIC and WebTransport) and **TCP** (TLS fallback for networks that block UDP). |
| **Storage** | A persistent folder for the relay's TLS identity, the offline queues and the encrypted files. Files take at most `--blob-storage-gb` (10 GiB by default). |
| **CPU and memory** | Little: the relay forwards voice without decoding it, and messages without opening them. |

:::caution[Keep the data folder]
Apps pin the relay's certificate the first time they connect. If the data
folder is lost, the relay makes a new certificate and every app refuses to
connect until its user pins the new one. Back the folder up, and keep it
across upgrades.
:::

## With Docker

```bash
docker run -d --name hearth-relay --restart unless-stopped \
  -p 7443:7443/udp -p 7443:7443/tcp \
  -v hearth-relay:/data ghcr.io/mgl/hearth-relay:latest
```

The image is distroless and runs as a non-root user. At start, the relay logs
its certificate's hash:

```
listening on 0.0.0.0:7443, certificate SHA-256 d7ff08e5…
```

Give it to your users with the address, so that their apps pin it up front
rather than on first use: `relay.example.org:7443#d7ff08e5…`.

For a single host with Prometheus, Grafana and alerting, use the Docker
Compose stack; for Kubernetes, the Helm chart. Both are described in
[deploy/README.md](https://github.com/mgl/hearth/blob/main/deploy/README.md):

```bash
helm install hearth oci://ghcr.io/mgl/charts/hearth --version 0.1.0
```

## From a binary

```bash
hearth-server --listen 0.0.0.0:7443 --data /var/lib/hearth-relay
```

Every option can also be set with an environment variable:

| Option | Variable | Default | Meaning |
|---|---|---|---|
| `--listen` | `HEARTH_LISTEN` | `0.0.0.0:7443` | UDP and TCP address |
| `--data` | `HEARTH_DATA` | `hearth-server-data` | TLS identity, queues, files |
| `--max-connections` | `HEARTH_MAX_CONNECTIONS` | 50 000 | open connections, all clients together |
| `--max-connections-per-ip` | `HEARTH_MAX_CONNECTIONS_PER_IP` | 32 | open connections from one address |
| `--blob-max-mb` | `HEARTH_BLOB_MAX_MB` | 100 | largest file, MiB (at most 100) |
| `--blob-storage-gb` | `HEARTH_BLOB_STORAGE_GB` | 10 | space for all files, GiB |
| `--blob-ttl-days` | `HEARTH_BLOB_TTL_DAYS` | 30 | days a file is kept for its recipients |
| `--blob-daily-mb` | `HEARTH_BLOB_DAILY_MB` | 1024 | MiB one identity may upload per day |
| `--web-cert`, `--web-key`, `--web-name` | `HEARTH_WEB_CERT`, … | | a CA certificate for browsers (below) |
| `--log-format` | `HEARTH_LOG_FORMAT` | `text` | `text` or `json`; the level comes from `RUST_LOG` |

The relay stops cleanly on <kbd>Ctrl</kbd>+<kbd>C</kbd> or `SIGTERM`: it
closes the connections and saves its state.

## Restrictive networks

Some networks block UDP, and some only let traffic out through an HTTP
proxy. The desktop app then falls back to TLS over TCP, through the proxy if
there is one, and both work best on port 443: firewalls that only allow the
web let it through, and proxies often only open tunnels to 443. Listen there
if the host has nothing else on 443:

```bash
docker run -d --name hearth-relay --restart unless-stopped \
  -p 443:7443/udp -p 443:7443/tcp \
  -v hearth-relay:/data ghcr.io/mgl/hearth-relay:latest
```

and give `relay.example.org:443` as the address. A proxy that inspects TLS
cannot pass itself off as the relay: the app checks the relay's certificate
hash and refuses the connection.

## Browsers

The browser client reaches the relay over WebTransport, which needs a
certificate the browser accepts. Two ways:

- **A CA certificate** (for example from Let's Encrypt) for the relay's host
  name: `--web-cert fullchain.pem --web-key privkey.pem --web-name relay.example.org`.
  Nothing else to configure, and browsers on networks that block UDP get
  through too: they fall back to a WebSocket on the TCP port.
- **No CA certificate**: the relay makes short-lived certificates, rotates
  them, and logs their hashes. The browser client pins them with its `pins=`
  parameter. Browsers then need UDP: a WebSocket cannot pin a certificate.

Serving the browser client itself is covered in
[Browser client](../../reference/web/#hosting).

## Monitoring

Set `OTEL_EXPORTER_OTLP_ENDPOINT` and the relay exports metrics and traces
over OTLP: connections by transport, handshakes and rejections, messages
delivered and queued, call rooms, media forwarded and dropped, and file
storage. Metrics only carry totals: no identity, address or message size of a
single user. The Grafana dashboard and the alert rules are in
[deploy/](https://github.com/mgl/hearth/blob/main/deploy/README.md#observability).

## Upgrades

Hearth is not at 1.0 yet: a new version can change the protocol, and a relay
and apps of different versions may not talk to each other. Upgrade the relay
and the apps together, and read the
[changelog](https://github.com/mgl/hearth/blob/main/CHANGELOG.md) first. Keep
the data folder: the certificate, the queued messages and the files stay.

## Security

- The relay holds no key that opens content: messages, files and voice are
  encrypted on the apps. What it does see is listed in
  [known limits](../../reference/security/#known-limits).
- Only open port 7443. The relay has no admin interface; metrics leave over
  OTLP to the collector you configure.
- Limit who can reach it with your firewall if the relay is for a known
  group: anyone with the address can otherwise connect and use its storage
  within the limits above.
