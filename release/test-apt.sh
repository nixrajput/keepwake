#!/usr/bin/env bash
# Tests the apt repository with small packages, keys that exist only during this test, and the apt-get
# of this computer in a temporary folder. Needs Debian or Ubuntu with apt-utils and gpg, and no root.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
fail() { echo "FAILED: $1" >&2 && exit 1; }

# Makes the two packages of the version $1 in the folder v$1. $2 is a part of their content.
sample() {
    for arch in amd64 arm64; do
        rm -rf root && mkdir -p root/DEBIAN root/usr/share/keepwake "v$1"
        echo "${2:-$1}" >root/usr/share/keepwake/version
        printf '%s\n' 'Package: keepwake' "Version: $1" "Architecture: $arch" 'Maintainer: Test <test@example.test>' \
            'Description: sample' >root/DEBIAN/control
        dpkg-deb --root-owner-group --build root "v$1/keepwake_$arch.deb" >/dev/null
    done
}
# Makes the repository $2 from the repository $1 and the version $3.
repo() { rm -rf "$2" && APT_KEY=$PWD/key.asc APT_SIGNING_KEY=$private bash "$here/apt-repo.sh" "$1" "$2" "v$3"/*.deb >log 2>&1; }
must() { "$@" || { cat log >&2 && fail "$*"; }; }
# $1 is a part of the message, the rest the command.
must_not() {
    local text=$1
    shift
    ! "$@" || fail "Passed by mistake: $*"
    grep -qF -- "$text" log || { cat log >&2 && fail "No '$text' from: $*"; }
}
# Prints the version that a new computer with the key $2 gets from the repository $1.
candidate() {
    rm -rf client && mkdir -p client/state/lists/partial client/cache/archives/partial client/etc
    touch client/status
    echo "deb [arch=amd64 signed-by=$PWD/$2] file://$PWD/$1 stable main" >client/etc/sources.list
    local options=(-o Dir::State="$PWD/client/state" -o Dir::State::status="$PWD/client/status" -o Dir::Cache="$PWD/client/cache"
        -o Dir::Etc::sourcelist="$PWD/client/etc/sources.list" -o Dir::Etc::sourceparts=- -o APT::Architecture=amd64
        -o APT::Architectures::=amd64 -o APT::Sandbox::User="$(id -un)" -o APT::Update::Error-Mode=any)
    apt-get "${options[@]}" update >log 2>&1 || return 1
    apt-cache "${options[@]}" policy keepwake | sed -n 's/^ *Candidate: //p'
}
check_key() { APT_KEY=$PWD/${file:-key.asc} bash "$here/check-apt-key.sh" >log 2>&1; }

private=$(APT_KEY=$PWD/key.asc bash "$here/new-apt-key.sh" 2>/dev/null)
must check_key
APT_SIGNING_KEY=$private must check_key
now=$(date +%s)
NOW=$((now + 540 * 86400)) must check_key
! grep -q warning log || fail "The warning comes too early."
NOW=$((now + 560 * 86400)) must check_key
grep -q '::warning::' log || fail "No warning before the key ends."
NOW=$((now + 740 * 86400)) must_not "not valid today" check_key
NOW=$((now - 86400)) must_not "not valid today" check_key
APT_SIGNING_KEY="" must_not "holds no private key" check_key
other=$(APT_KEY=$PWD/other.asc bash "$here/new-apt-key.sh" 2>/dev/null)
APT_SIGNING_KEY=$other must_not "does not belong" check_key
! APT_KEY=$PWD/other.asc bash "$here/new-apt-key.sh" >log 2>&1 || fail "A key was replaced without --replace."

# Makes a key with the algorithm $1 and the life $2, and adds its part $4 (public or private) to the file $3.
odd_key() {
    local home part=--export
    [ "$4" = public ] || part=--export-secret-keys
    home=$(mktemp -d -p "$tmp")
    GNUPGHOME=$home gpg --batch --quiet --passphrase '' --quick-generate-key odd "$1" sign "$2" 2>/dev/null
    GNUPGHOME=$home gpg --batch --armor "$part" >>"$3"
    GNUPGHOME=$home gpgconf --kill all
}
odd_key ed25519 2y private.asc private
file=private.asc must_not "Treat that key as leaked" check_key
odd_key ed25519 0 endless.asc public
file=endless.asc must_not "has no end date" check_key
odd_key ed25519 3y long.asc public
file=long.asc must_not "more than 2 years" check_key
odd_key rsa3072 2y rsa.asc public
file=rsa.asc must_not "not an Ed25519 key" check_key
cat key.asc other.asc >both.asc
file=both.asc must_not "must hold one key" check_key

mkdir empty
sample 1.2.0
must repo empty one 1.2.0
[ "$(candidate one key.asc)" = 1.2.0 ] || fail "apt does not offer 1.2.0."
! candidate one other.asc >/dev/null || fail "apt accepts the wrong key."
cp -R one changed
sed -i 's/^Version: 1.2.0/Version: 9.9.9/' changed/dists/stable/main/binary-amd64/Packages
gzip -9nkf changed/dists/stable/main/binary-amd64/Packages
for file in changed/dists/stable/main/binary-amd64/by-hash/SHA256/*; do cp changed/dists/stable/main/binary-amd64/Packages "$file"; done
! candidate changed key.asc >/dev/null || fail "apt accepts a changed index."
# Other tools can join the repository. apt warns every user if these names change later.
[ "$(grep -cxE '(Origin|Label): nixrajput' one/dists/stable/InRelease)" -eq 2 ] || fail "The index has the wrong names."
# The token of the repository can change its files. So users must not get the key from there.
! grep -rl "PUBLIC KEY BLOCK" one || fail "The repository offers a key."

# The next version keeps the first one.
sample 1.10.0
must repo one two 1.10.0
[ "$(candidate two key.asc)" = 1.10.0 ] || fail "apt does not offer 1.10.0."
[ "$(find two/pool -name '*.deb' | wc -l)" -eq 4 ] || fail "An old version is missing."
hash=$(sha256sum <one/dists/stable/main/binary-amd64/Packages | cut -d' ' -f1)
[ -e "two/dists/stable/main/binary-amd64/by-hash/SHA256/$hash" ] || fail "The index of the last version is missing."
# If the job runs again, also for the older version, the site and its index of the last version stay.
for version in 1.10.0 1.2.0; do
    must repo two twice $version
    [ ! -e twice ] || fail "A second run for $version makes a new index."
done
# Files that the signed index does not name. If one is wrong, the run makes the site again and says why.
# $1 is the file, $2 the command that changes it. The index of the version before must stay.
index=dists/stable/main/binary-amd64
current=$index/by-hash/SHA256/$(sha256sum <two/$index/Packages.gz | cut -d' ' -f1)
repairs() {
    rm -rf damaged && cp -R two damaged && (cd damaged && eval "$2")
    must repo damaged repaired 1.10.0
    [[ $(<log) == *"::warning::$(printf '%q' "$1") in the repository"* ]] || fail "No line in the log names $1."
    [ -e repaired ] || fail "A changed $1 stays."
    [ "$(candidate repaired key.asc)" = 1.10.0 ] || fail "The site is not valid after a change of $1."
    [ "$(cd repaired && find . -type f | LC_ALL=C sort)" = "$(cd two && find . -type f | LC_ALL=C sort)" ] || fail "The site has other files after a change of $1."
    must repo repaired again 1.10.0
    [ ! -e again ] || fail "The site is not in order after a change of $1."
}
repairs dists/stable/Release 'sed -i "s/^Suite: .*/Suite: other/" dists/stable/Release'
repairs dists/stable/Release.gpg 'cp ../one/dists/stable/Release.gpg dists/stable/'
repairs "$current" "echo other >$current"
repairs "$current" "rm $current"
repairs dists/stable/InRelease 'echo text >>dists/stable/InRelease'
repairs README.md 'echo "Take the key from here." >>README.md'
repairs nixrajput.asc 'cp ../other.asc nixrajput.asc'
repairs dists/stable/Release.gpg 'rm dists/stable/Release.gpg'
repairs index.html 'ln -s README.md index.html'
# A name with a line break must not pass as the two good names in it.
# shellcheck disable=SC2016 # repairs expands $1.
for name in $'README.md\n.nojekyll' "$index/"$'Packages\nother'; do repairs "$name" 'touch "$1"'; done

# Whoever can write to the repository must not get a signature for a file.
cp -R two more && cp v1.10.0/keepwake_amd64.deb more/pool/keepwake_99.0.0_amd64.deb
must_not "does not name" repo more refused 1.10.0
cp -R two swapped && cp v1.10.0/keepwake_amd64.deb swapped/pool/keepwake_1.2.0_amd64.deb
must_not "An old package was changed" repo swapped refused 1.10.0
must_not "An old index file was changed" repo changed refused 1.10.0
sample 1.10.0 different
must_not "A version never changes" repo two refused 1.10.0

mkdir vother && sed 's/^Package: .*/Package: other/' root/DEBIAN/control >control && mv control root/DEBIAN/
dpkg-deb --root-owner-group --build root vother/other.deb >/dev/null
must_not "is the package 'other_1.10.0_arm64'" repo two refused other

# A replaced index, or one that was removed alone, stops the job. A silent new start would hide a stolen token.
cp -R two foreign && sed -i 's/^Origin: .*/Origin: other/' foreign/dists/stable/InRelease
must_not "did not sign the index" repo foreign refused 1.10.0
cp -R two removed && rm removed/dists/stable/InRelease
must_not "did not sign the index" repo removed refused 1.10.0
[ ! -e refused/dists/stable/InRelease ] || fail "A refused repository has an index."

# Only the 5 newest versions stay, by number and not by text.
last=two
for version in 1.10.1 1.11.0 2.0.0 2.0.1; do
    sample $version
    must repo $last "to-$version" $version
    last=to-$version
done
[ "$(cd $last/pool && echo *_amd64.deb)" = "keepwake_1.10.0_amd64.deb keepwake_1.10.1_amd64.deb keepwake_1.11.0_amd64.deb keepwake_2.0.0_amd64.deb keepwake_2.0.1_amd64.deb" ] ||
    fail "The repository keeps $(ls $last/pool)"
[ "$(candidate $last key.asc)" = 2.0.1 ] || fail "apt does not offer 2.0.1."
[ "$(find $last/dists -path '*binary-amd64/by-hash/*' -type f | wc -l)" -eq 4 ] || fail "Old index files stay."

# After a change of the key, the job stops until the owner removes the old index and packages, as
# docs/releasing.md says. The repository then starts again with the new version.
cp other.asc key.asc
must_not "No secret key" repo empty refused 2.0.1
private=$other
must_not "did not sign the index" repo $last refused 2.0.1
rm -r "$last/dists" "$last/pool"
must repo $last fresh 2.0.1
[ "$(cd fresh/pool && echo *)" = "keepwake_2.0.1_amd64.deb keepwake_2.0.1_arm64.deb" ] || fail "A package without a signed index was kept."
[ "$(candidate fresh other.asc)" = 2.0.1 ] || fail "apt refuses the new key."
echo "apt takes the signed repository only, and a changed file, index or key is refused."
