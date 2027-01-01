#!/usr/bin/env bash
# Package the browser build (after scripts/build-web.sh) for static hosting:
#   scripts/package-web.sh <out-dir> [version]
# writes <out-dir>/hearth-web-client-<version>.tar.gz: web/ with its .br/.gz
# copies, to serve with `hearth-web serve --root <dir>` or any web server
# that serves precompressed files (see "Web client" in README.md).
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:?usage: package-web.sh <out-dir> [version]}
version=${2:-$(cargo metadata --no-deps --format-version 1 \
  | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="hearth-app"))')}
for f in web/index.html web/boot.js web/unsupported.js web/sw.js web/worker.js web/voice-worklet.js web/pkg/hearth_app_bg.wasm web/pkg/hearth_app_bg.wasm.br; do
  [[ -f $f ]] || { echo "missing $f: run scripts/build-web.sh first" >&2; exit 1; }
done
mkdir -p "$out"
name=hearth-web-client-$version
# without the sources and types, which nothing serves
tar --exclude=web/src --exclude='*.d.ts' --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 \
  --transform "s,^web,$name," -czf "$out/$name.tar.gz" web
ls -lh "$out/$name.tar.gz"
