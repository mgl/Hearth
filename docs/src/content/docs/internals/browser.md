---
title: Browser client
description: How Hearth runs in Chromium, and how it differs from the desktop app.
---

Hearth runs in recent Chromium browsers (Chrome, Edge, Brave), in Firefox
and in Safari 26.4, from the same Rust
code as the desktop app, compiled to WebAssembly. GPUI draws through WebGPU, or
WebGL2 without it.

## The build

[Build from source](../../contribute/build/#browser-client) has the commands.
The output is in `web/`: the page and its scripts, the wasm modules under
`web/pkg/`, and a maximum-compression `.br` and `.gz` copy of each file, made
by `hearth-web compress`.

The parts that cannot be Rust are in TypeScript, in `web/src/`:

| File | What it does |
|---|---|
| `boot.ts` | Loads the app's module, or says why it cannot. |
| `worker.ts` | Starts every worker: loads the module its name calls for, then calls its Rust entry point. |
| `sw.ts` | Service worker: hears of clicks on notifications, which the browsers of phones show only through one, and shows that something came when the app is closed. Opens the page without a network, from the copy that `boot.ts` keeps of the last version that started. |
| `voice-worklet.ts` | Cuts and queues frames of 20 ms on the audio thread. |

To check them alone, after a first build: `pnpm exec tsc -p web/src --noEmit`.

## Voice

The browser runs the same `hearth-voice`
crate as the desktop: libopus 1.6 compiled to wasm with SIMD, with DRED, LBRR
and OSCE (LACE and NoLACE).

<ol class="flow">
	<li>Microphone</li>
	<li>AudioWorklet</li>
	<li>Voice worker<br>Opus</li>
	<li>Client worker<br>encryption</li>
	<li>Relay</li>
</ol>

No audio goes through the page's thread.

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
encodes and decodes with WebCodecs. The client worker tells it the bit
rate, the size and the frame rate, encrypts what it makes, and gives it what
the others send.

<ol class="flow">
	<li>Camera or screen</li>
	<li>Video worker<br>WebCodecs</li>
	<li>Client worker<br>encryption</li>
	<li>Relay</li>
</ol>

The server must allow it: `hearth-web serve` sends
`Permissions-Policy: camera=(self), display-capture=(self), microphone=(self)`.
See [Video](../video/) for the rest.

## Desktop and browser

| | Desktop | Browser |
|---|---|---|
| Transport | QUIC, TLS/TCP fallback | WebTransport over HTTP/3 |
| Cryptography | aws-lc-rs | RustCrypto (same protocol and wire format) |
| Storage | Files encrypted with AES-256-GCM, crash-safe writes, OS file lock | IndexedDB, same encryption, Web Locks against a second tab |
| Execution | Multi-threaded Tokio runtime | Client core in a Web Worker, UI on the page thread |
| Audio | cpal, AEC3, DeepFilterNet3, AGC2 | AudioWorklet, Chromium's processing |
| Video | libaom and rav1d, or the graphics card | WebCodecs |
| Sound of a shared screen | Sent and played | Played |
| Files | Native file dialogs, drag and drop, sealed cache on disk | The browser's file picker and downloads, memory cache only |

## Known limits

- It was tried in Chromium, Firefox 162 and Safari's engine. Safari does not
  convert the pictures of a video: they go through a canvas, which costs more.
- The tests in the CI run Chromium, a short one runs Firefox, and none Safari.
- Without a passphrase, anyone with access to the browser profile can open the
  Hearth profile it stores.
- When UDP is blocked, the browser needs a relay with a CA certificate.
- One tab per profile: a second one is refused.
