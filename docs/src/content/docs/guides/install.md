---
title: Install
description: Install the desktop app, run a relay and serve the browser client.
---

Hearth has an **app**, on the desktop or in the browser, and a **relay** that
carries messages and calls between apps. Everyone in a conversation uses the
same relay.

:::note[No release yet]
The packages and images below come with the first release. Until then,
[build from source](../build/).
:::

## Desktop app

**Windows 11**: run
[Hearth-Setup.exe](https://github.com/mgl/hearth/releases/latest/download/Hearth-Setup.exe)
and click *Install*. Hearth opens when it is done. Windows may say that it
does not know the publisher, because the installer is not signed: choose
*More info*, then *Run anyway*.

**Linux and macOS 27** (Apple silicon):

```bash
curl -fsSL https://github.com/mgl/hearth/releases/latest/download/get-hearth.sh | sh
```

It installs Hearth for you alone, without administrator rights: in `~/.local`
on Linux (another place: `PREFIX`), in *Applications* on macOS. Linux needs
Wayland, Vulkan, PipeWire or ALSA, and glibc 2.39 (Debian 13, Ubuntu 24.04,
Fedora 40 or later).

The [latest release](https://github.com/mgl/hearth/releases/latest) also has:

- a `.deb` and a `.rpm`: `sudo apt install ./hearth-*.deb` or
  `sudo dnf install ./hearth-*.rpm`;
- a disk image for macOS,
  [Hearth.dmg](https://github.com/mgl/hearth/releases/latest/download/Hearth.dmg):
  drag Hearth to *Applications*. The app is not notarized, so macOS blocks it
  the first time: allow it in *System Settings*, *Privacy & Security*.

Uninstalling keeps your profile (`HEARTH_DATA` below).

### Updates

Hearth looks for a new version once a day, downloads it while you use the app,
and installs it the next time it starts, or at once with *Restart now*. It
accepts only files signed by the project. A version that fails to start twice
gives its place back to the one before.

With the `.deb` or the `.rpm`, Hearth tells you about new versions, and you
install the new package.

Looking for updates shows your IP address to GitHub: you can turn it off in
the settings.

### First start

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
| `HEARTH_LANG` | language of the interface: `en`, `de`, `es`, `fr`, `pl`, `pt-BR`, `ru`, `ja`, `ko` or `zh-CN` (default: that of the system) |
| `HEARTH_THEME` | `light` or `dark` (default: follow the system) |

The [keyboard shortcuts](../user-guide/#keyboard-shortcuts) are in
the user guide.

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
