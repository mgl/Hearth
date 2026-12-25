#!/usr/bin/env bash
# The key that signs releases, with Ed25519 and ML-DSA together (see
# crates/crypto/src/release.rs):
#   scripts/release-key.sh generate    prints a private key, then its public one
#   PRIVATE=<key> PUBLIC=<key> scripts/release-key.sh sign <file>
#                                      writes <file>.sig, checked with PUBLIC
set -euo pipefail
exec cargo run --quiet --locked --manifest-path "$(dirname "$0")/../Cargo.toml" \
  -p hearth-crypto --example release-key -- "$@"
