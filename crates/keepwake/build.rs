//! Puts the app icon into the Windows program. `assets/make.py` makes the file.

fn main() {
    println!("cargo::rerun-if-changed=icon.res");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let folder = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it");
        println!("cargo::rustc-link-arg-bins={folder}/icon.res");
    }
}
