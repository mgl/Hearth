---
title: Testing
description: Every test suite, the benchmarks, fuzzing and mutation testing.
---

CI runs on every pull request, on Linux, Windows and macOS. Mutation testing and
fuzzing also run every week, for longer.

| Kind | What | Where |
|---|---|---|
| Unit | Every crate, next to the code | `cargo test --workspace` |
| End to end, native | A real relay and real clients over local QUIC and TLS/TCP | `client/tests/` |
| End to end, browser | The wasm build in Chromium against a relay and a native peer | `scripts/web-e2e.sh` |
| Android | The app on a virtual phone joins a computer by its code and writes, through a real relay; the same without the interface | `android/app/src/test`, `mobile/tests/phone.rs` |
| Relay | Admission, the control protocol's checks and limits, as a client sees them | `server/tests/` |
| Several relays | Clients on different relays of a cluster; relays that crash, restart, come back empty | `server/tests/cluster.rs`, `client/tests/e2e.rs` |
| Crashes | Writes cut at every step; a client and a relay killed while they work | `client/tests/crash.rs`, the unit tests of `store` and `kv` |
| Leaks | File descriptors, threads, tasks and heap across client lives; sockets of a relay that stops | `client/tests/lifecycle.rs`, `heap.rs`, `server/tests/shutdown.rs` |
| Memory | Invalid accesses, uninitialised reads, leaks across C (Valgrind); undefined behaviour (Miri) | `memory.yml` |
| Fuzzing | Everything that reads bytes from the network or from a peer | `scripts/fuzz.sh` |
| Regression | Wire format goldens, cryptographic known answers | `proto/tests/`, `crypto/tests/` |
| Performance | Weak networks, voice and DSP CPU cost, relay under stress, browser load | `perf/baseline.json` gates, compared with `main` |
| Coverage | Lines, functions and regions per crate | `perf/coverage.json` floors |
| Mutation | Every surviving mutant is a missing test | `cargo mutants` |
| Formal | The protocols, proved in ProVerif, with a mutant per check of the code | `scripts/formal.sh` |
| Proofs | Parsers, replay window, files and group rules, proved in Lean from the Rust code | `scripts/aeneas.sh` |
| Deployment | Container images, Helm chart, alert rules, dashboard | `scripts/image-smoke.sh` |

## Running the tests

```bash
cargo test --workspace --features hearth-server/otel -- --skip voice_over_weak_networks
```

`voice_over_weak_networks` takes a minute; see [Weak networks](#weak-networks).

## End to end

Native tests start real relays and real clients on local sockets:

| Test | What it covers |
|---|---|
| `client/tests/e2e.rs` | Direct and group messages, delivery after a restart, calls of two and three, a removed member who can no longer decrypt; then the same over a cluster |
| `client/tests/files.rs` | Files and images, relay and client restarts, the size limit |
| `client/tests/tcp_fallback.rs` | A network that only passes TCP: connected within 5 s, with messages and a call |
| `client/tests/http_proxy.rs` | An HTTP proxy with NTLM, which never gets the password in clear |
| `server/tests/cluster.rs` | Relays that crash or come back empty: no message or file lost, none delivered twice, no prekey or token used twice |
| `server/tests/websocket.rs` | The browser's WebSocket: certificate, challenge, signed hello |

`scripts/web-e2e.sh` drives the browser build in Chromium against a relay and a
native peer: messages, files, voice messages, a call with video, device
changes, a passphrase, a backup, a narrow window, and a network without UDP.
Screenshots and logs go to `target/web-e2e/`.

```bash
pnpm install
pnpm exec playwright install --with-deps chromium
scripts/build-web.sh --dev
scripts/web-e2e.sh
```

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

## Leaks

A client that starts and stops gives back everything it took:

- `client/tests/lifecycle.rs`: 25 lives of a client, without more open files,
  threads or tasks at the end.
- `client/tests/heap.rs`: ten sessions or 300 messages grow the heap by 64 KiB
  at most.
- `server/tests/shutdown.rs`: a relay restarts 20 times on the same port.

## Memory

- **Valgrind** runs the unit tests of the crates that call C: `hearth-voice`,
  `hearth-dsp`, `hearth-crypto` and `hearth-proto`.
- **Miri** runs those of the protocol and the cryptography, with the pure Rust
  backend. The tests too long for it are marked `cfg_attr(miri, ignore)`.

```bash
CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="valgrind -q --error-exitcode=99 --leak-check=full --errors-for-leak-kinds=definite" \
  cargo test --lib -p hearth-voice -p hearth-dsp -p hearth-crypto -p hearth-proto --features hearth-proto/tcp
rustup toolchain install nightly-2026-12-21 --component miri,rust-src
MIRIFLAGS=-Zmiri-disable-isolation cargo +nightly-2026-12-21 miri test -p hearth-proto -p hearth-crypto --lib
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

## Formal verification

[formal/](https://github.com/mgl/hearth/blob/main/formal/README.md) models the
protocols in ProVerif: signatures, PQXDH, the Double Ratchet, sealed envelopes,
groups, files, calls, devices, upload tokens and signing in to the relay. `scripts/formal.sh` proves
each model, its scenarios and its mutants, and compares what ProVerif answers
with `formal/proverif/results`; `HEARTH_BLESS=1` records them again. A mutant
drops one check that the code makes, and must break a property. CI
([formal.yml](https://github.com/mgl/hearth/blob/main/.github/workflows/formal.yml))
runs them on changes to `crates/crypto` or to the models, and every week.

```bash
scripts/formal.sh            # all of them, a few minutes on four cores
scripts/formal.sh ratchet    # one model, its scenarios and mutants
```

Part of the Rust code is proved as well. Aeneas translates it to Lean, and the
proofs in `formal/aeneas` are about that translation, made again at each run
([what is proved, and how to install the tools](https://github.com/mgl/hearth/blob/main/formal/README.md#the-code)).
CI ([aeneas.yml](https://github.com/mgl/hearth/blob/main/.github/workflows/aeneas.yml))
runs them on changes to that code:

```bash
scripts/aeneas.sh            # translate and prove
```

When a proof fails after a change, either the code no longer does what the
theorem says, or only the proof has to follow the new code.

## Regression

- **Wire format**: `proto/tests/wire_format.rs` compares every message with
  golden files.
- **Cryptography**: `crypto/tests/known_answers.rs` compares both backends,
  aws-lc-rs and RustCrypto, with recorded values.

After an intended change, record them again and review the diff:

```bash
HEARTH_BLESS=1 cargo test -p hearth-proto --test wire_format
HEARTH_BLESS=1 cargo test -p hearth-crypto --test known_answers
```

## Performance

`scripts/perf-report.cjs` compares the results with the limits of
[perf/baseline.json](https://github.com/mgl/hearth/blob/main/perf/baseline.json)
and fails beyond them. CI also compares them with `main`, and warns when a
metric is 25 % worse, or 5 % for the [micro-benchmarks](#micro-benchmarks).

```bash
export HEARTH_BENCH_DIR=$PWD/target/perf
cargo test --release -p hearth-client --test weak_network -- --nocapture
cargo test --release -p hearth-voice -p hearth-dsp --test realtime -- --ignored --nocapture
cargo bench --profile ci -p hearth-client --bench micro   # Linux, needs valgrind
node scripts/perf-report.cjs target/perf
```

### Weak networks

`client/tests/weak_network.rs` runs a call through a real relay and an emulated
link, with 12 s of synthetic speech. "Concealed" is the audio that nothing could
rebuild.

| Link | Delivered | Latency (p95) | Concealed |
|---|---|---|---|
| Clean | 100 % | 15 ms | 0 % |
| 5 % loss, 40 + 20 ms jitter | 94 % | 62 ms | 1.7 % |
| 15 % loss in bursts | 81 % | | 6.4 % |
| Uplink 64 kb/s | 100 % | 186 ms | |
| Uplink 32 kb/s | 100 % | 202 ms | |
| Uplink 1 Mb/s, then 40 kb/s | 100 % | 93 ms | |
| Listener's downlink 32 kb/s | 100 % | 197 ms | |
| Uplink 16 kb/s, 300 ms | 100 % | 538 ms | 8.9 % |

- `HEARTH_SCENARIO=<part of a name>` runs the matching scenarios only.
- `HEARTH_FIXED_RATE=1` turns rate control off.
- `HEARTH_HARSH=1` adds the links of [Bad networks](../bad-networks/), which
  have no limits in CI.

### CPU

- `voice/tests/realtime.rs`: Opus encoding, decoding and mixing, per 20 ms.
- `dsp/tests/realtime.rs`: the microphone chain, per 10 ms.
- `dsp/tests/chain.rs`: how much echo and noise it removes.

### Micro-benchmarks

`client/benches/micro.rs` counts instructions under Valgrind, which does not
depend on how busy the machine is:

| Metric | One operation |
|---|---|
| `media_seal`, `media_open` | 20 ms of voice, encrypted and decrypted |
| `media_group_seal`, `media_group_open` | the same in a call of five, with the proofs of who sent it |
| `ratchet_*`, `direct_*` | a 200-byte message in the Double Ratchet, and its sealed envelope |
| `session_start`, `session_accept` | the handshake that starts a session, with its first message |
| `group_encrypt`, `group_decrypt`, `group_seal`, `group_open` | the same for a group: sender key, then envelope |
| `file_seal`, `file_open` | a 64 KiB chunk of a file |
| `frame_write`, `frame_read` | a delivery of 512 bytes on the control stream |
| `records_encode`, `records_parse` | ten voice packets over the TCP fallback |
| `jitter_push` | a packet stored in the jitter buffer |
| `jitter_play`, `jitter_recover` | a frame stored and one played (Opus decoding included), without loss and with one packet in ten rebuilt |

Valgrind has no SHA, VAES or AVX-512 instructions: use the counts to compare
commits, not to predict times. Update the references after a change of compiler
or Valgrind.

### Browser

`scripts/web-bench.cjs` loads the browser build in Chromium:

- time to the first frame, unthrottled and over a 20 Mb/s, 40 ms link;
- main thread CPU time for a scripted workload (typing, window resizes).

```bash
target/debug/hearth-web serve --root web --listen 127.0.0.1:8090 &
node scripts/web-bench.cjs "http://127.0.0.1:8090/?relay=127.0.0.1:9" target/perf
```

### Relay under stress

`server/examples/stress.rs` starts relays, and thousands of clients that speak
the protocol without encrypting:

| Scenario | What happens |
|---|---|
| `connections` | Clients sign in at once, and stay |
| `messages` | Messages between people who are there, to one or many recipients |
| `backlog` | The same while messages wait for many who are away; then the relay is killed and starts again |
| `calls` | One voice packet every 20 ms in each room |
| `files` | People send a file each at once, then others fetch them |
| `failover` | Messages while one of several relays is killed, then comes back |

CI runs small versions of them (`scripts/relay-stress.sh`), in which no message
may be lost. [Size a relay](../../guides/scale/) has the large ones.

### Relay load

`client/examples/loadgen.rs` drives a relay with real clients that talk and
write. The arguments are the relay, the groups, the members of each, and the
seconds:

```bash
cargo run --release -p hearth-client --example loadgen -- 127.0.0.1:7443 20 5 300
```

## Coverage

CI measures the coverage of each crate with
[cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov), and fails below the
floors of
[perf/coverage.json](https://github.com/mgl/hearth/blob/main/perf/coverage.json).
The interface (`hearth-app`) has no floor: the browser test covers it.
[Codecov](https://app.codecov.io/gh/mgl/hearth) shows the rest line by line, and
never blocks a change.

```bash
rustup component add llvm-tools
cargo install cargo-llvm-cov
cargo llvm-cov --no-report --workspace -- --skip voice_over_weak_networks
cargo llvm-cov report --json --summary-only --output-path target/coverage/summary.json
node scripts/coverage-report.cjs
cargo llvm-cov report --html   # browsable, in target/llvm-cov/html
```

## Mutation testing

[cargo-mutants](https://mutants.rs) changes the code, one operator or function at
a time. A change that no test notices is a missing test.

```bash
cargo install cargo-mutants --locked
cargo mutants -p hearth-proto
cargo mutants --in-diff <(git diff main)
```

[.cargo/mutants.toml](https://github.com/mgl/hearth/blob/main/.cargo/mutants.toml)
lists what is left out: the interface, browser glue, sound devices, and the
relay's entry point.

## Deployment

`scripts/image-smoke.sh` starts the images read-only, without any capability, and
checks the TLS handshake of the relay and what the web server answers. CI also
checks the Helm chart, the alert rules and the dashboard.

## By hand

- `scripts/demo.sh` opens the app on a profile with contacts and messages.
- `cargo run -p hearth-client --example devices -- <relay> <dir>` talks through
  each microphone and speaker in turn.
