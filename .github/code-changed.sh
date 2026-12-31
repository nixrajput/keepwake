#!/usr/bin/env bash
# Prints code=false if a pull request changes only documents, else code=true.
# $1 is the event of the run, $2 the base branch of the pull request.
set -euo pipefail
code=true
documents='.*\.md|\.github/ISSUE_TEMPLATE/.*|\.github/FUNDING\.yml|\.coderabbit\.yaml|\.gitmessage'

if [ "$1" = pull_request ]; then
    # The full name, because a tag named `origin/main` would win over the branch.
    base=$(git merge-base "refs/remotes/origin/$2" HEAD)
    files=$(git diff --no-renames --name-only "$base" HEAD)
    others=$(grep -vxE "$documents" <<<"$files" || true)
    if [ -z "$others" ]; then code=false; fi
fi
echo "code=$code"
