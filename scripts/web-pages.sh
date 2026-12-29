#!/usr/bin/env bash
# Copy the browser build (after scripts/build-web.sh) for a host that only
# serves files, such as GitHub Pages:
#   scripts/web-pages.sh <out-dir> [relay]
# The page asks for a relay at the first start, unless <relay> (host:port)
# names the one it is for. The host compresses the files itself.
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:?usage: web-pages.sh <out-dir> [relay]}
relay=${2:-}
[[ $relay =~ ^[]A-Za-z0-9.:_[-]*$ ]] || { echo "expected host:port, got $relay" >&2; exit 1; }
for f in web/index.html web/boot.js web/worker.js web/voice-worklet.js web/pkg/hearth_app_bg.wasm; do
  [[ -f $f ]] || { echo "missing $f: run scripts/build-web.sh first" >&2; exit 1; }
done
mkdir -p "$out"
tar -C web --exclude=./src --exclude='*.d.ts' --exclude='*.br' --exclude='*.gz' -cf - . | tar -C "$out" -xf -
sed "s,</head>,  <meta name=\"hearth-relay\" content=\"$relay\">\n&," web/index.html > "$out/index.html"
grep -q hearth-relay "$out/index.html" || { echo "web/index.html has no </head>" >&2; exit 1; }
