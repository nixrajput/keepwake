#!/usr/bin/env bash
# Tests deb.sh with small sample programs. Needs Linux with dpkg-deb, readelf and a C compiler.
set -euo pipefail
deb=$(cd "$(dirname "$0")" && pwd)/deb.sh
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
export SOURCE_DATE_EPOCH=1750000000
fail() { echo "FAILED: $1" >&2 && exit 1; }

# Packs the folder sample as the archive of the target $1.
pack() {
    rm -rf "keepwake-$1" && cp -R sample "keepwake-$1"
    tar -cJf "keepwake-$1.tar.xz" "keepwake-$1"
}
must_not() {
    local text code=0
    text=$(bash "$deb" "$1" 1.2.3 refused 2>&1) || code=$?
    if [ "$code" -eq 0 ] || [[ $text != *"$2"* ]] || [ -e refused ]; then fail "'$2' was not refused: $text"; fi
}

mkdir sample
echo 'int main(void) { return 0; }' >main.c
cc -o sample/keepwake main.c -Wl,--no-as-needed -lgcc_s
cp sample/keepwake sample/keepwake-tray
for name in keepwake.desktop keepwake.png LICENSE README.md THIRD-PARTY-LICENSES.txt RUST-LIBRARY-LICENSES.html; do
    echo "$name" >"sample/$name"
done

linux=unknown-linux-gnu
expected='-rw-r--r-- ./usr/share/applications/keepwake.desktop
-rw-r--r-- ./usr/share/bash-completion/completions/keepwake
-rw-r--r-- ./usr/share/doc/keepwake/RUST-LIBRARY-LICENSES.html
-rw-r--r-- ./usr/share/doc/keepwake/THIRD-PARTY-LICENSES.txt
-rw-r--r-- ./usr/share/doc/keepwake/changelog.gz
-rw-r--r-- ./usr/share/doc/keepwake/copyright
-rw-r--r-- ./usr/share/fish/vendor_completions.d/keepwake.fish
-rw-r--r-- ./usr/share/icons/hicolor/256x256/apps/keepwake.png
-rw-r--r-- ./usr/share/zsh/vendor-completions/_keepwake
-rwxr-xr-x ./usr/bin/keepwake
-rwxr-xr-x ./usr/bin/keepwake-tray'
for pair in x86_64:amd64 aarch64:arm64; do
    pack "${pair%:*}-$linux"
    (umask 077 && bash "$deb" "keepwake-${pair%:*}-$linux.tar.xz" 1.2.3 out >/dev/null)
    package=out/keepwake_${pair#*:}.deb
    fields=$(dpkg-deb --field "$package" Package Version Architecture | tr '\n' ' ')
    [ "$fields" = "Package: keepwake Version: 1.2.3 Architecture: ${pair#*:} " ] || fail "The fields are $fields"
    depends=$(dpkg-deb --field "$package" Depends | sed -E 's/^libc6 \(>= 2(\.[0-9]+)+\)/GLIBC/')
    [ "$depends" = "GLIBC, libgcc-s1, default-logind | logind" ] || fail "The package depends on $depends"
    recommends=$(dpkg-deb --field "$package" Recommends)
    [ "$recommends" = "libvulkan1, mesa-vulkan-drivers, libwayland-client0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, libegl1, libwayland-egl1" ] ||
        fail "The package recommends $recommends"
    list=$(dpkg-deb --contents "$package")
    [ "$(awk '!/^d/ { print $1 " " $6 }' <<<"$list" | LC_ALL=C sort)" = "$expected" ] || fail "The package holds $list"
    ! awk '$2 != "root/root" || (/^d/ && $1 != "drwxr-xr-x")' <<<"$list" | grep . || fail "The lines above have a wrong owner or mode."
    [ "$(dpkg-deb --ctrl-tarfile "$package" | tar -t | LC_ALL=C sort | tr '\n' ' ')" = "./ ./control " ] || fail "The package has a script."
done
bash "$deb" "keepwake-x86_64-$linux.tar.xz" 1.2.3 again >/dev/null
cmp out/keepwake_amd64.deb again/keepwake_amd64.deb || fail "The same input gives another file."

pack aarch64-apple-darwin
must_not keepwake-aarch64-apple-darwin.tar.xz "is not an archive for Linux"
rm sample/keepwake-tray
pack "x86_64-$linux"
must_not "keepwake-x86_64-$linux.tar.xz" "no plain file 'keepwake-tray'"
ln -s /bin/sh sample/keepwake-tray
pack "x86_64-$linux"
must_not "keepwake-x86_64-$linux.tar.xz" "no plain file 'keepwake-tray'"
rm sample/keepwake-tray
echo 'int other(void) { return 0; }' | cc -shared -fPIC -Wl,-soname,libother.so.1 -o libother.so -x c -
echo 'int other(void); int main(void) { return other(); }' | cc -o sample/keepwake-tray -x c - -x none ./libother.so
pack "x86_64-$linux"
must_not "keepwake-x86_64-$linux.tar.xz" "the library 'libother.so.1'"
echo "The Debian package holds the right files, and a wrong archive is refused."
