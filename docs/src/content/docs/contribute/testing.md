---
title: Testing
description: Every test suite, and how to run it.
---

CI runs on every pull request, on Linux, Windows and macOS. Mutation testing and
fuzzing also run every week, for longer.

| Kind | What | Where |
|---|---|---|
| Unit | Every crate, next to the code | `cargo test --workspace` |
| End to end, native | A real relay and real clients over local QUIC and TLS/TCP | `client/tests/` |
| End to end, browser | The wasm build in Chromium, and briefly in Firefox, against a relay and a native peer | `scripts/web-e2e.sh` |
| Bots | Each kit against `sdk/protocol/`, then a new bot of each on a real relay | `scripts/kits.sh` |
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
cargo test --workspace --tests --features hearth-server/otel -- --skip voice_over_weak_networks
```

`voice_over_weak_networks` takes a minute; see [Weak networks](../benchmarks/#weak-networks).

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
Where there is a Firefox with `geckodriver` and `xvfb-run`, as in the CI, it also
opens there, connects, and exchanges a message. Screenshots and logs go to `target/web-e2e/`.

```bash
pnpm install
pnpm exec playwright install --with-deps chromium
scripts/build-web.sh --dev
scripts/web-e2e.sh
```

## Regression

- **Wire format**: `proto/tests/wire_format.rs` compares every message with
  golden files.
- **Cryptography**: `crypto/tests/known_answers.rs` compares both backends,
  aws-lc-rs and RustCrypto, with recorded values.
- **Profiles**: `client/src/store/tests/formats.rs` opens a recorded profile of
  each version of the format, and compares the types that read it with those
  recorded, so that the format never changes without a way to read the last one.
  These files never change: see `client/src/store/formats.rs`.

After an intended change of the first two, record them again and review the diff:

```bash
HEARTH_BLESS=1 cargo test -p hearth-proto --test wire_format
HEARTH_BLESS=1 cargo test -p hearth-crypto --test known_answers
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

## Deployment

`scripts/image-smoke.sh` starts the images read-only, without any capability, and
checks the TLS handshake of the relay and what the web server answers. CI also
checks the Helm chart, the alert rules and the dashboard.

## By hand

- `scripts/demo.sh` opens the app on a profile with contacts and messages.
- `cargo run -p hearth-client --example devices -- <relay> <dir>` talks through
  each microphone and speaker in turn.
