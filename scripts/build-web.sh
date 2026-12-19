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
if command -v wasm-opt >/dev/null && [[ $profile == release ]]; then
  for m in hearth_app hearth_client_web hearth_voice; do
    wasm-opt -O3 --enable-bulk-memory --enable-nontrapping-float-to-int --enable-simd \
      "web/pkg/${m}_bg.wasm" -o "web/pkg/${m}_bg.wasm"
  done
fi
ls -lh web/pkg/*.wasm
