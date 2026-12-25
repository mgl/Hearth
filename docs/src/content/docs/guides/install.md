---
title: Install
description: Install the desktop app, run a relay and serve the browser client.
---

Hearth has two parts: the **app**, on the desktop or in the browser, and a
**relay** that routes encrypted messages and voice between apps. Everyone in
a conversation connects to the same relay.

:::note[No release yet]
The packages and images below come with the first release. Until then,
[build from source](../build/).
:::

## Desktop app

Download the file for your system from the
[latest release](https://github.com/mgl/hearth/releases/latest):

| System | File | Install |
|---|---|---|
| Windows 11 | `…-windows-x86_64-setup.exe` | run it; it needs no administrator rights |
| macOS 27 | `…-macos-arm64.zip` | unzip it and move `Hearth.app` to *Applications* |
| Debian 13, Ubuntu 24.04 and later | `…-linux-x86_64.deb` | `sudo apt install ./hearth-*.deb` |
| Fedora | `…-linux-x86_64.rpm` | `sudo dnf install ./hearth-*.rpm` |
| Other Linux | `…-linux-x86_64.tar.gz` | unpack it and run `./install.sh` (installs to `~/.local`; set `PREFIX` for another place) |

- **Windows** may say that it does not know the publisher, because the
  installer is not signed: choose *More info*, then *Run anyway*.
- **macOS**: the app is not notarized. The first time, right-click it and
  choose *Open*.
- **Linux** needs Wayland, Vulkan, and PipeWire or ALSA.

The app looks for a new version once a day, and tells you. On Windows and
macOS, it installs it when you ask; on Linux, download the new package. It
accepts only files signed by the project. Looking for updates shows your IP
address to GitHub: you can turn it off in the settings. Uninstalling keeps your
profile (`HEARTH_DATA` below).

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
| `HEARTH_LANG` | Language of the interface: `en`, `de`, `es`, `fr`, `pl`, `pt-BR`, `ru`, `ja`, `ko` or `zh-CN` (default: that of the system) |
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
