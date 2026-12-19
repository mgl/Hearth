#!/usr/bin/env bash
# Markdown summary of a cargo-mutants run: counts, then the surviving mutants.
#   scripts/mutants-summary.sh [mutants.out]
set -euo pipefail
dir=${1:-mutants.out}
[[ -d $dir ]] || { echo "No mutation results."; exit 0; }
count() { [[ -f $dir/$1.txt ]] && grep -c . "$dir/$1.txt" || echo 0; }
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
