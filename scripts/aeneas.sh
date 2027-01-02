#!/usr/bin/env bash
# Translate parts of the Rust code to Lean with Charon and Aeneas, then check
# the proofs about it (formal/README.md).
#
#   scripts/aeneas.sh             translate, then prove
#   scripts/aeneas.sh translate   translate only
#
# CHARON and AENEAS name the two programs, taken from the PATH otherwise.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
lean="$root/formal/aeneas"
charon=${CHARON:-charon}
aeneas=${AENEAS:-aeneas}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

for tool in "$charon" "$aeneas"; do
  command -v "$tool" > /dev/null || {
    echo "$tool not found: install Aeneas (formal/README.md), or set CHARON and AENEAS" >&2
    exit 2
  }
done

# translate <crate> <Lean module> <options of Charon and of cargo>
translate() {
  local crate=$1 module=$2
  shift 2
  (cd "$root/crates/$crate" &&
    CARGO_TARGET_DIR="$root/target/charon" "$charon" cargo --preset=aeneas \
      --dest-file="$work/$crate.llbc" "$@")
  "$aeneas" -backend lean -split-files -loops-to-rec -no-progress-bar \
    -namespace "hearth_$crate" -dest "$lean" -subdir "/Hearth/$module" "$work/$crate.llbc"
}

translate proto Proto \
  --start-from crate::media,crate::record \
  --start-from crate::blob_tokens,crate::blob_chunks,crate::blob_chunk_len \
  --start-from crate::recipients_at_once,crate::payload_fits \
  --exclude 'crate::media::{impl core::fmt::Debug for _}' \
  --exclude 'crate::media::{impl core::hash::Hash for _}' \
  -- --lib
translate crypto Crypto \
  --start-from crate::replay,crate::file,crate::prims::pad,crate::prims::unpad \
  --start-from crate::taken::contains,crate::taken::add,crate::taken::forget \
  --start-from crate::devices::replace,crate::media::nonce \
  --start-from crate::media::not_before,crate::media::count \
  --start-from crate::sender_key::step,crate::sender_key::aad,crate::ratchet::skip \
  --opaque crate::prims --include crate::prims::pad --include crate::prims::unpad \
  --opaque crate::sender_key::kept \
  -- --lib
translate client Client \
  --start-from crate::admins::rank,crate::admins::changes_of,crate::admins::count \
  --start-from crate::admins::compare,crate::admins::respects \
  --start-from crate::admins::leave,crate::admins::set \
  --start-from crate::seen::contains,crate::seen::mark \
  -- --lib --no-default-features

if [ "${1:-}" != translate ]; then
  cd "$lean"
  lake build
fi
