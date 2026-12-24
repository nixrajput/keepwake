#!/usr/bin/env bash
# Prints the version of the repo in the folder $1. Fails if it is not three numbers.
set -euo pipefail
repo=$(cd "$1" && pwd)
# Cargo runs outside the repo, so a pull request cannot give it a config or a toolchain to run.
version=$(cd / && cargo metadata --no-deps --format-version 1 --manifest-path "$repo/Cargo.toml" |
    jq -r '.packages[] | select(.name == "keepwake") | .version')
number='(0|[1-9][0-9]*)'
if ! [[ $version =~ ^$number\.$number\.$number$ ]]; then
    echo "The version is '$version'. Use three numbers (x.y.z). Prereleases are not supported." >&2
    exit 1
fi
echo "$version"
