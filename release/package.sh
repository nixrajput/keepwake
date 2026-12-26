#!/usr/bin/env bash
# Makes the installers, the Debian packages, the Homebrew formula and the Scoop manifest for the tag $1.
# target/distrib holds the archive of every target and nothing else. Needs `dist`, jq, dpkg-deb and
# readelf.
#   release-files/      every file of the GitHub release
#   package-manifests/  keepwake.rb, keepwake.json and release-notes.md
set -euo pipefail
tag=$1
built=target/distrib
fail() { echo "$1" >&2 && exit 1; }

mkdir package-manifests release-files
# The build jobs hand over archives only. Their checksums and the manifest for dist are made here,
# so that no build job can state a checksum for the archive of another one.
plan=$(dist plan --tag="$tag" --output-format=json)
archives=$(bash "$(dirname "$0")/targets.sh")
SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
export SOURCE_DATE_EPOCH
while read -r _ archive; do
    hash=$(sha256sum <"$built/$archive" | cut -d' ' -f1)
    echo "$hash *$archive" >"$built/$archive.sha256"
    plan=$(jq -e --arg archive "$archive" --arg hash "$hash" \
        'if .artifacts[$archive] then .artifacts[$archive].checksums = {sha256: $hash} else error("not in the plan") end' <<<"$plan")
    case $archive in *linux*) bash "$(dirname "$0")/deb.sh" "$built/$archive" "${tag#v}" release-files ;; esac
done <<<"$archives"
printf '%s\n' "$plan" >"$built/build-dist-manifest.json"
dist build --artifacts=global --tag="$tag" --output-format=json >dist-manifest.json
jq -er .announcement_github_body dist-manifest.json >package-manifests/release-notes.md
cat >>package-manifests/release-notes.md <<'NOTES'

[Commands for Debian, Ubuntu, Scoop and Cargo, and how to remove keepwake](https://github.com/nixrajput/keepwake/blob/main/docs/install.md)

[How to verify a download](https://github.com/nixrajput/keepwake/blob/main/docs/security.md#verify-a-release)
NOTES

# The installers write a receipt for an updater that keepwake does not have. On Windows, an
# installer with administrator rights would create the state folder with the wrong owner.
sed -i.bak 's/^    INSTALL_UPDATER=1$/    INSTALL_UPDATER=0/' "$built/keepwake-installer.sh"
# shellcheck disable=SC2016 # The names are PowerShell variables.
sed -i.bak 's/^  \$install_updater = \$true$/  $install_updater = $false/' "$built/keepwake-installer.ps1"
rm "$built"/*.bak
# shellcheck disable=SC2016
if grep -E 'INSTALL_UPDATER=1$|install_updater = \$true' "$built"/keepwake-installer.*; then
    fail "An installer still writes a receipt."
fi
# The PowerShell installer of dist checks no hash, unlike the shell one.
zip=keepwake-x86_64-pc-windows-msvc.zip
zip_hash=$(cut -d' ' -f1 "$built/$zip.sha256")
installer=$built/keepwake-installer.ps1
# shellcheck disable=SC2016
download='  Invoke-DownloadFile -client $wc -url $url -path $dir_path'
others=$(grep '"artifact_name" = ' "$installer" | grep -vF "\"$zip\"" || true)
if [ "$(grep -cxF -- "$download" "$installer")" -ne 1 ] || [ -n "$others" ]; then
    fail "The PowerShell installer changed. Correct the hash check in release/package.sh."
fi
awk -v line="$download" -v hash="$zip_hash" '
    { print }
    $0 == line {
        print "  if ((Get-FileHash -Algorithm SHA256 -LiteralPath $dir_path).Hash -ne \"" hash "\") {"
        print "    throw \"The checksum of $url is wrong. Nothing was installed.\""
        print "  }"
    }' "$installer" >"$installer.new"
mv "$installer.new" "$installer"

# Only the lid guard may create %ProgramData%\keepwake, because it sets who can write there.
if grep -i programdata "$built"/keepwake-installer.*; then
    fail "An installer uses ProgramData."
fi
[ "$(grep -c '^ *sha256 "' "$built/keepwake.rb")" -eq 4 ] ||
    fail "The formula needs a checksum for each of its 4 archives. Is an archive missing?"

mv "$built/keepwake.rb" package-manifests/
jq -n --arg version "${tag#v}" --arg zip "$zip" --arg hash "$zip_hash" '
    "https://github.com/nixrajput/keepwake" as $repo | {
        version: $version,
        description: "Keep the computer awake for a set time",
        homepage: $repo,
        license: "MIT",
        architecture: {"64bit": {url: "\($repo)/releases/download/v\($version)/\($zip)", hash: $hash}},
        bin: ["keepwake.exe", "keepwake-tray.exe"],
        shortcuts: [["keepwake-tray.exe", "keepwake"]]
    }' >package-manifests/keepwake.json
mv "$built"/*.tar.* "$built"/*.zip* "$built"/sha256.sum "$built"/keepwake-installer.* release-files/
