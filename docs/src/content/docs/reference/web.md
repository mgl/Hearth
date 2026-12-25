---
title: Browser client
description: Building, hosting and running the browser client.
---

Hearth runs in recent Chromium-based browsers (Chrome, Edge, Brave, …) from
the same Rust code as the desktop app. GPUI draws through WebGPU, with a
WebGL2 fallback; the client core, the cryptography and the voice engine are
the desktop crates compiled to WebAssembly.

## Building

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
pnpm install                  # the TypeScript compiler, once
scripts/build-web.sh          # release build
scripts/build-web.sh --dev    # faster build, larger and slower module
```

The wasm-bindgen CLI must match the `wasm-bindgen` version in `Cargo.lock`.
libopus is compiled to wasm from the `opusic-sys` sources, which needs
`clang` and `llvm-ar` on the `PATH`.

The output goes to `web/`: the page and its scripts, the wasm modules under
`web/pkg/`, and a maximum-compression `.br` and `.gz` copy of each file, made
by `hearth-web compress`.

Nearly all of it is Rust. What cannot be is in TypeScript, in `web/src/`:

| File | Why |
|---|---|
| `boot.ts` | Loads the app's module, or says why it cannot. |
| `worker.ts` | Starts every worker: loads the module its name calls for, then calls its Rust entry point. |
| `voice-worklet.ts` | Runs on the audio thread, which cannot fetch a wasm module. It only cuts and queues 20 ms frames: there is nothing to compute. |

The build compiles them with TypeScript 7.1, against the types that
wasm-bindgen gives the modules. To check them alone, after a first build:
`pnpm exec tsc -p web/src --noEmit`.

## Hosting

`web/` is a static site. Serve the compressed copies and revalidate on each
visit:

| Server | Configuration |
|---|---|
| `hearth-web serve` | Built in: precompressed files, `ETag`, `Cache-Control: no-cache`, a strict CSP, `/healthz`. This is what the `ghcr.io/mgl/hearth-web` image runs. |
| Caddy | `file_server { precompressed br gzip }` |
| nginx | `brotli_static on; gzip_static on;` |

Compression takes the app module from 21 MB to 4.9 MB, and the whole client
from 27 MB to 9 MB. The page preloads the app module and the client worker;
the voice module (3.8 MB compressed) is fetched after the first draw. At
20 Mb/s with 40 ms of latency the first draw comes after 3.1 s, against 9.4 s
with uncompressed files and no preloading.

`hearth-web serve --relay host:port` (or `HEARTH_WEB_RELAY`) writes the
default relay into the page, so users do not have to type it.

## URL parameters

| Parameter | Effect |
|---|---|
| `relay=host:port` | Relay to connect to. Default: the relay named by `hearth-web serve --relay`, else this page's host on port 7443. Browsers use the relay's UDP port with WebTransport (ALPN `h3`), or its TCP port with a WebSocket when UDP is blocked; desktop clients use the same port with ALPN `hearth/1`. |
| `pins=hash,hash` | SHA-256 hashes of the relay's browser certificates, for relays without a CA certificate (see below). |
| `profile=name` | Profile to open (default `default`); each profile is a separate identity in the browser's storage. |
| `audio=0` | No microphone or speaker: text only. |
| `lang=fr` | Language of the interface, instead of that of the browser: `en`, `de`, `es`, `fr`, `pl`, `pt-BR`, `ru`, `ja`, `ko` or `zh-CN`. |
| `debug=1` | Debug logs in the console, in release builds too: connection, storage, and per-second voice statistics. |

### Relay certificates for browsers

Browsers accept a WebTransport server in one of two ways:

- **Pinned certificates** (the default). The relay generates ECDSA P-256
  certificates valid for 13 days and rotates them every 6 days. It logs
  their hashes at startup (`browser certificate hashes: …`), and sends the
  current and next hashes to connected clients so that they keep working
  across rotations. Pass the hashes once in `pins=`.
- **A CA certificate**, for example from Let's Encrypt:
  the `[browsers]` settings of the [relay's configuration](../../guides/deploy/#from-a-binary).
  No `pins=` is needed then, and the relay also accepts WebSockets on its
  TCP port: when WebTransport gets no answer within 1.5 s (UDP blocked),
  the browser tries `wss://host:port/hearth` as well, which carries the
  records of the desktop TCP fallback. The handshake is the same challenge
  and signed hello, bound to the host name the browser verified.

## Voice

Voice is supported in Chromium only. The browser runs the same `hearth-voice`
crate as the desktop: libopus 1.6 compiled to wasm with SIMD, with DRED, LBRR
and OSCE (LACE and NoLACE).

WebCodecs was not used: its Opus decoder cannot recover a lost packet from
the next packet's FEC or DRED, and cannot conceal a loss.

```
getUserMedia ─▶ AudioWorklet ─▶ voice Web Worker ─▶ client worker ─▶ relay
                 (capture,        (Opus encode,       (encryption,
                  playback)        decode, jitter)     WebTransport)
```

The stages are joined by `MessageChannel`s, so no audio goes through the page
thread.

- Encoding takes about 0.9 ms per 20 ms frame, and decoding with NoLACE
  about 1.7 ms. The worst case is 12 ms, when DRED rebuilds a long loss.
  NoLACE is used with one or two talkers, and LACE with up to eight.
- The voice module (4.7 MB uncompressed) is loaded at the first call only.
- Without a microphone, or when the user refuses access, the call is
  listen-only.
- Echo cancellation, noise suppression and automatic gain use Chromium's own
  processing (`echoCancellation`, `noiseSuppression`, `autoGainControl`),
  driven by the voice settings. A change during a call reopens the
  microphone.

## Video

The page opens the camera (`getUserMedia`) and the screen
(`getDisplayMedia`), and hands the track's pictures to a video worker, which
encodes and decodes AV1 with WebCodecs. The client worker tells it the bit
rate, the size and the frame rate, encrypts what it makes, and gives it what
the others send.

```
getUserMedia, getDisplayMedia ─▶ video Web Worker ─▶ client worker ─▶ relay
                     page ◀─────  (WebCodecs, AV1)  ◀─ (encryption, pacing)
```

The server must allow it: `hearth-web serve` sends
`Permissions-Policy: camera=(self), display-capture=(self), microphone=(self)`.
See [Video](../video/) for the rest.

## Desktop and browser

| | Desktop | Browser |
|---|---|---|
| Transport | QUIC (`hearth/1`), TLS/TCP fallback | WebTransport over HTTP/3 |
| Cryptography | aws-lc-rs | RustCrypto (same protocol and wire format) |
| Storage | Files encrypted with AES-256-GCM, crash-safe writes, OS file lock | IndexedDB, same encryption, Web Locks against a second tab |
| Execution | Multi-threaded Tokio runtime | Client core in a Web Worker, UI on the page thread |
| Audio | cpal, AEC3, DeepFilterNet3, AGC2 | AudioWorklet, Chromium's processing |
| Video | libaom and rav1d, on the processor | WebCodecs AV1 |
| Files | Native file dialogs, drag and drop, sealed cache on disk | The browser's file picker and downloads, memory cache only |

## Implementation notes

- The client binds the WebTransport API directly
  (`crates/client/src/net/wt.rs`). `web-transport-wasm` was not usable here:
  it needs `web_sys_unstable_apis`.
- The video worker is Rust too (`crates/client/src/web/video_worker.rs`). It
  runs in a second copy of the client core's module, which the browser has
  already fetched and compiled, and binds WebCodecs directly.
- The client core runs in a Web Worker (about 1 MB of wasm) and talks to the
  page with postcard messages in transferred buffers. With the core in a
  worker the browser sends about 480 voice packets per 10 s, against about
  165 when the core shared the page thread.
- The app module is built with `opt-level = 3`. `opt-level = "z"` would make
  it 16.5 MB but cost 34 % more CPU; `"s"` gives 18 MB for 15 % more CPU.
  `wasm-opt -O3` saves 5 % CPU but delays the first draw.

## Known limits

- Only recent Chromium-based browsers are supported and tested.
- Without a passphrase (Settings), anyone with access to the browser profile
  can open the Hearth profile it stores.
- With pinned certificates, no TCP fallback: if UDP is blocked, the browser
  cannot reach the relay. With a CA certificate it falls back to a
  WebSocket, where voice waits behind lost TCP segments.
- One tab per profile: a second tab on the same profile is refused.
