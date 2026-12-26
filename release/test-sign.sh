#!/usr/bin/env bash
# Signs sample files with a key that exists only during this test. Needs OpenSSL 3.5 or newer.
set -euo pipefail
sign=$(cd "$(dirname "$0")" && pwd)/sign.sh
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"

new_key() {
    openssl genpkey -algorithm "$2" -out "$1.pem"
    openssl pkey -in "$1.pem" -pubout -out "$1.pub.pem"
}
sample() { rm -rf files && mkdir files && echo one >files/a.zip && echo two >"files/b c.sh"; }
sign() { KEEPWAKE_SIGNING_KEY=$(cat "$1.pem") bash "$sign" files "$2.pub.pem" >/dev/null 2>&1; }
verify() {
    openssl pkeyutl -verify -rawin -pubin -inkey "$1.pub.pem" \
        -in files/SHA512SUMS -sigfile files/SHA512SUMS.sig >/dev/null 2>&1
}
sums() { (cd files && sha512sum -c SHA512SUMS >/dev/null 2>&1); }
must() { "$@" || { echo "FAILED: $*" >&2 && exit 1; }; }
must_not() { ! "$@" || { echo "FAILED, passed by mistake: $*" >&2 && exit 1; }; }

new_key right ML-DSA-65
new_key wrong ML-DSA-65
new_key other ML-DSA-44

sample
must sign right right
must verify right
must sums
must [ "$(wc -l <files/SHA512SUMS)" -eq 2 ]
must_not verify wrong

echo changed >files/a.zip
must_not sums
(cd files && sha512sum a.zip "b c.sh" >SHA512SUMS)
must sums
must_not verify right

sample
must_not sign wrong right
sample
must_not sign other other
echo "Signing works, and each changed file, list and key is refused."

bash "$(dirname "$sign")/test-keys.sh"
bash "$(dirname "$sign")/test-token.sh"
