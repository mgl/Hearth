---
title: Fuzzing, faults and proofs
description: Crashes, leaks, memory errors, hostile input, mutants and proofs.
---

## Crashes and power cuts

What a client or a relay had on disk opens again, and no message is lost or
comes twice.

- **Writes cut at every step.** Each function that changes the disk asks
  `cut::step` first, and a test makes it fail from the n-th step on. The next
  start must find the state from before or the new one, whole.
- **Processes killed.** `client/tests/crash.rs` ends clients and relays with
  `SIGKILL` while they work, and checks that each message arrived once, in
  order.
- **Disks that refuse.** A write that fails is tried again, and nothing that
  depends on it leaves meanwhile.

The tests cannot see a missing `fsync`: only a real power cut can.

## Slow storage and networks

What waits for a slow disk, bucket or network holds back nothing else:

- **Bucket**: `server/tests/slow.rs` has one that takes 2 s to answer. Messages
  and calls of the same connection must be answered within a second.
- **Disk**: a save of the client takes a second, and the engine must not wait.
- **Network**: `client/tests/weak_network.rs` sends messages beside a file at
  1 Mb/s. Each must arrive within 3 s.

## Leaks

A client that starts and stops gives back everything it took:

- `client/tests/lifecycle.rs`: 25 lives of a client, without more open files,
  threads or tasks at the end.
- `client/tests/heap.rs`: ten sessions or 300 messages grow the heap by 64 KiB
  at most.
- `server/tests/shutdown.rs`: a relay restarts 20 times on the same port.

## Memory

- **Valgrind** runs the unit tests of the crates that call C: `clos-voice`,
  `clos-dsp`, `clos-crypto` and `clos-proto`.
- **Miri** runs those of the protocol and the cryptography, with the pure Rust
  backend. The tests too long for it are marked `cfg_attr(miri, ignore)`.

```bash
CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="valgrind -q --error-exitcode=99 --leak-check=full --errors-for-leak-kinds=definite" \
  cargo test --lib -p clos-voice -p clos-dsp -p clos-crypto -p clos-proto --features clos-proto/tcp
rustup toolchain install nightly-2026-12-21 --component miri,rust-src
MIRIFLAGS=-Zmiri-disable-isolation cargo +nightly-2026-12-21 miri test -p clos-proto -p clos-crypto --lib
```

## Fuzzing

[cargo-fuzz](https://rust-fuzz.github.io/book/cargo-fuzz.html) runs the code
that reads what others send, with AddressSanitizer:

| Target | Input | What must hold |
|---|---|---|
| `wire` | Control messages, media headers, TCP records | A message that decodes is encoded and decoded the same; records do not depend on how the stream was cut |
| `envelope` | Sealed envelopes and what is inside | Nothing forged opens |
| `session` | Two peers whose messages are reordered, repeated, dropped and altered | Each message is read at most once, as written; an untouched one is never lost |
| `group` | The same for a group, while its sender keys change | Each message is read at most once, as written |
| `engine` | Three peers who send the client anything, once decrypted, while it uses its groups | Groups, history and voice channels stay sound, and the profile can be saved |
| `note` | Voice message files | At most ten minutes of audio |
| `mixer` | Voice packets lost, reordered and altered | The output stays within range |
| `video` | Packets of a video, in any order | What waits is bounded, and frames come out in order |
| `picture` | AV1 frames | Pictures have the size they say |
| `invite` | Invite links | A link that is understood makes a link that says the same |
| `file` | File announcements and first bytes | Names have no path or control character, and cleaning a name again changes nothing |

```bash
cargo install cargo-fuzz --locked
rustup toolchain install nightly-2026-12-21 --profile minimal
scripts/fuzz.sh             # every target, a minute each
scripts/fuzz.sh 600 session # one target, ten minutes
```

It needs clang and Linux on x86-64. An input that fails is written to
`fuzz/artifacts`, and in CI attached to the run. To replay it:

```bash
fuzz/target/x86_64-unknown-linux-gnu/release/note fuzz/artifacts/note/crash-…
```

Once the bug is fixed, add a unit test, and move the input to
`fuzz/seeds/<target>`.

## Mutation testing

[cargo-mutants](https://mutants.rs) changes the code, one operator or function at
a time. A change that no test notices is a missing test.

```bash
cargo install cargo-mutants --locked
cargo mutants -p clos-proto
cargo mutants --in-diff <(git diff main)
```

[.cargo/mutants.toml](https://github.com/mgl/clos/blob/main/.cargo/mutants.toml)
lists what is left out: the interface, browser glue, sound devices, and the
relay's entry point.

## Formal verification

[formal/](https://github.com/mgl/clos/blob/main/formal/README.md) models the
protocols in ProVerif: signatures, PQXDH, the Double Ratchet, sealed envelopes,
groups, their changes, channels, links and bots, files, calls, devices, their
lists and the record of them, contacts, upload tokens and the entries of a
private relay, its door, signing in to the relay, waking, the links of a
cluster, updates, and profiles and backups on disk. `scripts/formal.sh` proves
each model, its scenarios and its mutants, and compares what ProVerif answers
with `formal/proverif/results`; `CLOS_BLESS=1` records them again. A mutant
drops one check that the code makes, and must break a property. CI
([formal.yml](https://github.com/mgl/clos/blob/main/.github/workflows/formal.yml))
runs them on changes to the models or to the code that they name, and every
week: a model that names another file adds it to the paths of that workflow.

```bash
scripts/formal.sh            # all of them, a few minutes on four cores
scripts/formal.sh ratchet    # one model, its scenarios and mutants
```

Part of the Rust code is proved as well. Aeneas translates it to Lean, and the
proofs in `formal/aeneas` are about that translation, made again at each run
([what is proved, and how to install the tools](https://github.com/mgl/clos/blob/main/formal/README.md#the-code)).
CI ([aeneas.yml](https://github.com/mgl/clos/blob/main/.github/workflows/aeneas.yml))
runs them on changes to that code:

```bash
scripts/aeneas.sh            # translate and prove
```

When a proof fails after a change, either the code no longer does what the
theorem says, or only the proof has to follow the new code.
