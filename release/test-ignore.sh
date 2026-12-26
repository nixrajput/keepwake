#!/usr/bin/env bash
# Tests that .gitignore lets git take the public keys of the releases and ignores private keys.
set -euo pipefail
cd "$(dirname "$0")/.."

# $1 is the expected exit code of git: 0 is ignored, 1 is not ignored. $2 is a sample name.
check() {
    local code=0
    git -c core.excludesFile=/dev/null check-ignore -q --no-index "$2" || code=$?
    [ "$code" -eq "$1" ] || { echo "FAILED: git check-ignore gave $code, not $1, for $2. Correct .gitignore." >&2 && exit 1; }
}
for name in 2027-01-15.pub.pem 2027-01-15_2.pub.pem 2027-01-15.pub.pem.sig leaked; do
    check 1 "release/keys/$name"
done
for name in release/keys/2027-01-15.pem release/keys/private.key release/signing.pem signing.pem id_ed25519; do
    check 0 "$name"
done
echo "Git takes the public keys of the releases and ignores private keys."
