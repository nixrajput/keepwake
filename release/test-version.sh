#!/usr/bin/env bash
# Tests version.sh on a small workspace, with files that try to show a false version.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"

# $1 is the version line of both packages, $2 the version of keepwake-tray, $3 the text of dist.toml.
sample() {
    rm -rf repo
    for name in keepwake keepwake-tray; do
        mkdir -p "repo/$name/src"
        touch "repo/$name/src/lib.rs"
    done
    printf '[workspace]\nmembers = ["keepwake", "keepwake-tray"]\nresolver = "3"\n%s\n' "$1" >repo/Cargo.toml
    printf '[package]\nname = "keepwake"\nversion.workspace = true\n' >repo/keepwake/Cargo.toml
    printf '[package]\nname = "keepwake-tray"\n%s\n' "$2" >repo/keepwake-tray/Cargo.toml
    printf '%s\n' "$3" >repo/dist.toml
}
# $1 is the version that must be printed, or "none" if version.sh must fail.
check() {
    local found
    found=$(cd repo && bash "$here/version.sh" . 2>../log) || found=none
    [ "$found" = "$1" ] || { echo "FAILED: $2 gave '$found', not '$1'. $(cat log)" >&2 && exit 1; }
}
same='version.workspace = true'
cargo() { printf '[workspace.package]\nversion = "%s"' "$1"; }
dist() { printf '[package]\nname = "keepwake"\nversion = "%s" # as in Cargo.toml\n\n[dist]\ninclude = []' "$1"; }

sample "$(cargo 0.2.0)" "$same" "$(dist 0.2.0)"
check 0.2.0 "a right repo"
rm repo/dist.toml
check 0.2.0 "a repo without dist.toml"
sample "$(cargo 0.2.0)" "$same" "$(dist 0.1.0)"
check none "another version in dist.toml"
sample "$(cargo 0.2.0)" 'version = "0.1.0"' "$(dist 0.2.0)"
check none "another version in keepwake-tray"
sample "$(cargo 0.2.0-rc.1)" "$same" "$(dist 0.2.0-rc.1)"
check none "a prerelease"
sample "$(cargo 00.2.0)" "$same" "$(dist 00.2.0)"
check none "a number with a zero in front"

sample "[workspace.package]
version = '0.1.0' # \"0.2.0\"" "$same" "$(dist 0.2.0)"
check none "a false version in a comment of Cargo.toml"
sample "[workspace.metadata]
text = '''
$(cargo 0.2.0)
'''
$(cargo 0.1.0)" "$same" "$(dist 0.2.0)"
check none "a false section in a string of Cargo.toml"

sample "$(cargo 0.2.0)" "$same" "[package]
version = '0.1.0' # version = \"0.2.0\""
check none "a false version in a comment of dist.toml"
sample "$(cargo 0.2.0)" "$same" "[dist]
version = \"0.2.0\"
$(dist 0.1.0)"
check none "a false version in another section of dist.toml"
for quotes in "'''" '"""'; do
    sample "$(cargo 0.2.0)" "$same" "text = $quotes
$(dist 0.2.0)
$quotes
[package]
version = '0.1.0'"
    check none "a false section in a $quotes string of dist.toml"
done

# In this repo, rustup would run the cargo that the toolchain file names.
sample "$(cargo 0.2.0)" "$same" "$(dist 0.2.0)"
mkdir -p toolchain/bin
printf '#!/bin/sh\ntouch "%s/ran"\n' "$tmp" >toolchain/bin/cargo
chmod +x toolchain/bin/cargo
printf '[toolchain]\npath = "%s/toolchain"\n' "$tmp" >repo/rust-toolchain.toml
check 0.2.0 "a repo with its own toolchain"
[ ! -e ran ] || { echo "FAILED: version.sh ran a program of the repo." >&2 && exit 1; }
echo "The version is right, and each false version is refused."

# A job of an old release must not bring an old version back to Homebrew or Scoop.
printf 'class Keepwake < Formula\n  version "1.10.0"\n' >keepwake.rb
printf '{\n  "version": "1.10.0",\n  "license": "MIT"\n}\n' >keepwake.json
newer() { bash "$here/check-newer.sh" "$1" "$2" 2>/dev/null; }
for file in keepwake.rb keepwake.json; do
    for tag in v1.10.0 v1.11.0; do
        newer "$file" "$tag" || { echo "FAILED: $file refuses $tag." >&2 && exit 1; }
    done
    ! newer "$file" v1.9.0 || { echo "FAILED: $file takes an old version." >&2 && exit 1; }
done
newer missing v1.0.0 || { echo "FAILED: a missing file is refused." >&2 && exit 1; }
echo nothing >empty
! newer empty v1.0.0 || { echo "FAILED: a file without a version is taken." >&2 && exit 1; }
# $1 is the tag, $2 the expected answer, the rest are the published tags.
latest() {
    local found
    found=$(printf '%s\n' "${@:3}" | bash "$here/is-latest.sh" "$1")
    [ "$found" = "$2" ] || { echo "FAILED: is-latest.sh prints $found for $1 after '${*:3}'." >&2 && exit 1; }
}
latest v1.0.0 true
latest v1.10.0 true v1.9.0 v1.2.0
latest v1.9.1 false v1.10.0 v1.9.0
echo "An old release cannot replace a newer one."
