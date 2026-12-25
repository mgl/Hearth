#!/usr/bin/env bash
# Sign a file with the update key, and check the signature with the public key
# built into the desktop app (see CONTRIBUTING.md):
#   PRIVATE=<PEM> PUBLIC=<base64> scripts/sign.sh <file>    writes <file>.sig
set -euo pipefail
file=${1:?usage: sign.sh <file>}
work=$(mktemp -d)
trap 'rm -rf "${work:?}"' EXIT
base64 -d <<< "${PUBLIC:?the public key is missing}" > "$work/public.der"
openssl pkeyutl -sign -rawin -inkey <(printf '%s\n' "${PRIVATE:?the private key is missing}") \
  -in "$file" -out "$file.sig"
openssl pkeyutl -verify -rawin -pubin -keyform DER -inkey "$work/public.der" \
  -in "$file" -sigfile "$file.sig" || { rm -f "$file.sig"; exit 1; }
