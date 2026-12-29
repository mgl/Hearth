---
title: Security model
description: Protocol, threat model and known limits.
---

A malicious relay can refuse service. It cannot read messages, listen to calls
or impersonate users.

## Encryption

- **Identities**: an ID is the hash of two public keys, Ed25519 and ML-DSA-44.
  A signature is one of each, and both must be right (see
  [post-quantum](#post-quantum)).
- **1:1 messages**: a handshake derived from PQXDH, then the Double Ratchet.
  PQXDH is X3DH (signed prekey and one-time prekeys) with an ML-KEM-768 key
  next to the signed prekey, under the same signature. Where X3DH proves who
  starts a session with X25519 identity keys, Hearth signs the handshake: see
  [what differs from Signal](#what-differs-from-signal). The
  Double Ratchet uses AES-256-GCM and padding to 64 bytes. Decryption is transactional: a
  forged or corrupted message never changes the state. Skipped keys are capped
  (against denial of service), replays are detected and simultaneous
  initiation is handled.
- **Groups**: Sender Keys (a hash chain per member), distributed over the 1:1
  sessions. All members have the chain, so each message also carries a proof
  for each reader: 16 bytes of HMAC-SHA256, under a key that only the writer and
  that reader have. No member can pass for another. Keys rotate whenever someone leaves or is
  removed: a removed member reads nothing afterwards (checked by the end-to-end
  test). A newcomer cannot read the past. Only the group's
  administrators change it (see [administrators](#group-administrators)).
- **Calls**: each participant has its own media key per epoch, sent end to end
  only to the participants entitled to it (the contact, or the group's
  members). A malicious relay therefore cannot slip in a listener. Whoever is
  given your key is shown in the call, even if their app keeps its own key
  back to listen unnoticed: they stay *connecting*. Keys rotate whenever
  someone joins or leaves, and the previous one is erased 10 s after the new
  one arrives. Every frame is encrypted with AES-256-GCM,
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

The relay knows nothing of groups, so each member works out by itself the result
of changes that two administrators make at once.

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

A quantum computer able to break X25519 and Ed25519 does not exist yet, but
traffic recorded today could be decrypted once one does, and identities made
today should outlive that day. Hearth pairs a classical algorithm with a
post-quantum one wherever a public key protects people from each other or from
the relay: an attacker has to break both.

- **Sessions** start with a hybrid key agreement. The signed prekey has an
  X25519 key and an ML-KEM-768 (FIPS 203) one, and the root key of the session
  comes from both secrets, salted with a hash of the handshake (both
  identities, all the keys and the ciphertext). Every later key descends from
  that root key, and group keys, call keys and file keys travel inside these
  sessions: contents, files and voice are protected against "record now,
  decrypt later".
- **Signatures** are Ed25519 and ML-DSA-44 (FIPS 204) together. Identities,
  device lists, prekeys, handshakes and signing in to the relay all use them.
  They take 2,484 bytes, so nothing that is sent often carries one: the
  messages of a session or a group are authenticated with shared keys. ML-DSA-44
  rather than a higher level keeps a new contact quick on a slow link; its
  strength is that of AES-128, like the Ed25519 half today.
- **Sealed envelopes** hide who writes with ML-KEM too: see
  [below](#sealed-envelopes).
- **The Double Ratchet** heals after a leak even against a quantum computer:
  besides the X25519 exchange of each turn, one turn in sixteen starts an
  ML-KEM one, whose secret goes into the root key. Each half (1.2 kB and
  1.1 kB) goes with the first message of a turn, and again at the next turn
  until the other side has it.
- **The connection to the relay** is TLS 1.3 or QUIC with the hybrid
  X25519MLKEM768 key exchange preferred (rustls on the desktop and the
  relay; Chromium negotiates it too).
- **ML-KEM and ML-DSA keys come from 64 and 32-byte seeds** that the profile
  keeps. ML-KEM is RustCrypto's `ml-kem` on every target, as aws-lc-rs cannot
  derive a key from its seed; ML-DSA is aws-lc-rs on the desktop and
  RustCrypto's `ml-dsa` in the browser. Tests check each against the other.

What stays classical, and why it does no harm to what people say or to whom:
see [known limits](#known-limits).

### What differs from Signal

- **The handshake is signed**, by whoever starts a session, instead of mixing
  in X25519 identity keys, which a quantum computer would break. There is no
  X25519 identity key at all. Two consequences. Someone who steals your
  identity key cannot start sessions with you in the name of others, as X3DH
  allows. But the signature proves to anyone you show it to that its author
  started a session with you: X3DH leaves no such proof. It says nothing of
  the messages, which either side could have made.
- **Group messages are not signed**, for the same reason of size: the proofs
  convince the readers and nobody else.

## Sealed envelopes

Every message the relay carries is sealed a second time, around the layers
above, so the relay never sees their headers:

- **The first messages of a session** are sealed to the recipient's signed
  prekey, with X25519 and ML-KEM-768 together. The public key of the sender and
  its signature of the handshake are inside, with the Double Ratchet header
  (ratchet key and counters). Signed prekeys are replaced every week, and the
  old ones forgotten after three: whoever steals the keys of a device later
  does not learn who had written to it.
- **The next ones**, as soon as the recipient has answered or the relay has
  stored a first one, are sealed under a key that both derived from the
  session.
- **Group messages** are sealed under a key derived from the group's secret,
  which only members hold. The group id, the sender and the chain counters
  are inside. An 8-byte keyed hint, different for every envelope, lets the
  recipient find the group or the session without trying each key; the relay
  cannot link two envelopes by it.
  When a member leaves, is removed, or takes a device off their list, an
  administrator draws a new group secret, which the member who left, or the
  device, does not get: it can neither open the
  group's later envelopes nor find its calls. Members keep the last
  two secrets to open envelopes sent before they heard of the change.
- All look like random bytes: the relay cannot tell a direct message from a
  group message, except by the number of recipients. Sizes do tell the first
  messages of a session (10 kB, which other messages may have too) and a
  half of an ML-KEM exchange (1 kB more).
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
| Ratchet and handshake headers, group id, group sender and counters | No (sealed) |
| Sender of a queued message, on disk | No |
| Which identity sends a message | No: it comes over an anonymous connection |
| Who fetches whose prekey bundle, who downloads a blob | No: anonymous connection |
| Recipients, sizes (padded) and times of messages | **Yes** |
| Who is in a call | No: anonymous connections, under names made for that call |
| That a call takes place, how many are in it, when each one talks or shows a video, and how much it sends | **Yes** |
| Who is online, and the status they write | No, but it can [guess](#who-is-online) |
| Who uploads a blob | No: anonymous connection, paid with [tokens](#upload-tokens) |
| Size of a blob | **Yes** |
| IP addresses | **Yes**, like any server: the signed-in and the anonymous connection of a client share one |

## Who is online

Nobody is told that you are online unless you choose to. The status you write is
a message like the others.

- Each of your devices gives each device it tells a random key, in a message.
  No contact can then pass for another, or for you.
- Every four minutes, it sends each of them a **signal** sealed with that key:
  online, not to be disturbed, or gone. All have the same length. The relay
  hands it over at once or drops it, and stores nothing.
- A signal carries its time, and counts only if it is later than the last one
  and within ten minutes of the clock of who receives it: the relay cannot
  replay old ones. It can hold them back, and so show someone as offline.

What it costs: the relay sees an anonymous connection write to the same
devices every few minutes, that is, to the people you share with. It
learns who they are together, and may guess whose connection it is by its
address. Leave the option off if this matters to you.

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

Clients ask for 128 tokens at a time, and those who send files fill up in the
background when they connect: most uploads do not follow a request for tokens.
The first one does, and so do those of more than 128 MB, which ask for more as
they go.

## Several relays

[Relays that make one service](../../guides/deploy/#several-relays) are as
untrusted as one: they pass each other what any of them could see, over
encrypted links, and nothing more. Together they still see that a client's
signed-in and anonymous connections, which may be with different relays, come
from the same address. Whoever has their secret can pass for one of them, to
clients and to the other relays: that is, do what a malicious relay can, not
read anything.

## Authentication to the relay

- **Desktop**: a signature over a TLS exporter (channel binding), so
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

- **Signatures**: nobody signs for an ID as long as Ed25519 or ML-DSA holds.
- **Starting a session**: the first messages stay secret once both identity
  keys leak, and even if a quantum computer breaks X25519 while the session
  runs, or if ML-KEM is broken instead; each side takes a message as the
  other's only if the other sent it.
- **Double Ratchet**: forward secrecy, and secrecy again one turn after the
  state leaked; against a quantum computer, after an ML-KEM exchange.
- **Sealed envelopes**: only the recipient learns who wrote; the relay, even
  with a quantum computer, cannot tell who sent an envelope, whether
  it is of a session or a group, or which envelopes belong together.
- **Groups, files and calls**: a removed member or participant reads
  nothing afterwards, a newcomer nothing before; no member passes for
  another in a group; files are put together only as sealed.
- **Several devices**: a device counts as someone's only if their root key
  listed it and it speaks for them; the code that adds a device lets in that device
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
  file per 64 KiB chunk). A file over 64 MB is several blobs, which follow each
  other on one connection. Anyone who
  learns a blob id can download the ciphertext, but not open it without the
  key. Blobs expire after the relay's retention period (30 days by default).
  A relay that keeps them in a bucket shows its provider the same sizes and
  times, but not who sends or fetches.
- **What a quantum computer could still do**, all of it against the service
  and none of it against what people say or to whom. It could pass for the
  relay, whose TLS certificate is classical like all of them: it then sees what
  the relay sees. It could make itself upload tokens, or replace the sealed
  device list of someone on the relay with bytes that nobody accepts, which a
  relay can do anyway. Updates of the desktop app are signed as identities
  sign, with both algorithms.
- A session proves who started it, to anyone the other side shows it to (see
  [what differs from Signal](#what-differs-from-signal)).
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
  Rust and runs in the app. **Hardware acceleration for video**, in the settings,
  turns that off.
- The cryptography has not been independently audited.
- Without a passphrase, the key of the state is stored beside it: whoever
  can read the profile folder or the browser's storage can open it.

Report vulnerabilities as described in [SECURITY.md](https://github.com/mgl/hearth/blob/main/SECURITY.md).
