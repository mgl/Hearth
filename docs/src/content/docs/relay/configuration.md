---
title: Configuration
description: Every setting of the relay, in a file, the environment or the command line.
---

## The file

The settings go in a file. `hearth-server config --default` prints every one
of them with its default and what it does: keep what you change.

```toml title="relay.toml"
name = "Chess club"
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

## Every setting

| Setting | Default | Meaning |
|---|---|---|
| `name` | | what the apps call the relay, at most 48 characters; empty: they show its address |
| `private` | `false` | [only people you let in](../private/) may use the relay |
| `listen` | `0.0.0.0:7443` | UDP and TCP address |
| `data` | `hearth-server-data` | folder of the TLS identity, queues and files; empty: in memory only |
| `connections.max` | 50 000 | open connections, all clients together |
| `connections.per_ip` | 32 | open connections from one address |
| `connections.new_per_ip` | 100 | new people from one address per day; an IPv6 /64 counts as one address |
| `connections.check_clients` | `true` | [hold clients to what the apps do](../../security/abuse/#modified-apps): a modified one gains nothing by ignoring the limits of calls and requests |
| `connections.requests` | 500 | people who may wait for an answer at a [private relay](../private/); `0`: nobody else can ask |
| `connections.requests_per_ip` | 10 | requests to join from one address per day |
| `messages.storage` | `4 GiB` | space for the messages that wait for people who are away, all together, each counted with 160 bytes more than its content; beyond it, they are refused |
| `messages.keep` | `30 days` | how long a message waits for its recipient, at least an hour; the apps show it in **Settings**, **Connection**, and tell who was away for longer |
| `messages.max_per_device` | 10 000 | messages that wait for one device, from 100 to 50 000; beyond it, the sender is told |
| `messages.storage_per_device` | `64 MiB` | their size, from 1 to 256 MiB; beyond it, the sender is told |
| `calls.max_people` | 32 | people in one call, from 2 to 32 |
| `calls.video_rate` | `500 kB` | video that one person sends per second, camera and screen together, from 12.5 to 500 kB: the relay sends it to everyone in the call, so lower it where the network is slow or costly |
| `files.max_size` | `5 GB` | largest file (at most 64 GiB); the apps learn it when they connect, and refuse larger ones |
| `files.storage` | `50 GiB` | space for all files; once it is full, the oldest go early |
| `files.keep` | `30 days` | how long a file waits for its recipients |
| `files.keep_at_least` | `3 days` | how long it stays even when the space is full; when no file is that old, new ones are refused |
| `files.daily_upload` | `10 GiB` | what one identity may upload per day; each file counts in whole MiB |
| `files.daily_upload_per_ip` | `30 GiB` | what one address may upload per day, all its people together |
| `files.rate` | `32 MiB` | how much of files goes through one connection per second, so that calls keep their share; for new connections |
| `browsers.certificate`, `.key`, `.hosts` | | a CA certificate for browsers (below) |
| `wake.enabled` | `true` | [wake the phones and browsers](../../security/metadata/#waking-a-device) that are away when a message or a call comes, if they ask for it |
| `wake.services` | Google, Mozilla, Apple and Microsoft | the hosts of the push services that the relay may ask, and all below them: it sends requests to no other |
| `bucket.endpoint`, `.name`, `.region`, `.key`, `.secret` | | [an S3 bucket](../bucket/) for the files |
| `cluster.nodes`, `.node`, `.secret` | | [several relays](../cluster/) that make one service |
| `cluster.copy_files_after` | `5 minutes` | how long a relay is gone before its files are copied to another |
| `alerts.url` | | where the relay [tells you of problems](../operate/#be-told-of-problems); empty: only in the log |
| `alerts.format` | `text` | what that address expects: `text` (ntfy, `hearth-bot`), `slack` (also Mattermost and Rocket.Chat) or `discord` |
| `log.level` | `info` | a level, or one per module: `info,quinn=warn`; `debug` shows the addresses of clients |
| `log.format` | `text` | `text` or `json` |

## Environment and command line

A setting can also come from the environment, with the name of its section:
`HEARTH_FILES_MAX_SIZE="25 MiB"`, `HEARTH_LISTEN=0.0.0.0:443`. It wins over
the file. `--set files.max_size="25 MiB"` on the command line wins over both,
and `HEARTH_CONFIG` names the file like `--config`.

## Changes

The relay reads the file and the certificates again every few seconds, and
applies what changed without closing a connection. A mistake is logged, and
the previous settings stay. Only `listen`, `data`, `log.format`,
`[wake]`, `[bucket]` and `[cluster]` need a restart.

The relay stops cleanly on <kbd>Ctrl</kbd>+<kbd>C</kbd> or `SIGTERM`: it
closes the connections and saves its state.
