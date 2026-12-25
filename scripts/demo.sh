#!/usr/bin/env bash
# Try Hearth alone, in one command: a relay on this computer, a few friends
# who write and talk by themselves, and the app. Nothing is kept: the profile
# and the relay's data go when you close the app.
#   scripts/demo.sh
# HEARTH_THEME=light|dark chooses the theme.
set -euo pipefail
cd "$(dirname "$0")/.."
relay=127.0.0.1:${HEARTH_DEMO_PORT:-7443}
# optimized, without the slow parts of a release build
cargo build --profile ci --locked -p hearth-server --bin hearth-server \
  -p hearth-app --bin hearth -p hearth-client --example demo
bin=${CARGO_TARGET_DIR:-target}/ci

dir=$(mktemp -d)
pids=()
trap 'kill "${pids[@]}" 2>/dev/null || true; wait 2>/dev/null || true; rm -rf "$dir"' EXIT
wait_for() { # <text> <log>
  for _ in $(seq 300); do
    grep -q "$1" "$2" && return
    sleep 0.1
  done
  cat "$2" >&2
  exit 1
}

"$bin/hearth-server" --listen "$relay" --data "$dir/relay" >"$dir/relay.log" 2>&1 & pids+=($!)
wait_for "listening on" "$dir/relay.log"
echo "Your friends are arriving…"
"$bin/examples/demo" "$relay" "$dir/you" "$dir/friends" >"$dir/friends.log" 2>&1 & pids+=($!)
wait_for "demo ready" "$dir/friends.log"
sleep 1 # the demo lets go of the profile
HEARTH_DATA=$dir/you "$bin/hearth" "$relay"
