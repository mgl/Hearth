---
title: Security model
description: Protocol, threat model and known limits.
---

The relay is untrusted by design: it stores and forwards ciphertext, and a
malicious relay can deny service but cannot read messages, listen to calls or
impersonate users.

## Encryption

- **1:1 messages**: PQXDH, then the Double Ratchet. PQXDH is X3DH (signed
  prekey and one-time prekeys) with an ML-KEM-768 key next to the signed
  prekey, under the same signature (see [post-quantum](#post-quantum)). The
  Double Ratchet uses (AES-256-GCM, padding to 64 bytes). Decryption is transactional: a
  forged or corrupted message never changes the state. Skipped keys are capped
  (against denial of service), replays are detected and simultaneous
  initiation is handled.
- **Groups**: Sender Keys (a hash chain per member, Ed25519 signatures),
  distributed over the 1:1 sessions. Keys rotate whenever someone leaves or is
  removed: a removed member reads nothing afterwards (checked by the end-to-end
  test). A newcomer cannot read the past. Only the group's
  administrators change it (see [administrators](#group-administrators)).
- **Calls**: each participant has its own media key per epoch, sent end to end
  only to the participants entitled to it (the contact, or the group's
  members). A malicious relay therefore cannot slip in a listener. Keys rotate
  whenever someone joins or leaves. Every frame is encrypted with AES-256-GCM,
  with a counter-based nonce and a 128-packet anti-replay window.
  Everyone in a call has that key, so it does not tell who made a packet. In a
  call of more than two, each packet of voice or video therefore carries a
  proof for each of the others: 4 bytes of an HMAC-SHA256 of the packet, with
  a key that only the sender and that one have. A participant who makes a
  packet in the name of another passes with one chance in 2³² per packet sent.
- **Files and images**: each file gets a random 256-bit key and is sealed in
  64 KiB AES-256-GCM chunks. The nonce holds the chunk index and the
  associated data the chunk count, so the relay cannot reorder, swap, drop
  or append chunks. The relay stores only the sealed blob; the key, the blob
  id, the name, the type and the image dimensions travel inside the end-to-end
  encrypted message that announces the file. Received names lose their
  directories and their control and bidirectional characters. The desktop
  caches files sealed with their own key, next to the encrypted state.

### Group administrators

The relay knows nothing of groups, so nobody orders the changes that two
administrators make at once: each member must reach the same group by itself.

- The state of a group lists its administrators, oldest first, each with the
  number of changes they made. Of two states, members take the one where the
  oldest administrator who differs made more changes. This is a total order:
  whatever the order of arrival, everyone ends with the same state, and an old
  one never comes back. An administrator whose change lost makes it again on
  top of the state that won.
- Two devices of one administrator may count the same: a hash of the states
  then decides, and the device whose change lost makes it again. If one of
  them made more changes while the other was offline, those of the other are
  lost.
- Members take a state only from an administrator of the one they have, and
  one that takes the role from none of those before them. One who was removed,
  or lost the role, changes nothing any more.
- Nothing proves the number of changes. A malicious administrator can claim one
  that an older one did not make, in which that one leaves the role, and
  members take it. Another administrator can name them again.
- Any administrator can add members, and remove those who are not older
  administrators.
  Name only people you trust with that.

**Invite links** hold a random 128-bit secret, which every member's copy of
the group's state has, and the IDs of up to three administrators. Whoever
joins sends the secret to these, over a 1:1 session; the first one online adds
them. The relay sees neither the link nor what is asked. A link is as good as
an invitation to anyone who reads it, until an administrator replaces or
removes it; removing a member, or a device of one, replaces it.

**Pictures and names** of the members travel over the 1:1 sessions. A picture
is made on the device that chose it: scaled down to 128 pixels and encoded
again, which leaves out where and when it was taken. Those received are at
most 12 KiB, and refused if they are not JPEG images of that size.

## Post-quantum

A quantum computer able to break X25519 does not exist yet, but traffic
recorded today could be decrypted once one does. Hearth's answer:

- **Every session starts with a hybrid key agreement** (PQXDH, as in Signal).
  The signed prekey carries an ML-KEM-768 (FIPS 203) key; the first message
  carries a ciphertext to it; the session's root key is derived from the
  X25519 exchanges *and* the ML-KEM secret, salted with a hash of the
  handshake (both identities, the ephemeral key and the ciphertext). Breaking X25519 alone reveals
  nothing. Every later key of the Double Ratchet descends from that root
  key, and group keys, call keys and file keys travel inside these sessions,
  so message contents, files and voice are protected against "record now,
  decrypt later".
- **The connection to the relay** is TLS 1.3 or QUIC with the hybrid
  X25519MLKEM768 key exchange preferred (rustls on the desktop and the
  relay; Chromium negotiates it too).
- **ML-KEM comes from RustCrypto's `ml-kem` on every target**: aws-lc-rs
  cannot derive a key from its 64-byte seed, which is what the profile keeps.
  Tests check it against aws-lc-rs in both directions.

Not post-quantum yet (see [known limits](#known-limits)): signatures
(Ed25519), the envelope sealing (X25519, so a relay that records envelopes
could later learn who sent them, but not what they say), and the ratchet's
recovery after a compromise, which uses X25519 steps only.

## Sealed envelopes

Every message the relay carries is sealed a second time, around the layers
above, so the relay never sees their headers:

- **Direct messages** are sealed to the recipient's X25519 identity key. An
  ephemeral key hides the sender; a second exchange with the sender's own
  X25519 identity key, signed by its Ed25519 identity, authenticates it to the
  recipient. The Double Ratchet header (ratchet key and counters) and, on a
  first message, the X3DH header with the sender's identity are inside.
- **Group messages** are sealed under a key derived from the group's secret,
  which only members hold. The group id, the sender and the chain counters
  are inside. An 8-byte keyed hint, different for every envelope, lets a
  member find the group without trying each key; the relay cannot link two
  envelopes of the same group by it.
  When a member leaves, is removed, or takes a device off their list, an
  administrator draws a new group secret, which the member who left, or the
  device, does not get: it can neither open the
  group's later envelopes nor find its calls. Members keep the last
  two secrets to open envelopes sent before they heard of the change.
- Both look like random bytes: the relay cannot tell a direct message from a
  group message, except by the number of recipients.
- The relay does not tell a recipient who sent a message, and does not keep
  the sender of a queued message: what it stores on disk is recipients,
  sizes, times and ciphertext.
- Clients send over a second, **anonymous connection**, which carries no
  identity: the relay learns recipients, not the sender. They also fetch
  prekey bundles (who is about to write to whom), upload and download files
  and make calls over it. Both connections come from the same address, so a relay that records
  addresses and times can still guess that they belong together; sending
  through a different network path (Tor, a VPN) would prevent that.

What the relay can still see:

| What | Visible to the relay? |
| --- | --- |
| Message content, file content, call audio and video | No |
| Ratchet and X3DH headers, group id, group sender and counters | No (sealed) |
| Sender of a queued message, on disk | No |
| Which identity sends a message | No: it comes over an anonymous connection |
| Who fetches whose prekey bundle, who downloads a blob | No: anonymous connection |
| Recipients, sizes (padded) and times of messages | **Yes** |
| Who is in a call | No: anonymous connections, under names made for that call |
| That a call takes place, how many are in it, when each one talks or shows a video, and how much it sends | **Yes** |
| Who uploads a blob | No: anonymous connection, paid with [tokens](#upload-tokens) |
| Size of a blob | **Yes** |
| IP addresses | **Yes**, like any server: the signed-in and the anonymous connection of a client share one |

## Upload tokens

The relay limits what each identity uploads in a day, without knowing which
uploads are whose:

- A signed-in client asks for tokens worth 1 MiB each, by sending blinded
  random numbers. The relay counts them against the identity and evaluates
  them with its key: a verifiable oblivious pseudorandom function
  ([RFC 9497](https://www.rfc-editor.org/rfc/rfc9497), over ristretto255),
  as in Privacy Pass.
- The client unblinds the answers and spends the tokens over its anonymous
  connection. The relay checks that it made each one, and that it was not
  spent before, but cannot tell to whom it gave it.
- A relay could mark a client by using a key of its own for it. So clients
  ask for the key over the anonymous connection, and check the proof that
  their tokens were made with that same key.
- The key changes every day at midnight UTC, and tokens with it.

Clients ask for 128 tokens at a time, more than the largest file takes, and
those who send files fill up in the background when they connect: most
uploads do not follow a request for tokens. The first one does.

## Several relays

[Relays that make one service](../../guides/deploy/#several-relays) are as
untrusted as one: they pass each other what any of them could see, over
encrypted links, and nothing more. Together they still see that a client's
signed-in and anonymous connections, which may be with different relays, come
from the same address. Whoever has their secret can pass for one of them, to
clients and to the other relays: that is, do what a malicious relay can, not
read anything.

## Authentication to the relay

- **Desktop**: an Ed25519 signature over a TLS exporter (channel binding), so
  it can be neither replayed nor relayed. The relay's certificate is pinned on
  first use (TOFU), or explicitly with `host:port#fingerprint`.
- **Browser**: browsers expose no TLS exporter. The client signs a fresh nonce
  from the relay, bound to the certificate hashes it accepted (or to the host
  name under the Web PKI), so a malicious relay cannot reuse the signature with
  another relay.

## At rest

- The client state is encrypted with AES-256-GCM, under a key derived with
  Argon2id (64 MiB, 3 passes) from a passphrase the app asks for at start,
  or, without one, under a random key stored beside the state. A
  passphrase can be set, changed or removed in the settings: the state is
  sealed again under the new key. A stored key is written before the state it
  opens, in a file of its own, and the one it replaces is deleted after, so
  the state always opens whenever the save stops.
- The messages of each conversation are in a file of their own, sealed under
  a random key that only the state holds. Whoever reads the disk without the
  key of the state sees how many conversations there are, their sizes and
  when each last changed, but not whose they are.
- **Desktop**: writes are atomic (fsync then rename). An exclusive lock
  stops two instances from making the ratchets diverge.
- **Browser**: IndexedDB (state and key in one transaction per save) and a
  Web Locks lock that refuses a second tab on the same profile.

## Verification

Each contact has a 60-digit safety number, to compare in person or over a
trusted channel.

## Formal verification

The protocols are modelled in [ProVerif](https://bblanche.gitlabpages.inria.fr/proverif/)
and proved against an attacker who holds the network, the relay included
([formal/README.md](https://github.com/mgl/hearth/blob/main/formal/README.md)):

- **PQXDH**: the first messages stay secret once both identity keys leak,
  and once a quantum computer breaks X25519, or ML-KEM instead; each side
  takes a message as the other's only if the other sent it.
- **Double Ratchet**: forward secrecy, and secrecy again one turn after the
  state leaked.
- **Sealed envelopes**: only the recipient opens a direct envelope and
  learns who sealed it; the relay cannot tell who sent an envelope, whether
  it is a direct or a group one, or which envelopes share a group.
- **Groups, files and calls**: a removed member or participant reads
  nothing afterwards, a newcomer nothing before; no member passes for
  another in a group; files are put together only as sealed.
- **Several devices**: a device counts as someone's only if their root key
  listed it and it agreed; the code that adds a device lets in that device
  only.
- **Upload tokens**: the relay cannot tell who got the token that pays for an
  upload, as long as it gives everyone the same key.
- **Signing in to the relay**: a malicious relay cannot pass a client's
  signature on to another.

Each model also comes with mutants of the code, which drop one check each:
every one of them must break a property, so the models see what the checks
prevent. CI runs them on changes to the cryptography and every week. What
the models leave out is listed with them.

Part of the Rust code is proved too: Aeneas translates it to Lean, where the
proofs are checked at each change. They cover the media and record parsers, the
replay window (a packet is taken once), padding, the sealing of files (what
opens is what was sealed, whole), the message ids already taken, and the rules of
a group's administrators. The same page says what the proofs trust, and what
is not proved.

## Telemetry

The relay's OpenTelemetry metrics are aggregate counts only: no identity, room,
address or per-user message size is ever an attribute.
[deploy/README.md](https://github.com/mgl/hearth/blob/main/deploy/README.md#observability) lists every metric.

## Known limits

- The relay sees **metadata** while it runs: the recipients, sizes and
  times of messages, that a call takes place between so many members, and
  the addresses connections come from. A client's anonymous connection shares
  its address with its signed-in one: a relay that correlates addresses and
  times can guess whose it is. It can also guess who is in a call from the
  messages that members send each other as they enter it: each one's media key
  goes to the others over the same anonymous connection. See [sealed envelopes](#sealed-envelopes).
- For files, the relay also sees each blob's **size** (16 bytes more than the
  file per 64 KiB chunk). Anyone who
  learns a blob id can download the ciphertext, but not open it without the
  key. Blobs expire after the relay's retention period (30 days by default).
- **Post-quantum** protection covers the confidentiality of contents only.
  A future quantum computer could forge Ed25519 signatures (an active attack
  then, not a decryption of the past), open recorded envelopes (metadata),
  and a session whose keys leaked would heal only against classical
  attackers. ML-DSA signatures, hybrid sealing and a post-quantum ratchet
  (Signal's SPQR) would close these.
- Only the main device can add and remove devices. If it is lost, only a
  backup of its profile gives this back; the others go on working. If it is
  stolen unlocked, so is the identity.
- Whoever reads a link code before it is used can ask to join in place of the
  new device: accept a device only when it is yours. A device that is removed
  keeps what it had received.
- Contacts can see how many devices someone has, and which one wrote.
- A device that is offline for longer than the relay keeps messages misses
  them for good, even if your other devices have them.
- The relay is not told which devices belong together, but it can guess when
  they get the same messages at the same time. It could also give someone who
  has just added you an old list of your devices, until your first message to
  them.
- A backup is as strong as its passphrase (Argon2id): it holds the identity
  key, and the messages. It has none of the keys that encrypt what the profile
  sends, so that a copy never uses a key twice: once restored, it starts new
  sessions with everyone.
- A message that disappears, or that its author deletes, goes from the devices
  that run Hearth unmodified: someone who wants to keep it can.
- The desktop app has the graphics card decode the large videos of a call when
  it can: a member of the call then reaches the driver, which is not written in
  Rust and runs in the app. **Video on the graphics card**, in the settings,
  turns that off.
- The cryptography has not been independently audited.
- Without a passphrase, the key of the state is stored beside it: whoever
  can read the profile folder or the browser's storage can open it.
- The desktop audio path (microphone and speakers through cpal) has not been
  exercised with real hardware in development, which has no sound card.
  Device selection was checked against PipeWire with virtual nodes. The
  encrypted media path is tested with synthetic frames, the Opus pipeline with
  real signals, echo cancellation and noise suppression with synthetic
  signals and a simulated room. In the browser, voice is tested end to end
  with Chromium's fake microphone and audio output.

Report vulnerabilities as described in [SECURITY.md](https://github.com/mgl/hearth/blob/main/SECURITY.md).
