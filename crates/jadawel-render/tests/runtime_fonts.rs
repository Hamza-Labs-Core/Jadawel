#![cfg(not(feature = "bundled-fonts"))]

use jadawel_core::{EditSession, TextMeasurer, TextStyleSpec, Viewport};
use jadawel_render::{RenderTheme, Renderer};

#[test]
fn render_before_registration_and_retry_on_the_same_shaper() {
    let mut session = EditSession::new_blank(false);
    let text = "Hello مرحبا";
    session.set_cell_input(0, 0, 0, text).unwrap();
    let renderer = Renderer::new();
    let measure = |width| {
        renderer
            .shaper()
            .measure(text, &TextStyleSpec::default(), width)
    };
    let render = || {
        renderer
            .render_sheet_png(
                session.workbook(),
                0,
                &Viewport {
                    width: 320.0,
                    height: 120.0,
                    ..Default::default()
                },
                &RenderTheme::light(),
                1.0,
            )
            .unwrap()
    };
    for width in [None, Some(80.0)] {
        let metrics = measure(width);
        assert_eq!(metrics.width, 0.0);
        assert!(metrics.height > 0.0);
    }
    let before = render();
    assert!(before.starts_with(b"\x89PNG"));

    // CI supplies the pinned dependency's fonts without adding them to our binaries.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(dir) = std::env::var_os("JADAWEL_TEST_FONT_DIR") {
        let registry = jadawel_render::FontRegistry::default();
        // Register Carlito Regular alone first and render mixed Latin+Arabic text
        // so the shaper caches the fallback result on the same Renderer instance.
        let carlito =
            std::fs::read(std::path::Path::new(&dir).join("Carlito-Regular.ttf")).unwrap();
        registry
            .register("Carlito", 400, false, &carlito, 0)
            .unwrap();
        let latin_only = render();
        assert_ne!(before, latin_only);
        assert!(measure(None).width > 0.0);
        assert!(measure(Some(80.0)).width > 0.0);

        // Registering Noto Naskh Arabic afterwards must invalidate the cached
        // fallback shape on the same renderer without recreating it.
        let arabic = std::fs::read(std::path::Path::new(&dir).join("NotoNaskhArabic.ttf")).unwrap();
        registry
            .register("Noto Naskh Arabic", 400, false, &arabic, 0)
            .unwrap();
        let with_arabic = render();
        assert_ne!(latin_only, with_arabic);

        renderer.shaper().clear_cache();
        assert_eq!(with_arabic, render());
    }
}
