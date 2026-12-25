---
title: Deploy a relay
description: Run a Hearth relay for people on other networks; ports, storage, certificates, limits, monitoring and upgrades.
---

The relay carries messages and calls, keeps messages for people who are offline,
and stores files until they expire, all of it encrypted. Everyone in a
conversation uses the same one: run it on a machine that stays up.

## What it needs

| | |
|---|---|
| **Network** | One public port, 7443 by default, open for **UDP** (QUIC and WebTransport) and **TCP** (TLS fallback for networks that block UDP). |
| **Storage** | A persistent folder for the relay's TLS identity, the offline queues and the encrypted files. Files take at most `files.storage` (50 GiB by default; they can also go to [a bucket](#files-in-a-bucket)), messages that wait `messages.storage` (4 GiB). |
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
[build from source](../build/#desktop-app-and-relay).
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
| `messages.storage` | `4 GiB` | space for the messages that wait for people who are away, all together; beyond it, they are refused |
| `files.max_size` | `5 GB` | largest file (at most 64 GiB); the apps learn it when they connect, and refuse larger ones |
| `files.storage` | `50 GiB` | space for all files; once it is full, the oldest go early |
| `files.keep` | `30 days` | how long a file waits for its recipients |
| `files.keep_at_least` | `3 days` | how long it stays even when the space is full; when no file is that old, new ones are refused |
| `files.daily_upload` | `10 GiB` | what one identity may upload per day; each file counts in whole MiB |
| `files.rate` | `32 MiB` | how much of files goes through one connection per second, so that calls keep their share; for new connections |
| `browsers.certificate`, `.key`, `.hosts` | | a CA certificate for browsers (below) |
| `bucket.endpoint`, `.name`, `.region`, `.key`, `.secret` | | [an S3 bucket](#files-in-a-bucket) for the files |
| `cluster.nodes`, `.node`, `.secret` | | [several relays](#several-relays) that make one service |
| `cluster.copy_files_after` | `5 minutes` | how long a relay is gone before its files are copied to another |
| `log.level` | `info` | a level, or one per module: `info,quinn=warn` |
| `log.format` | `text` | `text` or `json` |

A setting can also come from the environment, with the name of its section:
`HEARTH_FILES_MAX_SIZE="25 MiB"`, `HEARTH_LISTEN=0.0.0.0:443`. It wins over
the file. `--set files.max_size="25 MiB"` on the command line wins over both,
and `HEARTH_CONFIG` names the file like `--config`.

The relay reads the file and the certificates again every few seconds, and
applies what changed without closing a connection. A mistake is logged, and
the previous settings stay. Only `listen`, `data`, `log.format`,
`[bucket]` and `[cluster]` need a restart.

The relay stops cleanly on <kbd>Ctrl</kbd>+<kbd>C</kbd> or `SIGTERM`: it
closes the connections and saves its state.

## Files in a bucket

Files are what grows: a thousand people who send 20 MB a day fill 600 GB in 30
days. The relay can keep them in an S3 bucket instead of its data folder, at
Amazon or anything else that speaks its protocol:

```toml title="relay.toml"
[bucket]
endpoint = "https://s3.eu-west-3.amazonaws.com"
name = "hearth-files"
region = "eu-west-3"
key = "AKIA…"
secret = "/etc/hearth/bucket-secret" # a file with the secret of the key
```

- **All the relays of a service** use the same bucket. A file is then in one
  place rather than on two of them.
- **The key** needs to list the bucket, and to read, write and delete objects
  in it. Nothing else should have access: give Hearth a bucket of its own,
  closed to the public.
- **What it holds** is encrypted by the apps. The provider sees the size of
  each file and when it is sent and fetched, but only from the relays: not by
  whom.
- **Files that are over** are deleted by the relays, a whole day at a time, up
  to a day after `files.keep`. A lifecycle rule on the bucket can do it too, a
  little later, in case the relays are stopped.
- **`files.storage`** is then only the space in the data folder for files on
  their way to the bucket. What the bucket may hold has no limit but
  `files.daily_upload` for each person: watch its size and its cost at the
  provider, transfers included.
- Files sent before stay in the data folder until they are over.

## Several relays

Run several, preferably three, for more people than one machine can take, or so
that the service goes on when a machine stops. Clients connect to any of them,
and reach everyone.

Each queue, device list and file is on two of the relays, and
what a relay held is copied again when it stops: after a few seconds for
messages, after `cluster.copy_files_after` for files. Two relays that stop at
the same moment can take messages and files with them.

Put them on a fast network: a call between relays sends each voice and each
video, up to 4 Mb/s, once to every relay with people in it.

Give all of them the same list and the same secret, and each its own place in
the list:

```toml title="relay.toml"
[cluster]
nodes = ["10.0.0.1:7443", "10.0.0.2:7443", "10.0.0.3:7443"]
node = "10.0.0.1:7443" # this one
secret = "/etc/hearth/cluster-secret"
```

```bash
openssl rand -hex 32 > /etc/hearth/cluster-secret # once, then copy it
```

- **Between them**, the relays talk over UDP on the port of `listen`,
  encrypted. Keep them close to each other, in one data center or region:
  messages cross that network several times. Their clocks must agree, as NTP
  keeps them.
- **Clients** need one address for all. Give a name one DNS record per
  relay: the desktop app tries the next address when one does not answer. Or
  put a load balancer in front that forwards UDP and TCP and keeps each
  connection on one relay; clients' own addresses must reach the relays, for the
  limit per address.
- **The certificate** comes from the secret: every relay has the same, and
  it is not that of the relay you had before. The data folder no longer holds
  it, so back up the secret.
- **To add or remove a relay**, change the list on all of them and restart
  them one after the other, 20 seconds apart. Each brings what it holds to
  where it now belongs. The data folder of one you remove may hold messages
  and files: restart the others first, and stop it last.
- `connections.max`, `connections.per_ip`, `messages.storage` and
  `files.storage` are for each relay. `files.daily_upload` is for all of them together.

On Kubernetes, `--set relay.replicas=3` does all of this.

A relay that stops cuts its clients off for a moment: they connect to another
within seconds when it shuts down or its machine refuses connections, and in up
to 40 seconds when the machine disappears from the network. Calls resume by
themselves.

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
delivered and queued, the space they take, call rooms, media forwarded and dropped, and file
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
