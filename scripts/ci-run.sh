#!/usr/bin/env bash
# Run a CI step and, when it fails, also report the end of its output as a
# GitHub annotation, so the failure can be read from the checks API without
# access to the full logs.
#   scripts/ci-run.sh <command> [args...]
set -uo pipefail
log=$(mktemp)
"$@" 2>&1 | tee "$log"
status=${PIPESTATUS[0]}
if [[ $status -ne 0 && -n "${GITHUB_ACTIONS:-}" ]]; then
  # keep compiler/test errors, drop progress noise; annotations take %0A newlines
  tail=$(grep -vE '^\s*(Compiling|Downloaded|Downloading|Checking|Fresh|Blocking)\b' "$log" | tail -n 60 |
    sed -e 's/%/%25/g' -e 's/\r//g' | awk '{printf "%s%%0A", $0}')
  echo "::error title=Step failed with exit code $status::\$ ${*}%0A${tail}"
fi
rm -f "$log"
exit "$status"
