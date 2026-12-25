<p align="center"><img src="crates/app/icons/hearth.svg" width="96" alt=""></p>

<h1 align="center">Hearth</h1>

<p align="center">
  Chat and voice in the style of Discord, written in Rust.<br>
  <b>End-to-end encrypted everywhere. No account.</b>
</p>

<p align="center">
  <a href="https://github.com/mgl/hearth/actions/workflows/ci.yml"><img src="https://github.com/mgl/hearth/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://mgl.github.io/hearth/"><img src="https://img.shields.io/badge/docs-mgl.github.io%2Fhearth-e8611c" alt="Documentation"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="License: Apache-2.0"></a>
  <img src="https://img.shields.io/badge/rust-1.100-orange" alt="Rust 1.100">
  <img src="https://img.shields.io/badge/platforms-Windows%2011%20%7C%20macOS%2027%20%7C%20Linux%20(Wayland)%20%7C%20Chromium-informational" alt="Platforms">
</p>

| Dark | Light |
|---|---|
| ![Dark theme](docs/src/assets/screenshot-dark.png) | ![Light theme, profile](docs/src/assets/screenshot-light.png) |

## Features

- **Direct messages and group channels**, several text channels and
  administrators per group, joined by invite link
- **Files and images** up to 100 MB, end-to-end encrypted, with inline image
  previews, drag and drop, and resumable transfers
- **Voice calls**: 1:1 (ring, accept, decline) and persistent group voice
  rooms, with push-to-talk
- **Video and screen sharing** in every call, 1:1 or group: AV1, which voice
  always goes before ([video](https://mgl.github.io/hearth/reference/video/))
- **No sign-up**: your identity is an Ed25519 key pair generated on your device,
  shared as a base58 ID
- **End-to-end encryption** for messages, group state and voice: PQXDH
  (post-quantum hybrid) and the Double Ratchet for 1:1, Sender Keys for groups, per-participant media keys for
  calls. The relay only sees ciphertext ([security model](https://mgl.github.io/hearth/reference/security/))
- **Studio-grade voice**: Opus 1.6 with neural redundancy (DRED) and neural
  enhancement (OSCE), WebRTC's AEC3 echo canceller, DeepFilterNet3 neural noise
  suppression, adaptive bitrate from 6 to 48 kb/s ([voice](https://mgl.github.io/hearth/reference/voice/))
- **Built for bad networks**: loss recovery, congestion control that keeps
  latency low on saturated uplinks and downlinks, and a TLS/TCP fallback when
  UDP is blocked ([resilience](https://mgl.github.io/hearth/reference/voice/#resilience))
- **GPU-rendered interface** (GPUI and gpui-component: Vulkan, Metal, DX12,
  WebGPU), light and dark themes that follow the system
- **Desktop and browser** from the same code: the browser build runs the same
  interface, client core and voice pipeline in WebAssembly ([web](https://mgl.github.io/hearth/reference/web/))

Supported platforms: **Windows 11**, **macOS 27** (Apple Silicon), **current
Linux on Wayland** (no X11), and **recent Chromium** for the browser build.

## Get started

New here? [Why Hearth](https://mgl.github.io/hearth/why/) explains what it is
for, and the [quick start](https://mgl.github.io/hearth/guides/quick-start/)
runs a relay and two apps on one computer in five minutes. Then the
[user guide](https://mgl.github.io/hearth/guides/user-guide/) and
[deploying a relay](https://mgl.github.io/hearth/guides/deploy/).

### Desktop app

Download it from the
[latest release](https://github.com/mgl/hearth/releases/latest):

- **Windows 11**: run the `-setup.exe`. It is not signed: choose *More info*,
  then *Run anyway*.
- **macOS**: unzip and open `Hearth.app`. It is signed ad hoc but not
  notarized: the first time, right-click it and choose *Open*.
- **Linux** (Wayland): install the `.deb` or the `.rpm`; elsewhere, unpack
  the `.tar.gz` and run `./install.sh`.

Start it with the address of a relay: `hearth relay.example.org:7443`. The
relay's certificate is pinned on first use; pin it up front with
`host:port#<sha256>`.

### Relay

```bash
docker run -d --name hearth-relay -p 7443:7443/udp -p 7443:7443/tcp \
  -v hearth-relay:/data ghcr.io/mgl/hearth-relay:latest
```

QUIC and WebTransport on UDP 7443, with a TLS/TCP fallback on TCP 7443. The
image is distroless and runs as non-root. For Kubernetes, a single host with
Prometheus and Grafana, and the relay's OpenTelemetry metrics, see
[deploy/](deploy/README.md):

```bash
helm install hearth oci://ghcr.io/mgl/charts/hearth --version 0.1.0
```

<p align="center"><img src="docs/src/assets/grafana-relay.png" width="720" alt="Grafana dashboard of the relay under load"></p>

### Browser client

Serve the browser build with its precompressed files and a strict content
security policy:

```bash
docker run -d -p 8080:8080 -e HEARTH_WEB_RELAY=relay.example.org:7443 ghcr.io/mgl/hearth-web:latest
```

Put HTTPS in front (browsers only allow the microphone in a secure context).
Hosting, URL parameters and certificates: [docs/web.md](https://mgl.github.io/hearth/reference/web/).

## Architecture

```
crates/
  proto/       wire protocol: length-prefixed postcard frames, media datagram format
  crypto/      PQXDH, Double Ratchet, Sender Keys, media encryption, safety numbers
               (aws-lc-rs on desktop, RustCrypto and dalek in the browser)
  server/      the relay: QUIC + WebTransport + TLS/TCP, untrusted by design;
               offline queues, prekeys, audio SFU, OpenTelemetry
  dsp/         desktop microphone processing: AEC3, DeepFilterNet3, AGC2
  voice/       voice pipeline shared by desktop and browser: libopus 1.6 (DRED,
               OSCE), encoder tuning, per-talker jitter buffer, loss recovery, mixer
  client/      client core: actor, resilient networking, encrypted storage, calls, audio I/O
  client-web/  client core in a browser Web Worker
  app/         GPUI interface: desktop app and browser build
  mobile/      the client core as Kotlin sees it, for the Android app
  web-server/  hearth-web: precompresses and serves the browser build
android/       the Android app (prototype): Kotlin and Compose
web/           browser page, client worker, voice worker and AudioWorklet
deploy/        Helm chart, Docker Compose stack, Grafana dashboard, alert rules
```

| Layer | Choice | Why |
|---|---|---|
| Transport | QUIC (quinn) with TLS 1.3 and BBR, datagrams for media; WebTransport (HTTP/3) for browsers on the same port; TLS/TCP fallback on that port | One UDP socket, no head-of-line blocking, connection migration (Wi-Fi to cellular), GSO/GRO |
| Crypto | aws-lc-rs | Hardware AES-256-GCM (AES-NI, VAES, ARMv8), SHA-NI, formally verified X25519 and Ed25519, persistable X25519 keys, ML-KEM ready for PQXDH |
| Audio | libopus 1.6 built statically with DRED and OSCE, cpal, AEC3, DeepFilterNet3; the same libopus in WebAssembly (SIMD) in the browser | 10 ms hardware buffers, lock-free SPSC rings in real-time callbacks; in the browser the codec runs in a Web Worker, never on the UI thread |
| UI | GPUI 0.3, gpui-component 1.0, embedded Lucide icons | GPU rendering, virtualized message list, no blocking work on the UI thread, accessibility (AccessKit) |

More in [docs/architecture.md](https://mgl.github.io/hearth/reference/architecture/).

## Performance

Measured on every CI run and checked against [perf/baseline.json](perf/baseline.json):

| | |
|---|---|
| Voice pipeline (encode + decode and mix 4 talkers, per 20 ms frame) | 0.56 ms, 2.8 % of real time |
| Desktop capture chain (AEC3 + DeepFilterNet3 + AGC2, per 10 ms frame) | 0.79 ms, 7.9 % of real time |
| Call latency on a clean link (p95, relay included) | 15 ms |
| Uplink throttled to 32 kb/s (2 s buffer) | 100 % delivered, 202 ms p95 once adapted |
| 15 % loss in bursts | 10.9 % concealed, 45 frames rebuilt by DRED |
| Browser build, first draw on localhost / at 20 Mb/s | 0.5 s / 2.8 s |

Details and the full network matrix: [docs/testing.md](https://mgl.github.io/hearth/reference/testing/).

## Building from source

Requirements: Rust 1.100 (installed by `rust-toolchain.toml`), cmake, clang and,
on x86-64, nasm;
on Linux also `libwayland-dev`, `libxkbcommon-dev`, `libasound2-dev`,
`libpipewire-0.3-dev` and `libvulkan-dev`. The first build downloads the
DeepFilterNet3 model (36 MB, pinned by hash) from raw.githubusercontent.com;
offline, point `HEARTH_DFN_MODEL` at a local copy.

```bash
cargo build --release
./target/release/hearth-server --listen 0.0.0.0:7443 --data ./relay-data
./target/release/hearth relay.example.org:7443
```

| Variable | Meaning |
|---|---|
| `HEARTH_SERVER` | relay address (as the argument; replaces the saved one) |
| `HEARTH_DATA` | profile folder |
| `HEARTH_PASSPHRASE` | passphrase of the profile, instead of typing it at start |
| `HEARTH_NO_AUDIO` | no audio devices |
| `HEARTH_THEME` | `light` or `dark` (default: follow the system) |

Keyboard shortcuts (Cmd on macOS, Ctrl elsewhere): Enter / Shift+Enter send /
new line, Ctrl+N add a contact, Ctrl+Shift+N new group, Ctrl+I conversation
details (safety number, members), Ctrl+, settings, Ctrl+Q quit.

Browser build: `scripts/build-web.sh` (see [docs/web.md](https://mgl.github.io/hearth/reference/web/)).
Contributing, tests and the release process: [CONTRIBUTING.md](CONTRIBUTING.md).

## Status and limits

Hearth is young. Read [known limits](https://mgl.github.io/hearth/reference/security/#known-limits) before
relying on it: the relay sees metadata (who receives messages and when, from
which addresses), and the cryptography has not been independently audited. Report vulnerabilities privately:
[SECURITY.md](SECURITY.md). Next on the [roadmap](ROADMAP.md): installers.

## License

[Apache-2.0](LICENSE).
