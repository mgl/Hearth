---
title: Testing
description: Every test suite, the benchmarks, fuzzing and mutation testing.
---

Every push and pull request runs the whole suite on Linux, Windows and macOS
([ci.yml](https://github.com/mgl/hearth/blob/main/.github/workflows/ci.yml)). Mutation testing runs on pull
requests and weekly ([mutants.yml](https://github.com/mgl/hearth/blob/main/.github/workflows/mutants.yml)), as does fuzzing
([fuzz.yml](https://github.com/mgl/hearth/blob/main/.github/workflows/fuzz.yml)), and
Valgrind and Miri on changes to the crates
([memory.yml](https://github.com/mgl/hearth/blob/main/.github/workflows/memory.yml)).

| Kind | What | Where |
|---|---|---|
| Unit | Every crate, next to the code | `cargo test --workspace` |
| End to end, native | A real relay and real clients over local QUIC and TLS/TCP | `crates/client/tests/` |
| End to end, browser | The wasm build in Chromium against a relay and a native peer | `scripts/web-e2e.sh` |
| Relay | Admission, the control protocol's checks and limits, as a client sees them | `crates/server/tests/` |
| Several relays | Clients on different relays of a cluster; relays that crash, restart, come back empty | `crates/server/tests/cluster.rs`, `crates/client/tests/e2e.rs` |
| Crashes | Writes cut at every step; a client and a relay killed while they work | `crates/client/tests/crash.rs`, the unit tests of `store` and `kv` |
| Leaks | File descriptors, threads, tasks and heap across client lives; sockets of a relay that stops | `crates/client/tests/lifecycle.rs`, `heap.rs`, `crates/server/tests/shutdown.rs` |
| Memory | Invalid accesses, uninitialised reads, leaks across C (Valgrind); undefined behaviour (Miri) | `memory.yml` |
| Fuzzing | Everything that reads bytes from the network or from a peer | `scripts/fuzz.sh` |
| Android | The app on a virtual phone joins a computer by its code and writes, through a real relay; the same without the interface | `android/app/src/test`, `crates/mobile/tests/phone.rs` |
| Regression | Wire format goldens, cryptographic known answers | `crates/proto/tests/`, `crates/crypto/tests/` |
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

The weak network benchmark is skipped here because it runs for about a
minute; see below.

## End to end

`crates/client/tests/e2e.rs` starts a real relay and four clients over local
QUIC, and covers:

- 1:1 and group messages;
- offline delivery across a client restart, with persisted state;
- a 1:1 call with end-to-end encrypted media, and a three-way group call;
- that a member removed from a group can no longer decrypt.

It then runs the same with each client on another relay of a cluster.

`crates/server/tests/cluster.rs` covers what only shows with several relays,
each in a runtime that a test can end at once, as a crash does: no message or
file is lost when one of three crashes, nor when it comes back empty and
another crashes; no copy reaches a client twice; no one-time prekey is handed
out twice and no upload token spent twice; a call goes on across relays.

`crates/client/tests/files.rs` covers files: a multi-chunk file and an image
in a 1:1 conversation, a 1 MB file in a group, a relay restart (stored blobs
survive), a client restart (the file opens from the local cache with the
relay down), and the size limit.

`crates/client/tests/tcp_fallback.rs` puts the clients behind a forwarder
that passes only TCP. They must switch to TLS/TCP within 5 s (about 1.5 s in
practice), then exchange a message and hold a call with media both ways.
`crates/client/tests/http_proxy.rs` gives them a relay name only an HTTP
proxy can resolve: they must tunnel through it with `CONNECT` and NTLM
authentication, without ever sending the password in clear, then exchange a
message. On Windows and macOS, a unit test has the system fetch and run a
proxy script from a local web server.

`crates/server/tests/websocket.rs` is the browser's side of it: a WebSocket
over TLS checked against the relay's CA certificate, the challenge and the
signed hello, a binding to another host refused, and only `/hearth` served.

`scripts/web-e2e.sh` builds the relay, `hearth-web` and a native peer
(`crates/client/examples/webpeer.rs`), then drives the browser build in
Chromium through Playwright (`scripts/web-e2e.cjs`):

- profile creation, adding a contact, messages both ways, reload;
- an image from the native peer shown inline, and a file sent with the
  attach button, downloaded and checked by the peer;
- a second tab on the same profile is refused;
- a voice call with the native peer;
- the settings dialog, device switching, and a simulated unplug and replug
  of the microphone;
- UDP blocked (`scripts/web-e2e-ws.cjs`): a second relay with a CA
  certificate for `localhost`, reached through a forwarder that passes TCP
  only. The page must fall back to a WebSocket and message a native peer.

Screenshots and logs go to `target/web-e2e/`, and CI keeps them as an
artifact. To run it locally:

```bash
pnpm install
pnpm exec playwright install --with-deps chromium
scripts/build-web.sh --dev
scripts/web-e2e.sh
```

## Crashes and power cuts

Whatever stops a client or a relay, what it had on disk opens again, and no
message is lost or comes twice.

- **Every step of a write.** In the unit tests, each function that changes the
  disk first asks `cut::step`, which a test can have fail from the n-th step
  on: nothing more is written, half a file included. The profile
  (`crates/client/src/store/tests.rs`: a new message, and a passphrase set,
  replaced or removed), and the relay's certificates are each cut before every
  step in turn, and the journal of the relay's store at many lengths. The next start must find the state
  from before or the new one, whole.
- **Killed at any moment.** `crates/client/tests/crash.rs` runs a client or a
  relay in a process of its own and ends it with `SIGKILL`. A client killed
  ten times while it writes must have sent exactly the messages of its
  history, once each and in order. A relay killed six times, with the
  recipient connected or not, must still deliver every message that it said it
  had, and its clients must find it again.
- **Disks that refuse.** A save, a write to the relay's store or an upload that fails is tried
  again, and nothing that depends on it leaves meanwhile.

A real power cut can also lose what was written and not synced; the tests
cannot see a missing `fsync`.

## Leaks

A client that starts and stops must give back everything it took.

- `crates/client/tests/lifecycle.rs` (Linux) starts and stops a client 25
  times against a real relay, exchanging a message in each life, and counts
  open file descriptors (`/proc/self/fd`), threads (`/proc/self/task`) and
  tokio tasks. Twenty lives run on a shared runtime, as in the browser
  worker; five use `start()`, the desktop's runtime per client. None of the
  counts may grow.
- `crates/client/tests/heap.rs` counts live heap bytes with a global
  allocator. Ten more sessions, or 300 more messages, may not grow the heap
  by more than 64 KiB, and after each session the relay must hold no
  message: every delivered message has been acknowledged before the client
  closed. Until it holds 256 sessions, the relay's TLS session cache (for
  resumption) grows by about 750 bytes per session of two clients: it is
  the only growth heaptrack finds, and it stops once the cache is full.
- `crates/client/tests/lifecycle.rs` also checks that `ClientHandle::stop`,
  which the desktop app calls when it quits, returns only once the last
  change is saved.
- `crates/server/tests/shutdown.rs` restarts a relay 20 times on the same
  port: once `shutdown` returns, its UDP and TCP sockets are closed and so
  are its connections. `tcp_fallback.rs` checks that clients over TLS/TCP
  learn of the shutdown at once.
- `crates/client/tests/weak_network.rs` also checks, in a normal test, that
  a caller learns from the relay what the callee loses on its downlink.

## Memory

Two tools check what the compiler cannot ([memory.yml](https://github.com/mgl/hearth/blob/main/.github/workflows/memory.yml)):

- **Valgrind** runs the unit tests of `hearth-voice` (libopus), `hearth-dsp`,
  `hearth-crypto` (aws-lc) and `hearth-proto` (the TCP fallback's socket
  options). Any invalid read or write, use of uninitialised memory or definite
  leak fails the run. Tests that depend on time use an injected clock, so the
  slowdown does not change their result.
- **Miri** interprets the protocol and cryptography tests and reports
  undefined behaviour, in our code and in the dependencies it reaches. It
  cannot run C or assembly, so `hearth-crypto` uses its pure-Rust backend
  there (the one the browser uses). The tests that take minutes interpreted
  are marked `cfg_attr(miri, ignore)`; they run under Valgrind.

```bash
CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="valgrind -q --error-exitcode=99 --leak-check=full --errors-for-leak-kinds=definite" \
  cargo test --lib -p hearth-voice -p hearth-dsp -p hearth-crypto -p hearth-proto --features hearth-proto/tcp
rustup toolchain install nightly-2026-12-21 --component miri,rust-src
MIRIFLAGS=-Zmiri-disable-isolation cargo +nightly-2026-12-21 miri test -p hearth-proto -p hearth-crypto --lib
```

## Fuzzing

[cargo-fuzz](https://rust-fuzz.github.io/book/cargo-fuzz.html) feeds the code
inputs it generates, and keeps those that reach new branches. Hearth, libopus
and aws-lc are built with AddressSanitizer, so a memory error fails a target
like a panic does.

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

It needs clang and Linux on x86-64. CI runs each target for a minute on pull
requests, and half an hour every week. An input that fails is written to
`fuzz/artifacts`, and in CI attached to the run. To see it fail again, give it
to the target:

```bash
fuzz/target/x86_64-unknown-linux-gnu/release/note fuzz/artifacts/note/crash-…
```

Once the bug is fixed, add a unit test, and move the input to
`fuzz/seeds/<target>`: every run starts from those files.

## Formal verification

[formal/](https://github.com/mgl/hearth/blob/main/formal/README.md) models the
protocols in ProVerif: PQXDH, the Double Ratchet, sealed envelopes, groups,
files, calls, devices, upload tokens and signing in to the relay. `scripts/formal.sh` proves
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

- **Wire format.** `crates/proto/tests/wire_format.rs` encodes every
  `ClientMsg`, `ServerMsg`, media datagram and TLS/TCP record, and compares
  the bytes with golden files. Any change to the protocol shows up as a diff.
- **Cryptography.** `crates/crypto/tests/known_answers.rs` derives hashes,
  HKDF, padding, identity keys and signatures, X25519, safety numbers, message
  sealing and media frames from fixed inputs, and compares them with recorded
  values. Both backends must give the same values: aws-lc-rs on desktop,
  RustCrypto in the browser. ML-KEM-768 is checked against aws-lc-rs in
  both directions. PQXDH, the Double Ratchet and Sender Keys are tested end
  to end by the crate's unit tests.

After an intended change, record the files again and review the diff:

```bash
HEARTH_BLESS=1 cargo test -p hearth-proto --test wire_format
HEARTH_BLESS=1 cargo test -p hearth-crypto --test known_answers
```

## Performance

The benchmarks write JSON results under `HEARTH_BENCH_DIR`.
`scripts/perf-report.cjs` compares them with
[perf/baseline.json](https://github.com/mgl/hearth/blob/main/perf/baseline.json) and fails when a hard limit is
crossed. CI runs them on `ubuntu-latest` and adds the report to the job
summary.

The *Performance gates* job also downloads the results of the latest run on
`main` that has some and shows, for each metric, the change from `main`.
A metric more than 25 % worse than on `main` is flagged with a warning
rather than a failure, because shared CI runners vary from run to run; the
hard limits stay the gate. For the instruction counts of the
[micro-benchmarks](#micro-benchmarks), which hardly vary, the warning comes at
5 %.

```bash
export HEARTH_BENCH_DIR=$PWD/target/perf
cargo test --release -p hearth-client --test weak_network -- --nocapture
cargo test --release -p hearth-voice -p hearth-dsp --test realtime -- --ignored --nocapture
cargo bench --profile ci -p hearth-client --bench micro   # Linux, needs valgrind
node scripts/perf-report.cjs target/perf
# with the results of another run (for example main's) to compare with
node scripts/perf-report.cjs target/perf perf/baseline.json path/to/main-results
```

### Weak networks

`crates/client/tests/weak_network.rs` runs a 1:1 call through a real relay.
The caller's link goes through a userspace network emulator: rate limit with
a drop-tail queue, delay, jitter, and random and bursty loss. The caller sends
12 s of encoded synthetic speech with the bitrate and packet length that rate
adaptation picks, and the callee plays it through the real jitter buffer.

| Scenario | Without adaptation | With adaptation |
|---|---|---|
| Clean link | p95 15 ms | p95 15 ms, ramps up to 48 kb/s |
| 5 % random loss | 94.2 % delivered, 0.7 % concealed | 94.2 % delivered, 1.2 % concealed (no DRED while the bitrate ramps up) |
| 15 % loss in bursts | 9.1 % concealed | 6.4 % concealed, 52 frames rebuilt by DRED |
| Uplink 64 kb/s | 85 % delivered, 1.7 s | 100 % delivered, p50 81 ms, p95 186 ms once settled |
| Uplink 32 kb/s | 43 % delivered, 2.1 s | 100 % delivered, p50 107 ms, p95 202 ms once settled |
| Uplink 1 Mb/s, then 40 kb/s | 70 % delivered, 2.1 s | 100 % delivered, p95 93 ms once settled |
| Callee downlink 32 kb/s | 2.1 s | 100 % delivered, p50 116 ms, p95 197 ms once settled |
| Uplink 16 kb/s, 300 ms, 3 s buffer | 21 % delivered, 3.4 s | 100 % delivered at 6 to 13 kb/s, p95 450 to 620 ms once settled, 9 % concealed |
| Callee downlink 30 % loss, 80 + 60 ms jitter | 16 % concealed (the sender unaware of this loss) | 70 % delivered, 10 % concealed, 47 frames rebuilt by DRED |

- `HEARTH_SCENARIO=<part of a name>` runs only the matching scenarios.
- `HEARTH_FIXED_RATE=1` sends at a fixed 48 kb/s in 20 ms packets, which
  gives the column without adaptation.
- `HEARTH_HARSH=1` adds very bad networks (heavy loss on the caller's
  uplink, on the callee's downlink and both ways, 24 and 10 kb/s uplinks, a
  satellite hop). They are not gated; [Very bad networks](../bad-networks/)
  discusses the results.

### CPU

- `crates/voice/tests/realtime.rs`: Opus encoding, and decoding and mixing of
  one to four talkers, per 20 ms frame.
- `crates/dsp/tests/realtime.rs`: the desktop capture chain (AEC3,
  DeepFilterNet3, AGC2) per 10 ms frame.
- `crates/dsp/tests/chain.rs` (a normal test): objective checks of echo
  reduction, noise reduction and level on synthetic speech.

### Micro-benchmarks

`crates/client/benches/micro.rs` counts the instructions of what runs for every
packet, message and file chunk, under Valgrind (Callgrind). A count does not
depend on how fast or busy the machine is, so a change of a few percent shows,
where a timing on a shared runner hides it.

| Metric | One operation |
|---|---|
| `media_seal`, `media_open` | 20 ms of voice, encrypted and decrypted |
| `media_group_seal`, `media_group_open` | the same in a call of five, with the proofs of who sent it |
| `ratchet_*`, `direct_*` | a 200-byte message in the Double Ratchet, and its sealed envelope |
| `group_encrypt`, `group_decrypt`, `group_seal`, `group_open` | the same for a group: sender key, then envelope |
| `file_seal`, `file_open` | a 64 KiB chunk of a file |
| `frame_write`, `frame_read` | a delivery of 512 bytes on the control stream |
| `records_encode`, `records_parse` | ten voice packets over the TCP fallback |
| `jitter_push` | a packet stored in the jitter buffer |
| `jitter_play`, `jitter_recover` | a frame stored and one played (Opus decoding included), without loss and with one packet in ten rebuilt |

Valgrind presents a CPU with AES-NI and AVX2 but without the SHA, VAES and
AVX-512 instructions, so the counts are for comparing one commit with another;
the time spent on a real machine is in the [CPU](#cpu) benchmarks. A new
compiler or Valgrind can shift them all: update the references then.

### Browser

`scripts/web-bench.cjs` loads the browser build in Chromium:

- time to the first frame, unthrottled and over a 20 Mb/s, 40 ms link;
- main thread CPU time for a scripted workload (typing, window resizes).

```bash
target/debug/hearth-web serve --root web --listen 127.0.0.1:8090 &
node scripts/web-bench.cjs "http://127.0.0.1:8090/?relay=127.0.0.1:9" target/perf
```

### Relay under stress

`crates/server/examples/stress.rs` starts one or several relays as processes of
their own, and plays thousands of clients that speak the protocol without
encrypting anything. It measures delays, losses, and what the relays use of the
processor, memory and disk.

| Scenario | What happens |
|---|---|
| `connections` | Clients sign in at once, and stay |
| `messages` | Messages between people who are there, to one or many recipients |
| `backlog` | The same while messages wait for many who are away; then the relay is killed and starts again |
| `calls` | One voice packet every 20 ms in each room |
| `failover` | Messages while one of several relays is killed, then comes back |

CI runs `scripts/relay-stress.sh`, about two minutes of small versions of them.
No message may be lost, whatever the scenario; the limits on time and memory
are wide, for slower machines. [Size a relay](../../guides/scale/) has the
large versions and their results.

### Relay load

`crates/client/examples/loadgen.rs` drives a relay with real clients:

- groups of members in voice calls, one talker per group rotating every 5 s;
- a message about every 3 s from each member.

Use it to check capacity and the Grafana dashboard:

```bash
cargo run --release -p hearth-client --example loadgen -- 127.0.0.1:7443 20 5 300
```

The arguments are the relay, the number of groups, the members per group, and
the duration in seconds.

## Coverage

The *Coverage* job runs the same suite as the test jobs, instrumented with
[cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov) on
`ubuntu-latest`. It adds line, function and region coverage per crate to the
job summary, keeps `lcov.info` as the `coverage` artifact, and fails when a
crate's line coverage drops below its floor in
[perf/coverage.json](https://github.com/mgl/hearth/blob/main/perf/coverage.json).

| Crate | Lines | Floor |
|---|---:|---:|
| `crypto` | 99.3 % | 97 % |
| `proto` | 99.5 % | 97 % |
| `voice` | 98.0 % | 96 % |
| `dsp` | 90.7 % | 88 % |
| `server` | 75.8 % | 73 % |
| `web-server` | 68.3 % | 66 % |
| `client` | 66.2 % | 64 % |
| `app` | 0 % | none |

:::note
The `app` crate is the GPUI interface: the browser end-to-end test and the
screenshots check it, not unit tests. Coverage says which lines ran, not that
a test checked what they did; mutation testing (below) answers that.
:::

```bash
rustup component add llvm-tools
cargo install cargo-llvm-cov
cargo llvm-cov --no-report --workspace -- --skip voice_over_weak_networks
cargo llvm-cov report --json --summary-only --output-path target/coverage/summary.json
node scripts/coverage-report.cjs
cargo llvm-cov report --html   # browsable, in target/llvm-cov/html
```

## Mutation testing

[cargo-mutants](https://mutants.rs) changes the code one mutation at a time:
it flips an operator, removes a branch, or replaces a function body with a
default value. Each mutant must make a test fail. A mutant that survives
points to behaviour no test pins down.

```bash
cargo install cargo-mutants --locked
cargo mutants -p hearth-proto
cargo mutants --in-diff <(git diff main)
```

The exclusions in [.cargo/mutants.toml](https://github.com/mgl/hearth/blob/main/.cargo/mutants.toml) are:

- the UI, covered by the end-to-end tests;
- browser-only glue;
- hardware audio I/O;
- the relay's entry point (arguments, logging, signals), whose settings
  are computed and tested in the library;
- `Debug` and `Display` implementations.

On pull requests, CI mutates the changed lines, in three parallel shards. Every week it mutates the
whole workspace in shards and publishes the surviving mutants in the run
summary; there, a mutant that loops for ever is caught by its timeout.

## Deployment

`scripts/image-smoke.sh` starts the relay and web images read-only, with every
capability dropped, and checks:

- that they run as `nonroot`;
- the relay's TLS handshake;
- the web server's health check, Brotli encoding, content security policy,
  injected relay and wasm content type.

CI also runs `helm lint` and renders the chart with default and with all
options. It validates the alert rules with `promtool` and the Grafana
dashboard JSON.

## Manual checks

- `cargo run -p hearth-client --example devices -- <relay> <dir>` lists the
  microphones and speakers, joins a voice channel with real audio, and
  switches to each device in turn. Watch the links with the platform's tools,
  such as `pw-link -l` under PipeWire.
- `cargo run -p hearth-client --example demo -- <relay> <profile-dir> <dir>`
  fills a profile with contacts, groups and messages from headless peers, then
  keeps them online. Start the app on that profile to try it, or to take
  screenshots.

Desktop audio has not been tested on real hardware on every platform; see
[known limits](../security/#known-limits).
