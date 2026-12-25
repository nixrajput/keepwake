#!/usr/bin/env bash
# Makes the OpenPGP key that signs the apt repository for the next 2 years. The private key goes to
# stdout, the public key to release/apt-key.asc.
#   first key:          bash release/new-apt-key.sh | pbcopy
#   next, or a leak:    bash release/new-apt-key.sh --replace | pbcopy
# $APT_KEY is for the tests.
set -euo pipefail
file=${APT_KEY:-$(dirname "$0")/apt-key.asc}
fail() { echo "$1" >&2 && exit 1; }
[ ! -t 1 ] || fail "Send the output to pbcopy. Otherwise the private key shows on the screen."
if [ -e "$file" ] && [ "${1:-}" != --replace ]; then
    fail "$file exists already. To replace the key, add --replace. Every user must then fetch the new key."
fi

# gpg can only make a key in a folder. This one is outside the repo, only you can read it, and it
# is deleted at the end.
GNUPGHOME=$(mktemp -d)
export GNUPGHOME
trap 'gpgconf --kill all; rm -rf "$GNUPGHOME"' EXIT
# Ed25519, because apt accepts it on every system that keepwake supports. It also needs no choice of a size.
gpg --batch --quiet --passphrase '' --quick-generate-key 'nixrajput apt repository' ed25519 sign 2y
private=$(gpg --batch --armor --export-secret-keys)
public=$(gpg --batch --armor --export)
[[ $private == *"PRIVATE KEY BLOCK"* && $public == *"PUBLIC KEY BLOCK"* ]] || fail "gpg exported no key."
printf '%s\n' "$private"
printf '%s\n' "$public" >"$file"
echo "Made $file, valid for 2 years." >&2
