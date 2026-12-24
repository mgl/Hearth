# Formal verification

The protocols of Hearth, modelled in [ProVerif](https://bblanche.gitlabpages.inria.fr/proverif/)
and proved against an attacker who holds the network: the relay, and
anyone on the path. ProVerif either proves a property for any number of
sessions, or shows an attack.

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
| [pqxdh](proverif/pqxdh.pv) | `x3dh.rs`, `ratchet.rs`, `session.rs` | First message and answer stay secret, also once both identity keys leak (forward secrecy), and once a quantum computer breaks every X25519 key ever used ("record now, decrypt later") or, instead, ML-KEM; each side takes a message as the other's only if the other sent it to them | 3 to 7 min |
| [ratchet](proverif/ratchet.pv) | `ratchet.rs` | Four messages, two turns of the ratchet: secret, and taken only as sent; secret once the whole state leaks afterwards (forward secrecy); secret again one turn after a leak (post-compromise security) | 1 min |
| [seal](proverif/seal.pv) | `seal.rs`, `engine.rs` (`deliver`) | A direct envelope opens only for its recipient, who takes it as Alice's only if she sealed it | 1 s |
| [seal-privacy](proverif/seal-privacy.pv) | `seal.rs` | Equivalence: the relay cannot tell who sent an envelope, whether it is a direct or a group one, or whether two envelopes belong to one group | 1 s |
| [groups](proverif/groups.pv) | `sender_key.rs`, `seal.rs` (`GroupSeal`), group changes in the engine | A removed member reads nothing afterwards, a newcomer nothing before; no member can pass for another, though all of them hold each other's chain keys | 1 s |
| [files](proverif/files.pv) | `file.rs`, `transfer.rs` | A file stays secret, and is put together only as it was sealed, each chunk in its place | 1 s |
| [media](proverif/media.pv) | `media.rs` | A participant who left hears nothing of the next epoch; packets, voice or video, are taken only as the kind and at the place they were sent, once the call holds no one malicious (see below) | 1 s |
| [devices](proverif/devices.pv) | `devices.rs`, `link.rs`, `engine/linking.rs` | A device counts as Alice's only if her root signed it in and it agreed to belong to her; the main device adds only the device on which its code was typed; the new device takes the ID and the profile only from it, and the profile stays secret | 1 s |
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

- **Scenarios** show what a property needs: `seal:kci` lets Bob's keys
  leak, `pqxdh:kem-broken` breaks ML-KEM instead of X25519, `ratchet:fs`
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
  prekey (up to 4,096 each), as long as it keeps that prekey.
- **A participant of a call can make frames that others take as another
  participant's (by design, not fixed).** Media keys are symmetric: each
  participant gives its key to the others, who can then seal frames under
  it. A malicious participant can thus speak in another's name, through the
  relay, for as long as that key serves (one epoch). It cannot once it has
  left. Signing frames, or a key per pair of participants, would close it,
  at a cost on every packet ([media](proverif/media.pv), first query). It
  is on the [roadmap](../ROADMAP.md).
- **Key compromise impersonation, as in X3DH and Signal (by design).**
  Whoever has all of Bob's keys can start a session with him in anyone's
  name, as is known of X3DH, and seal envelopes to him in anyone's name
  (`seal:kci`).
- **Sealed envelopes have no forward secrecy for the sender's identity.**
  Whoever later gets Bob's X25519 identity key opens the sender block of
  the envelopes that he received, if they were recorded: it learns who
  wrote to him, not what (the contents are protected by the ratchet
  inside). The documentation says so for a quantum computer; it holds
  for a leaked key too.
- The checks that the models show to be needed are all in the code. Some
  are not needed by any property, given the others: the main device refuses
  a `Join` from another device than the one that said `Hello`, but without
  the code nobody else can send one; and the group secret and the sender
  keys both rotate when a member leaves, while either one alone would keep
  them out (`groups:m-no-rotation` drops both).

## What the models leave out

- **The symbolic model.** Primitives are perfect, keys are not guessed,
  lengths are not modelled (padding hides them in Hearth), nor is nonce
  reuse (each nonce is derived, counted or random), nor timing.
- **State that grows or rolls back.** ProVerif reasons about any number of
  sessions by forgetting their order: that a message is taken only once,
  that a group state or a device list is never replaced by an older one,
  and the replay window of calls, are left to the code and its tests
  (`session.rs`, `x3dh.rs`, `devices.rs`, `media.rs`, the engine's group
  tests, and the `session` and `group` fuzz targets).
- **PQXDH** is proved with Alice starting sessions and Bob answering
  anyone. Sessions that Alice starts with someone whose keys the attacker
  holds, and Alice answering sessions at the same time, are left out: with
  them ProVerif does not finish within hours. The ratchet is proved for one
  session of four messages, with leaks at one point; skipped and
  out-of-order messages are not modelled.
- **Upload tokens** (VOPRF, `token.rs`): their unlinkability is not
  modelled.
- **The code itself.** The models are written by hand from the code, and
  nothing ties them to it mechanically: a change to a protocol needs a
  change to its model. Proving the Rust code (the parsers, the replay
  window, the file chunking, the client's state machine) is the next step
  ([ROADMAP](../ROADMAP.md)).
