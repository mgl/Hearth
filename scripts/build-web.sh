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
if command -v wasm-opt >/dev/null && [[ $profile == release ]]; then
  wasm-opt -O3 --enable-bulk-memory --enable-nontrapping-float-to-int \
    web/pkg/hearth_app_bg.wasm -o web/pkg/hearth_app_bg.wasm
fi
ls -lh web/pkg/*.wasm
