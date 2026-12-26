#!/bin/sh
# `dist` runs this for one target. It takes the programs and licence texts from the root of the repo.
set -eu
target=${CARGO_DIST_TARGET:?dist sets it}

# Windows has no C runtime of its own, so the programs carry it.
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"
cargo build --release --locked --target "$target" -p keepwake -p keepwake-tray

exe=
case $target in *windows*) exe=.exe ;; esac
for name in keepwake keepwake-tray; do
    cp "target/$target/release/$name$exe" "./$name$exe"
done

# Made here, so that they always belong to the programs in the same archive.
bash release/licenses.sh "$target" >THIRD-PARTY-LICENSES.txt
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" RUST-LIBRARY-LICENSES.html
