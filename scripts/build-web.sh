#!/usr/bin/env bash
# Build the browser version into web/pkg (serve web/ over HTTPS or localhost).
#   scripts/build-web.sh [--dev]
set -euo pipefail
cd "$(dirname "$0")/.."
profile=release
[[ "${1:-}" == "--dev" ]] && profile=dev
dir=$([[ $profile == dev ]] && echo debug || echo release)
cargo build -p hearth-app --lib --target wasm32-unknown-unknown --profile "$profile"
wasm-bindgen --target web --no-typescript --out-dir web/pkg \
  $([[ $profile == release ]] && echo --remove-name-section --remove-producers-section) \
  "target/wasm32-unknown-unknown/$dir/hearth_app.wasm"
# Client worker (client core: crypto, WebTransport, IndexedDB, call state)
cargo build -p hearth-client-web --lib --target wasm32-unknown-unknown --profile "$profile"
wasm-bindgen --target web --no-typescript --out-dir web/pkg \
  $([[ $profile == release ]] && echo --remove-name-section --remove-producers-section) \
  "target/wasm32-unknown-unknown/$dir/hearth_client_web.wasm"
# Voice worker (libopus 1.6 + jitter buffer/mixer): always optimized, it runs
# in real time even in a dev build.
cargo build -p hearth-voice --lib --target wasm32-unknown-unknown --release
wasm-bindgen --target web --no-typescript --out-dir web/pkg \
  --remove-name-section --remove-producers-section \
  target/wasm32-unknown-unknown/release/hearth_voice.wasm
# No wasm-opt and no size-optimized profile (measured, see README): wasm-opt
# -O3 saves ~5 % CPU but slows the first frame and grows the Brotli download;
# opt-level "s"/"z" shrink the module but cost 15-34 % CPU on the UI thread.
# .br/.gz copies at maximum compression, served by `hearth-web serve` (or any
# host that serves precompressed files)
if [[ $profile == release ]]; then
  cargo run -q --release --locked -p hearth-web -- compress web/pkg web
fi
ls -lh web/pkg/*.wasm
