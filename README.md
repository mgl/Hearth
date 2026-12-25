<p align="center">
  <a href="https://mgl.github.io/hearth/"><img src="docs/src/assets/banner.png" alt="Hearth. Discord, the way it should be. End-to-end encrypted. No account. Native speed."></a>
</p>

<p align="center">
  <a href="https://mgl.github.io/hearth/">Website</a> ·
  <a href="https://mgl.github.io/hearth/guides/quick-start/">Quick start</a> ·
  <a href="https://mgl.github.io/hearth/reference/security/">Security</a> ·
  <a href="ROADMAP.md">Roadmap</a>
</p>

<p align="center">
  <a href="https://github.com/mgl/hearth/actions/workflows/ci.yml"><img src="https://github.com/mgl/hearth/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-e8611c" alt="License: Apache-2.0"></a>
  <img src="https://img.shields.io/badge/Rust-1.100-e8611c" alt="Rust 1.100">
</p>

Group chat, voice rooms and screen sharing for your people. Everything is
end-to-end encrypted, nobody signs up for anything, and the server is yours.

```bash
git clone https://github.com/mgl/hearth && hearth/scripts/demo.sh
```

One command, on Linux or macOS: a relay, a few friends to talk to, and the app.
It needs [Rust and a few libraries](https://mgl.github.io/hearth/guides/build/#requirements),
and the first build takes a while: about 20 minutes on 4 cores.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="docs/src/assets/screenshot-light.png">
    <img src="docs/src/assets/screenshot-dark.png" alt="Hearth: a group with its channels, friends in the voice room, and a conversation">
  </picture>
</p>

## Why Hearth

- **Private.** Messages, files, calls and group names are encrypted on your
  device. The relay carries ciphertext, and is not told who wrote a message or
  who is in a call. Post-quantum key agreement, protocols
  [proved in ProVerif](formal/README.md), and part of the code
  [proved in Lean](formal/README.md#the-code).
- **Fast.** One Rust code base, drawn by the graphics card: no Electron. A voice
  crosses the relay in 15 ms, and a call holds on a 32 kb/s uplink
  ([measured in CI](https://mgl.github.io/hearth/reference/testing/#performance)).
- **Yours.** Your identity is a key pair made on your device: no email, no phone
  number. The relay is one small program that you can run anywhere.
- **Room for your files.** 5 GB each, encrypted like the rest. Discord takes
  [20 MB, or up to 1 GB with Nitro](https://support.discord.com/hc/en-us/articles/25444343291031-File-Attachments-FAQ).
  On your own relay, you set the limit.

And what you expect: channels, voice rooms, camera and screen sharing, voice
messages, reactions, search, several devices, neural noise suppression.

## Run it

```bash
cargo run --release -p hearth-server               # a relay, on port 7443
cargo run --release -p hearth-app -- 127.0.0.1:7443  # the app
```

There is no release to download yet. To run a relay for others, see
[Deploy a relay](https://mgl.github.io/hearth/guides/deploy/): Docker,
Kubernetes, several relays as one, monitoring.

| Platform | |
|---|---|
| Desktop | Windows 11, macOS 27 (Apple Silicon), Linux on Wayland |
| Browser | Chrome, Edge and other recent Chromium ([how](https://mgl.github.io/hearth/reference/web/)) |

## Status

Hearth is young: its cryptography has not been independently audited, and the
relay sees some metadata, such as who receives messages and when. Read the
[known limits](https://mgl.github.io/hearth/reference/security/#known-limits)
before you rely on it, and report vulnerabilities [privately](SECURITY.md).

Want to help? Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the
[architecture](https://mgl.github.io/hearth/reference/architecture/).

[Apache-2.0](LICENSE). Hearth is an independent project, not affiliated with
Discord Inc.
