#!/usr/bin/env bash
# Adds the entry for the application menu to the archive of the target $1, if that is Linux.
# dist has one list of files for every target, so this changes dist.toml before dist reads it.
set -euo pipefail
case $1 in
*linux*)
    list='^include = \['
    [ "$(grep -c "$list" dist.toml)" -eq 1 ] || { echo "dist.toml has no single 'include' line." >&2 && exit 1; }
    sed -i.bak "s|$list|&\"assets/linux/keepwake.desktop\", \"assets/linux/keepwake.png\", |" dist.toml
    rm dist.toml.bak
    ;;
esac
