#!/usr/bin/env bash
# Checks the GitHub token in $TOKEN before a release needs it: it must be valid, it must be able to
# push to the repo $1, and it must expire within 90 days. It changes nothing.
set -euo pipefail
repo=$1
MAX_DAYS=90
WARN_DAYS=14
: "${TOKEN:?The secret with the token for $repo is not set.}"
: "${GITHUB_API_URL:?}" "${GITHUB_SERVER_URL:?}"
fail() { echo "::error::The token for $repo $1 Make a new one as docs/releasing.md, 'Tokens', says." >&2 && exit 1; }
# The token goes through a pipe, so it is not in the list of processes.
get() { curl -sS --max-time 30 --config <(printf 'header = "Authorization: %s"\n' "$1") -o /dev/null "${@:2}"; }
# Days since year 0 of the date $1, without `date`, which differs between systems.
days() {
    local y=$((10#${1:0:4})) m=$((10#${1:5:2})) d=$((10#${1:8:2}))
    if ((m < 3)); then y=$((y - 1)) m=$((m + 12)); fi
    echo $((365 * y + y / 4 - y / 100 + y / 400 + (153 * m - 457) / 5 + d))
}

[[ $TOKEN == github_pat_* ]] || fail "is not a fine-grained token."
answer=$(get "Bearer $TOKEN" -D - -w 'status %{http_code}' "$GITHUB_API_URL/repos/$repo" | tr -d '\r')
status=${answer##*status }
case $status in
200) ;;
401) fail "is expired or deleted." ;;
*) fail "got the answer $status from GitHub, not 200." ;;
esac
end=$(sed -n 's/^github-authentication-token-expiration: *\([0-9-]*\).*/\1/Ip' <<<"$answer")
[[ $end =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] || fail "never expires."
left=$(($(days "$end") - $(days "${TODAY:-$(date -u +%F)}")))
((left <= MAX_DAYS)) || fail "expires on $end, in $left days. The limit is $MAX_DAYS."

# Git asks this before a push. The answer is 200 only if the token may push.
basic="Basic $(printf 'x-access-token:%s' "$TOKEN" | base64 | tr -d '\n')"
status=$(get "$basic" -w '%{http_code}' "$GITHUB_SERVER_URL/$repo.git/info/refs?service=git-receive-pack")
[ "$status" = 200 ] || fail "cannot push to that repo (answer $status)."

if ((left <= WARN_DAYS)); then
    echo "::warning::The token for $repo expires on $end. Replace it before the next release." >&2
fi
echo "The token for $repo works until $end."
