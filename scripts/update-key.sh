#!/usr/bin/env bash
# Create the key that signs releases, and save it on GitHub. Once, on a
# machine you trust, with gh signed in as an administrator of the repository:
#   scripts/update-key.sh [file]    (default: ~/hearth-update.pem)
# The private key goes to the environment `release`, which only the workflows
# of v* tags can read; the public key, to a variable of the repository.
set -euo pipefail
file=${1:-$HOME/hearth-update.pem}
repo=${REPO:-mgl/hearth}
fail() { echo "$*" >&2; exit 1; }

[[ ! -e $file ]] || fail "$file exists already: not replaced"
gh auth status >/dev/null || fail "sign in first: gh auth login"
# another key would leave the apps already installed without updates
variables=$(gh variable list --repo "$repo" --json name --jq '.[].name')
! grep -qx HEARTH_UPDATE_KEY <<< "$variables" || fail "$repo has an update key already"

umask 077
work=$(mktemp -d)
trap 'rm -rf "${work:?}"' EXIT
openssl genpkey -algorithm ed25519 -out "$work/key.pem" 2>/dev/null \
  || fail "this openssl has no Ed25519 (the one of macOS): brew install openssl@3, then
PATH=\"\$(brew --prefix openssl@3)/bin:\$PATH\" $0"
public=$(openssl pkey -in "$work/key.pem" -pubout | sed '1d;$d')

environment=repos/$repo/environments/release
gh api --silent -X PUT "$environment" --input - \
  <<< '{"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}'
policies=$(gh api "$environment/deployment-branch-policies" --jq '.branch_policies[] | "\(.type) \(.name)"')
grep -qx 'tag v\*' <<< "$policies" \
  || gh api --silent -X POST "$environment/deployment-branch-policies" -f name='v*' -f type=tag

cp "$work/key.pem" "$file"
gh secret set HEARTH_UPDATE_PRIVATE_KEY --repo "$repo" --env release < "$file"
gh variable set HEARTH_UPDATE_KEY --repo "$repo" --body "$public"
echo "Done. Keep a copy of $file offline, then delete it here: without it,"
echo "the apps already installed accept no more updates."
