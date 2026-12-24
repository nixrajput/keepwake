#!/usr/bin/env bash
# Prints code=false if a pull request changes only documents and version numbers, else code=true.
# $1 is the event of the run, $2 the base branch of the pull request.
set -euo pipefail
code=true
if [ "$1" = pull_request ]; then
    range="origin/$2...HEAD"
    documents='.*\.md|\.github/ISSUE_TEMPLATE/.*|\.github/FUNDING\.yml|\.coderabbit\.yaml|\.gitmessage'
    manifests='Cargo\.toml|Cargo\.lock|dist\.toml|crates/[^/]+/Cargo\.toml'
    # A document change may raise the version, so those lines alone do not count as code.
    versions='version = "=?[0-9.]+"( #.*)?|keepwake = \{ path = "crates/keepwake", version = "=[0-9.]+" \}'
    files=$(git diff --no-renames --name-only "$range")
    others=$(grep -vE "^($documents|$manifests)$" <<<"$files" || true)
    lines=$(git diff --no-renames --unified=0 "$range" -- Cargo.toml Cargo.lock dist.toml 'crates/*/Cargo.toml' |
        grep -E '^[+-]' | grep -vE "^(\+\+\+|---) |^[+-]($versions)$" || true)
    [ -n "$others$lines" ] || code=false
fi
echo "code=$code"
