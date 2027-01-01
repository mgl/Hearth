---
title: Deploy a relay
description: Run a Hearth relay for people on other networks.
---

The relay carries messages and calls, keeps messages for people who are offline,
and stores files until they expire, all of it encrypted. Everyone in a
conversation uses the same one: run it on a machine that stays up. For a group of
friends, [a relay in five minutes](../../start/relay/) has the shortest way.

## What it needs

| | |
|---|---|
| **Network** | One public port, 7443 by default, open for **UDP** (QUIC and WebTransport) and **TCP** (TLS fallback for networks that block UDP). |
| **Storage** | A persistent folder for the relay's TLS identity, the offline queues and the encrypted files. Files take at most `files.storage` (50 GiB by default; they can also go to [a bucket](../bucket/)), messages that wait `messages.storage` (4 GiB). |
| **CPU and memory** | Little: the relay forwards voice without decoding it, and messages without opening them. [Size a relay](../scale/) has numbers for thousands of people. |

:::caution[Keep the data folder]
Apps pin the relay's certificate the first time they connect. If the data
folder is lost, the relay makes a new certificate and every app refuses to
connect until its user pins the new one. Back the folder up, and keep it
across upgrades.
:::

## With Docker

:::note[No release yet]
The images and the chart below come with the first release. Until then,
[build from source](../../contribute/build/#desktop-app-and-relay).
:::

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
from a [configuration file](../configuration/). Mount its folder rather than the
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

[Configuration](../configuration/) lists every setting.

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

Port 443 is also the most discreet. To the network, the app then connects to
`relay.example.org` as a browser does to a web site: nothing in clear names Hearth.
This does not hide the relay from [someone who looks for
it](../../security/limits/#what-the-network-can-learn).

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

[Host the browser client](../browser/) says how to serve the app itself.

## Monitoring

Set `OTEL_EXPORTER_OTLP_ENDPOINT` and the relay exports metrics and traces
over OTLP: connections by transport, handshakes and rejections, messages
delivered and queued, the space they take, call rooms, media forwarded and
dropped, file storage, how long requests and the disk take, and errors logged. Metrics only carry totals: no identity, address or message size of a
single user. The Grafana dashboard and the alert rules are in
[deploy/](https://github.com/mgl/hearth/blob/main/deploy/README.md#observability).

Without a collector, `hearth-server status` shows how the relay does, and the
relay can [tell you of problems](../operate/) on your phone or in a messenger.

![Grafana dashboard of the relay under load](../../../assets/grafana-relay.png)

## Upgrades

Versions follow [SemVer](https://semver.org). Until 1.0, a new second number
(0.1 to 0.2) can change the protocol, and a relay and apps on either side of it
may not talk to each other: upgrade them together. A new third number (0.1.0 to
0.1.1) breaks nothing. What breaks is marked **Breaking** in the
[changelog](https://github.com/mgl/hearth/blob/main/CHANGELOG.md). Keep
the data folder: the certificate, the queued messages and the files stay.
[Look after a relay](../operate/#update-it) has the steps.

## Security

- The relay holds no key that opens content: messages, files and voice are
  encrypted on the apps. What it does see is listed in
  [known limits](../../security/limits/).
- Only open port 7443. Its [commands](../operate/) only work on the
  machine itself, for who can read the data folder. Metrics leave over OTLP to
  the collector you configure.
- Anyone with the address can use the relay and its storage, within the limits
  above. If it is for people you know, [make it private](../private/): the others
  have to ask, and you choose.
