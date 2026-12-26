#!/usr/bin/env bash
# Prints one SHA-256 over the names and contents of the files in the folder $1.
# If $2 is given, fails unless it is that value.
set -euo pipefail
cd "$1"
hash() { if command -v sha256sum >/dev/null; then sha256sum; else shasum -a 256; fi | cut -d' ' -f1; }
digest=$(LC_ALL=C find . -type f | LC_ALL=C sort | while IFS= read -r file; do
    echo "$file $(hash <"$file")"
done | hash)
if [ $# -gt 1 ] && [ "$digest" != "$2" ]; then
    echo "The files in $1 are not the ones that the earlier job made: $digest instead of '$2'." >&2
    exit 1
fi
echo "$digest"
