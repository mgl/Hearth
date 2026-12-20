---
title: Security model
description: Protocol, threat model and known limits.
---

The relay is untrusted by design: it stores and forwards ciphertext, and a
malicious relay can deny service but cannot read messages, listen to calls or
impersonate users.

## Encryption

- **1:1 messages**: X3DH (signed prekey and one-time prekeys), then the Double
  Ratchet (AES-256-GCM, padding to 64 bytes). Decryption is transactional: a
  forged or corrupted message never changes the state. Skipped keys are capped
  (against denial of service), replays are detected and simultaneous
  initiation is handled.
- **Groups**: Sender Keys (a hash chain per member, Ed25519 signatures),
  distributed over the 1:1 sessions. Keys rotate whenever someone leaves or is
  removed: a removed member reads nothing afterwards (checked by the end-to-end
  test). A newcomer cannot read the past. Only the administrator changes the
  group, with a versioned state that prevents rollbacks.
- **Calls**: each participant has its own media key per epoch, sent end to end
  only to the participants entitled to it (the contact, or the group's
  members). A malicious relay therefore cannot slip in a listener. Keys rotate
  whenever someone joins or leaves. Every frame is encrypted with AES-256-GCM,
  with a counter-based nonce and a 128-packet anti-replay window.
- **Files and images**: each file gets a random 256-bit key and is sealed in
  64 KiB AES-256-GCM chunks. The nonce holds the chunk index and the
  associated data the chunk count, so the relay cannot reorder, swap, drop
  or append chunks. The relay stores only the sealed blob; the key, the blob
  id, the name, the type and the image dimensions travel inside the end-to-end
  encrypted message that announces the file. Received names lose their
  directories and their control and bidirectional characters. The desktop
  caches files sealed with their own key, next to the encrypted state.

## Authentication to the relay

- **Desktop**: an Ed25519 signature over a TLS exporter (channel binding), so
  it can be neither replayed nor relayed. The relay's certificate is pinned on
  first use (TOFU), or explicitly with `host:port#fingerprint`.
- **Browser**: browsers expose no TLS exporter. The client signs a fresh nonce
  from the relay, bound to the certificate hashes it accepted (or to the host
  name under the Web PKI), so a malicious relay cannot reuse the signature with
  another relay.

## At rest

- **Desktop**: the client state is encrypted with AES-256-GCM, under a key
  derived from a passphrase with Argon2id (`HEARTH_PASSPHRASE`) or, without
  one, from a local key file. Writes are atomic (fsync then rename). An
  exclusive lock stops two instances from making the ratchets diverge.
- **Browser**: IndexedDB (one transaction per save) and a Web Locks lock that
  refuses a second tab on the same profile.

## Verification

Each contact has a 60-digit safety number, to compare in person or over a
trusted channel.

## Telemetry

The relay's OpenTelemetry metrics are aggregate counts only: no identity, room,
address or per-user message size is ever an attribute.
[deploy/README.md](https://github.com/mgl/hearth/blob/main/deploy/README.md#observability) lists every metric.

## Known limits

- The relay sees **metadata**: who writes to whom, group identifiers, and who
  shares a voice room (without being able to tie it to a group). There is no
  sealed sender and no encryption of the ratchet headers.
- For files, the relay also sees each blob's **size** (rounded up to 16 bytes
  per 64 KiB chunk), who uploaded it, who downloads it and when. Anyone who
  learns a blob id can download the ciphertext, but not open it without the
  key. Blobs expire after the relay's retention period (30 days by default).
- One identity is one device (no multi-device).
- A group's administrator role cannot be transferred.
- The cryptography has not been independently audited.
- Browser: there is no passphrase prompt; the key of the state is stored in the
  same origin as the state.
- The desktop audio path (microphone and speakers through cpal) has not been
  exercised with real hardware in development, which has no sound card.
  Device selection was checked against PipeWire with virtual nodes. The
  encrypted media path is tested with synthetic frames, the Opus pipeline with
  real signals, echo cancellation and noise suppression with synthetic
  signals and a simulated room. In the browser, voice is tested end to end
  with Chromium's fake microphone and audio output.

Report vulnerabilities as described in [SECURITY.md](https://github.com/mgl/hearth/blob/main/SECURITY.md).
