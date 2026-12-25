---
title: Architecture
description: How the clients, the relay and the crates fit together.
---

Hearth has two parts: clients that hold every key, and a relay that routes
ciphertext. There are no accounts. An identity is an Ed25519 key pair that
the client generates. The relay is untrusted by design: it cannot read
messages or call audio, and it learns only the routing metadata listed in
[known limits](../security/#known-limits).

```
 ┌──────────── desktop app ────────────┐         ┌──────── browser tab ────────┐
 │ GPUI view ◀─events─ client core     │         │ GPUI (WebGPU) on the page   │
 │           ─commands▶ (actor, Tokio) │         │ client core in a Web Worker │
 │ audio threads: capture → DSP → Opus │         │ AudioWorklet + voice Worker │
 └──────────────┬──────────────────────┘         └──────────────┬──────────────┘
      QUIC (hearth/1), or TLS/TCP          WebTransport (h3), or WebSocket
                └────────────────┐         ┌──────────────────────┘
                          ┌──────▼─────────▼──────┐
                          │ relay (hearth-server) │  one UDP + TCP port
                          │ auth, prekeys, queues │──▶ OTLP metrics
                          │ call rooms (SFU)      │
                          └───────────────────────┘
```

## Crates

| Crate | Role |
|---|---|
| `hearth-proto` | Wire protocol: `ClientMsg` and `ServerMsg` as length-prefixed postcard frames, the media datagram layout, the TLS/TCP record format, and send-rate control shared by clients and relay. |
| `hearth-crypto` | Identities, PQXDH, Double Ratchet, Sender Keys, call media encryption, safety numbers. aws-lc-rs on desktop; RustCrypto and dalek in the browser, with identical outputs. |
| `hearth-server` | The relay. |
| `hearth-dsp` | Desktop microphone processing: high-pass, AEC3 echo cancellation, DeepFilterNet3 noise suppression, AGC2. |
| `hearth-voice` | Voice pipeline shared by desktop and browser: libopus 1.6 with DRED and OSCE, encoder settings, per-talker jitter buffer, loss recovery, mixer and limiter. |
| `hearth-video` | Video of calls: AV1 (libaom, rav1d), frames in packets and back, sizes and rates, capture of cameras and screens. |
| `hearth-client` | Client core: the engine actor, networking, encrypted storage, calls, audio I/O and video. Everything except the UI. |
| `hearth-client-web` | The client core, and the browser's video codec, built as a wasm module for two Web Workers. |
| `hearth-app` | The GPUI interface, for the desktop app and the browser build. |
| `hearth-web` | Precompresses and serves the browser build. |

## Protocol

A client opens one connection to the relay. On it:

- **One bidirectional stream** carries control frames: a `u32` big-endian
  length, then a postcard-encoded message, at most 256 KiB.
- **Unreliable datagrams** carry call media.

Native clients use raw QUIC with ALPN `hearth/1`. Browsers use WebTransport
(HTTP/3, ALPN `h3`, path `/hearth`) on the same UDP port. When a network
blocks UDP, desktop clients fall back to TLS over TCP on the same port
number, through a `CONNECT` tunnel when `HTTPS_PROXY`, `ALL_PROXY` or the
system settings name an HTTP proxy, which then also resolves the relay's
name. The system runs the script (PAC) that chooses the proxy, if there is
one: WinHTTP, CFNetwork or, on Linux, the desktop portal. Hearth never runs
a script itself. The control stream and the datagrams then share one stream as
`[kind u8][len u16][payload]` records. Browsers fall back to a WebSocket on
that port (`wss://host:port/hearth`, ALPN `http/1.1`) carrying the same
records, when the relay has a CA certificate. Datagrams are dropped when their queue
is full, as on QUIC; control bytes never are.

### Authentication

The relay authenticates each connection by identity key, with no account and
no password:

- **Native clients** pin the relay's long-lived Ed25519 certificate on first
  use. They sign a value exported from the TLS session
  (`EXPORTER-hearth-auth-v1`), which binds the proof to this connection.
- **Browsers** check the relay through the Web PKI or against pinned
  certificate hashes. They sign a fresh relay nonce together with what they
  verified (`hearth-web-auth-v1`).

A new connection with the same identity replaces the old one, and the old
one receives `Replaced`.

Each client also keeps a second, **anonymous** connection: its first frame is
`Anonymous`, with no identity. The client sends every message over it, and
fetches prekey bundles, uploads and downloads files and makes calls through
it, so the relay cannot tie any of them to an identity. `Send`,
`FetchBundle`, `GetTokenKey`, records, the `Blob` messages and those of calls are
refused on a signed-in connection, and anything but those and `Ping` on an
anonymous one (`BadRequest`): receiving, publishing prekeys and getting
upload tokens go over the signed-in connection.

### Messages

1. Each client publishes a **prekey bundle**: a signed prekey plus up to 200
   one-time prekeys. The relay asks for more when they run low
   (`OneTimeLow`).
2. To start a conversation, the sender fetches the peer's bundle and runs
   **PQXDH** (X3DH plus an ML-KEM-768 encapsulation to the signed prekey's
   KEM key), then uses the **Double Ratchet** for every message. Payloads are
   padded to hide their length. Decryption is transactional: a forged or
   corrupted message never changes the session state.
3. **Groups** use **Sender Keys**: each device of a member has one hash chain
   and one Ed25519 signing key per group, sent to the others over the pairwise
   sessions. The keys rotate whenever membership changes, so a removed member
   cannot read later messages. The group itself (name, members, channels,
   administrators) is a state that administrators send to everyone, ordered so
   that members agree without the relay's help
   ([how](../security/#group-administrators)).
4. The client seals the result ([sealed envelopes](../security/#sealed-envelopes)):
   a direct message to the recipient's X25519 identity key, a group message
   under a key derived from the group secret. The relay sees neither the
   headers nor the sender: the client sends over its anonymous connection.
5. A `Send` carries one opaque payload to up to 256 recipients. The relay
   delivers it at once to connected recipients, or queues it for offline
   ones. A recipient acknowledges with `Ack`, and only then does the relay
   drop it. The relay says that a message is sent once it is
   [on disk](#what-survives-a-crash).

### Device lists

An ID is the public half of a key that only signs a numbered list of devices
(`hearth_crypto::devices`). Each device has keys, prekeys and sessions of its
own, and it is a device that signs in to the relay. The client adds people and
devices up (`engine/devices.rs`): a message for someone is encrypted for each
of their devices, and one from any of them is from that person. Contacts,
group members and those in a call are people.

A first message, and any other until the device it goes to has answered,
carries the sender's ID and list. A device is believed only if it is on a list
signed by the ID, and signed in turn that it belongs to it. It then speaks for
that person until a later list leaves it out: its sessions are dropped, and
the groups it was in change their keys.

The relay keeps a **record** of the list for those who only have the ID. The
client writes it each time it connects, and reads that of a new contact or
group member before its first message to them.

- It is sealed under a key made from the ID, always at the same size, in a slot
  that is a hash of the ID. The relay is never given the ID, so it knows
  neither whose list it is nor how many devices are on it.
- `PutRecord` and `GetRecord` go over the anonymous connection. The first
  record of a slot takes an upload token. A later one must have a higher
  version and the signature of the same writer, a key made for that alone.
  The same list always gives the same record, which the relay takes again.
- A record that nobody reads or writes for 180 days goes.

The first device is the main one: it alone has the key of the ID, and adds and
removes the others (`engine/linking.rs`).

1. It shows a **link code** of 26 characters, which serves one device for ten
   minutes. From this secret of 128 bits come an address on the relay, where
   the main device then receives, and the keys that seal what both say
   (`hearth_crypto::link`).
2. The new device, still a new profile, uses the same relay. The user types the
   code there, and it writes to that address: first its key, then, once it
   knows the ID, its signature that it belongs to it, and its name.
3. The user accepts it on the main device, which signs the new list, tells
   everyone it knows, and gives a copy of the profile: contacts, groups,
   messages and the keys of files, but none of its own keys. The copy goes
   through the relay as a file does. It has the latest messages that fit in
   16 MiB.
4. The new device takes the copy, keeps its own keys, and starts again.

To remove a device, the main one signs a list without it. The device learns it
from that list and disconnects. Versions of the list follow the clock, so that
a main device restored from a backup signs later ones than before; it also
takes from the relay the list it had signed since.

The devices of a person keep each other up to date over their own sessions
(`engine/sync.rs`):

- What one sends in a conversation goes to the others too. In a group, they
  receive it as the members do.
- Reading, muting, pinning or clearing a conversation, adding, renaming,
  removing or blocking a contact, leaving a group and changing the name shown
  are done again on the others. Of two that disagree, the later one wins, by
  the clock of the device where it was done.
- An incoming call rings on all of them until one answers or refuses. A person
  is in a call with one device at a time.
- Audio devices, volumes, voice settings, alerts, the passphrase and the relay
  stay those of each device.
- A contact who has not heard of a new device yet writes to the others. The
  main one passes it on: each message says which list its sender knows.
- Two devices of a group's administrator may change it at the same time
  ([what happens then](../security/#group-administrators)).

### Files

1. The sender cuts the file in parts, of 64 MiB once sealed, and draws a
   random key for each. It seals a part in 64 KiB chunks (`crypto::file`), as
   it reads them from disk. `Welcome` told it the largest file that the relay
   wants; the relay, which sees parts only, limits what one identity uploads
   per day.
2. `BlobCreate` reserves a blob of the size of the part, paid with one
   [token](../security/#upload-tokens) per MiB, and returns its random id.
   `GetTokenKey` (anonymous) and `GetTokens` (signed in) bring 128 tokens when
   the client runs short.
   `BlobPut` uploads chunks strictly in order, up to 8 in flight; an upload
   resumes after a reconnection at the first chunk the relay has not
   acknowledged. If the relay forgot the part, it starts over with another
   key. The profile lists the parts that are done: after a restart, the
   upload goes on from there if the file has the same size and date.
3. Once the relay holds every part, the sender sends a `File` message
   (direct or group) with the id and key of each blob and what the UI shows.
4. A recipient fetches it on demand with `BlobGet` over its anonymous
   connection, also 8 chunks in flight,
   and opens each chunk as it arrives. The relay sends file data on a
   separate bulk queue, so messages and call signalling never wait behind it.

A file is saved straight to disk, as `hearth-<message>.part` beside the place
that the user chose until all of it is there. After a restart, the download
goes on from the last whole part.

Images up to 16 MiB are fetched automatically and shown inline. The desktop
keeps the files it had in memory, sealed, in `files/` next to the state (2 GiB at
most); both platforms keep recent ones in memory.

### Calls

A call has a 32-byte id that only those invited know: random for a call
between two contacts, derived from the group's secret for a group. On the
relay it is a room of at most 32 members, whose id is a hash of the call's.

- A member enters under a name made for that call: a nonce, and a hash of the
  call's id, the nonce and its identity. The others find who it is by trying
  the identities they expect; the relay, which does not know the call's id,
  cannot. A random `seat`, which the relay keeps to itself, lets a client that
  lost its connection take its place back.
- Each participant draws a random AES-256-GCM media key per epoch and sends
  it end to end to the others. A new epoch starts when members join or
  leave.
- One datagram is `kind | epoch | sender_tag | counter | ciphertext | proofs`. The kind is voice, video or
  what members tell each other about their videos; voice and video each have
  a key derived from the media key. The tag is
  derived from the media key, and changes with it. Every header field is authenticated as associated data, and a sliding window
  rejects replays.
- With several others in the call, the sender gives each, with the media key, a
  secret proof key of its own and its place among the proofs. A proof is the
  first 4 bytes of HMAC-SHA256 over the hash of all that comes before the
  proofs, and is checked before the packet is opened. Signatures would cost 64
  bytes per packet in every call, against 4 per other participant, and none in
  a call of two. The rate control takes the proofs from the voice's and the
  video's budgets.
- The relay works as an SFU that never decodes: it forwards each datagram to
  the other members verbatim, behind a 4-byte timestamp of its own, which
  receivers use to measure jitter.
- **Rate control.** Congestion shows up as rising delay before any loss, so
  clients and relay watch the round-trip time against the path's minimum.
  Each sender adapts its uplink from 6 to 48 kb/s, and moves to 40, 60 and
  120 ms packets below a few tens of kb/s to save header overhead. Each
  member also measures its downlink from the relay's timestamps and reports
  it (`DownlinkBudget`). The relay then caps the senders (`RateCap`), so a
  listener on a slow link is protected too. With the cap, the relay sends
  the worst loss it measures on the listeners' downlinks, and the senders
  add redundancy to match. Details in [Voice](../voice/).
- **Video** uses what voice leaves of these budgets, and is the first to go on
  a congested path. See [Video](../video/).

## Relay

`hearth-server` is a single Tokio process, or [several](#several-relays):

- It listens on one UDP port (QUIC and WebTransport, told apart by ALPN) and
  on the same TCP port number (TLS fallback).
- Limits: total and per-IP connections, frame and payload sizes, offline
  queue depth, room size. Every rejection is counted in a metric.
- State: prekeys and offline queues are kept in the data directory.
  Everything stored is public key material or end-to-end ciphertext.
- With a bucket (`crates/server/src/bucket.rs`), a file is staged by the relay
  its sender is connected to, then stored whole in the bucket before the last
  chunk is acknowledged. No relay keeps a list: the id of a file starts with
  the day it was sent, its object is `<day>/<id>`, and one relay deletes each
  day that is over. A relay reads files by blocks of 1 MiB and keeps the last
  64 in memory.
- Otherwise, blobs (files) live in `blobs/` in the data directory, or in memory without
  one. Limits: size per file, total storage, tokens per identity per day,
  bytes per second per connection, and a retention period.
- Telemetry: OpenTelemetry metrics and traces over OTLP (`otel` feature),
  with aggregate counts only. No identity, room, address or per-user size is
  ever a label. See [deploy/README.md](https://github.com/mgl/hearth/blob/main/deploy/README.md).

### What the relay stores

- Queues, prekeys and device lists are tables in an embedded store
  ([fjall](https://github.com/fjall-rs/fjall), a log-structured merge tree), in
  `store/` in the data directory (`crates/server/src/kv.rs`). Memory holds what
  was read lately, up to 64 MiB, and the size of each queue that is not empty.
- Four threads own a share of the keys each, and do everything that concerns
  one key in order (`store.rs`). Another writes to disk for all who wait at
  that moment. The threads that carry calls never wait for the disk.
- `messages.storage` bounds the messages that wait, all together. A push that
  would go beyond it is refused, like one to a full queue.

### What survives a crash

- A message is on disk before the relay answers `Sent`. Those that arrive
  while the disk is busy share the next write.
- A one-time prekey is off the disk before the relay hands it out, so none is
  handed out twice.
- The rest is on disk within a second. After a crash, messages acknowledged in
  that second may come back; the ratchets drop the copies.
- When a write fails, the relay refuses what it cannot store, and opens the
  store again every 15 s until the disk works.
- A store that makes no sense is kept as `store.damaged`, and the relay
  starts empty. One that cannot be read stops the start.
- The keys of the QUIC endpoint derive from the certificate's, so a relay that
  starts again answers the packets of earlier connections with a stateless
  reset. The clients reconnect within seconds, not after the 30 s of silence
  that end a connection.

### Several relays

Relays that share a secret make one service (`crates/server/src/cluster`),
without a database or a leader. A relay alone runs the same code, with itself
as the only owner of everything.

- **Links.** Each relay keeps a QUIC connection to each other, with ALPN
  `hearth-cluster/1`, on the port clients use. The certificates derive from the
  secret, so they are the same everywhere; the relay that connects proves that
  it knows the secret with a code bound to the TLS session. A relay silent for
  4 s is gone.
- **Owners.** Each identity, device list, file and upload token has two owners, the first
  two relays of a ranking that every relay computes alike from the key's hash,
  among those it reaches (rendezvous hashing). A relay that comes or goes only
  moves what it owns.
- **Messages.** The relay that a sender is connected to queues the message
  with both owners of each recipient, under the same random id, and answers
  `Sent`. The recipient's relay told both owners where it is: each pushes the
  message, and the relay passes on the first copy. The acknowledgement goes to
  both.
- **Prekeys.** Both owners have the bundle. One-time prekeys are with the first
  one only, so that none is handed out twice, even by relays that lost sight
  of each other; meanwhile sessions start without one.
- **Device lists** are written to both owners and read from both; the one with
  the highest version counts, as a relay that comes back may have an old one.
- **Files** are written to both owners, and read from either.
- **Calls.** The relays tell each other who is in which room. A talker's relay
  sends each datagram once to every relay with listeners, which stamps it with
  its own clock and forwards it. They also share what each downlink can take,
  of voice and of each video, and loses, so that `RateCap` counts everyone.
- **Repair.** When the owners change, each relay asks the new ones which ids they miss, and copies only those:
  messages, bundles and device lists at once, files after `cluster.copy_files_after`. A
  message may reach a client twice that way, as after a lost
  acknowledgement; the ratchets drop the copy.
- **Upload tokens** are signed with a key that derives from the secret and the
  day. The first owner of the identity counts them, and the first owner of the
  token remembers that it was spent. If that relay stops, both start again from
  zero until midnight.

## Client

### Engine

The client core is a **single-threaded actor**. UI commands, relay messages
and timers are handled one at a time, in order. Ratchet updates therefore
cannot race, and nothing in the core blocks the UI. The UI sends commands
and receives events (`crates/client/src/api.rs`). The GPUI view is a pure
view model on top of them.

The actor lives in `crates/client/src/engine.rs`; each concern has a module
under `engine/`: people, sending, receiving, groups, files, voice messages,
calls, devices. The view follows the same rule in `crates/app/src/app/`. Its
sidebar and its conversation are drawn apart (`panes.rs`), so that what
changes many times a second in one leaves the other alone.

A thin runtime facade (`rt.rs`) runs the same core on Tokio on the desktop
and on the browser's event loop in a Web Worker.

### Networking

The connection supervisor (`net/`) keeps one session to the relay:

- It reconnects with exponential backoff and jitter.
- It matches requests to responses.
- It carries media datagrams.

QUIC connection migration keeps calls alive when the network changes, for
example from Wi-Fi to cellular.

### Storage

The client state is encrypted with AES-256-GCM:

- The key comes from a random key file kept apart from the state, or from a
  passphrase through Argon2id.
- What the state produces only leaves once the state is saved: messages,
  whose keys would otherwise serve again after a crash, public prekeys, whose
  secrets would be gone, and acknowledgements. When a save fails, because the
  disk is full for example, messages wait, and it is tried again every 5 s.
- On desktop, writes go through a temporary file, fsync and an atomic rename,
  and an OS lock keeps a second instance away. Two processes on one identity
  would fork its ratchets.
- The messages of each conversation are sealed apart, in a page
  (`history/`) under a random key that the state holds. A save writes the
  state and only the pages that changed: with 250,000 messages, about 1 MB
  for each new one instead of 37 MB. A changed page is a new file, and the
  old one goes once the state that lists the new one is on disk, so a save
  that stops halfway loses nothing.
- In the browser, the state lives in IndexedDB, and the Web Locks API keeps
  out a second tab.

### Desktop audio

```
mic ─cpal─▶ SPSC ─▶ encoder thread: high-pass, AEC3, DeepFilterNet3, AGC2, Opus ─▶ seal ─▶ datagram
datagram ─▶ open ─▶ mixer thread: jitter buffers, DRED/LBRR/PLC, mix, limiter ─▶ SPSC ─cpal─▶ speakers
                         └── played frames ─SPSC─▶ encoder thread (echo reference)
```

- The hardware callbacks use 10 ms buffers and never lock or allocate.
- The echo canceller's reference is the exact signal sent to the speakers,
  so no loopback capture or OS processing is needed.

### Browser

The page holds only what a window can have: the GPUI canvas, the
microphone, the `AudioContext` and the AudioWorklet. The client core runs in
a Web Worker, libopus in a second worker, and the browser's AV1 codec in a
third. See [Browser client](../web/).

## Performance choices

- **Release builds:** thin LTO, one codegen unit, and a target CPU of
  `x86-64-v3` or `apple-m1`. The wasm build uses SIMD128.
- **Hardware crypto:** AES-NI, VAES, CLMUL and SHA-NI through aws-lc-rs.
- **Fewer syscalls:** quinn batches UDP packets with GSO and GRO where the OS
  supports them. Both ends use BBR congestion control.
- **Lean UI:** GPU rendering, a virtualized message list, and icons and fonts
  embedded in the binary.
- **Measured:** every one of these is benchmarked in CI. See
  [Testing](../testing/).
