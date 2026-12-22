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
| **Storage** | A persistent folder for the relay's TLS identity, the offline queues and the encrypted files. Files take at most `files.storage` (10 GiB by default). |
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

Settings come from the environment (`-e HEARTH_FILES_STORAGE="50 GiB"`) or
from a [configuration file](#from-a-binary). Mount its folder rather than the
file, so that the relay sees your editor replace it:
`-v /etc/hearth:/etc/hearth:ro -e HEARTH_CONFIG=/etc/hearth/relay.toml`.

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

The settings go in a file. `hearth-server config --default` prints every one
of them with its default and what it does: keep what you change.

```toml title="relay.toml"
data = "/var/lib/hearth-relay"

[files]
max_size = "25 MiB"
storage = "50 GiB"
keep = "14 days"

[browsers]
certificate = "/etc/letsencrypt/live/relay.example.org/fullchain.pem"
key = "/etc/letsencrypt/live/relay.example.org/privkey.pem"
hosts = ["relay.example.org"]
```

```bash
hearth-server config --config relay.toml  # check it, and print the settings in use
hearth-server --config relay.toml
```

| Setting | Default | Meaning |
|---|---|---|
| `listen` | `0.0.0.0:7443` | UDP and TCP address |
| `data` | `hearth-server-data` | folder of the TLS identity, queues and files; empty: in memory only |
| `connections.max` | 50 000 | open connections, all clients together |
| `connections.per_ip` | 32 | open connections from one address |
| `files.max_size` | `100 MiB` | largest file (at most 100 MiB) |
| `files.storage` | `10 GiB` | space for all files |
| `files.keep` | `30 days` | how long a file waits for its recipients |
| `files.daily_upload` | `1 GiB` | what one identity may upload per day; each file counts in whole MiB |
| `browsers.certificate`, `.key`, `.hosts` | | a CA certificate for browsers (below) |
| `log.level` | `info` | a level, or one per module: `info,quinn=warn` |
| `log.format` | `text` | `text` or `json` |

A setting can also come from the environment, with the name of its section:
`HEARTH_FILES_MAX_SIZE="25 MiB"`, `HEARTH_LISTEN=0.0.0.0:443`. It wins over
the file. `--set files.max_size="25 MiB"` on the command line wins over both,
and `HEARTH_CONFIG` names the file like `--config`.

The relay reads the file and the certificates again every few seconds, and
applies what changed without closing a connection. A mistake is logged, and
the previous settings stay. Only `listen`, `data` and `log.format` need a
restart.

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
  name, in the `[browsers]` settings. A renewed certificate is picked up by
  itself. Browsers on networks that block UDP get through too: they fall back
  to a WebSocket on the TCP port.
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
