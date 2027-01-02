<div align="center">

<img src="crates/app/icons/clos.svg" width="96" alt="">

# Clos

**Your group’s place. Nobody else’s.**

Channels, voice rooms and screen sharing, encrypted end to end.<br>
No account, no ID to show, and the server can be yours.

[Website](https://mgl.github.io/clos/) · [Quick start](https://mgl.github.io/clos/start/quick-start/) · [Documentation](https://mgl.github.io/clos/start/why/) · [Security](https://mgl.github.io/clos/security/overview/) · [Roadmap](ROADMAP.md)

[![CI](https://github.com/mgl/clos/actions/workflows/ci.yml/badge.svg)](https://github.com/mgl/clos/actions/workflows/ci.yml)
[![Coverage](https://codecov.io/gh/mgl/clos/graph/badge.svg)](https://codecov.io/gh/mgl/clos)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-111213)](LICENSE)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/src/assets/screenshot-light.png">
  <img src="docs/src/assets/screenshot-dark.png" alt="Clos: a group with its channels, friends in the voice room, and a conversation">
</picture>

</div>

## Try it

```bash
git clone https://github.com/mgl/clos && clos/scripts/demo.sh
```

This starts a relay, a few simulated friends and the app, on Linux or macOS. You
need [Rust and a few libraries](https://mgl.github.io/clos/contribute/build/#requirements),
and about 20 minutes for the first build. There is no release to download yet.

## Why Clos

- **Private.** Messages, files and calls are encrypted on your device, against
  quantum computers too. The protocols are [formally proved](formal/README.md).
- **No identity check.** Your identity is a key made on your device. No email, no
  phone number, no scan of your face.
- **No telemetry.** The app sends no usage data and no crash reports, and
  [nothing watches which apps or games you run](https://mgl.github.io/clos/security/metadata/#telemetry).
- **Fast.** Written in Rust and drawn by the graphics card, without Electron.
- **Calls that hold.** Noise suppression, camera and screen sharing, and a voice
  that gets through [bad networks](https://mgl.github.io/clos/internals/bad-networks/).
- **Room for your files.** 5 GB each, or as much as your relay allows.
- **Self-hosted.** The relay is one small program, and never holds a key that
  opens your messages.

## Platforms

| | |
|---|---|
| **Desktop** | Windows 11, macOS 27 on Apple silicon, Linux on Wayland |
| **Browser** | [Chrome, Edge and other recent Chromium, Firefox, Safari 26.4](https://mgl.github.io/clos/app/), with a relay that has a [certificate for browsers](https://mgl.github.io/clos/relay/browser/) |
| **Android** | [A prototype](https://mgl.github.io/clos/contribute/build/#android-app), for messages and voice calls |
| **Relay** | [Set up in five minutes](https://mgl.github.io/clos/start/relay/), or with [Docker, Kubernetes or a binary](https://mgl.github.io/clos/relay/deploy/), alone or several as one |

## Before you rely on it

The cryptography has not been independently audited, and the relay sees some
metadata, such as who receives messages and when: read the
[known limits](https://mgl.github.io/clos/security/limits/). Report
vulnerabilities [privately](SECURITY.md).

## Contribute

Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the
[architecture](https://mgl.github.io/clos/internals/architecture/).

---

[Apache-2.0](LICENSE). Clos is an independent project, not affiliated with
Discord Inc.
