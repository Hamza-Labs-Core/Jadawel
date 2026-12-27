// SPDX-License-Identifier: MPL-2.0
fn main() {
    // The desktop UI is constructed on the main thread. Reserve 8 MiB for
    // generated Slint constructors on Windows, committing pages as needed.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
}
