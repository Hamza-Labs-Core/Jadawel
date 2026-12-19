//! Screenshots of the editor and the viewer, drawn by the app's own software
//! renderer without opening a window:
//!
//! `JADAWEL_SHOTS=<folder> cargo test -p jadawel-slint --test screenshots -- --ignored`
//!
//! Arabic and English, dark and light, and a tooltip on a toolbar button.
use std::{path::Path, sync::Arc, time::Duration};

use i_slint_backend_testing::{ElementHandle, ElementQuery};
use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::EditSession;
use jadawel_slint::{
    bind_editor, EditAction, JadawelController, JadawelEditor, JadawelWindow, MemoryClipboard,
};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, LogicalPosition, LogicalSize};

const WIDTH: f32 = 1440.;
const HEIGHT: f32 = 900.;

fn save(component: &impl ComponentHandle, path: &Path) {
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

    let editor = JadawelEditor::new().unwrap();
    bind_editor(&editor, EditSession::new_blank(true), None).unwrap();
    editor.window().set_size(LogicalSize::new(WIDTH, HEIGHT));
    editor.show().unwrap();
    editor.invoke_focus_grid();
    for value in ["المنطقة", "الرياض", "جدة", "1250", "980"] {
        editor.set_draft(value.into());
        editor.invoke_action(EditAction::Commit, 0);
        editor.invoke_navigate(1, 0, false);
    }
    for (name, rtl, dark) in [
        ("ar-dark", true, true),
        ("ar-light", true, false),
        ("en-dark", false, true),
        ("en-light", false, false),
    ] {
        editor.set_ui_rtl(rtl);
        editor.set_dark_theme(dark);
        save(&editor, &folder.join(format!("editor-{name}.png")));
    }
    hover(&editor, &["Bold (Ctrl+B)", "B"]);
    save(&editor, &folder.join("editor-en-light-tooltip.png"));
    editor.window().dispatch_event(WindowEvent::PointerExited);
    editor.set_ui_rtl(true);
    hover(&editor, &["تراجع (Ctrl+Z)", "تراجع"]);
    save(&editor, &folder.join("editor-ar-light-tooltip.png"));
    editor.window().dispatch_event(WindowEvent::PointerExited);
    editor.hide().unwrap();

    let mut sheet = Sheet::new("المبيعات");
    for (r, text) in ["المنطقة", "الرياض", "جدة"].iter().enumerate() {
        sheet.set_cell(r as u32, 0, cell(text));
    }
    let mut wb = Workbook::new("مبيعات.xlsx", SourceFormat::Xlsx);
    wb.sheets.push(sheet);
    let ctrl = JadawelController::with_clipboard(wb, Arc::new(MemoryClipboard::new()));
    let viewer = JadawelWindow::new().unwrap();
    ctrl.bind_window(&viewer);
    viewer.window().set_size(LogicalSize::new(WIDTH, HEIGHT));
    viewer.show().unwrap();
    for (name, rtl, dark) in [
        ("ar-dark", true, true),
        ("ar-light", true, false),
        ("en-dark", false, true),
        ("en-light", false, false),
    ] {
        viewer.set_ui_rtl(rtl);
        viewer.set_dark_theme(dark);
        save(&viewer, &folder.join(format!("viewer-{name}.png")));
    }
    hover(&viewer, &["Zoom in"]);
    save(&viewer, &folder.join("viewer-en-light-tooltip.png"));
    viewer.hide().unwrap();
}
