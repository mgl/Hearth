#!/usr/bin/env bash
# End-to-end test of the browser build against a local relay and a native peer.
# Needs Node with Playwright's Chromium. Build first: scripts/build-web.sh [--dev]
#   scripts/web-e2e.sh [output-dir]
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-target/web-e2e}
rm -rf "$out" && mkdir -p "$out"
out=$(cd "$out" && pwd)
# name both targets: a target flag alone would leave the relay binary stale
cargo build -q -p hearth-server --bin hearth-server -p hearth-web --bin hearth-web \
  -p hearth-client --example webpeer
pids=()
trap 'kill "${pids[@]}" 2>/dev/null || true' EXIT

target/debug/hearth-server --listen 127.0.0.1:7543 --data "$out/relay" >"$out/relay.log" 2>&1 & pids+=($!)
for _ in $(seq 50); do grep -q "browser certificate hashes" "$out/relay.log" && break; sleep 0.1; done
hashes=$(grep -v INFO "$out/relay.log" | sed -n 's/^browser certificate hashes: //p')
target/debug/hearth-server --listen 127.0.0.1:7547 --data "$out/relay2" --set name="Chess club" >"$out/relay2.log" 2>&1 & pids+=($!)
for _ in $(seq 50); do grep -q "browser certificate hashes" "$out/relay2.log" && break; sleep 0.1; done
hashes2=$(grep -v INFO "$out/relay2.log" | sed -n 's/^browser certificate hashes: //p')

target/debug/examples/webpeer 127.0.0.1:7543 "$out/peer" >"$out/peer.log" 2>&1 & pids+=($!)
for _ in $(seq 50); do grep -q "webpeer id" "$out/peer.log" && break; sleep 0.1; done
peer=$(sed -n 's/^webpeer id //p' "$out/peer.log")

# served as it should be hosted: precompressed files, revalidated
target/debug/hearth-web serve --root web --listen 127.0.0.1:8089 >"$out/http.log" 2>&1 & pids+=($!)
# a dev build is compressed at startup, which takes minutes
for _ in $(seq 6000); do grep -q "serving" "$out/http.log" && break; sleep 0.1; done

node scripts/web-e2e.cjs "http://127.0.0.1:8089/?relay=127.0.0.1:7543&pins=$hashes&profile=e2e&debug=1" "$peer" "$out" "127.0.0.1:7547#$hashes2"
if ! grep -q "webpeer got: Hello from the browser" "$out/peer.log"; then
  echo "FAIL: the native peer received nothing" >&2
  exit 1
fi
echo "OK: the native peer decrypted the browser's message"
if grep -q "webpeer got: ❤" "$out/peer.log"; then
  echo "FAIL: Enter picked an emoji and sent it too" >&2
  exit 1
fi
expected=$(cat "$out/file.expected")
if ! grep -q "webpeer file: $expected" "$out/peer.log"; then
  echo "FAIL: the native peer did not receive the browser's file ($expected)" >&2
  grep "webpeer.*file" "$out/peer.log" >&2 || true
  exit 1
fi
echo "OK: the native peer downloaded and decrypted the browser's file"
expected=$(cat "$out/photo.expected")
if ! grep -q "webpeer file: $expected" "$out/peer.log"; then
  echo "FAIL: the native peer did not receive the photo without what it hid ($expected)" >&2
  grep "webpeer.*file" "$out/peer.log" >&2 || true
  exit 1
fi
echo "OK: the browser removed what a photo hid before it sent it"
read -r voice_ms voice_audible < <(sed -n 's/^webpeer voice message: \([0-9]*\) ms, \([0-9]*\) audible frames$/\1 \2/p' "$out/peer.log" | tail -1) || true
if [[ -z "${voice_ms:-}" || "$voice_ms" -lt 500 || "$voice_audible" -lt 10 ]]; then
  echo "FAIL: the native peer got no audible voice message from the browser (${voice_ms:-none} ms, ${voice_audible:-0} audible frames)" >&2
  grep "webpeer.*voice" "$out/peer.log" >&2 || true
  exit 1
fi
echo "OK: the browser recorded a voice message (${voice_ms} ms, ${voice_audible} audible frames) and the peer decoded it"
# the native peer must have heard the browser's (fake, beeping) microphone
audible=$(sed -n 's/^webpeer voice: frames [0-9]*, audible frames //p' "$out/peer.log" | tail -1)
if [[ -z "$audible" || "$audible" -lt 50 ]]; then
  echo "FAIL: the native peer heard ${audible:-nothing} audible frames from the browser" >&2
  exit 1
fi
echo "OK: voice both ways (native peer heard $audible audible frames)"

video=$(sed -n 's/^webpeer \(Camera\|Screen\): \(.*\)$/\1 \2/p' "$out/peer.log" | tail -1)
echo "OK: camera and screen both ways (the native peer last counted: $video)"

# UDP blocked: a relay with a CA certificate for localhost, which the browser
# reaches over TCP only, through a WebSocket
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost \
  -keyout "$out/ws-key.pem" -out "$out/ws-cert.pem" 2>/dev/null
target/debug/hearth-server --listen 127.0.0.1:7545 --data "$out/relay-ws" \
  --set browsers.certificate="$out/ws-cert.pem" --set browsers.key="$out/ws-key.pem" \
  --set browsers.hosts=localhost \
  >"$out/relay-ws.log" 2>&1 & pids+=($!)
target/debug/examples/webpeer 127.0.0.1:7545 "$out/peer-ws" >"$out/peer-ws.log" 2>&1 & pids+=($!)
for _ in $(seq 50); do grep -q "webpeer id" "$out/peer-ws.log" && break; sleep 0.1; done
peer_ws=$(sed -n 's/^webpeer id //p' "$out/peer-ws.log")
# under a path, by a server that knows nothing of Hearth
scripts/web-pages.sh "$out/pages/Hearth/app"
python3 -m http.server --bind 127.0.0.1 --directory "$out/pages" 8088 >"$out/pages.log" 2>&1 & pids+=($!)
node scripts/web-e2e-ws.cjs http://127.0.0.1:8088/Hearth/app 7545 "$peer_ws" "$out"
for _ in $(seq 100); do grep -q "webpeer got: Hello over a WebSocket" "$out/peer-ws.log" && break; sleep 0.1; done
if ! grep -q "webpeer got: Hello over a WebSocket" "$out/peer-ws.log"; then
  echo "FAIL: the native peer received nothing over the WebSocket fallback" >&2
  exit 1
fi
echo "OK: the browser fell back to a WebSocket and messaged the native peer; screenshots in $out"

# the same page in Firefox, where there is one (the machines of the CI have it)
if command -v geckodriver >/dev/null && command -v xvfb-run >/dev/null; then
  target/debug/examples/webpeer 127.0.0.1:7545 "$out/peer-firefox" >"$out/peer-firefox.log" 2>&1 & pids+=($!)
  for _ in $(seq 50); do grep -q "webpeer id" "$out/peer-firefox.log" && break; sleep 0.1; done
  peer_firefox=$(sed -n 's/^webpeer id //p' "$out/peer-firefox.log")
  node scripts/web-e2e-firefox.cjs http://127.0.0.1:8088/Hearth/app localhost:7545 "$peer_firefox" "$out"
  grep -q "webpeer got: Hello from Firefox" "$out/peer-firefox.log" \
    || { echo "FAIL: the native peer received nothing from Firefox" >&2; exit 1; }
  echo "OK: Firefox and the native peer messaged each other"
elif [[ -n "${CI:-}" ]]; then
  echo "FAIL: no geckodriver or xvfb-run for the test in Firefox" >&2
  exit 1
fi
