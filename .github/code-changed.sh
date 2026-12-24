#!/usr/bin/env bash
# Prints code=false if a pull request changes only documents and version numbers, else code=true.
# $1 is the event of the run, $2 the base branch of the pull request.
set -euo pipefail
code=true
documents='.*\.md|\.github/ISSUE_TEMPLATE/.*|\.github/FUNDING\.yml|\.coderabbit\.yaml|\.gitmessage'
manifests='Cargo\.toml|Cargo\.lock|dist\.toml|crates/[^/]+/Cargo\.toml'

# Prints the manifests of commit $1 without the versions of the packages in this repo. A document change
# may raise those. The version of a dependency stays, because the checks must run for it.
without_own_versions() {
    local files file
    files=$(git ls-tree -r --name-only "$1" | grep -xE "$manifests" || true)
    while read -r file; do
        [ -n "$file" ] || continue # a commit without manifests
        echo "file $file"
        git show "$1:$file" | awk '
            /^\[/ { own = /^\[(workspace\.)?package\]$/; locked = /^\[\[package\]\]$/ }
            locked && /^name = "keepwake(-[a-z]+)?"$/ { own = 1 }
            own && /^version = "[0-9.]+"( #.*)?$/ { next }
            /^keepwake = \{ path = "crates\/keepwake", version = "=[0-9.]+" \}$/ { next }
            { print }'
    done <<<"$files"
}

if [ "$1" = pull_request ]; then
    base=$(git merge-base "origin/$2" HEAD)
    files=$(git diff --no-renames --name-only "$base" HEAD)
    others=$(grep -vxE "$documents|$manifests" <<<"$files" || true)
    before=$(without_own_versions "$base")
    after=$(without_own_versions HEAD)
    if [ -z "$others" ] && [ "$before" = "$after" ]; then code=false; fi
fi
echo "code=$code"
