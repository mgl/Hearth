<p align="center">
  <a href="https://mgl.github.io/Hearth/"><img src="docs/src/assets/banner.png" alt="Hearth. Discord, the way it should be. End-to-end encrypted. No account. Native speed."></a>
</p>

<p align="center">
  <a href="https://mgl.github.io/Hearth/">Website</a> ·
  <a href="https://mgl.github.io/Hearth/guides/quick-start/">Quick start</a> ·
  <a href="https://mgl.github.io/Hearth/reference/security/">Security</a> ·
  <a href="ROADMAP.md">Roadmap</a>
</p>

<p align="center">
  <a href="https://github.com/mgl/hearth/actions/workflows/ci.yml"><img src="https://github.com/mgl/hearth/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://codecov.io/gh/mgl/hearth"><img src="https://codecov.io/gh/mgl/hearth/graph/badge.svg" alt="Coverage"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-e8611c" alt="License: Apache-2.0"></a>
  <img src="https://img.shields.io/badge/Rust-1.100-e8611c" alt="Rust 1.100">
</p>

Group chat, voice rooms and screen sharing, end-to-end encrypted. There is no
account to create, no ID to show, and you can run the server yourself.

```bash
git clone https://github.com/mgl/hearth && hearth/scripts/demo.sh
```

On Linux or macOS, this starts a relay, a few simulated friends and the app. It
needs [Rust and a few libraries](https://mgl.github.io/Hearth/guides/build/#requirements);
the first build takes about 20 minutes on 4 cores.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="docs/src/assets/screenshot-light.png">
    <img src="docs/src/assets/screenshot-dark.png" alt="Hearth: a group with its channels, friends in the voice room, and a conversation">
  </picture>
</p>

## Why Hearth

- **Private.** Messages, files, calls and group names are encrypted on your
  device. The relay carries ciphertext, and is not told who wrote a message or
  who is in a call. Post-quantum encryption and signatures, protocols
  [proved in ProVerif](formal/README.md), and part of the code
  [proved in Lean](formal/README.md#the-code).
- **No identity check.** Your identity is a key pair made on your device. No
  email, no phone number, and nobody will ask for your ID or a scan of your
  face: there is no account to verify.
- **Fast.** Written in Rust and drawn by the graphics card, without Electron. A
  voice crosses the relay in 15 ms, and a call holds on a 32 kb/s uplink
  ([measured in CI](https://mgl.github.io/Hearth/reference/testing/#performance)).
- **Room for your files.** 5 GB each, encrypted like the rest. Discord takes
  [20 MB, or up to 1 GB with Nitro](https://support.discord.com/hc/en-us/articles/25444343291031-File-Attachments-FAQ).
- **Self-hosted.** The relay is one small program that you can run anywhere. You
  set how large files may be and how long they stay.

Hearth also has voice messages, reactions, search, several devices per person
and neural noise suppression.

## Run it

```bash
cargo run --release -p hearth-server               # a relay, on port 7443
cargo run --release -p hearth-app -- 127.0.0.1:7443  # the app
```

There is no release to download yet. To run a relay for others, see
[Deploy a relay](https://mgl.github.io/Hearth/guides/deploy/): Docker,
Kubernetes, several relays as one, monitoring.

| Platform | |
|---|---|
| Desktop | Windows 11, macOS 27 (Apple Silicon), Linux on Wayland |
| Browser | Chrome, Edge and other recent Chromium ([how](https://mgl.github.io/Hearth/reference/web/)) |
| Android | [A prototype](https://mgl.github.io/Hearth/guides/build/#android-app) to build from source: messages, while the app is open |

## Status

The cryptography has not been independently audited, and the relay sees some
metadata, such as who receives messages and when. Read the
[known limits](https://mgl.github.io/Hearth/reference/security/#known-limits)
before you rely on Hearth. Report vulnerabilities [privately](SECURITY.md).

To contribute, see [CONTRIBUTING.md](CONTRIBUTING.md) and the
[architecture](https://mgl.github.io/Hearth/reference/architecture/).

[Apache-2.0](LICENSE). Hearth is an independent project, not affiliated with
Discord Inc.
