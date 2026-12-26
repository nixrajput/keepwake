#!/usr/bin/env bash
# Makes a signing key for the next 12 months. The new private key goes to stdout, nothing to a file.
#   first key:   bash release/new-key.sh </dev/null | pbcopy
#   next key:    pbpaste | bash release/new-key.sh | pbcopy            stdin is the old private key
#   leaked key:  bash release/new-key.sh --leaked <name> </dev/null | pbcopy
# <name> is the file name of the leaked key without .pub.pem, for example 2027-01-15. If a newer key
# exists, the script only marks the leaked one and makes no key.
# Needs OpenSSL 3.5 or newer. $KEYS_FOLDER and $TODAY are for the tests.
set -euo pipefail
folder=${KEYS_FOLDER:-$(dirname "$0")/keys}
start=${TODAY:-$(date -u +%F)}
fail() { echo "$1" >&2 && exit 1; }
[ ! -t 1 ] || fail "Send the output to pbcopy. Otherwise the private key shows on the screen."

year=${start%%-*}
rest=${start#*-}
[ "$rest" != 02-29 ] || rest=02-28
end=$((10#$year + 1))-$rest
mkdir -p "$folder"
last=$(find "$folder" -name '*.pub.pem' | LC_ALL=C sort | tail -n 1)

name=$start
leaked=
if [ "${1:-}" = --leaked ]; then
    leaked=${2:-}
    [[ -n $leaked && -e $folder/$leaked.pub.pem ]] ||
        fail "Name the leaked key after --leaked: its file name in $folder without .pub.pem."
    ! grep -qsE "^$leaked( |$)" "$folder/leaked" || fail "$folder/leaked names $leaked already."
    if [ "$folder/$leaked.pub.pem" != "$last" ]; then
        echo "$leaked leaked, found on $start" >>"$folder/leaked"
        echo "Marked $leaked as leaked. $last is newer, so no key was made." >&2
        exit
    fi
    # The leaked key can be from today. pick-key.sh describes the names.
    for number in 2 3 4 5 6 7 8 9; do
        [ ! -e "$folder/$name.pub.pem" ] || name=${start}_$number
    done
fi
file=$folder/$name.pub.pem
[ ! -e "$file" ] || fail "$file exists already."

old=
# A leaked key does not sign the new one, because a thief could do the same.
if [ -z "$leaked" ] && [ -n "$last" ]; then
    old=$(cat)
    public=$(printf '%s\n' "$old" | openssl pkey -pubout 2>/dev/null) || fail "Stdin holds no private key. Copy the old one first."
    [ "$public" = "$(sed -n '/^-----BEGIN/,$p' "$last")" ] || fail "The private key on stdin does not belong to $last."
fi

new=$(openssl genpkey -algorithm ML-DSA-65) || fail "This openssl cannot make an ML-DSA-65 key. Use 3.5 or newer."
# A public key without its private key is useless and blocks the next try.
trap 'rm -f "$file" "$file.sig"' EXIT
{
    printf 'keepwake release key\nStart: %s\nExpires: %s\n' "$start" "$end"
    printf '%s\n' "$new" | openssl pkey -pubout
} >"$file"
if [ -n "$old" ]; then
    openssl pkeyutl -sign -rawin -inkey <(printf '%s\n' "$old") -in "$file" -out "$file.sig"
fi
printf '%s\n' "$new"
if [ -n "$leaked" ]; then
    echo "$leaked leaked, found on $start" >>"$folder/leaked"
fi
trap - EXIT
echo "Made $file, valid until $end." >&2
