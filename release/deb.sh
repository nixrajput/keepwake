#!/usr/bin/env bash
# Makes the Debian package of the Linux archive $1 for the version $2, in the folder $3. Its name has
# no version, so that the address of the latest release is always the same.
# The programs come from the archive, the completions from the repo. Needs dpkg-deb and readelf.
# $SOURCE_DATE_EPOCH is the date in the package, so that the same input gives the same file.
set -euo pipefail
archive=$1
version=$2
folder=$3
repo=$(cd "$(dirname "$0")/.." && pwd)
: "${SOURCE_DATE_EPOCH:?Set it to the date of the commit, in seconds since 1970.}"
fail() { echo "$1" >&2 && exit 1; }
case $archive in
*-x86_64-unknown-linux-gnu.tar.xz) arch=amd64 ;;
*-aarch64-unknown-linux-gnu.tar.xz) arch=arm64 ;;
*) fail "$archive is not an archive for Linux." ;;
esac

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/files"
tar -xf "$archive" -C "$tmp/files" --strip-components 1 --no-same-owner
files=$tmp/files
root=$tmp/root
doc=$root/usr/share/doc/keepwake
programs=("$files/keepwake" "$files/keepwake-tray")
for file in "${programs[@]}" "$files"/{keepwake.desktop,keepwake.png,LICENSE,THIRD-PARTY-LICENSES.txt,RUST-LIBRARY-LICENSES.html}; do
    if [ ! -f "$file" ] || [ -L "$file" ]; then fail "$archive has no plain file '$(basename "$file")'."; fi
done

# The libraries that the programs cannot start without. The oldest system follows from glibc.
libraries=$(readelf -dW "${programs[@]}" | sed -n 's/.*(NEEDED).*\[\(.*\)\].*/\1/p' | sort -u)
depends=
while read -r library; do
    case $library in
    libc.so.6 | libm.so.6 | ld-linux-*) ;;
    libgcc_s.so.1) depends=", libgcc-s1" ;;
    *) fail "The programs need the library '$library'. Add its package to release/deb.sh." ;;
    esac
done <<<"$libraries"
glibc=$(readelf -VW "${programs[@]}" | sed -n 's/.*Name: GLIBC_\([0-9.]*\) .*/\1/p' | sort -Vu | tail -n 1)
[ -n "$glibc" ] || fail "The programs name no version of glibc."

install -Dm755 -t "$root/usr/bin" "${programs[@]}"
install -Dm644 -t "$root/usr/share/applications" "$files/keepwake.desktop"
install -Dm644 -t "$root/usr/share/icons/hicolor/256x256/apps" "$files/keepwake.png"
completions=$repo/crates/keepwake/completions
install -Dm644 "$completions/keepwake.bash" "$root/usr/share/bash-completion/completions/keepwake"
install -Dm644 "$completions/keepwake.fish" "$root/usr/share/fish/vendor_completions.d/keepwake.fish"
install -Dm644 "$completions/keepwake.zsh" "$root/usr/share/zsh/vendor-completions/_keepwake"
install -Dm644 "$files/LICENSE" "$doc/copyright"
install -Dm644 -t "$doc" "$files/THIRD-PARTY-LICENSES.txt" "$files/RUST-LIBRARY-LICENSES.html"
maintainer="Nikhil Rajput <nkr.nikhil.nkr@gmail.com>"
gzip -9n >"$doc/changelog.gz" <<END
keepwake ($version) stable; urgency=medium

  * See https://github.com/nixrajput/keepwake/releases/tag/v$version

 -- $maintainer  $(date -u -R -d "@$SOURCE_DATE_EPOCH")
END
chmod 644 "$doc/changelog.gz"

# The tray loads the libraries under Recommends when it runs. The command line works without them.
mkdir "$root/DEBIAN"
cat >"$root/DEBIAN/control" <<END
Package: keepwake
Version: $version
Architecture: $arch
Maintainer: $maintainer
Installed-Size: $(du -k --apparent-size -s "$root/usr" | cut -f1)
Depends: libc6 (>= $glibc)$depends, default-logind | logind
Recommends: libvulkan1, mesa-vulkan-drivers, libwayland-client0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, libegl1, libwayland-egl1
Section: utils
Priority: optional
Homepage: https://github.com/nixrajput/keepwake
Description: keep the computer awake for a set time
 keepwake stops the computer from going to sleep while agents, builds or
 downloads run. Every session ends: after a duration, at a time or when a
 process exits. The screen can still lock and turn off.
 .
 The package has the command line program keepwake and the tray program
 keepwake-tray.
END
find "$root" -type d -exec chmod 755 {} +
mkdir -p "$folder"
# xz, because Debian and Ubuntu differ in what they use by default.
dpkg-deb --root-owner-group -Zxz --build "$root" "$folder/keepwake_$arch.deb"
