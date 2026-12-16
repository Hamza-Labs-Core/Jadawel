fn main() {
    println!("cargo:rerun-if-changed=ui/viewer.slint");
    println!("cargo:rerun-if-changed=ui/jadawel.slint");
    // The UI tests find elements in the accessibility tree with the testing backend's
    // `ElementHandle`, which only sees elements when the generated code carries Slint's
    // debug info. Debug builds always have it. Release builds have it only when
    // `SLINT_EMIT_DEBUG_INFO` is set, which is how CI runs the release tests; a release
    // build without it ships none.
    println!("cargo:rerun-if-env-changed=SLINT_EMIT_DEBUG_INFO");
    let debug_info = std::env::var_os("SLINT_EMIT_DEBUG_INFO").is_some()
        || std::env::var("PROFILE").is_ok_and(|profile| profile == "debug");
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_debug_info(debug_info);
    slint_build::compile_with_config("ui/jadawel.slint", config)
        .expect("Unable to compile ui/jadawel.slint");
}
