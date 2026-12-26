#!/usr/bin/env bash
# Prints the version of the repo in the folder $1. Fails unless both packages and dist.toml have it.
set -euo pipefail
repo=$(cd "$1" && pwd)
# Cargo runs outside the repo, so a pull request cannot give it a config or a toolchain to run.
packages=$(cd / && cargo metadata --no-deps --format-version 1 --manifest-path "$repo/Cargo.toml" |
    jq -r '.packages[] | select(.name == "keepwake" or .name == "keepwake-tray") | .version')
version=$(sort -u <<<"$packages")
if [ "$(wc -l <<<"$packages")" -ne 2 ] || [ "$(wc -l <<<"$version")" -ne 1 ]; then
    echo "keepwake and keepwake-tray need the same version, but cargo says: ${packages//$'\n'/ }." >&2
    exit 1
fi
number='(0|[1-9][0-9]*)'
if ! [[ $version =~ ^$number\.$number\.$number$ ]]; then
    echo "The version is '$version'. Use three numbers (x.y.z). Prereleases are not supported." >&2
    exit 1
fi
if [ -f "$repo/dist.toml" ]; then
    # A multi-line string could hold a false [package]. Without one, the line below is the real one.
    if grep -qE "\"\"\"|'''" "$repo/dist.toml"; then
        echo "dist.toml has a multi-line string. Use strings on one line." >&2
        exit 1
    fi
    dist=$(sed -n '/^\[package\]/,/^\[/s/^version = "\([^"]*\)".*/\1/p' "$repo/dist.toml")
    if [ "$dist" != "$version" ]; then
        echo "Set the version in dist.toml to $version, as in Cargo.toml. It is '$dist'." >&2
        exit 1
    fi
fi
echo "$version"
