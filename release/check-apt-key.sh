#!/usr/bin/env bash
# Checks the public key of the apt repository in release/apt-key.asc: one Ed25519 key that is valid
# now. If $APT_SIGNING_KEY is set, it must be the private key of it.
# $APT_KEY and $NOW (seconds since 1970) are for the tests.
set -euo pipefail
file=${APT_KEY:-$(dirname "$0")/apt-key.asc}
now=${NOW:-$(date +%s)}
MAX_DAYS=731
WARN_DAYS=183
fail() { echo "::error::$1 Follow 'The key of the apt repository' in docs/releasing.md." >&2 && exit 1; }
[ -f "$file" ] || fail "$file is missing."

GNUPGHOME=$(mktemp -d)
export GNUPGHOME
trap 'gpgconf --kill all; rm -rf "$GNUPGHOME"' EXIT
key=$(gpg --batch --quiet --with-colons --show-keys "$file" 2>/dev/null) || fail "$file holds no public key."
[ "$(grep -cE '^(pub|sec):' <<<"$key")" -eq 1 ] || fail "$file must hold one key."
# Fields of gpg: 4 is the algorithm (22 is Ed25519), 6 the start and 7 the end.
IFS=: read -r type _ _ algorithm _ start end _ <<<"$(grep -E '^(pub|sec):' <<<"$key")"
[ "$type" = pub ] || fail "$file holds a private key. Treat that key as leaked."
[ "$algorithm" = 22 ] || fail "$file is not an Ed25519 key."
[ -n "$end" ] || fail "The key of the apt repository has no end date."
((end - start <= MAX_DAYS * 86400)) || fail "The key of the apt repository is valid for more than 2 years."
((start <= now && now < end)) || fail "The key of the apt repository is not valid today."
if ((end - now <= WARN_DAYS * 86400)); then
    echo "::warning::The key of the apt repository ends in $(((end - now) / 86400)) days. Change it now." >&2
fi

if [ -n "${APT_SIGNING_KEY+set}" ]; then
    # The key goes through a pipe, so it is not in the list of processes.
    gpg --batch --quiet --import <<<"$APT_SIGNING_KEY" 2>/dev/null || fail "The secret APT_SIGNING_KEY holds no private key."
    fingerprint=$(awk -F: '$1 == "fpr" { print $10; exit }' <<<"$key")
    gpg --batch --list-secret-keys "$fingerprint" >/dev/null 2>&1 ||
        fail "The secret APT_SIGNING_KEY does not belong to $file."
fi
echo "The key of the apt repository is valid."
