---
title: Protocol
description: "What goes between an app and the relay: connections, messages, files and calls."
---

## Connection

A client opens one connection to the relay. On it:

- **One bidirectional stream** carries control frames: a `u32` big-endian
  length, then a postcard-encoded message, at most 256 KiB.
- **Unreliable datagrams** carry call media.

Desktop apps use QUIC. Browsers use WebTransport (path `/clos`) on the same UDP
port. Both announce HTTP/3 (ALPN `h3`): the relay tells an app by the stream that
it opens at once, where a browser first sends its settings.

When a network blocks UDP, both turn to the TCP port of the same number: the
desktop app with TLS, through the HTTP proxy of the system or of the settings if
there is one, and the browser with a WebSocket (`wss://host:port/clos`) if the
relay has a CA certificate. There, both announce HTTP/1.1, and the app HTTP/2 as well, by which the relay knows it.
The control stream and the datagrams then share the connection, as `[kind u8][len u16][payload]` records.
Datagrams that do not fit in the queue are dropped, as on QUIC.

What a TLS connection shows in clear is the host name of the relay and these
protocols. Neither names the app.

## Authentication

Each connection proves the key of its device:

- **Desktop apps** pin the relay's Ed25519 certificate on first use, and sign a
  value exported from the TLS session (`EXPORTER-hearth-auth-v1`).
- **Browsers** check the relay with the Web PKI or pinned certificate hashes,
  and sign a nonce of the relay with what they checked (`hearth-web-auth-v2`).

A new connection of a device replaces the old one, which receives `Replaced`.

Each client also keeps an **anonymous** connection, which names no one. It
sends messages, fetches prekeys, moves files and makes calls over it. The
signed-in connection receives, publishes prekeys and gets upload tokens. The
relay refuses anything on the wrong one (`BadRequest`).

## Messages

1. Each client publishes a **prekey bundle**: its public key and a signed
   prekey, plus up to 200 one-time prekeys. The relay asks for more when they
   run low (`OneTimeLow`). When a client signs in, the relay says which signed
   prekey it has (`Welcome`, which also carries the relay's name): a bundle is 5 kB, and only goes again if it
   changed.
2. To start a conversation, the sender fetches the peer's bundle and runs
   a handshake derived from **PQXDH** (X3DH plus an ML-KEM-768 encapsulation to
   the signed prekey's KEM key) that it signs
   ([why](../../security/post-quantum/#what-differs-from-signal)), then uses the **Double Ratchet** for every message. Payloads are
   padded to hide their length. Decryption is transactional: a forged or
   corrupted message never changes the session state.
3. **Groups** use **Sender Keys**: each device of a member has one hash chain
   per group, and a key for each reader that proves who writes, sent to the
   others over the pairwise sessions. The group takes a new secret whenever someone leaves, so a removed member
   cannot read later messages. A channel that not everyone reads has
   [chains of its own](../../security/encryption/#roles-and-channels). The group itself (name, members, channels,
   roles, administrators) is a state that administrators change, ordered so
   that members agree without the relay's help
   ([how](../../security/encryption/#group-administrators)).
   That state lists the [bots](../../use/bots/) too. The others do not give their
   key to one that may only read what is addressed to it, nor send it the
   envelopes: it gets its commands, its mentions and the answers to it over the
   pairwise sessions.
4. The client seals the result ([sealed envelopes](../../security/metadata/#sealed-envelopes)):
   the first messages of a session to the recipient's signed prekey, the next
   ones under a key of the session, a group message under a key derived from
   the group secret. The relay sees neither the
   headers nor the sender: the client sends over its anonymous connection.
5. A `Send` carries one opaque payload to up to 256 recipients,
   with 16 bytes for each of them: the proof of a group message, random bytes
   otherwise. A larger group takes several. The relay delivers it at once to connected recipients, or queues it for offline
   ones. A recipient acknowledges with `Ack`, and only then does the relay
   drop it. The relay says that a message is sent once it is
   [on disk](../relay/#what-survives-a-crash).
6. A `Signal` carries up to 1 KiB to those connected now. The relay neither
   stores nor confirms it, and drops it when a connection is busy. It tells
   [who is online](../../security/metadata/#who-is-online).

## Files

1. The sender cuts the file in parts, of 64 MiB once sealed, and draws a
   random key for each. It seals a part in 64 KiB chunks (`crypto::file`), as
   it reads them from disk. `Welcome` told it the largest file that the relay
   wants; the relay, which sees parts only, limits what one identity uploads
   per day.
2. `BlobCreate` reserves a blob of the size of the part, paid with one
   [token](../../security/metadata/#upload-tokens) per MiB, and returns its random id.
   `GetTokenKey` (anonymous) and `GetTokens` (signed in) bring 128 tokens when
   the client runs short.
   `BlobPut` uploads chunks strictly in order, several at once; an upload
   resumes after a reconnection at the first chunk the relay has not
   acknowledged. If the relay forgot the part, it starts over with another
   key. The profile lists the parts that are done: after a restart, the
   upload goes on from there if the file has the same size and date.
3. Once the relay holds every part, the sender sends a `File` message
   (direct or group) with the id and key of each blob and what the UI shows.
4. A recipient fetches it on demand with `BlobGet` over its anonymous
   connection, and opens each chunk as it arrives.

Messages and call signalling share the connection with files, and do not wait
for them:

- The relay handles the chunks of a connection in a task of their own, which
  alone waits for the disk or the bucket, and sends file data after anything
  else.
- The client has 2 to 32 chunks in flight each way, all transfers together
  (`transfer/pace.rs`): more while the relay answers at once, fewer when the
  chunks queue on a slow network.

A file is saved straight to disk, as `clos-<message>.part` beside the place
that the user chose until all of it is there. After a restart, the download
goes on from the last whole part.

Images up to 16 MiB are fetched automatically and shown inline. The desktop
keeps the files it had in memory, sealed, in `files/` next to the state (2 GiB at
most); both platforms keep recent ones in memory.

## Calls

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
- One datagram is `kind | epoch | sender_tag | counter | ciphertext | proofs`. The low
  4 bits of the first byte are the kind: voice, video, what members tell each
  other about their videos, or the sound of a screen. The high 4 bits are the
  version: the only one, the full one or the light one. Voice, video and sound
  each have a key derived from the media key, and so do the light versions of
  voice and of sound. The tag is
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
  (`RateCap`) and tells them the worst loss. When some can take much less than
  the others, it asks for a light version too, and forwards to each listener the
  one that fits. See [Voice](../voice/#slow-downlink).
- A listener who does not look at the videos says so (`WatchVideos`), and no
  longer gets their pictures. One who shows some of them small says how high
  (`VideoSizes`), and gets their light version.
- In a room of more than 8 members, the relay forwards a voice only once its
  packets follow each other as those of someone who talks, and 3 voices at
  once. See [Voice](../voice/#large-rooms).
- **Video** uses what voice leaves of these budgets, and is the first to go on
  a congested path. See [Video](../video/).
