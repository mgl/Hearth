#!/usr/bin/env bash
# Prove the protocol models in formal/proverif with ProVerif, and compare
# each result with the one recorded in formal/proverif/results.
#
#   scripts/formal.sh                  every model, every variant
#   scripts/formal.sh seal pqxdh:kci   some models, or one variant of one
#   HEARTH_BLESS=1 scripts/formal.sh   record the results again
#
# A model's variants are named by its markers (formal/README.md):
#   (*+name        lines that the variant adds, up to a line "*)"
#   ... (*-name*)  a line that the variant removes
# A variant whose name starts with "m-" is a mutant: it drops a check that
# the code makes, and must break at least one property that holds without
# it. That is how the models show that they see what the check prevents.
# A line "(*@ m-name: variant *)" in the model compares the mutant with that
# variant rather than with the model as it is.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dir="$root/formal/proverif"
proverif=${PROVERIF:-proverif}
timeout=${HEARTH_FORMAL_TIMEOUT:-1800}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

command -v "$proverif" > /dev/null || {
  echo "ProVerif not found: install it (formal/README.md) or set PROVERIF" >&2
  exit 2
}

variants() {
  grep -oE '\(\*[+-][a-z0-9-]+' "$dir/$1.pv" | cut -c4- | sort -u
}

# The model with the lines of variant $2 switched on (none for "base").
# Called by run, in the shells that xargs starts.
# shellcheck disable=SC2317,SC2329
render() {
  awk -v v="$2" '
    { line = $0; gsub(/^[ \t]+|[ \t]+$/, "", line) }
    line == "(*+" v { inside = 1; next }
    inside && line == "*)" { inside = 0; next }
    line ~ /^\(\*\+[a-z0-9-]+$/ { skip = 1; next }
    skip && line == "*)" { skip = 0; next }
    skip { next }
    index($0, "(*-" v "*)") { next }
    { print }
  ' "$dir/$1.pv"
}

# shellcheck disable=SC2317,SC2329
run() {
  local model=$1 variant=$2 out="$work/$1-$2"
  render "$model" "$variant" > "$out.pv"
  local start=$SECONDS status=0
  (cd "$dir" && timeout "$timeout" "$proverif" -lib "$dir/hearth" "$out.pv") > "$out.log" 2>&1 || status=$?
  if [ "$status" -ne 0 ] || ! grep -q '^RESULT' "$out.log"; then
    echo "$model:$variant failed ($status) after $((SECONDS - start)) s" > "$out.status"
    tail -5 "$out.log" >> "$out.status"
    return
  fi
  # ProVerif numbers variables (rx_2): the numbers change from run to run
  grep -E '^RESULT' "$out.log" | sed -E 's/_[0-9]+\b//g' > "$out.results"
  echo "$model:$variant $((SECONDS - start)) s" > "$out.status"
}
export -f run render
export dir proverif timeout work

jobs=()
if [ $# -eq 0 ]; then
  for f in "$dir"/*.pv; do set -- "$@" "$(basename "$f" .pv)"; done
fi
for arg in "$@"; do
  model=${arg%%:*}
  [ -f "$dir/$model.pv" ] || { echo "no model $model" >&2; exit 2; }
  if [ "$arg" != "$model" ]; then
    jobs+=("$model ${arg#*:}")
  else
    jobs+=("$model base")
    for v in $(variants "$model"); do jobs+=("$model $v"); done
  fi
done

# run and its arguments expand in the shells that xargs starts
# shellcheck disable=SC2016
printf '%s\n' "${jobs[@]}" | xargs -P "$(nproc)" -L 1 bash -c 'run "$0" "$1"'

failed=0
for job in "${jobs[@]}"; do
  read -r model variant <<< "$job"
  out="$work/$model-$variant"
  cat "$out.status"
  if [ ! -f "$out.results" ]; then failed=1; continue; fi
  golden="$dir/results/$model-$variant.txt"
  if [ "${HEARTH_BLESS:-}" = 1 ]; then
    cp "$out.results" "$golden"
  elif ! diff -u "$golden" "$out.results"; then
    echo "  results differ from $golden" >&2
    failed=1
  fi
  # a mutant is compared with the variant that its model names in a line
  # "(*@ m-name: variant *)", or else with the model without variants
  ref=$(sed -nE "s/.*\(\*@ $variant: ([a-z0-9-]+) \*\).*/\1/p" "$dir/$model.pv")
  base="$dir/results/$model-${ref:-base}.txt"
  if [[ $variant == m-* ]] && [ -f "$base" ]; then
    # some property that holds without the mutation must fail with it
    if ! grep ' is true\.$' "$base" | grep -Fxvq -f "$out.results"; then
      echo "  mutant $model:$variant breaks no property: the model misses what it changes" >&2
      failed=1
    fi
  fi
done
exit $failed
