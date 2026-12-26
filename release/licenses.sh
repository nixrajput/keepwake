#!/usr/bin/env bash
# Prints the licence and notice files of every crate that the programs use on the target $1.
# If the files of a crate lack a text for a licence that it states, release/licenses/<owner>-<repo>.txt
# must hold it. `cargo deny` decides which licences are accepted.
set -euo pipefail
target=$1
extra=$(cd "$(dirname "$0")" && pwd)/licenses
texts=$(mktemp -d)
trap 'rm -rf "$texts"' EXIT

# `cargo tree` knows the crates of one target, `cargo metadata` knows their folders.
used=$(cargo tree --locked --workspace --edges normal,no-proc-macro --target "$target" --prefix none \
    --format '{p}' | tr -d '\r' | awk '!/^keepwake(-tray)? / && NF { sub(/^v/, "", $2); print $1 " " $2 }' | sort -u)
[ -n "$used" ] || { echo "cargo tree lists no crate for $target." >&2 && exit 1; }
# Paths of Windows get slashes, for bash.
crates=$(cargo metadata --locked --format-version 1 | jq -r --arg used "$used" '
    ($used | gsub("\r"; "") | split("\n")) as $used
    | .packages[] | select(.source != null and ("\(.name) \(.version)" | IN($used[])))
    | "\(.name)|\(.version)|\(.license // "none")|\(.repository // "none")|\(.manifest_path | gsub("\\\\"; "/"))"' | tr -d '\r')
[ "$(wc -l <<<"$crates")" -eq "$(wc -l <<<"$used")" ] || { echo "Some crates have no folder." >&2 && exit 1; }

# True if the files $2... hold the texts that the SPDX expression $1 asks for: with AND each one, with
# OR any one. A licence that is not in this list counts as missing.
covers() {
    local expression=$1
    shift
    local found
    found=$(awk '
        { text = text " " tolower($0) }
        END {
            gsub(/[^a-z0-9.]+/, " ", text)
            has["MIT"] = "permission is hereby granted free of charge to any person obtaining a copy of this software"
            has["Apache-2.0"] = "apache license version 2.0"
            has["LLVM-exception"] = "llvm exceptions to the apache 2.0 license"
            has["BSD-2-Clause"] = "redistributions in binary form must reproduce the above copyright"
            has["BSD-3-Clause"] = "may be used to endorse or promote products derived from this software"
            has["ISC"] = "permission to use copy modify and or distribute this software for any purpose"
            has["Zlib"] = "altered source versions must be plainly marked as such"
            has["Unicode-3.0"] = "unicode license v3"
            has["Unlicense"] = "this is free and unencumbered software released into the public domain"
            has["OFL-1.1"] = "sil open font license version 1.1"
            has["Ubuntu-font-1.0"] = "ubuntu font licence version 1.0"
            for (id in has) if (index(text, has[id])) printf "%s ", id
        }' "$@")
    # The expression turns into 0, 1, &&, || and brackets, for example (1 || 0) && 1.
    local logic="" word words
    words=$(sed 's|/| OR |g; s|[()]| & |g' <<<"$expression")
    for word in $words; do
        case $word in
        AND | WITH) logic+=" && " ;;
        OR) logic+=" || " ;;
        "(" | ")") logic+=$word ;;
        *) if [[ " $found" == *" $word "* ]]; then logic+="1"; else logic+="0"; fi ;;
        esac
    done
    ((logic))
}

# A wrong "yes" would hide a missing text, so test the function before each use.
echo 'SIL OPEN FONT LICENSE Version 1.1' >"$texts/sample"
if ! covers '(MIT OR OFL-1.1)' "$texts/sample" || ! covers 'MIT/OFL-1.1' "$texts/sample" ||
    covers 'MIT AND OFL-1.1' "$texts/sample" || covers '(MIT OR Apache-2.0) AND OFL-1.1' "$texts/sample" ||
    covers 'Unknown-1.0' "$texts/sample" || covers none "$texts/sample"; then
    echo "The licence check in $0 is broken." >&2
    exit 1
fi

missing=0
while IFS='|' read -r name version license repository manifest; do
    folder=$(dirname "$manifest")
    files=()
    while read -r file; do
        [ -z "$file" ] || files+=("$file")
    done <<<"$(find "$folder" -type f ! -name '*.rs' \( -iname 'licen[sc]e*' -o -iname 'unlicense*' \
        -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' -o -path '*/fonts/*.txt' \))"
    # Always added, because a crate can ship the texts of its fonts and leave out its own.
    repo=$extra/$(sed -E 's|^https?://[^/]+/||; s|^([^/]+)/([^/]+).*|\1-\2|; s|\.git$||' <<<"$repository").txt
    [ ! -f "$repo" ] || files+=("$repo")
    if [ ${#files[@]} -eq 0 ] || ! covers "$license" "${files[@]}"; then
        echo "$name $version has no text for '$license'. Add it from $repository to $repo." >&2
        missing=1
        continue
    fi
    for file in "${files[@]}"; do
        # Equal texts appear once, below the names of all their crates.
        id=$(git hash-object --no-filters "$file")
        echo "$name $version" >>"$texts/$id.crates"
        cp "$file" "$texts/$id.text"
    done
done <<<"$crates"
[ "$missing" -eq 0 ] || exit 1

echo "keepwake and keepwake-tray for $target contain these crates and fonts."
for list in "$texts"/*.crates; do
    printf '\n%s\n' "================================================================================"
    sort -u "$list"
    printf '%s\n\n' "--------------------------------------------------------------------------------"
    tr -d '\r' <"${list%.crates}.text"
done
