#!/usr/bin/env bash
# Prints the file of the public key in the folder $1 that signs on the day $2 (YYYY-MM-DD, UTC).
# A key file is named <start>.pub.pem. Its first lines give the start and the end of its life. A key
# that replaces a leaked one on the same day is <start>_2.pub.pem, then _3, up to _9.
# The file <name>.pub.pem.sig is the signature of the key before it, so users can follow the chain.
# The file `leaked` lists the names of leaked keys, which never sign again.
# Needs OpenSSL 3.5 or newer.
set -euo pipefail
export LC_ALL=C # so that <start>_2 comes after <start>
folder=$1
today=$2
WARN_MONTHS=10
MAX_MONTHS=12
fail() { echo "::error::$1" >&2 && exit 1; }
[[ $today =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] || fail "'$today' is not a date."

# Full months from the date $1 to the date $2.
months() {
    local from to
    IFS=- read -ra from <<<"$1"
    IFS=- read -ra to <<<"$2"
    local count=$(((10#${to[0]} - 10#${from[0]}) * 12 + 10#${to[1]} - 10#${from[1]}))
    if ((10#${to[2]} < 10#${from[2]})); then count=$((count - 1)); fi
    echo "$count"
}
leaked() { [ -f "$folder/leaked" ] && grep -qE "^$1( |$)" "$folder/leaked"; }

current=
before=
for file in "$folder"/*.pub.pem; do
    [ -e "$file" ] || break
    name=$(basename "$file" .pub.pem)
    start=${name%_*}
    { IFS= read -r line1 && IFS= read -r line2 && IFS= read -r line3; } <"$file" || fail "$file is too short."
    end=${line3#Expires: }
    if [ "$line1" != "keepwake release key" ] || [ "$line2" != "Start: $start" ] ||
        ! [[ $name =~ ^[0-9]{4}-(0[1-9]|1[0-2])-[0-9]{2}(_[2-9])?$ && $line3 =~ ^Expires:\ [0-9]{4}-(0[1-9]|1[0-2])-[0-9]{2}$ ]]; then
        fail "The first lines of $file must be 'keepwake release key', 'Start: $start' and 'Expires: YYYY-MM-DD'."
    fi
    # A leaked key can sign a false successor, so only the key after it may come without a signature.
    if [ -n "$before" ] && ! leaked "$(basename "$before" .pub.pem)" &&
        ! openssl pkeyutl -verify -rawin -pubin -inkey "$before" -in "$file" -sigfile "$file.sig" >/dev/null 2>&1; then
        fail "$file.sig is missing or is not a signature of $before."
    fi
    before=$file
    # The dates have a fixed width, so text order is date order. The last match is the newest key.
    if ! leaked "$name" && ! [[ $start > $today ]] && [[ $today < $end ]] &&
        (($(months "$start" "$today") < MAX_MONTHS)); then
        current=$file
    fi
done
[ -n "$current" ] || fail "No key in $folder is valid on $today. Follow 'Change the signing key' in docs/releasing.md."
name=$(basename "$current" .pub.pem)
age=$(months "${name%_*}" "$today")
if ((age >= WARN_MONTHS)); then
    echo "::warning::The signing key $current is $age months old. It stops at $MAX_MONTHS months. Change it now." >&2
fi
echo "$current"
