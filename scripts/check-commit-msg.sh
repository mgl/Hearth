#!/usr/bin/env bash
# Check that commit messages follow Conventional Commits 1.0.0
# (https://www.conventionalcommits.org/en/v1.0.0/):
#
#   <type>[(scope)][!]: <description>
#
# Usage:
#   scripts/check-commit-msg.sh <message-file>     (commit-msg hook, via prek)
#   scripts/check-commit-msg.sh --range <a>..<b>   (every commit of a range)
#   scripts/check-commit-msg.sh --title "<text>"   (a pull request title)
set -euo pipefail

types="feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert"
pattern="^($types)(\([a-z0-9][a-z0-9._/-]*\))?!?: [^[:space:]].*$"
max=100

# Prints the problem with a subject line, if any.
problem() {
  local subject=$1
  case $subject in
    # left alone: merges, and autosquash markers that a rebase folds away
    "Merge "* | "fixup! "* | "squash! "* | "amend! "*) return 0 ;;
  esac
  if [[ ! $subject =~ $pattern ]]; then
    echo "not '<type>[(scope)][!]: <description>' with a type among ${types//|/, }"
  elif ((${#subject} > max)); then
    echo "longer than $max characters"
  elif [[ $subject == *. ]]; then
    echo "ends with a period"
  fi
}

failed=0
check() {
  local what=$1 subject=$2 p
  p=$(problem "$subject")
  if [[ -n $p ]]; then
    echo "✗ $what: $p" >&2
    echo "    $subject" >&2
    failed=1
  fi
}

case ${1:-} in
  --range)
    while read -r sha; do
      check "commit ${sha:0:12}" "$(git log -1 --format=%s "$sha")"
    done < <(git rev-list --no-merges "$2")
    ;;
  --title)
    check "pull request title" "$2"
    ;;
  "")
    echo "usage: $0 <message-file> | --range <a>..<b> | --title <text>" >&2
    exit 2
    ;;
  *)
    # the first line that is not a comment (git strips those)
    subject=$(grep -v '^#' "$1" | head -n 1 || true)
    check "commit message" "$subject"
    ;;
esac

if ((failed)); then
  echo "See https://www.conventionalcommits.org/en/v1.0.0/ and CONTRIBUTING.md." >&2
fi
exit "$failed"
