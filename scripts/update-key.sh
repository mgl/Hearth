#!/usr/bin/env bash
# Create the key that signs releases, and save it on GitHub. Once, on a
# machine you trust, with Rust, and gh signed in as an administrator of the
# repository:
#   scripts/update-key.sh [file]    (default: ~/hearth-update.key)
# The private key goes to the environment `release`, which only the workflows
# of v* tags can read; the public key, to a variable of the repository.
set -euo pipefail
file=${1:-$HOME/hearth-update.key}
repo=${REPO:-mgl/hearth}
fail() { echo "$*" >&2; exit 1; }

[[ ! -e $file ]] || fail "$file exists already: not replaced"
gh auth status >/dev/null || fail "sign in first: gh auth login"
# another key would leave the apps already installed without updates
variables=$(gh variable list --repo "$repo" --json name --jq '.[].name')
! grep -qx HEARTH_UPDATE_KEY <<< "$variables" || fail "$repo has an update key already"

tool=$(dirname "$0")/release-key.sh
"$tool" build
keys=$("$tool" generate)
{ read -r private; read -r public; } <<< "$keys"

environment=repos/$repo/environments/release
gh api --silent -X PUT "$environment" --input - \
  <<< '{"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}'
policies=$(gh api "$environment/deployment-branch-policies" --jq '.branch_policies[] | "\(.type) \(.name)"')
grep -qx 'tag v\*' <<< "$policies" \
  || gh api --silent -X POST "$environment/deployment-branch-policies" -f name='v*' -f type=tag

(umask 077 && echo "$private" > "$file")
gh secret set HEARTH_UPDATE_PRIVATE_KEY --repo "$repo" --env release < "$file"
gh variable set HEARTH_UPDATE_KEY --repo "$repo" --body "$public"
echo "Done. Keep a copy of $file offline, then delete it here: without it,"
echo "the apps already installed accept no more updates."
