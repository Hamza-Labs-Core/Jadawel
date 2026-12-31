fn main() {
    // The multi-window integration test relaunches its own executable and
    // creates the editor on its main thread. Match the desktop app's reserve.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg-tests=/STACK:8388608");
    }

    guide_build::embed("../../docs/guide");
    println!("cargo:rerun-if-changed=ui/text-options.slint");
    println!("cargo:rerun-if-changed=ui/what-if.slint");
    println!("cargo:rerun-if-changed=ui/editor.slint");
    println!("cargo:rerun-if-changed=ui/cleanup-dialog.slint");
    println!("cargo:rerun-if-changed=ui/editor-caption.slint");
    println!("cargo:rerun-if-changed=ui/viewer.slint");
    println!("cargo:rerun-if-changed=ui/jadawel.slint");
    println!("cargo:rerun-if-changed=ui/icons.slint");
    println!("cargo:rerun-if-changed=ui/widgets.slint");
    println!("cargo:rerun-if-changed=ui/name-manager.slint");
    println!("cargo:rerun-if-changed=ui/cell-format.slint");
    println!("cargo:rerun-if-changed=ui/style-dialog.slint");
    println!("cargo:rerun-if-changed=ui/format-pane.slint");
    println!("cargo:rerun-if-changed=ui/format-dialogs.slint");
    println!("cargo:rerun-if-changed=ui/cell-size.slint");
    println!("cargo:rerun-if-changed=ui/find-card.slint");
    println!("cargo:rerun-if-changed=ui/table-dialog.slint");
    println!("cargo:rerun-if-changed=ui/page-dialog.slint");
    println!("cargo:rerun-if-changed=ui/rules-pane.slint");
    println!("cargo:rerun-if-changed=ui/formula-help.slint");
    println!("cargo:rerun-if-changed=ui/validation-pane.slint");
    println!("cargo:rerun-if-changed=ui/entry-list.slint");
    println!("cargo:rerun-if-changed=ui/chart-pane.slint");
    println!("cargo:rerun-if-changed=ui/workbench.slint");
    println!("cargo:rerun-if-changed=ui/pivot-studio.slint");
    println!("cargo:rerun-if-changed=ui/query-studio.slint");
    println!("cargo:rerun-if-changed=ui/view-switcher.slint");
    println!("cargo:rerun-if-changed=tests/embed_host.slint");
    println!("cargo:rerun-if-changed=../../assets/logo.png");
    // The UI tests find elements in the accessibility tree with the testing backend's
    // `ElementHandle`, which only sees elements when the generated code carries Slint's
    // debug info. Debug builds always have it. Release builds have it only when
    // `SLINT_EMIT_DEBUG_INFO` is set, which is how CI runs the release tests; a release
    // build without it ships none.
    println!("cargo:rerun-if-env-changed=SLINT_EMIT_DEBUG_INFO");
    let debug_info = std::env::var_os("SLINT_EMIT_DEBUG_INFO").is_some()
        || std::env::var("PROFILE").is_ok_and(|profile| profile == "debug");
    // Lets the tests tell "the accessibility tree cannot be read in this build" from
    // "the element is not there" (see `ui_has_debug_info`).
    println!(
        "cargo:rustc-env=JADAWEL_UI_DEBUG_INFO={}",
        if debug_info { "1" } else { "0" }
    );
    // The shared Maktab chrome (title bar, tokens, UI font), imported in `.slint` as
    // `@maktab-kit/kit.slint`. The kit's build script publishes its `ui` folder here.
    let kit = std::env::var_os("DEP_MAKTAB_KIT_UI_DIR").expect("maktab-kit is a dependency");
    // For tests/cashmere.rs.
    println!(
        "cargo:rustc-env=MAKTAB_KIT_UI={}",
        std::path::Path::new(&kit).display()
    );
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_debug_info(debug_info)
        .with_library_paths(std::collections::HashMap::from([(
            "maktab-kit".to_string(),
            kit.into(),
        )]));
    // The embedding tests' host window: a `slint!` macro cannot find the kit (its
    // library path is a Cargo checkout that differs per machine), so it is compiled
    // here, next to the viewer, and the tests include it from OUT_DIR.
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    // The Slint compiler recurses through the UI, and the main thread has only 1 MiB
    // of stack on Windows, which the workbook window has outgrown.
    let host = out.join("embed_host.rs");
    std::thread::Builder::new()
        .name("slint-build".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            slint_build::compile_with_output_path("tests/embed_host.slint", host, config.clone())
                .expect("Unable to compile tests/embed_host.slint");
            slint_build::compile_with_config("ui/jadawel.slint", config)
                .expect("Unable to compile ui/jadawel.slint");
        })
        .expect("Unable to start the slint-build thread")
        .join()
        .expect("Unable to compile the Slint UI");

    // Like Nosos, expose Slint's embedded variable font to the document
    // renderer without a second include_bytes! in a separate codegen unit.
    let file = out.join("jadawel.rs");
    let source = std::fs::read_to_string(&file).unwrap();
    let resource = source
        .lines()
        .find(|line| line.contains("include_bytes") && line.contains("Alexandria-UI.ttf"))
        .expect("Slint must embed the kit's Alexandria font");
    let (declaration, bytes) = resource.split_once('=').expect("Slint font static");
    assert!(declaration.contains("static SLINT_EMBEDDED_RESOURCE_"));
    let mut source = source.replacen(resource, &format!("{declaration}= crate::ALEXANDRIA;"), 1);
    source.push_str(&format!("\nstatic ALEXANDRIA: &[u8] = {bytes}\n"));
    std::fs::write(file, source).unwrap();
}
