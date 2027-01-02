#!/usr/bin/env bash
# Smoke test of the container images: they start as non-root on a read-only
# root file system, the relay listens and the web image serves the app.
#   scripts/image-smoke.sh <relay-image> <web-image>
set -euo pipefail
relay=${1:?usage: image-smoke.sh <relay-image> <web-image>}
web=${2:?usage: image-smoke.sh <relay-image> <web-image>}
r=hearth-smoke-relay-$$ w=hearth-smoke-web-$$
cleanup() { docker rm -f "$r" "$w" >/dev/null 2>&1 || true; }
trap cleanup EXIT
fail() { echo "FAIL: $*" >&2; docker logs "$r" 2>&1 | tail -20 >&2 || true; docker logs "$w" 2>&1 | tail -20 >&2 || true; exit 1; }

docker run -d --name "$r" --read-only --cap-drop ALL --security-opt no-new-privileges \
  --tmpfs /data:uid=65532,gid=65532 -p 127.0.0.1:17443:7443/udp -p 127.0.0.1:17443:7443/tcp "$relay" >/dev/null
docker run -d --name "$w" --read-only --cap-drop ALL --security-opt no-new-privileges \
  -e HEARTH_WEB_RELAY=relay.example.org:7443 -p 127.0.0.1:18080:8080 "$web" >/dev/null

for _ in $(seq 50); do
  grep -q '"listening on' <<<"$(docker logs "$r" 2>&1)" && break
  sleep 0.2
done
grep -q '"listening on' <<<"$(docker logs "$r" 2>&1)" || fail "relay did not start"
[[ $(docker inspect -f '{{.Config.User}}' "$r") == nonroot ]] || fail "relay runs as root"
# the TLS/TCP fallback answers (TLS with the relay's own certificate)
tls=$(timeout 5 openssl s_client -connect 127.0.0.1:17443 </dev/null 2>/dev/null || true)
grep -q "Server certificate" <<<"$tls" || fail "relay TCP listener does not answer TLS"
# the commands of the operator reach it; 1: something is wrong with this machine
docker exec "$r" hearth-server status || [[ $? == 1 ]] || fail "hearth-server status does not reach the relay"
echo "OK: relay listens (QUIC and TLS/TCP), non-root, read-only"

for _ in $(seq 50); do
  curl -fs http://127.0.0.1:18080/healthz >/dev/null && break
  sleep 0.2
done
curl -fs http://127.0.0.1:18080/healthz >/dev/null || fail "web /healthz"
h=$(curl -fsD - -o /tmp/hearth-smoke-index.$$ -H 'Accept-Encoding: br' http://127.0.0.1:18080/)
grep -qi '^content-encoding: br' <<<"$h" || fail "index.html not served precompressed"
grep -qi "^content-security-policy: default-src 'self'" <<<"$h" || fail "no CSP header"
html=$(curl -fs http://127.0.0.1:18080/)
grep -q '<meta name="hearth-relay" content="relay.example.org:7443">' <<<"$html" || fail "relay address not injected"
t=$(curl -fsI http://127.0.0.1:18080/pkg/hearth_app_bg.wasm | grep -i '^content-type:')
grep -qi 'application/wasm' <<<"$t" || fail "wasm content type: $t"
rm -f /tmp/hearth-smoke-index.$$
echo "OK: web image serves the app (precompressed, CSP, relay address)"
