#!/usr/bin/env bash
# Writes SHA512SUMS over every file in the folder $1 and signs it with ML-DSA-65.
# $KEEPWAKE_SIGNING_KEY is the private key as PEM text. $2 is the file of the public key.
set -euo pipefail
folder=$1
public_key=$2
: "${KEEPWAKE_SIGNING_KEY:?The private key is missing.}"

if [[ $(openssl pkey -pubin -in "$public_key" -noout -text) != ML-DSA-65* ]]; then
    echo "$public_key is not an ML-DSA-65 key, or this openssl is older than 3.5." >&2
    exit 1
fi

sums=$(cd "$folder" && sha512sum -- *)
printf '%s\n' "$sums" >"$folder/SHA512SUMS"
# The key goes through a pipe, so it is never in a file or in an argument.
openssl pkeyutl -sign -rawin -inkey <(printf '%s\n' "$KEEPWAKE_SIGNING_KEY") \
    -in "$folder/SHA512SUMS" -out "$folder/SHA512SUMS.sig"
# Fails if the private key does not belong to the public key in the repo.
if ! openssl pkeyutl -verify -rawin -pubin -inkey "$public_key" \
    -in "$folder/SHA512SUMS" -sigfile "$folder/SHA512SUMS.sig"; then
    echo "::error::The secret KEEPWAKE_SIGNING_KEY does not belong to $public_key." >&2
    exit 1
fi
