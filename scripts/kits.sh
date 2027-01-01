#!/usr/bin/env bash
# Tests the kits that bots are written with (sdk/): each alone, against what
# hearth-bot says (sdk/protocol/), then a new bot of each on a real relay. Bots
# written for Discord too (sdk/discord/, with its requirements.txt).
# Needs Python 3.10 with sdk/python/requirements-test.txt, Node.js 22.18 with pnpm, and Go
# 1.24.
#
# CARGO_ARGS says how to build hearth-bot, when it is built already.
#
#   scripts/kits.sh [python|typescript|go|rust|discord]...
set -euo pipefail
cd "$(dirname "$0")/.."

python() (
  cd sdk/python
  ruff check .
  ruff format --check .
  mypy hearth_bot tests/tour.py
  PYTHONPATH=. python3 -m pytest -q tests
)
typescript() (
  cd sdk/typescript
  pnpm install --frozen-lockfile
  pnpm check
  pnpm test
)
go_() (
  cd sdk/go
  test -z "$(gofmt -l .)"
  go vet . ./internal/...
  go test -race . ./internal/...
)
rust() { cargo test --locked -p hearth-bot-sdk; }
discord() (
  cd sdk/discord
  ruff check --config ../python/pyproject.toml . ../../crates/bot/src/discord
  ruff format --check --config ../python/pyproject.toml . ../../crates/bot/src/discord
  pnpm install --frozen-lockfile
)

kits=("$@")
[ $# -gt 0 ] || kits=(python typescript go rust discord)
for kit in "${kits[@]}"; do
  echo "== $kit"
  if [ "$kit" = go ]; then go_; else "$kit"; fi
done
echo "== on a relay"
tests=()
case " ${kits[*]} " in *" discord "*) tests+=(a_bot_for_discord_works bots_for_discord_run_as_they_are) ;; esac
mapfile -t kits < <(printf '%s\n' "${kits[@]}" | grep -vx discord)
[ ${#kits[@]} -eq 0 ] || tests+=(the_kits_make_bots_that_work)
# shellcheck disable=SC2086 # several arguments: the features of the rest of CI
HEARTH_KITS=$(IFS=,; echo "${kits[*]}") cargo test --locked ${CARGO_ARGS:--p hearth-bot} --test bot -- \
  --ignored --exact "${tests[@]}"
