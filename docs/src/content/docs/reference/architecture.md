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
in [known limits](../security/#known-limits).

## Crates

| Crate | Role |
|---|---|
| `hearth-proto` | Wire protocol: `ClientMsg` and `ServerMsg` as length-prefixed postcard frames, the media datagram layout, the TLS/TCP record format, and send-rate control shared by clients and relay. |
| `hearth-crypto` | Identities, hybrid signatures, PQXDH, Double Ratchet, Sender Keys, call media encryption, safety numbers. aws-lc-rs on desktop; RustCrypto and dalek in the browser, with identical outputs. |
| `hearth-server` | The relay. |
| `hearth-dsp` | Desktop microphone processing: high-pass, AEC3 echo cancellation, DeepFilterNet3 noise suppression, AGC2. |
| `hearth-voice` | Voice pipeline shared by desktop and browser: libopus 1.6 with DRED and OSCE, encoder settings, per-talker jitter buffer, loss recovery, mixer and limiter. |
| `hearth-video` | Video of calls: which codec, AV1 (libaom, rav1d), the codecs of graphics cards, frames in packets and back, sizes and rates, capture of cameras and screens. |
| `hearth-client` | Client core: the engine actor, networking, encrypted storage, calls, audio I/O and video. Everything except the UI. |
| `hearth-client-web` | The client core, and the browser's video codec, built as a wasm module for two Web Workers. |
| `hearth-app` | The GPUI interface, for the desktop app and the browser build. |
| `hearth-mobile` | The client core as the Android app sees it: what the screens show, kept up to date from the core's events, with Kotlin bindings made by UniFFI. |
| `hearth-web` | Precompresses and serves the browser build. |

## Protocol

A client opens one connection to the relay. On it:

- **One bidirectional stream** carries control frames: a `u32` big-endian
  length, then a postcard-encoded message, at most 256 KiB.
- **Unreliable datagrams** carry call media.

Desktop apps use QUIC (ALPN `hearth/1`). Browsers use WebTransport (ALPN `h3`,
path `/hearth`) on the same UDP port.

When a network blocks UDP, both turn to the TCP port of the same number: the
desktop app with TLS, through the system's HTTP proxy if there is one, and the
browser with a WebSocket (`wss://host:port/hearth`) if the relay has a CA
certificate. The control stream and the
datagrams then share the connection, as `[kind u8][len u16][payload]` records.
Datagrams that do not fit in the queue are dropped, as on QUIC.

### Authentication

Each connection proves the key of its device:

- **Desktop apps** pin the relay's Ed25519 certificate on first use, and sign a
  value exported from the TLS session (`EXPORTER-hearth-auth-v1`).
- **Browsers** check the relay with the Web PKI or pinned certificate hashes,
  and sign a nonce of the relay with what they checked (`hearth-web-auth-v1`).

A new connection of a device replaces the old one, which receives `Replaced`.

Each client also keeps an **anonymous** connection, which names no one. It
sends messages, fetches prekeys, moves files and makes calls over it. The
signed-in connection receives, publishes prekeys and gets upload tokens. The
relay refuses anything on the wrong one (`BadRequest`).

### Messages

1. Each client publishes a **prekey bundle**: its public key and a signed
   prekey, plus up to 200 one-time prekeys. The relay asks for more when they
   run low (`OneTimeLow`). When a client signs in, the relay says which signed
   prekey it has (`Welcome`): a bundle is 5 kB, and only goes again if it
   changed.
2. To start a conversation, the sender fetches the peer's bundle and runs
   a handshake derived from **PQXDH** (X3DH plus an ML-KEM-768 encapsulation to
   the signed prekey's KEM key) that it signs
   ([why](../security/#what-differs-from-signal)), then uses the **Double Ratchet** for every message. Payloads are
   padded to hide their length. Decryption is transactional: a forged or
   corrupted message never changes the session state.
3. **Groups** use **Sender Keys**: each device of a member has one hash chain
   per group, and a key for each reader that proves who writes, sent to the
   others over the pairwise sessions. The keys rotate whenever membership changes, so a removed member
   cannot read later messages. The group itself (name, members, channels,
   administrators) is a state that administrators send to everyone, ordered so
   that members agree without the relay's help
   ([how](../security/#group-administrators)).
4. The client seals the result ([sealed envelopes](../security/#sealed-envelopes)):
   the first messages of a session to the recipient's signed prekey, the next
   ones under a key of the session, a group message under a key derived from
   the group secret. The relay sees neither the
   headers nor the sender: the client sends over its anonymous connection.
5. A `Send` carries one opaque payload to up to 256 recipients. The relay
   delivers it at once to connected recipients, or queues it for offline
   ones. A recipient acknowledges with `Ack`, and only then does the relay
   drop it. The relay says that a message is sent once it is
   [on disk](#what-survives-a-crash).
6. A `Signal` carries up to 1 KiB to those connected now. The relay neither
   stores nor confirms it, and drops it when a connection is busy. It tells
   [who is online](../security/#who-is-online).

### Device lists

An ID is the hash of the public half of a key that only signs a numbered list of devices
(`hearth_crypto::devices`). Each device has keys, prekeys and sessions of its
own, and it is a device that signs in to the relay. The client adds people and
devices up (`engine/devices.rs`): a message for someone is encrypted for each
of their devices, and one from any of them is from that person. Contacts,
group members and those in a call are people.

A first message carries the sender's ID and list, with the handshake of the
session: about 10 kB. So do the next ones, until the device they go to has
answered or the relay has stored one of them, which it delivers first. After an
hour without an answer, one more message carries them. A device is believed only if it is on a list
signed by the ID, and its own ID says that it belongs to it: the ID of a device
is a hash of its keys and of the ID it speaks for. Nobody can list the device of
someone else as theirs. It then speaks for
that person until a later list leaves it out: its sessions are dropped, and
the groups it was in change their keys.

The relay keeps a **record** of the list for those who only have the ID. The
client writes it when it connects to a relay that may not have it, and reads that of a new contact or
group member before its first message to them.

- It is sealed under a key made from the ID, always at the same size, in a slot
  that is a hash of the ID. The relay knows neither whose list it is nor how
  many devices are on it.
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
   code there, and it writes to that address: first its keys, then, once it
   knows the ID, that it asks to belong to it, and its name.
3. The user accepts it on the main device, which signs the new list, tells
   everyone it knows, and gives a copy of the profile: contacts, groups,
   messages and the keys of files, but none of its own keys. The copy goes
   through the relay as a file does. It has the latest messages that fit in
   16 MiB.
4. The new device takes the copy, keeps its own keys, and starts again under the
   ID that these keys have as a device of that person.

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
- One datagram is `kind | epoch | sender_tag | counter | ciphertext | proofs`. The kind is voice, video,
  what members tell each other about their videos, or the sound of a screen;
  voice, video and sound each have a key derived from the media key. The tag is
  derived from the media key, and changes with it. Every header field is authenticated as associated data, and a sliding window
  rejects replays.
- With several others in the call, the sender gives each a secret proof key and a
  place among the proofs. A proof is the first 4 bytes of an HMAC-SHA256 over
  all that comes before the proofs, and is checked before the packet is opened.
- The relay works as an SFU that never decodes: it forwards each datagram to
  the other members verbatim, behind a 4-byte timestamp of its own, which
  receivers use to measure jitter.
- **Rate control** follows the round-trip time. Each listener reports what its
  downlink can take (`DownlinkBudget`), and the relay caps the senders
  (`RateCap`) and tells them the worst loss. See
  [Voice](../voice/#resilience).
- **Video** uses what voice leaves of these budgets, and is the first to go on
  a congested path. See [Video](../video/).

## Relay

`hearth-server` is a single Tokio process, or [several](#several-relays):

- It listens on one UDP port (QUIC and WebTransport, told apart by ALPN) and
  on the same TCP port number (TLS fallback).
- Connections, frames, queues, rooms and files all have limits. Each refusal is
  counted in a metric.
- Files are in `blobs/` in the data directory, or in memory without one.
- With a bucket (`crates/server/src/bucket.rs`), the relay a sender is connected
  to stages the file, then stores it whole before it acknowledges the last
  chunk. The object is `<day>/<id>`, and the id starts with that day, so there is
  no list to keep: one relay deletes each day that is over.
- Metrics and traces go out over OTLP (`otel` feature), as totals only. See
  [deploy/README.md](https://github.com/mgl/hearth/blob/main/deploy/README.md).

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
  starts again resets the connections of before, and the clients reconnect
  within seconds.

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
- **Signals** go to the first owner of each recipient, which passes them on to
  the relay the recipient is connected to, or drops them.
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
- On the desktop, a write goes to a temporary file, then fsync and rename. A
  lock keeps a second instance away.
- The messages of each conversation are in a page of their own (`history/`),
  under a random key that the state holds. A save writes the state and the
  pages that changed: about 1 MB for a new message with 250,000 in the profile.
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
third. See [Browser client](../web/).

## Performance

- Release builds use thin LTO, one codegen unit, and `x86-64-v3` or `apple-m1`.
  WebAssembly uses SIMD128.
- aws-lc-rs uses the AES and SHA instructions of the processor.
- quinn sends and receives UDP packets in batches (GSO, GRO), with BBR.
- The message list only draws what is on screen.

[Testing](../testing/#performance) has the measurements.
