#!/usr/bin/env bash
# Copy the browser build (after scripts/build-web.sh) for a host that only
# serves files, such as GitHub Pages:
#   scripts/web-pages.sh <out-dir> [relay]
# The page asks for a relay at the first start, unless <relay> (host:port)
# names the one it is for. The host compresses the files itself. HEARTH_SITE is
# the address of the website, when it is not the usual one.
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:?usage: web-pages.sh <out-dir> [relay]}
relay=${2:-}
site=${HEARTH_SITE:-https://mgl.github.io/Hearth/}
[[ $site =~ ^https://[A-Za-z0-9.:/_-]+$ ]] || { echo "expected https://…, got $site" >&2; exit 1; }
[[ $relay =~ ^[]A-Za-z0-9.:_[-]*$ ]] || { echo "expected host:port, got $relay" >&2; exit 1; }
for f in web/index.html web/boot.js web/unsupported.js web/worker.js web/voice-worklet.js web/pkg/hearth_app_bg.wasm; do
  [[ -f $f ]] || { echo "missing $f: run scripts/build-web.sh first" >&2; exit 1; }
done
mkdir -p "$out"
tar -C web --exclude=./src --exclude='*.d.ts' --exclude='*.br' --exclude='*.gz' -cf - . | tar -C "$out" -xf -
sed -e "s,</head>,  <meta name=\"hearth-relay\" content=\"$relay\">\n&," \
  -e "s,\(name=\"hearth-site\" content=\)\"[^\"]*\",\1\"${site%/}/\"," web/index.html > "$out/index.html"
grep -q hearth-relay "$out/index.html" || { echo "web/index.html has no </head>" >&2; exit 1; }
