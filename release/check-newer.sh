#!/usr/bin/env bash
# Fails if the Homebrew formula or the Scoop manifest $1 has a newer version than the tag $2. So a
# job of an old release that runs again cannot bring an old version back. A missing file is fine.
set -euo pipefail
file=$1
version=${2#v}
[ -e "$file" ] || exit 0
published=$(sed -nE 's/^ *"?version"?:? "([0-9.]+)",?$/\1/p' "$file")
[ -n "$published" ] || { echo "::error::$file has no version." >&2 && exit 1; }
if [ "$(printf '%s\n' "$published" "$version" | sort -V | tail -n 1)" != "$version" ]; then
    echo "::error::$file has the newer version $published. Nothing was changed." >&2
    exit 1
fi
