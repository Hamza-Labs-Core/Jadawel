// SPDX-License-Identifier: MPL-2.0
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The editor is constructed on the main thread, including when restoring
    // workbooks after an update. Reserve room for Slint's generated setup.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        println!("cargo:rustc-link-arg-tests=/STACK:8388608");
    }
}
