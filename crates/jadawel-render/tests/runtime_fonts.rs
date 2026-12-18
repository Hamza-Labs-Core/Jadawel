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
        for (family, file) in [
            ("Carlito", "Carlito-Regular.ttf"),
            ("Noto Naskh Arabic", "NotoNaskhArabic.ttf"),
        ] {
            let bytes = std::fs::read(std::path::Path::new(&dir).join(file)).unwrap();
            registry.register(family, 400, false, &bytes, 0).unwrap();
        }
        assert!(measure(None).width > 0.0);
        assert!(measure(Some(80.0)).width > 0.0);
        assert_ne!(before, render());
    }
}
