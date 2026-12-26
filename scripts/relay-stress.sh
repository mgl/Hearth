#!/usr/bin/env bash
# The stress tests of the relay that CI runs on every change: small enough for
# a runner, with the limits in perf/baseline.json. What one machine can take is
# in docs/src/content/docs/guides/scale.md, with the commands.
#   cargo build --release -p hearth-server --bins --example stress
#   HEARTH_BENCH_DIR=target/perf scripts/relay-stress.sh [target/release]
set -euo pipefail
stress="${1:-target/release}/examples/stress"
"$stress" connections --count 2000
"$stress" messages --clients 500 --rate 1000 --seconds 10
"$stress" messages --clients 500 --rate 100 --fanout 50 --seconds 10
"$stress" backlog --away 50000 --accounts 2000 --seconds 10
"$stress" calls --rooms 50 --seconds 10
"$stress" files --clients 10 --size 16
"$stress" --relays 3 messages --clients 500 --rate 500 --seconds 10
"$stress" --relays 3 failover
