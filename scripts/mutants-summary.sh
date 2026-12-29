#!/usr/bin/env bash
# Markdown summary of a cargo-mutants run: counts, then the surviving mutants.
#   scripts/mutants-summary.sh [mutants.out]
set -euo pipefail
dir=${1:-mutants.out}
[[ -d $dir ]] || { echo "No mutation results."; exit 0; }
# grep prints 0 by itself, and fails, when there is nothing to count
count() { cat "$dir/$1.txt" 2>/dev/null | grep -c . || true; }
echo "### Mutation testing"
echo
echo "| Caught | Missed | Timeout | Unviable |"
echo "|---:|---:|---:|---:|"
echo "| $(count caught) | $(count missed) | $(count timeout) | $(count unviable) |"
if [[ -s $dir/missed.txt ]]; then
  echo
  echo "Surviving mutants (behaviour no test checks):"
  echo
  echo '```'
  cat "$dir/missed.txt"
  echo '```'
fi
