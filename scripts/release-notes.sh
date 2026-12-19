#!/usr/bin/env bash
# Print the CHANGELOG.md section of a version (Keep a Changelog format):
#   scripts/release-notes.sh <version>
set -euo pipefail
cd "$(dirname "$0")/.."
version=${1:?usage: release-notes.sh <version>}
notes=$(awk -v v="$version" '
  /^## / { if (found) exit; if (index($0, "[" v "]") || $2 == v) { found = 1; next } }
  found { print }
' CHANGELOG.md 2>/dev/null || true)
if [[ -z ${notes//[[:space:]]/} ]]; then
  echo "::warning::no CHANGELOG.md section for $version" >&2
  notes="See the commit history for the changes in this version."
fi
printf '%s\n' "$notes"
