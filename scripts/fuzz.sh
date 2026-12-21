#!/usr/bin/env bash
# Build the fuzz targets (fuzz/targets) and run each for a while, one per
# core at a time:
#   scripts/fuzz.sh [seconds per target, 60 by default] [target...]
# Needs cargo-fuzz, clang and the nightly named by FUZZ_TOOLCHAIN. Inputs
# worth keeping go to fuzz/corpus, and one that fails to fuzz/artifacts.
set -euo pipefail
cd "$(dirname "$0")/.."

seconds=${1:-60}
shift || true
if [[ $# -gt 0 ]]; then targets=("$@"); else
  targets=(fuzz/targets/*.rs)
  targets=("${targets[@]##*/}")
  targets=("${targets[@]%.rs}")
fi

# libopus and aws-lc are instrumented too: memory errors in C are found, and
# its branches guide the fuzzer
export CC=clang CXX=clang++
export CFLAGS="-fsanitize=address,fuzzer-no-link" CXXFLAGS="-fsanitize=address,fuzzer-no-link"
export CARGO_TARGET_DIR="$PWD/fuzz/target"
# named: cargo-fuzz's own release builds default to musl, without sanitizers
target=x86_64-unknown-linux-gnu
cargo "+${FUZZ_TOOLCHAIN:-nightly-2026-12-21}" fuzz build --target "$target"

# every message of the protocol, from the wire format tests
mkdir -p fuzz/seeds/wire
cat crates/proto/tests/golden/{wire,tcp}.txt | while read -r name hex; do
  # shellcheck disable=SC2059
  printf "$(sed 's/../\\x&/g' <<<"$hex")" > "fuzz/seeds/wire/$name"
done

run() {
  local t=$1 log=fuzz/artifacts/$1.log
  # len_control=0: long inputs from the start. Growing them slowly, libFuzzer
  # took 18 to 44 s to find a replay bug put in the ratchet, instead of 2 s
  mkdir -p "fuzz/corpus/$t" "fuzz/seeds/$t" "fuzz/artifacts/$t"
  if "fuzz/target/$target/release/$t" "fuzz/corpus/$t" "fuzz/seeds/$t" \
    -artifact_prefix="fuzz/artifacts/$t/" -max_total_time="$seconds" \
    -max_len=4096 -len_control=0 -timeout=20 -rss_limit_mb=4096 > "$log" 2>&1; then
    echo "$t: $(grep DONE "$log")"
  else
    tail -n 60 "$log"
    echo "$t: FAILED, reproduce with the file named above"
    return 1
  fi
}
export -f run
export seconds target
mkdir -p fuzz/artifacts
printf '%s\n' "${targets[@]}" | xargs -P "$(nproc)" -I{} bash -c 'run {}'
