---
title: Architecture
description: How the clients, the relay and the crates fit together.
---

Clients hold every key. A relay routes what they encrypt.

| | Desktop app | Browser |
|---|---|---|
| **Interface** | GPUI, on Vulkan, Metal or DirectX 12 | GPUI, on WebGPU |
| **Client core** | An actor on Tokio | The same, in a Web Worker |
| **Voice** | Dedicated threads | An AudioWorklet and a Web Worker |
| **To the relay** | QUIC, or TLS over TCP | WebTransport, or a WebSocket |

The relay (`hearth-server`) listens on one port, UDP and TCP. It authenticates
devices, keeps queues, prekeys and files, and forwards calls. What it learns is
in [known limits](../../security/limits/).

## Crates

| Crate | Role |
|---|---|
| `hearth-proto` | Wire protocol: `ClientMsg` and `ServerMsg` as length-prefixed postcard frames, the media datagram layout, the TLS/TCP record format, and send-rate control shared by clients and relay. |
| `hearth-crypto` | Identities, hybrid signatures, PQXDH, Double Ratchet, Sender Keys, call media encryption, safety numbers. aws-lc-rs on desktop; RustCrypto and dalek in the browser, with identical outputs. The points of the curve that IDs are come from curve25519-dalek on both. |
| `hearth-server` | The relay. |
| `hearth-dsp` | Desktop microphone processing: high-pass, AEC3 echo cancellation, DeepFilterNet3 noise suppression, AGC2. |
| `hearth-voice` | Voice pipeline shared by desktop and browser: libopus 1.6 with DRED and OSCE, encoder settings, per-talker jitter buffer, loss recovery, mixer and limiter. |
| `hearth-video` | Video of calls: which codec, AV1 (libaom, rav1d), the codecs of graphics cards, frames in packets and back, sizes and rates, capture of cameras and screens. |
| `hearth-client` | Client core: the engine actor, networking, encrypted storage, calls, audio I/O and video. Everything except the UI. |
| `hearth-bot` | [Bots](../../bots/create/): the client core without an interface, driven by a program over JSON lines, and by webhooks. |
| `sdk/` | What bots are written with, in Python, TypeScript, Go and Rust. `sdk/protocol/` has what each must understand and say. |
| `hearth-client-web` | The client core, and the browser's video codec, built as a wasm module for two Web Workers. |
| `hearth-app` | The GPUI interface, for the desktop app and the browser build. |
| `hearth-mobile` | The client core as the Android app sees it: what the screens show, kept up to date from the core's events, with Kotlin bindings made by UniFFI. |
| `hearth-web` | Precompresses and serves the browser build. |

## Where to look

| | |
|---|---|
| [Protocol](../protocol/) | Connections, messages, files and calls |
| [Several devices](../devices/) | How the devices of a person trust and update each other |
| [Inside the relay](../relay/) | Storage, crashes, several relays as one |
| [Voice](../voice/), [Video](../video/) | From the microphone and the camera to the others |
| [Browser client](../browser/) | The same code in Chromium |
| [Encryption](../../security/encryption/) | The cryptography |

## Client

### Engine

The client core is a **single-threaded actor**: it handles commands of the
interface, messages of the relay and timers one at a time, so that ratchet
updates cannot race. The interface sends commands and receives events
(`crates/client/src/api.rs`), and never waits for the core.

The actor is in `crates/client/src/engine.rs`, with a module for each concern
under `engine/`. The view is in `crates/app/src/app/`. The sidebar and the
conversation are drawn apart (`panes.rs`).

`rt.rs` runs the same core on Tokio and on the browser's event loop.

### Networking

`net/` keeps one session to the relay. It reconnects with a growing and random
delay, matches answers to requests, and carries datagrams. QUIC keeps a call
going when the network changes, from Wi-Fi to cellular for example.

### Storage

The client state is encrypted with AES-256-GCM:

- The key comes from a random key file kept apart from the state, or from a
  passphrase through Argon2id.
- Nothing leaves before the state that produced it is saved: messages, prekeys,
  acknowledgements. When a save fails, they wait, and it is tried again every
  5 s.
- A save is written apart: on a slow disk, the engine goes on, and what changes
  meanwhile is for the next save.
- On the desktop, a write goes to a temporary file, then fsync and rename. A
  lock keeps a second instance away.
- The messages are in pages of 128 at most (`history/`), each of one
  conversation and under a random key that the state holds. A save writes the
  state and the pages that changed. The sessions are in pages too, once there
  are more than 64: a message to a large group changes none of them.
- In the browser, the state lives in IndexedDB, and the Web Locks API keeps
  out a second tab.

### Desktop audio

<ol class="flow">
	<li>Microphone</li>
	<li>Echo, noise, level</li>
	<li>Opus</li>
	<li>Seal</li>
	<li>Datagram</li>
</ol>

<ol class="flow">
	<li>Datagram</li>
	<li>Open</li>
	<li>Jitter buffer</li>
	<li>Mix</li>
	<li>Speakers</li>
</ol>

One thread encodes, another mixes. Lock-free rings link them to the callbacks of
the sound card, which use 10 ms buffers and never lock or allocate. What is
played goes back to the encoder thread, as the reference of the echo canceller.

### Browser

The page holds only what a window can have: the GPUI canvas, the
microphone, the `AudioContext` and the AudioWorklet. The client core runs in
a Web Worker, libopus in a second worker, and the browser's video codecs in a
third. One more makes photos small, then ends. See [Browser client](../browser/).

## Performance

- Release builds use thin LTO, one codegen unit, and `x86-64-v3` or `apple-m1`.
  WebAssembly uses SIMD128.
- aws-lc-rs uses the AES and SHA instructions of the processor.
- quinn sends and receives UDP packets in batches (GSO, GRO), with BBR.
- The message list only draws what is on screen.

[Testing](../../contribute/benchmarks/) has the measurements.
