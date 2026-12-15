fn main() {
    println!("cargo:rerun-if-changed=ui/viewer.slint");
    println!("cargo:rerun-if-changed=ui/jadawel.slint");
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19));
    slint_build::compile_with_config("ui/jadawel.slint", config)
        .expect("Unable to compile ui/jadawel.slint");
}
