#!/usr/bin/env bash
# Installs the tool $1 for the target $2 into the folder $3, as a binary with a known checksum.
# Nothing here is compiled from source.
set -euo pipefail
tool=$1
target=$2
folder=$3

deny=https://github.com/EmbarkStudios/cargo-deny/releases/download/0.22.3
case "$tool $target" in
"cargo-deny x86_64-unknown-linux-gnu")
    url=$deny/cargo-deny-0.22.3-x86_64-unknown-linux-musl.tar.gz
    sha=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c
    ;;
*) echo "No checksum of $tool for the target '$target'." >&2 && exit 1 ;;
esac

mkdir -p "$folder"
cd "$folder"
archive=${url##*/}
curl --proto '=https' --tlsv1.2 -fsSLO "$url"
if command -v sha256sum >/dev/null; then
    echo "$sha  $archive" | sha256sum -c -
else
    echo "$sha  $archive" | shasum -a 256 -c -
fi
tar -xf "$archive" --strip-components 1
