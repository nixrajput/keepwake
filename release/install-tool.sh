#!/usr/bin/env bash
# Installs the tool $1 for the target $2 into the folder $3, as a binary with a known checksum.
# These tools run in the same workflow run as the signing, so nothing here is compiled from source.
set -euo pipefail
tool=$1
target=$2
folder=$3

dist=https://github.com/axodotdev/cargo-dist/releases/download/v0.34.0
deny=https://github.com/EmbarkStudios/cargo-deny/releases/download/0.22.3
cyclonedx=https://github.com/CycloneDX/cyclonedx-rust-cargo/releases/download/cargo-cyclonedx-0.5.10
case "$tool $target" in
"dist aarch64-apple-darwin")
    url=$dist/cargo-dist-$target.tar.xz
    sha=d1eec30e63eed23e5a5bd48fe96eae314799811bffca254ec1d2264638ba1890
    ;;
"dist aarch64-unknown-linux-gnu")
    url=$dist/cargo-dist-$target.tar.xz
    sha=58efb33edf01342875bfd0c3ce2befa9d73075579ca1b3e5dd75b98c88f92e83
    ;;
"dist x86_64-apple-darwin")
    url=$dist/cargo-dist-$target.tar.xz
    sha=6aa89bb1e7c18f51ae8b148ce2fc6ab00ac46ed8173d4f2ed9afa12101218773
    ;;
"dist x86_64-pc-windows-msvc")
    url=$dist/cargo-dist-$target.zip
    sha=7bb53fbc998321f77a3bbb044084a52747c8ed041cf6d6a604802aa57b9c80c6
    ;;
"dist x86_64-unknown-linux-gnu")
    url=$dist/cargo-dist-$target.tar.xz
    sha=7fee44ff3ff71ed0064b32d4ec62fee6b58bd37c5887b12a86aedddc5af0c7b5
    ;;
"cargo-deny x86_64-unknown-linux-gnu")
    url=$deny/cargo-deny-0.22.3-x86_64-unknown-linux-musl.tar.gz
    sha=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c
    ;;
"cargo-cyclonedx x86_64-unknown-linux-gnu")
    url=$cyclonedx/cargo-cyclonedx-$target.tar.xz
    sha=2e4ef64a53c0a38d4b7d805c593b5f47ecd29821e98d81e484d03abaa0edb95f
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
case $archive in
# Only Windows has a zip. The bash there has no unzip, but the tar of Windows reads zip files.
*.zip) "$SYSTEMROOT/System32/tar.exe" -xf "$archive" ;;
*) tar -xf "$archive" --strip-components 1 ;;
esac
