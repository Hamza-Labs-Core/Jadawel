//! Screenshots of the editor, drawn by the app's own software
//! renderer without opening a window:
//!
//! `JADAWEL_SHOTS=<folder> cargo test -p jadawel-slint --test screenshots -- --ignored`
//!
//! Arabic and English, dark and light, and a tooltip on a toolbar button.
#[path = "screenshots/filters.rs"]
mod filters;
#[path = "screenshots/website.rs"]
mod website;

use std::{path::Path, sync::Arc, time::Duration};

use i_slint_backend_testing::{ElementHandle, ElementQuery};
use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::EditSession;
use jadawel_slint::{bind_editor, JadawelEditor};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, LogicalPosition, LogicalSize};

const WIDTH: f32 = 1440.;
const HEIGHT: f32 = 900.;

fn save(component: &impl ComponentHandle, path: &Path) -> tiny_skia::Pixmap {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    let shot = component.window().take_snapshot().expect("snapshot");
    let bytes: Vec<u8> = shot
        .as_slice()
        .iter()
        .flat_map(|p| [p.r, p.g, p.b, 255])
        .collect();
    let size = tiny_skia::IntSize::from_wh(shot.width(), shot.height()).unwrap();
    let pixmap = tiny_skia::Pixmap::from_vec(bytes, size).unwrap();
    pixmap.save_png(path).expect("write screenshot");
    println!("{}", path.display());
    pixmap
}

/// Rest the pointer on the first visible element with one of these
/// accessible labels, for longer than the tooltip delay.
fn hover(component: &impl ComponentHandle, labels: &[&str]) {
    let wanted: Vec<String> = labels.iter().map(|l| l.to_string()).collect();
    let element: ElementHandle = ElementQuery::from_root(component)
        .match_predicate(move |e| {
            e.accessible_label()
                .is_some_and(|l| wanted.iter().any(|x| *x == l.as_str()))
                && e.size().width > 0.
        })
        .find_first()
        .unwrap_or_else(|| panic!("no control {labels:?}"));
    let (at, size) = (element.absolute_position(), element.size());
    component
        .window()
        .dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.),
        });
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(700));
}

/// Leave what a save that was cut short leaves: the file and another version.
fn interrupted(path: &Path, now: &[u8], other: &[u8]) {
    maktab_kit::store::simulate_interrupted(path, now, other).unwrap();
}

fn cell(text: &str) -> Cell {
    Cell {
        value: CellValue::Text(Arc::from(text)),
        ..Default::default()
    }
}

#[test]
#[ignore = "writes PNG files; set JADAWEL_SHOTS"]
fn screenshots() {
    let Some(folder) = std::env::var_os("JADAWEL_SHOTS") else {
        return;
    };
    let folder = Path::new(&folder);
    std::fs::create_dir_all(folder).unwrap();
    // The testing backend with the real software renderer, so the window can
    // be drawn; the clock is mocked, so the tooltip delay is exact.
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();

    let mut sheet = Sheet::new("المكتبة • Library");
    sheet.default_col_width_px = 124.;
    sheet.default_row_height_px = 30.;
    sheet.columns.entry(0).or_default().width_px = Some(185.);
    for (row, values) in [
        [
            "الفرع / Branch",
            "يناير / Jan",
            "فبراير / Feb",
            "مارس / Mar",
        ],
        ["النخيل / Palm", "1240", "1350", "1460"],
        ["الواحة / Oasis", "980", "1090", "1170"],
        ["المرفأ / Port", "760", "815", "940"],
        ["التلال / Hills", "610", "720", "860"],
        ["الوادي / Valley", "540", "690", "735"],
        ["الحديقة / Park", "890", "940", "1010"],
        ["السوق / Market", "1120", "1260", "1380"],
        ["البحيرة / Lake", "430", "540", "680"],
    ]
    .into_iter()
    .enumerate()
    {
        for (column, value) in values.into_iter().enumerate() {
            let mut c = cell(value);
            if row == 0 {
                c.style_id = 1;
            } else if column > 0 {
                c.value = CellValue::Number(value.parse().unwrap());
            }
            sheet.set_cell(row as u32, column as u32, c);
        }
    }
    let mut wb = Workbook::new("Library visits.xlsx", SourceFormat::Xlsx);
    let mut header = wb.styles[0].clone();
    header.font.bold = true;
    wb.styles.push(header);
    wb.sheets.push(sheet);
    let editor = JadawelEditor::new().unwrap();
    bind_editor(&editor, EditSession::from_workbook(wb.clone()), None).unwrap();
    maktab_kit::settings::start_in(None, Default::default());
    jadawel_slint::shared::install(&editor);
    editor.window().set_size(LogicalSize::new(WIDTH, HEIGHT));
    editor.show().unwrap();
    editor.invoke_focus_grid();
    for (name, rtl, dark) in [
        ("ar-dark", true, true),
        ("ar-light", true, false),
        ("en-dark", false, true),
        ("en-light", false, false),
    ] {
        editor.set_ui_rtl(rtl);
        editor.set_dark_theme(dark);
        save(&editor, &folder.join(format!("library-{name}.png")));
        if dark {
            let shot = editor.window().take_snapshot().unwrap();
            let paper = shot
                .as_bytes()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[..3] == [57, 58, 60])
                .count();
            assert!(paper > 100_000, "expected a Graphite canvas");
        } else {
            let tokens = editor.global::<jadawel_slint::Tokens>();
            // Document windows have readable colours of their own for the app's
            // accent. With the Kit's accent, nothing at all may differ.
            let accent = tokens.get_accent();
            tokens.set_accent(slint::Color::from_rgb_u8(0x6d, 0x8e, 0xf0));
            let actual = editor.window().take_snapshot().unwrap();
            assert_eq!((actual.width(), actual.height()), (1440, 900));
            tokens.set_document_chrome(false);
            let baseline = editor.window().take_snapshot().unwrap();
            assert!(actual.as_bytes() == baseline.as_bytes());
            tokens.set_document_chrome(true);
            tokens.set_accent(accent);
        }
    }
    // Use the actual editor export callbacks on the same open document.
    for extension in ["xlsx", "csv"] {
        let mut outputs = Vec::new();
        for dark in [true, false] {
            editor.set_dark_theme(dark);
            let path = folder.join(format!("proof-{}-{dark}.{extension}", std::process::id()));
            editor.set_parameter(path.to_string_lossy().as_ref().into());
            assert!(editor.invoke_action(jadawel_slint::EditAction::Export, 0));
            outputs.push(std::fs::read(&path).unwrap());
            std::fs::remove_file(path).unwrap();
        }
        assert!(
            outputs[0] == outputs[1],
            "{extension} changed with the theme"
        );
    }
    // The format of the headings, for the next cells.
    for (name, rtl, dark) in [("en-light", false, false), ("ar-dark", true, true)] {
        editor.set_ui_rtl(rtl);
        editor.set_dark_theme(dark);
        assert!(editor.invoke_use_brush("".into()));
        save(&editor, &folder.join(format!("copy-format-{name}.png")));
        assert!(editor.invoke_use_brush("stop".into()));
        editor.invoke_open_name_box();
        save(&editor, &folder.join(format!("name-box-{name}.png")));
        editor.invoke_focus_grid();
        let places = editor.global::<jadawel_slint::Places>();
        assert!(places.invoke_go("B2:B4,D2:D4,A7".into()));
        save(&editor, &folder.join(format!("several-areas-{name}.png")));
        assert!(places.invoke_go("A1".into()));
        assert!(places.invoke_special("constants".into()));
        save(&editor, &folder.join(format!("special-cells-{name}.png")));
        assert!(places.invoke_go("A1".into()));
        // A copy with a color, and the first sheet with another one.
        let tools = editor.global::<jadawel_slint::SheetTools>();
        assert!(tools.invoke_run("color".into(), "#047857".into()));
        assert!(tools.invoke_run("duplicate".into(), "".into()));
        assert!(tools.invoke_run("color".into(), "#b45309".into()));
        save(&editor, &folder.join(format!("sheets-{name}.png")));
        editor.invoke_run_command(94);
        save(&editor, &folder.join(format!("sheet-color-{name}.png")));
        editor.invoke_dismiss();
        for _ in 0..3 {
            assert!(editor.invoke_action(jadawel_slint::EditAction::Undo, 0));
        }
    }
    editor.set_ui_rtl(false);
    editor.set_dark_theme(false);
    hover(&editor, &["Bold", "B"]);
    save(&editor, &folder.join("editor-en-light-tooltip.png"));
    editor.window().dispatch_event(WindowEvent::PointerExited);
    editor.set_ui_rtl(true);
    hover(&editor, &["تراجع", "تراجع"]);
    save(&editor, &folder.join("editor-ar-light-tooltip.png"));
    editor.window().dispatch_event(WindowEvent::PointerExited);
    editor.set_update_phase(jadawel_slint::UpdatePhase::Waiting);
    editor.set_update_busy(true);
    editor.set_update_cancellable(true);
    for (name, rtl, dark, message) in [
        ("en-light", false, false, "Save your changes to continue."),
        ("ar-dark", true, true, "احفظ تغييراتك للمتابعة."),
    ] {
        editor.set_ui_rtl(rtl);
        editor.set_dark_theme(dark);
        editor.set_update_message(message.into());
        editor.invoke_ask_update(true);
        save(&editor, &folder.join(format!("update-question-{name}.png")));
        editor.invoke_ask_update(false);
    }
    editor.set_update_phase(jadawel_slint::UpdatePhase::Idle);
    // The two questions of a save, over the document.
    let window = editor.window();
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
    let size = LogicalSize::new(1200., 760.);
    window.set_size(size.to_physical(2.));
    window.dispatch_event(WindowEvent::Resized { size });
    for (rtl, lost) in [
        (
            true,
            "سيؤدي استبدال الملف إلى فقدان ما يلي منه:\n• الملاحظات والتعليقات: \u{2068}الزيارات\u{2069}\n• الألوان والأيقونات حسب القواعد (التنسيق الشرطي): \u{2068}الزيارات\u{2069}، \u{2068}الفروع\u{2069}",
        ),
        (
            false,
            "Replacing the file will remove this from it:\n• Notes and comments: \u{2068}Visits\u{2069}\n• Colors and icons by rule (conditional formatting): \u{2068}Visits\u{2069}, \u{2068}Branches\u{2069}",
        ),
    ] {
        editor.set_ui_rtl(rtl);
        for dark in [true, false] {
            editor.set_dark_theme(dark);
            let name = |kind: &str| {
                let language = if rtl { "ar" } else { "en" };
                let theme = if dark { "dark" } else { "light" };
                folder.join(format!("save-{kind}-{language}-{theme}-2x.png"))
            };
            editor.set_save_warning(lost.into());
            editor.invoke_focus_grid();
            save(&editor, &name("replace"));
            editor.set_save_warning("".into());
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("Library visits.xlsx");
            interrupted(&path, b"now", b"before");
            let document = maktab_kit::store::Document::from_input(&path, b"now".to_vec());
            let found = document.take_recovery(rtl).unwrap();
            editor.invoke_offer_recovered(found.message(rtl).into());
            save(&editor, &name("recovered"));
            editor.window().dispatch_event(WindowEvent::KeyPressed {
                text: slint::platform::Key::Escape.into(),
            });
            assert!(editor.get_save_warning().is_empty());
        }
    }
    editor.hide().unwrap();

    filters::capture(folder);
    website::capture(folder);
}
