#!/usr/bin/env bash
# Makes the apt repository in the new folder $2: the packages $3..., and the older packages of the
# repository in the folder $1. Signs the index with $APT_SIGNING_KEY. Makes no folder $2 if
# there is nothing to change.
# Needs apt-ftparchive, dpkg-deb, gpg and gpgv. $APT_KEY is the public key, for the tests.
set -euo pipefail
old=$1
new=$2
shift 2
key=$(realpath "${APT_KEY:-$(dirname "$0")/apt-key.asc}")
# The limit of the size: the newest versions that stay in the repository.
KEEP_VERSIONS=5
: "${APT_SIGNING_KEY:?The private key is missing.}"
fail() { echo "::error::$1" >&2 && exit 1; }

GNUPGHOME=$(mktemp -d)
export GNUPGHOME
trap 'gpgconf --kill all; rm -rf "$GNUPGHOME"' EXIT
gpg --batch --dearmor <"$key" >"$GNUPGHOME/public.gpg"
verify() { gpgv --quiet --keyring "$GNUPGHOME/public.gpg" "$@"; }
hash_of() { sha256sum <"$1" | cut -d' ' -f1; }
readme() {
    cat <<'END'
# apt repository of nixrajput

The release workflow of [keepwake](https://github.com/nixrajput/keepwake) makes every file here. Do not change them by hand. The next release stops if somebody changed or added a package, or changed a `Packages` file or the signed text of `InRelease`. After most other changes, it warns and makes every file again.
[How to install keepwake](https://github.com/nixrajput/keepwake/blob/main/docs/install.md#debian-and-ubuntu). Take the key only from there, never from this repo.
END
}

# Prints each file of the old site that is missing, or that a run does not make like this. The index
# files and packages in the list $1 are checked already.
find_changes() (
    cd "$old"
    find . -path ./.git -prune -o ! -type d -printf '%P\0' | while IFS= read -r -d '' file; do
        case $file in
        # grep below would read each line of such a name as a name of its own.
        *$'\n'*) false ;;
        *) [ -f "$file" ] && [ ! -L "$file" ] ;;
        esac && case $file in
        README.md) readme | cmp -s - "$file" ;;
        .nojekyll) [ ! -s "$file" ] ;;
        # gpgv accepts text outside the signature, but apt does not.
        dists/stable/InRelease) [ "$(sed -n '1p; /^-----/p; $p' "$file")" = "$signed_lines" ] ;;
        dists/stable/Release) [ "$(<"$file")" = "$release" ] ;;
        dists/stable/Release.gpg) verify "$file" dists/stable/Release 2>/dev/null ;;
        *) grep -qxF -- "$file" "$1" || [[ $file =~ ^dists/stable/main/binary-(amd64|arm64)/by-hash/SHA256/$(hash_of "$file")$ ]] ;;
        esac || printf '%q\n' "$file"
    done
    while IFS= read -r file; do [ -e "$file" ] || echo "$file"; done <"$2"
)
signed_lines='-----BEGIN PGP SIGNED MESSAGE-----
-----BEGIN PGP SIGNED MESSAGE-----
-----BEGIN PGP SIGNATURE-----
-----END PGP SIGNATURE-----
-----END PGP SIGNATURE-----'

mkdir "$new"
mkdir "$new/pool"
for arch in amd64 arm64; do
    mkdir -p "$new/dists/stable/main/binary-$arch/by-hash/SHA256"
done

# The repository is a place where another person could add a file, and the new index would sign it.
# So an old package is taken only if the old index has a good signature and names the package.
if [ ! -e "$old/dists" ] && [ ! -e "$old/pool" ]; then
    echo "$old has no index and no packages. The new repository starts with this version."
else
    release=$(verify --output - "$old/dists/stable/InRelease" 2>/dev/null) ||
        fail "$key did not sign the index of the repository. Nothing was changed. If you did not change the key, treat the token as stolen. Follow 'The apt repository' in docs/releasing.md."
    awk '/^[^ ]/ { on = /^SHA256:/; next } on { print $1 "  " $3 }' <<<"$release" >"$GNUPGHOME/indexes"
    [ -s "$GNUPGHOME/indexes" ] || fail "The old index names no files."
    (cd "$old/dists/stable" && sha256sum --check --strict --quiet "$GNUPGHOME/indexes") || fail "An old index file was changed."
    while read -r hash name; do
        # A user can still have the InRelease of the last version, for as long as GitHub Pages caches it.
        case $name in */Packages*) cp "$old/dists/stable/$name" "$new/dists/stable/$(dirname "$name")/by-hash/SHA256/$hash" ;; esac
    done <"$GNUPGHOME/indexes"
    awk '/^Filename: / { file = $2 } /^SHA256: / { hash = $2 } /^$/ { print hash "  " file }' \
        "$old"/dists/stable/main/binary-{amd64,arm64}/Packages >"$GNUPGHOME/packages"
    (cd "$old" && sha256sum --check --strict --quiet "$GNUPGHOME/packages") || fail "An old package was changed."
    listed=$(sed 's/^[^ ]*  //' "$GNUPGHOME/packages" | LC_ALL=C sort)
    found=$(cd "$old" && find pool ! -type d | LC_ALL=C sort)
    [ "$found" = "$listed" ] || fail "The folder pool holds a file that the signed index does not name."
    cp "$old"/pool/*.deb "$new/pool/"

    { sed 's|^[^ ]*  |dists/stable/|' "$GNUPGHOME/indexes" && echo "$listed"; } >"$GNUPGHOME/checked"
    {
        printf '%s\n' .nojekyll README.md dists/stable/Release dists/stable/Release.gpg
        sed -E 's|^([^ ]*)  (.*)/[^/]*$|dists/stable/\2/by-hash/SHA256/\1|' "$GNUPGHOME/indexes"
    } >"$GNUPGHOME/needed"
    changes=$(find_changes "$GNUPGHOME/checked" "$GNUPGHOME/needed")
    if [ -n "$changes" ]; then
        echo "::warning::$(head -n 1 <<<"$changes") in the repository is not as a run makes it, so this run makes every file again. If nobody changed it on purpose, treat the token as stolen."
    fi
fi

for package in "$@"; do
    # shellcheck disable=SC2016 # dpkg-deb reads the names of the fields.
    name=$(dpkg-deb --show --showformat='${Package}_${Version}_${Architecture}' "$package")
    [[ $name =~ ^keepwake_[0-9]+\.[0-9]+\.[0-9]+_(amd64|arm64)$ ]] || fail "$package is the package '$name'."
    target=$new/pool/$name.deb
    if [ -e "$target" ] && ! cmp -s "$package" "$target"; then
        fail "The repository has another file for $name. A version never changes."
    fi
    cp "$package" "$target"
done
versions=$(cd "$new/pool" && printf '%s\n' *.deb | cut -d_ -f2 | sort -Vu)
while read -r version; do
    rm "$new"/pool/keepwake_"$version"_*.deb
done < <(head -n "-$KEEP_VERSIONS" <<<"$versions")
if [ -e "$old/pool" ] && diff -r "$old/pool" "$new/pool" >/dev/null; then
    if [ -z "$changes" ]; then
        rm -r "$new"
        echo "No file changed, so the repository stays as it is."
        exit
    fi
    # A cached InRelease of the version before still needs its index files.
    for file in "$old"/dists/stable/main/binary-{amd64,arm64}/by-hash/SHA256/*; do
        if [ -f "$file" ] && [ "$(hash_of "$file")" = "${file##*/}" ]; then cp "$file" "$new/${file#"$old/"}"; fi
    done
fi

cd "$new"
# Only SHA-256, because apt looks for a file by its strongest hash and the old files above have that one.
hashes=(-o APT::FTPArchive::MD5=false -o APT::FTPArchive::SHA1=false -o APT::FTPArchive::SHA512=false)
for arch in amd64 arm64; do
    index=dists/stable/main/binary-$arch/Packages
    apt-ftparchive "${hashes[@]}" --arch "$arch" packages pool >"$index"
    [ -s "$index" ] || fail "The repository has no package for $arch."
    gzip -9nk "$index"
done
# DoByHash also stores each index file under its hash. So an old InRelease in a cache never meets
# a new Packages file, which apt reports as "Hash Sum mismatch".
release=$(apt-ftparchive "${hashes[@]}" -o APT::FTPArchive::DoByHash=true \
    -o APT::FTPArchive::Release::Origin=nixrajput -o APT::FTPArchive::Release::Label=nixrajput \
    -o APT::FTPArchive::Release::Suite=stable -o APT::FTPArchive::Release::Codename=stable \
    -o APT::FTPArchive::Release::Components=main -o "APT::FTPArchive::Release::Architectures=amd64 arm64" \
    release dists/stable)
cd dists/stable
printf '%s\n' "$release" >Release

gpg --batch --quiet --import <<<"$APT_SIGNING_KEY"
fingerprint=$(gpg --batch --with-colons --show-keys "$key" | awk -F: '$1 == "fpr" { print $10; exit }')
# Fails if the private key does not belong to the public key.
gpg --batch --quiet --local-user "$fingerprint" --digest-algo SHA512 --output InRelease --clearsign Release
gpg --batch --quiet --local-user "$fingerprint" --digest-algo SHA512 --output Release.gpg --armor --detach-sign Release
verify InRelease
verify Release.gpg Release

cd ../..
touch .nojekyll # GitHub Pages then serves the files as they are
readme >README.md
