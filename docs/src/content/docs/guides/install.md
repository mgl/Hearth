---
title: Install
description: Install the desktop app, run a relay and serve the browser client.
---

Hearth has two parts: the **app**, on the desktop or in the browser, and a
**relay** that routes encrypted messages and voice between apps. Everyone in
a conversation connects to the same relay.

## Desktop app

Download the archive for your system from the
[latest release](https://github.com/mgl/hearth/releases/latest), then:

- **macOS**: unzip and open `Hearth.app`. It is signed ad hoc but not
  notarized: the first time, right-click it and choose *Open*.
- **Linux**: unpack and run `./install.sh` (installs to `~/.local`; set
  `PREFIX` for another place). Needs Wayland, PipeWire or ALSA, and Vulkan.
- **Windows**: unzip and run `hearth.exe`.

The first time it starts, it asks for your name and the address of a relay
(the same one as your contacts), and saves them. An address given on the
command line replaces the saved one:

```bash
hearth relay.example.org:7443
```

The relay's certificate is pinned on first use. To pin it up front, add its
SHA-256 hash: `host:port#<sha256>`.

### Settings

| Variable | Meaning |
|---|---|
| `HEARTH_SERVER` | relay address (as the argument; replaces the saved one) |
| `HEARTH_DATA` | profile folder |
| `HEARTH_PASSPHRASE` | passphrase of the profile, instead of typing it at start |
| `HEARTH_NO_AUDIO` | no audio devices |
| `HEARTH_THEME` | `light` or `dark` (default: follow the system) |

### Keyboard shortcuts

Cmd on macOS, Ctrl elsewhere.

| Shortcut | Action |
|---|---|
| Enter / Shift+Enter | send / new line |
| Ctrl+N | add a contact |
| Ctrl+Shift+N | new group |
| Ctrl+I | conversation details (safety number, members) |
| Ctrl+, | settings |
| Ctrl+Q | quit |

## Relay

```bash
docker run -d --name hearth-relay -p 7443:7443/udp -p 7443:7443/tcp \
  -v hearth-relay:/data ghcr.io/mgl/hearth-relay:latest
```

The relay speaks QUIC and WebTransport on UDP 7443, with a TLS/TCP fallback on
TCP 7443. The image is distroless and runs as non-root. Ports, storage,
certificates, limits and upgrades are covered in
[Deploy a relay](../deploy/).

For Kubernetes, use the Helm chart:

```bash
helm install hearth oci://ghcr.io/mgl/charts/hearth --version 0.1.0
```

A Docker Compose stack for a single host with Prometheus and Grafana, and the
list of the relay's OpenTelemetry metrics, are in
[deploy/](https://github.com/mgl/hearth/blob/main/deploy/README.md).

![Grafana dashboard of the relay under load](../../../assets/grafana-relay.png)

## Browser client

Serve the browser build with its precompressed files and a strict content
security policy:

```bash
docker run -d -p 8080:8080 -e HEARTH_WEB_RELAY=relay.example.org:7443 \
  ghcr.io/mgl/hearth-web:latest
```

Put HTTPS in front: browsers only allow the microphone in a secure context.
Hosting, URL parameters and certificates are covered in
[Browser client](../../reference/web/).
