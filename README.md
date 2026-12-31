<div align="center">

<img src="docs/src/assets/hearth.svg" width="88" alt="">

# Hearth

**Discord, the way it should be.**

Group chat, voice rooms and screen sharing, end-to-end encrypted.<br>
No account, no ID to show, and you can run the server yourself.

[Website](https://mgl.github.io/Hearth/) · [Quick start](https://mgl.github.io/Hearth/start/quick-start/) · [Documentation](https://mgl.github.io/Hearth/start/why/) · [Security](https://mgl.github.io/Hearth/security/overview/) · [Roadmap](ROADMAP.md)

[![CI](https://github.com/mgl/hearth/actions/workflows/ci.yml/badge.svg)](https://github.com/mgl/hearth/actions/workflows/ci.yml)
[![Coverage](https://codecov.io/gh/mgl/hearth/graph/badge.svg)](https://codecov.io/gh/mgl/hearth)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-e8611c)](LICENSE)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/src/assets/screenshot-light.png">
  <img src="docs/src/assets/screenshot-dark.png" alt="Hearth: a group with its channels, friends in the voice room, and a conversation">
</picture>

</div>

## Try it

```bash
git clone https://github.com/mgl/hearth && hearth/scripts/demo.sh
```

This starts a relay, a few simulated friends and the app, on Linux or macOS. You
need [Rust and a few libraries](https://mgl.github.io/Hearth/contribute/build/#requirements),
and about 20 minutes for the first build. There is no release to download yet.

## Why Hearth

- 🔒 **Private.** Messages, files and calls are encrypted on your device, against
  quantum computers too. The protocols are [formally proved](formal/README.md).
- 🙅 **No identity check.** Your identity is a key made on your device. No email, no
  phone number, no scan of your face.
- ⚡ **Fast.** Written in Rust and drawn by the graphics card, without Electron.
- 🎙️ **Calls that hold.** Noise suppression, camera and screen sharing, and a voice
  that gets through [bad networks](https://mgl.github.io/Hearth/internals/bad-networks/).
- 📦 **Room for your files.** 5 GB each, or as much as your relay allows.
- 🏠 **Self-hosted.** The relay is one small program, and never holds a key that
  opens your messages.

## Platforms

| | |
|---|---|
| **Desktop** | Windows 11, macOS 27 on Apple silicon, Linux on Wayland |
| **Browser** | [Chrome, Edge and other recent Chromium](https://mgl.github.io/Hearth/app/), with a relay that has a [certificate for browsers](https://mgl.github.io/Hearth/relay/browser/). Not Firefox or Safari |
| **Android** | [A prototype](https://mgl.github.io/Hearth/contribute/build/#android-app), for messages and voice calls |
| **Relay** | [Set up in five minutes](https://mgl.github.io/Hearth/start/relay/), or with [Docker, Kubernetes or a binary](https://mgl.github.io/Hearth/relay/deploy/), alone or several as one |

## Before you rely on it

The cryptography has not been independently audited, and the relay sees some
metadata, such as who receives messages and when: read the
[known limits](https://mgl.github.io/Hearth/security/limits/). Report
vulnerabilities [privately](SECURITY.md).

## Contribute

Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the
[architecture](https://mgl.github.io/Hearth/internals/architecture/).

---

[Apache-2.0](LICENSE). Hearth is an independent project, not affiliated with
Discord Inc.
