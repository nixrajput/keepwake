#!/usr/bin/env bash
# Moves the files $3... from the folder $1 to the folder $2. Fails if $1 holds anything else, or if
# $2 has one of them. So a job can hand over its own files only, never one with another job's name.
set -euo pipefail
from=$1
to=$2
shift 2
expected=$(printf '%s\n' "$@" | LC_ALL=C sort)
found=$(cd "$from" && find . -mindepth 1 | sed 's|^\./||' | LC_ALL=C sort)
if [ "$found" != "$expected" ]; then
    printf '%s must hold only these files:\n%s\nIt holds:\n%s\n' "$from" "$expected" "$found" >&2
    exit 1
fi
mkdir -p "$to"
for name in "$@"; do
    if [ ! -f "$from/$name" ] || [ -L "$from/$name" ]; then
        echo "$from/$name is not a plain file." >&2
        exit 1
    fi
    if [ -e "$to/$name" ]; then
        echo "$to/$name exists already." >&2
        exit 1
    fi
    mv "$from/$name" "$to/"
done
