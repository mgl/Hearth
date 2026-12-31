# Formal verification

The protocols of Hearth, modelled in [ProVerif](https://bblanche.gitlabpages.inria.fr/proverif/)
and proved against an attacker who holds the network: the relay, and
anyone on the path. ProVerif either proves a property for any number of
sessions, or shows an attack. Part of the Rust code itself is translated to
Lean and [proved there](#the-code).

```bash
scripts/formal.sh                  # every model and variant, compared with results/
scripts/formal.sh ratchet groups   # some models
scripts/formal.sh pqxdh:kem-broken # one variant of one model
HEARTH_BLESS=1 scripts/formal.sh   # record the results again
```

CI runs them on pull requests that touch the models or `crates/crypto`, and
every week ([formal.yml](../.github/workflows/formal.yml)).

## Install ProVerif

ProVerif 2.05, the version CI uses:

```bash
opam install proverif                       # or, from the sources:
sudo apt install ocaml
curl -LO https://bblanche.gitlabpages.inria.fr/proverif/proverif2.05.tar.gz
tar xzf proverif2.05.tar.gz && (cd proverif2.05 && ./build -nointeract)
PROVERIF=$PWD/proverif2.05/proverif scripts/formal.sh
```

## What is proved

[proverif/hearth.pvl](proverif/hearth.pvl) holds the primitives that every
model shares, each tied to its Rust function. Each model names the code it
stands for at its top.

| Model | Code | Proved | Time |
|---|---|---|---|
| [signature](proverif/signature.pv) | `identity.rs` | The hybrid signature: Bob takes a message as signed by an ID only if its owner signed it, whether Ed25519 or ML-DSA-44 is broken, from the start | 1 s |
| [pqxdh](proverif/pqxdh.pv) | `x3dh.rs`, `ratchet.rs`, `session.rs` | First message and answer stay secret, and each side takes a message as the other's only if the other sent it to them: with a quantum computer at work during the session (`quantum`) or breaking every X25519 key later ("record now, decrypt later"), or with ML-KEM broken instead, and once both identity keys leak (forward secrecy) | 1 min |
| [ratchet](proverif/ratchet.pv) | `ratchet.rs` | Four messages, two turns of the ratchet: secret, and taken only as sent; secret once the whole state leaks afterwards (forward secrecy); secret again one turn after a leak (post-compromise security) | 1 min |
| [ratchet-pq](proverif/ratchet-pq.pv) | `ratchet.rs` (`Exchange`) | The same against a quantum computer that knows every X25519 key: forward secrecy, and secret again once an ML-KEM exchange started after the leak has gone both ways | 1 s |
| [seal](proverif/seal.pv) | `seal.rs`, `session.rs` | What a sealed envelope holds stays secret, with a quantum computer from the start or with ML-KEM broken instead, and once the identity keys leak | 1 s |
| [seal-privacy](proverif/seal-privacy.pv) | `seal.rs` | Equivalence: the relay, even with a quantum computer, cannot tell who sent a first envelope, whether a later one is of a session or a group, or whether two belong together | 1 s |
| [groups](proverif/groups.pv) | `sender_key.rs`, `seal.rs` (`SharedSeal`), group changes in the engine | A removed member reads nothing said while they are out, even if they come back, a newcomer nothing before; no member can pass for another, though all of them hold each other's chain keys | 1 s |
| [files](proverif/files.pv) | `file.rs`, `transfer.rs` | A file stays secret, and is put together only as it was sealed, each chunk in its place | 1 s |
| [media](proverif/media.pv) | `media.rs` | A participant who left hears nothing of the next epoch; packets, voice or video, are taken only from the participant who sent them, as the kind and at the place they were sent, even with someone malicious in the call | 1 s |
| [devices](proverif/devices.pv) | `devices.rs`, `link.rs`, `engine/linking.rs` | A device counts as Alice's only if her root signed it in, and what it signs as said by her only if it speaks for her (nobody can list her device under another ID); the main device adds only the device on which its code was typed; the new device takes the ID and the profile only from it, and the profile stays secret | 1 s |
| [bots](proverif/bots.pv) | `rights.rs`, `engine/bots.rs`, `engine/send.rs` | A bot limited to what is addressed to it reads nothing else, though it is a member, knows the group's secret and may be in league with the relay; nor what is said after it no longer reads everything | 1 s |
| [tokens](proverif/tokens.pv) | `token.rs`, `wallet.rs`, `server/src/tokens.rs` | Equivalence: a relay that signs the tokens of two people cannot tell whose token pays for an upload, as long as it shows both the same key | 1 s |
| [relay-auth](proverif/relay-auth.pv) | `net/native.rs`, `net/web.rs`, `server/src/conn.rs` | The relay lets Alice in only on a connection that she opened to it: a malicious relay cannot pass her signature on, natively (TLS exporter) or in a browser (nonce and certificate) | 1 s |

[proverif/results](proverif/results) holds what ProVerif answers for each
model and variant. `is true` is a proof, `is false` an attack that ProVerif
found and replayed, `cannot be proved` an attack that it found but could not
replay. Each model also asks that its protocol can run to the end (a query
expected to be `false`): a model that blocks somewhere would prove anything.

## Variants and mutants

A model holds its variants in comments that `scripts/formal.sh` switches on:

```
(*+name            lines that the variant adds,
...                up to a line that holds only
*)
some line  (*-name*)   a line that the variant removes
```

- **Scenarios** show what a property needs: `pqxdh:kci` lets Bob's identity
  key leak, `pqxdh:quantum` gives the attacker a quantum computer from the
  start, `pqxdh:kem-broken` breaks ML-KEM instead of X25519, `ratchet:fs`
  and `ratchet:pcs` leak the state after or during the conversation,
  `devices:code-leaks` shows the code to the attacker,
  `groups:carol-honest` keeps the removed member honest while she is in.
- **Mutants**, named `m-…`, each drop one check or one input that the code
  has: the ML-KEM key under the signature of the signed prekey, the ML-KEM
  secret in the session key, the rotation
  of keys when someone leaves, the chunk index of a file, the key of its own for video, the exporter in
  the relay sign-in, and so on. The script fails if a mutant breaks no
  property that holds without it (or with the variant that a line
  `(*@ m-name: variant *)` names): every check that the code makes is seen
  by the model, and needed.

## What the models found

- **A replayed first message reopened a session (fixed).** Without a
  one-time prekey, nothing in a first message is used up: the responder
  refused a replay only while the session it created was among the last
  three with that peer (`session.rs`, `origin`). A relay that replayed it
  later made the responder decrypt it again and open the old session
  anew, in which it then wrote, and which the other side may no longer
  have. ProVerif cannot prove that a message is taken once by a party
  whose memory is bounded, which led to the case; the test
  `a_first_message_is_never_taken_twice` (`session.rs`) reproduced it. The
  prekey store now remembers the first messages taken under each signed
  prekey (up to 4,096 each), as long as it keeps that prekey, which is
  [proved on the code](#the-code).
- **A participant of a call could make frames that others took as another
  participant's (fixed).** Media keys are symmetric: each participant gives
  its key to the others, who could then seal frames under it and speak in
  another's name for as long as that key served. Each packet of a call of
  three or more now ends with a proof for each of the others, under a key
  that only the sender and that one share ([media](proverif/media.pv),
  first query, and the mutants `m-no-proof` and `m-shared-proof`).
- **Key compromise impersonation (fixed).** As in X3DH, whoever had Bob's
  identity key could start a session with him in anyone's name. Alice now
  signs the handshake, and Bob knows who starts a session whatever leaked of
  his (`pqxdh:kci`, mutant `m-no-sig`).
- **Sealed envelopes had no forward secrecy for the sender's identity
  (fixed).** They were sealed to Bob's identity key: whoever got it later, or
  broke X25519, learnt who had written to him. The first ones are now sealed
  to his signed prekey, with ML-KEM too, and prekeys are replaced and
  forgotten; the others are sealed under a key of the session.
- The checks that the models show to be needed are all in the code. Some
  are not needed by any property, given the others: the main device refuses
  a `Join` from another device than the one that said `Hello`, but without
  the code nobody else can send one; and the group secret and the sender
  keys both rotate when a member leaves, while either one alone would keep
  them out (`groups:m-no-rotation` drops both).

- **A relay with a key per person could tell upload tokens apart.** The
  unlinkability of tokens rests on everyone being given the same key
  (`tokens:two-keys`). The app asks for the key over its anonymous
  connection, so the relay does not know whom it answers; but one that
  guesses it can give that person a key of their own, and know their uploads
  later. The tokens are asked for right after the key, signed in, which helps
  it guess. Nothing in the app compares the key with the one that others
  get.

## What the models leave out

- **The symbolic model.** Primitives are perfect, keys are not guessed,
  lengths are not modelled (padding hides them in Hearth), nor is nonce
  reuse (each nonce is derived, counted or random), nor timing.
- **What an ID is made of.** The models take an ID as a hash of the public
  key. In the code it is a point of the curve of Ed25519, made from that key
  with a hash: why it stands for the key as a hash does is argued in
  `identity.rs`, not proved here. The record of a device list on the relay is
  not modelled either: that only the root writes where its list is kept is
  left to the tests.
- **State that grows or rolls back.** ProVerif reasons about any number of
  sessions by forgetting their order. The replay window of calls, that a
  message id or a first message is taken once, and which state of a group
  wins, are proved [on the code](#the-code). That a device list is never
  replaced by an older one is left to the tests and the `session` fuzz target.
- **PQXDH** is proved with Alice starting sessions and Bob answering
  anyone. Sessions that Alice starts with someone whose keys the attacker
  holds, and Alice answering sessions at the same time, are left out: with
  them ProVerif does not finish within hours. The ratchet is proved for one
  session of four messages, with leaks at one point; skipped and
  out-of-order messages are not modelled. `ratchet-pq` takes the X25519 part
  as public and starts at a turn that begins an ML-KEM exchange: one turn in
  sixteen (`KEM_TURNS`) does.
- **Hybrid signatures** are proved apart (`signature`): the other models have
  one signature that nobody forges.
- **Deniability.** A signed handshake proves to a third party that its
  author started a session with someone, not what was said in it.
- **The code.** The models are written by hand from the code, and nothing
  ties them to it mechanically: a change to a protocol needs a change to its
  model.

## The code

[Charon and Aeneas](https://github.com/AeneasVerif/aeneas) translate Rust to
[Lean](https://lean-lang.org), where the proofs in [aeneas/](aeneas) are about
the functions that the app runs, not about a copy: a change to one of them
changes its translation, and the proof fails if it no longer holds.

```bash
scripts/aeneas.sh             # translate, then check the proofs
scripts/aeneas.sh translate   # translate only, to work on the proofs
```

CI runs it on pull requests that touch this code or the proofs, and every week
([aeneas.yml](../.github/workflows/aeneas.yml)). `Hearth.lean` fails if a
theorem rests on anything but the axioms of Lean: no `sorry` goes through.

| Proofs | Code | Proved |
|---|---|---|
| [Media](aeneas/Hearth/Proto/Media.lean) | `proto/src/media.rs` | A media packet is read if and only if it is one that the writer makes, and gives back the same fields; reading never panics, whatever the bytes |
| [Record](aeneas/Hearth/Proto/Record.lean) | `proto/src/record.rs` | However a stream of records is cut on its way, the reader gives the same records, whole and in order; it never panics |
| [Replay](aeneas/Hearth/Crypto/Replay.lean) | `crypto/src/replay.rs` | For any sequence of packets, each counter is taken once at most, and `check` and `mark` never panic |
| [Pad](aeneas/Hearth/Crypto/Pad.lean) | `prims.rs` (`pad`, `unpad`) | `unpad` gives back what `pad` was given, and refuses what is not padded |
| [File](aeneas/Hearth/Crypto/File.lean) | `crypto/src/file.rs` | What one key seals, up to 100 MiB, comes back the same (a larger file is several parts, of 64 MiB and a key each); what opens is exactly what was sealed, each chunk in its place, with none missing or added; no nonce serves twice for a key; no chunk size or offset overflows |
| [Taken](aeneas/Hearth/Crypto/Taken.lean) | `crypto/src/taken.rs` | A first message that was taken is refused as long as its signed prekey is there and fewer than 4,096 others were taken under it, whatever happens under other prekeys; only those that were taken are refused, and memory stays bounded |
| [Seen](aeneas/Hearth/Client/Seen.lean) | `client/src/seen.rs` | A message id that was taken is refused as long as fewer than 20,000 others came after it, and memory stays bounded |
| [Admins](aeneas/Hearth/Client/Admins.lean) | `client/src/admins.rs` | Whatever the order in which members hear of lists of administrators, all end with the same one; a change replaces the list that it was made from, and those who have that list accept it; nobody takes the role from an administrator named before them unless their list tells of another change by one of those |

### What the proofs trust

- Charon, Aeneas and the kernel of Lean. The Rust compiler is not verified.
- The models of what is not translated, written by hand in
  `Queue.lean`, and `TypesExternal.lean` and `FunsExternal.lean` of each
  crate: functions of the standard library that Aeneas does not know (hash
  sets, ordered maps, queues, some iterators), and the cryptographic
  primitives. Of AES-GCM the proofs use only that the tag adds 16 bytes and
  that two plaintexts never give the same ciphertext under one key, nonce and
  associated data. That nobody else can make a ciphertext that opens is
  ProVerif's side.
- 64-bit counters that do not overflow, where a theorem says so (`room`).

### What they found

- **An administrator can claim a change by one named before them.** A list
  counts the changes of each administrator, but nothing proves them. A
  malicious administrator can tell of a change that an older one did not make,
  in which that one leaves, and members accept it (`claimed_change` in
  [Admins](aeneas/Hearth/Client/Admins.lean)). The older one sees it, and any
  administrator can name them again. Changes signed by whoever makes them
  would close it.

### What is not proved

The rest of the client: the engine is asynchronous, and works on hash maps and
on the network, which Aeneas does not translate. Also left: sessions and the key
agreement (`session.rs`, `x3dh.rs`), which ask `taken.rs` before they open a
first message and tell it after, and drop the oldest signed prekey with what was
taken under it; the decoding of messages by `serde` and `postcard`, and the
relay. Tests and fuzzing cover them.

### Install Aeneas

The release that [lakefile.toml](aeneas/lakefile.toml) names holds `aeneas`,
`charon` and `charon-driver`: put them in the `PATH`, or name them with `AENEAS`
and `CHARON`. Charon also needs its Rust toolchain (`rustup toolchain install
nightly-2026-11-25 --component rustc-dev,llvm-tools,rust-src`), and the proofs
need [elan](https://github.com/leanprover/elan), which installs Lean. Run `lake
exe cache get` in `formal/aeneas` once, to download mathlib instead of
building it.
