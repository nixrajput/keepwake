#!/usr/bin/env bash
# Prints each target of dist-workspace.toml with the name of its archive.
set -euo pipefail
sed -n '/^targets/,/^]/s/.*"\(.*\)".*/\1/p' "$(dirname "$0")/../dist-workspace.toml" | while read -r target; do
    case $target in
    *windows*) echo "$target keepwake-$target.zip" ;;
    *) echo "$target keepwake-$target.tar.xz" ;;
    esac
done
