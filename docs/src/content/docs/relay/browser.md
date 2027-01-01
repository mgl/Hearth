---
title: Host the browser client
description: "Serve Hearth to browsers: hosting, URL parameters and certificates."
---

The browser client runs in recent Chromium browsers, in Firefox, and in
Safari from version 26.4. It needs HTTPS, since
browsers only allow the microphone in a secure context.

## Hosted for you

[mgl.github.io/Hearth/app](https://mgl.github.io/Hearth/app/) is the browser
client of the latest `main`, for any relay with a
[certificate for browsers](#relay-certificates-for-browsers). It asks for
the relay at the first start.

GitHub serves the code of that page but sees nothing of your conversations:
they go to your relay, and your identity stays in the browser's storage. To
depend on nobody for the code, host the page yourself.

## Like an app

Chrome and Edge can install the page, from the icon in the address bar of a
computer or *Add to Home screen* in the menu of a phone. It then has an icon and
a window of its own.

Installed or not, it opens without a network once it has run for a few seconds:
your conversations are there, and what you write leaves when the relay is back.
With a network, the page comes from its host each time, so an update needs
nothing from you. The copy it keeps takes about 40 MB.

## On a phone

The page works in Chrome on Android: conversations, files and calls.

Android puts it to sleep a few minutes after you leave it. To hear of messages
and calls then, turn on **Notify me when Hearth is closed** in **Settings ›
Notifications**, for each of your relays. The page itself cannot run then, so
the notification only says that something came, for muted conversations too
([what others learn](../../security/metadata/#waking-a-device)).

A phone cannot share its screen from a browser. A long press does what a right
click does on a computer.

On an iPhone or iPad, it needs iOS 26.4. Add it to the home screen before
anything else, as the page proposes: what is on the home screen has a profile of
its own, apart from that of Safari, and only there can Hearth notify you. Expect a call to
stop when you leave the app. Hearth was tried in
Safari's engine on a computer, not yet on a real iPhone.

## Hosting

```bash
docker run -d -p 8080:8080 -e HEARTH_WEB_RELAY=relay.example.org:7443 \
  ghcr.io/mgl/hearth-web:latest
```

Or serve `web/`, from [a build](../../contribute/build/#browser-client), as a
static site. Serve the compressed copies and revalidate on each
visit:

| Server | Configuration |
|---|---|
| `hearth-web serve` | Built in: precompressed files, `ETag`, `Cache-Control: no-cache`, a strict CSP, `/healthz`. This is what the `ghcr.io/mgl/hearth-web` image runs. |
| Caddy | `file_server { precompressed br gzip }` |
| nginx | `brotli_static on; gzip_static on;` |

For a host that only serves files, `scripts/web-pages.sh <folder>` makes a copy
that asks for the relay, like the page above; `scripts/web-pages.sh <folder>
relay.example.org:7443` makes one for a single relay. The policy of the page
(CSP) is in the page itself.

The whole client is 9 MB compressed. At 20 Mb/s with 40 ms of latency, the first
draw comes after 3.1 s.

`hearth-web serve --relay host:port` (or `HEARTH_WEB_RELAY`) writes the
default relay into the page, so users do not have to type it.

`hearth-web serve` keeps 1024 connections open at most, and the others wait:
`HEARTH_WEB_MAX_CONNECTIONS` sets another number, and the log says when it is
reached. It closes a connection on which nothing moved for a minute, or whose
request takes more than 30 seconds to come.

## URL parameters

| Parameter | Effect |
|---|---|
| `relay=host:port` | Relay of a profile that has none yet: it never moves an existing profile to another relay (change it in the settings). Default: the relay the page names, or the one typed at the first start if it names an empty one, else this page's host on port 7443. Browsers use the relay's UDP port with WebTransport (ALPN `h3`), or its TCP port with a WebSocket when UDP is blocked; desktop clients use the same port with ALPN `hearth/1`. |
| `pins=hash,hash` | SHA-256 hashes of the relay's browser certificates, for relays without a CA certificate (see below). |
| `profile=name` | Profile to open (default `default`); each profile is a separate identity in the browser's storage. |
| `audio=0` | No microphone or speaker: text only. |
| `lang=fr` | Language of the interface, instead of that of the browser: `en`, `de`, `es`, `fr`, `pl`, `pt-BR`, `ru`, `ja`, `ko` or `zh-CN`. |
| `#add/…`, `#join/…` | What an [invite link](../../use/contacts/#invite-a-friend) says: the app follows it, and takes it out of the address. |
| `debug=1` | Debug logs in the console, in release builds too: connection, storage, and per-second voice statistics. |

### Relay certificates for browsers

Browsers accept a WebTransport server in one of two ways:

- **Pinned certificates** (the default). The relay generates ECDSA P-256
  certificates valid for 13 days and rotates them every 6 days. It logs
  their hashes at startup (`browser certificate hashes: …`), and sends the
  current and next hashes to connected clients so that they keep working
  across rotations. Pass the hashes once in `pins=`.
- **A CA certificate**, for example from Let's Encrypt:
  the `[browsers]` settings of the [relay's configuration](../configuration/).
  No `pins=` is needed then, and the relay also accepts WebSockets on its
  TCP port: when WebTransport gets no answer within 1.5 s (UDP blocked),
  the browser tries `wss://host:port/hearth` as well, which carries the
  records of the desktop TCP fallback. The handshake is the same challenge
  and signed hello, bound to the host name the browser verified.
