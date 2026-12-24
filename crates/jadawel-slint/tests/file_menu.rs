//! Pictures for the review, at twice the size: the File menu, the recent files in
//! the command field, and the question about a file that is gone.
use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
use jadawel_core::EditSession;
use jadawel_slint::{bind_editor, JadawelEditor, PaletteItem, RecentFile, RecentFiles};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, LogicalSize, Model, ModelRc, SharedString, VecModel};

/// Six files in two folders, the first one pinned. No path of this computer
/// gets into a picture.
fn list_files(w: &JadawelEditor, arabic: bool) {
    let (names, folders) = if arabic {
        (
            [
                "خطة المبيعات.xlsx",
                "ميزانية الفروع.xlsx",
                "تقرير الربع الثالث.xlsx",
                "خطة التوظيف.xlsx",
                "أسعار الموردين.csv",
                "جرد المستودع.ods",
            ],
            ["المبيعات", "التقارير"],
        )
    } else {
        (
            [
                "Sales plan.xlsx",
                "Branch budget.xlsx",
                "Third quarter report.xlsx",
                "Hiring plan.xlsx",
                "Supplier prices.csv",
                "Warehouse stock.ods",
            ],
            ["Sales", "Reports"],
        )
    };
    let rows: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| RecentFile {
            name: (*name).into(),
            folder: format!("/home/me/{}", folders[i % 2]).into(),
            pinned: i == 0,
            gone: false,
            opening: false,
        })
        .collect();
    let recent = w.global::<RecentFiles>();
    recent.set_files(ModelRc::new(VecModel::from(rows.clone())));
    // The rows as the Kit writes them.
    recent.on_commands(move |commands, query, first| {
        let found = (first..).zip(&rows).filter(|(_, row)| {
            maktab_kit::commands::matches(&query, &[row.name.as_str(), row.folder.as_str()])
        });
        let files = found.map(|(id, row)| {
            let text = maktab_kit::recent::Row {
                name: row.name.to_string(),
                folder: row.folder.to_string(),
                pinned: row.pinned,
                gone: row.gone,
                opening: row.opening,
            }
            .line();
            PaletteItem {
                id,
                ar: format!("فتح {text}").into(),
                en: format!("Open {text}").into(),
                keys: "".into(),
            }
        });
        ModelRc::new(VecModel::from_iter(commands.iter().chain(files)))
    });
}

fn window(rtl: bool, dark: bool) -> JadawelEditor {
    let rows = if rtl {
        [
            ["الفرع", "الربع الأول"],
            ["النخيل", "1240"],
            ["الواحة", "980"],
        ]
    } else {
        [
            ["Branch", "First quarter"],
            ["Palm", "1240"],
            ["Oasis", "980"],
        ]
    };
    let mut session = EditSession::new_blank(rtl);
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            session
                .set_cell_input(0, r as u32 + 1, c as u32 + 1, text)
                .unwrap();
        }
    }
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, session, None).unwrap();
    w.show().unwrap();
    w.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
    // The test adapter takes the physical size, and the logical one apart.
    let size = LogicalSize::new(1440., 900.);
    w.window().set_size(size.to_physical(2.));
    w.window().dispatch_event(WindowEvent::Resized { size });
    w.set_ui_rtl(rtl);
    w.set_dark_theme(dark);
    w.invoke_focus_grid();
    list_files(&w, rtl);
    w
}

#[test]
fn pictures_of_the_file_menu() {
    let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    // The testing backend with the renderer of the app, which can draw.
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    for (name, rtl, dark) in [
        ("ar-dark", true, true),
        ("ar-light", true, false),
        ("en-dark", false, true),
        ("en-light", false, false),
    ] {
        // A window for each, so that nothing of one stays in the next.
        for state in ["file-menu", "recent-search", "missing-file"] {
            let w = window(rtl, dark);
            match state {
                "file-menu" => {
                    let file = if rtl { "ملف" } else { "File" };
                    ElementHandle::find_by_accessible_label(&w, file)
                        .next()
                        .expect("the File button")
                        .invoke_accessible_default_action();
                }
                "recent-search" => {
                    w.invoke_open_palette();
                    let text: SharedString = if rtl { "خطة" } else { "plan" }.into();
                    let window = w.window();
                    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                    window.dispatch_event(WindowEvent::KeyReleased { text });
                }
                _ => {
                    let recent = w.global::<RecentFiles>();
                    let gone = recent.get_files().row_data(1).unwrap();
                    recent.set_missing(gone.name);
                }
            }
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(1));
            w.invoke_redraw(0., 0.);
            let picture = w.window().take_snapshot().unwrap();
            let mut pixmap = tiny_skia::Pixmap::new(picture.width(), picture.height()).unwrap();
            pixmap.data_mut().copy_from_slice(picture.as_bytes());
            pixmap
                .save_png(dir.join(format!("{state}-{name}-2x.png")))
                .unwrap();
        }
    }
}
