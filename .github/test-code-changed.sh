#!/usr/bin/env bash
# Tests code-changed.sh on a small repo with one change for each case.
set -euo pipefail
script=$(cd "$(dirname "$0")" && pwd)/code-changed.sh
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
git init -q .
git config user.name test
git config user.email test@example.test
mkdir -p crates/keepwake
cat >Cargo.toml <<'TOML'
[workspace.package]
version = "0.1.0"

[workspace.dependencies]
keepwake = { path = "crates/keepwake", version = "=0.1.0" }

[workspace.dependencies.zbus]
version = "6.8.0"
TOML
printf '[package]\nname = "keepwake"\nversion = "0.1.0"\n\n[dependencies]\nlibc = "0.2"\n' >crates/keepwake/Cargo.toml
printf '[[package]]\nname = "%s"\nversion = "%s"\n\n' keepwake 0.1.0 keepwake-tray 0.1.0 libc 0.2.191 >Cargo.lock
printf '[package]\nversion = "0.1.0" # as in Cargo.toml\nlicense = "MIT"\n\n[dist]\nversion = "0.1.0"\n' >dist.toml
echo text >README.md
echo code >main.rs
git add . && git commit -qm base
git update-ref refs/remotes/origin/main HEAD

# $1 is the expected value of code, $2 the case. The rest are pairs of a file and a sed expression.
check() {
    local want=$1 what=$2 found
    shift 2
    git checkout -q --detach origin/main
    while [ $# -gt 0 ]; do
        sed "$2" "$1" >"$tmp/new"
        cat "$tmp/new" >"$1" && rm "$tmp/new"
        shift 2
    done
    git commit -qam change
    found=$(bash "$script" pull_request main)
    [ "$found" = "code=$want" ] || { echo "FAILED: $what gave $found, not code=$want." >&2 && exit 1; }
}
own='s/0\.1\.0/0.2.0/'
check false "a document" README.md 's/text/more/'
check true "a new version of keepwake" Cargo.toml "$own" crates/keepwake/Cargo.toml "$own" Cargo.lock "$own" \
    dist.toml "2$own" README.md 's/text/more/'
check true "a source file" main.rs 's/code/more/'
check true "a new version of a dependency in Cargo.lock" Cargo.lock 's/0\.2\.191/0.2.192/'
check true "both versions in Cargo.lock" Cargo.lock "$own;s/0\\.2\\.191/0.2.192/"
check true "a new version of a dependency in its own section" Cargo.toml 's/6\.8\.0/6.9.0/'
check true "only the package version" Cargo.toml '2s/0\.1\.0/0.2.0/'
check true "only the pin of keepwake" Cargo.toml 's/"=0\.1\.0"/"=0.2.0"/'
check true "a new source of keepwake" Cargo.toml 's/path = "crates/path = "other/'
check true "a new version of a dependency in one line" crates/keepwake/Cargo.toml 's/"0\.2"/"0.3"/'
check true "another value in dist.toml" dist.toml 's/MIT/ISC/'
check true "a version in another section of dist.toml" dist.toml "6$own"
[ "$(bash "$script" push main)" = code=true ] || { echo "FAILED: a push must always count as code." >&2 && exit 1; }

git checkout -q --detach refs/remotes/origin/main
echo more >>main.rs
git commit -qam change
git tag origin/main
[ "$(bash "$script" pull_request main)" = code=true ] || { echo "FAILED: a tag named origin/main hides a change." >&2 && exit 1; }
echo "Only documents skip the heavy jobs."
