# Changelog

All notable changes to this project are documented in this file. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the
project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Documentation site at https://mgl.github.io/hearth/, built with Starlight
  from `docs/` and published to GitHub Pages.
- Test coverage in CI: lines, functions and regions per crate in the job
  summary, an `lcov.info` artifact, and a floor per crate
  (`perf/coverage.json`) that fails the job when coverage drops.
- The performance report compares every metric with the latest successful
  run on `main`, and flags one more than 25 % worse.

### Fixed

- Voice: a lost frame an odd number of frames before the next packet (a
  single loss, the first of three...) was concealed instead of rebuilt from
  Deep Redundancy, which is decoded in 40 ms chunks.

## [0.1.0] - 2026-12-19

First release.

### Added

- Direct messages and group channels, end-to-end encrypted with X3DH, the
  Double Ratchet and Sender Keys. No account: an identity is a key pair
  generated on the device.
- 1:1 and group voice calls (up to 32 people), end-to-end encrypted, with
  libopus 1.6 (DRED, OSCE), adaptive bitrate from 12 to 48 kb/s and 40 and
  60 ms packets on congested links.
- Desktop capture processing: WebRTC AEC3 echo cancellation, DeepFilterNet3
  noise suppression and AGC2, with voice settings and device selection.
- Desktop app for Windows 11, macOS 27 and Linux (Wayland), built with GPUI
  and gpui-component.
- Browser client for Chromium (WebGPU, WebTransport), with voice calls.
- Relay over QUIC, WebTransport and a TLS/TCP fallback on one port, with
  offline queues, prekeys, rate limits and per-listener downlink caps.
- Relay metrics over OpenTelemetry, a Grafana dashboard and Prometheus alert
  rules.
- Distroless container images for the relay and the browser client, a Helm
  chart, and a Docker Compose stack with Prometheus and Grafana.
- Desktop packages for Linux, Windows and macOS, published with checksums by
  a tag-driven release workflow.

[Unreleased]: https://github.com/mgl/hearth/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/mgl/hearth/releases/tag/v0.1.0
