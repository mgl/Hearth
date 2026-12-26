#!/usr/bin/env bash
# The key that signs releases, with Ed25519 and ML-DSA together (see
# crates/crypto/src/release.rs):
#   scripts/release-key.sh build       builds the tool, before the others. Not
#                                      where the private key can be read: build
#                                      scripts of dependencies run then
#   scripts/release-key.sh generate    prints a private key, then its public one
#   PRIVATE=<key> PUBLIC=<key> scripts/release-key.sh sign <file>
#                                      writes <file>.sig, checked with PUBLIC
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$root/target}
if [[ ${1:-} == build ]]; then
  exec cargo build --quiet --locked --manifest-path "$root/Cargo.toml" \
    -p hearth-crypto --example release-key
fi
exec "$CARGO_TARGET_DIR/debug/examples/release-key" "$@"
