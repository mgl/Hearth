---
title: Benchmarks
description: Weak networks, processor time, the browser and the relay under stress.
---

`scripts/perf-report.cjs` compares the results with the limits of
[perf/baseline.json](https://github.com/mgl/clos/blob/main/perf/baseline.json)
and fails beyond them. CI also compares them with `main`, and warns when a
metric is 25 % worse, or 5 % for the [micro-benchmarks](#micro-benchmarks).

```bash
export CLOS_BENCH_DIR=$PWD/target/perf
cargo test --release -p clos-client --test weak_network -- --nocapture
cargo test --release -p clos-voice -p clos-dsp --test realtime -- --ignored --nocapture
cargo bench --profile ci -p clos-client --bench micro   # Linux, needs valgrind
node scripts/perf-report.cjs target/perf
```

## Weak networks

`client/tests/weak_network.rs` runs a call through a real relay and an emulated
link, with 12 s of synthetic speech. "Concealed" is the audio that nothing could
rebuild. The table shows reference results; CI enforces the limits of
`perf/baseline.json`, not these exact values.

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

- `CLOS_SCENARIO=<part of a name>` runs the matching scenarios only.
- `CLOS_FIXED_RATE=1` turns rate control off.
- `CLOS_HARSH=1` adds the links of [Bad networks](../../internals/bad-networks/), which
  have no limits in CI.

## CPU

- `voice/tests/realtime.rs`: Opus encoding, decoding and mixing, per 20 ms.
- `dsp/tests/realtime.rs`: the microphone chain, per 10 ms.
- `dsp/tests/chain.rs`: how much echo and noise it removes.

## Micro-benchmarks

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

## Browser

`scripts/web-bench.cjs` loads the browser build in Chromium:

- time to the first frame, unthrottled and over a 20 Mb/s, 40 ms link;
- main thread CPU time for a scripted workload (typing, window resizes).

```bash
target/debug/clos-web serve --root web --listen 127.0.0.1:8090 &
node scripts/web-bench.cjs "http://127.0.0.1:8090/?relay=127.0.0.1:9" target/perf
```

## Relay under stress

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
may be lost. [Size a relay](../../relay/scale/) has the large ones.

## Relay load

`client/examples/loadgen.rs` drives a relay with real clients that talk and
write. The arguments are the relay, the groups, the members of each, and the
seconds:

```bash
cargo run --release -p clos-client --example loadgen -- 127.0.0.1:7443 20 5 300
```

`client/examples/large.rs` puts as many people as asked in one group, and says
how long each of them waits for what happens there. They all come from one
address, of which the relay has to take more than usual:

```bash
clos-server --set connections.per_ip=5000 --set connections.new_per_ip=5000 --set "files.daily_upload_per_ip=900 TB"
cargo run --release -p clos-client --example large -- 127.0.0.1:7443 /tmp/large 1000
```
