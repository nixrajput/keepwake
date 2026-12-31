#!/usr/bin/env bash
# Checks before a release that the GitHub App token in $TOKEN can push to the repo $1. It changes nothing.
set -euo pipefail
repo=$1
: "${TOKEN:?The token for $repo is not set.}" "${GITHUB_SERVER_URL:?}"
fail() { echo "::error::The token for $repo $1 See docs/releasing.md, 'The release app'." >&2 && exit 1; }

[[ $TOKEN == ghs_* ]] || fail "is not a token of a GitHub App."

# Git asks this before a push. The answer is 200 only if the token may push.
# The token goes through a pipe, so it is not in the list of processes.
basic="Basic $(printf 'x-access-token:%s' "$TOKEN" | base64 | tr -d '\n')"
status=$(curl -sS --max-time 30 --config <(printf 'header = "Authorization: %s"\n' "$basic") -o /dev/null \
    -w '%{http_code}' "$GITHUB_SERVER_URL/$repo.git/info/refs?service=git-receive-pack")
[ "$status" = 200 ] || fail "cannot push to that repo (answer $status)."
echo "The token can push to $repo."
