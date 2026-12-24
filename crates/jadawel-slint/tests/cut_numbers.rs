// SPDX-License-Identifier: MPL-2.0
//! Numbers in narrow columns: `####`, and what the window says about it.
use jadawel_core::{Cell, CellValue, EditSession, Sheet, SourceFormat, Workbook};
use jadawel_slint::{bind_editor, CellSize, JadawelEditor};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, LogicalSize, SharedString};

/// A small list. Its second column is too narrow for two of the numbers.
fn book(rtl: bool) -> EditSession {
    let mut wb = Workbook::new("a", SourceFormat::Xlsx);
    let money = {
        let mut style = wb.style(0).clone();
        style.num_fmt_id = 4; // #,##0.00
        wb.add_style(style)
    };
    let labels = [
        ["Item", "Price", "Share"],
        ["Rent", "", ""],
        ["Travel", "", ""],
        ["Equipment", "", ""],
        ["Total", "", ""],
    ];
    let arabic = [
        ["البند", "السعر", "النسبة"],
        ["الإيجار", "", ""],
        ["السفر", "", ""],
        ["المعدات", "", ""],
        ["المجموع", "", ""],
    ];
    let mut sheet = Sheet::new(if rtl { "التكاليف" } else { "Costs" });
    sheet.right_to_left = rtl;
    let labels = if rtl { arabic } else { labels };
    for (row, texts) in labels.iter().enumerate() {
        for (col, text) in texts
            .iter()
            .enumerate()
            .filter(|(_, text)| !text.is_empty())
        {
            let value = CellValue::text(*text);
            let cell = Cell {
                value,
                ..Cell::default()
            };
            sheet.set_cell(row as u32, col as u32, cell);
        }
    }
    let prices = [18_500.0, 940.0, 1_204_350.75, 1_223_790.75];
    for (row, price) in (1..).zip(prices) {
        let cell = |value, style_id| Cell {
            value: CellValue::Number(value),
            style_id,
            ..Cell::default()
        };
        sheet.set_cell(row, 1, cell(price, money));
        sheet.set_cell(row, 2, cell(price / prices[3], 0));
    }
    wb.sheets = vec![sheet];
    let mut session = EditSession::from_workbook(wb);
    session.set_col_widths(0, 1..=1, 68.).unwrap();
    session
}

fn plain(text: SharedString) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}

#[test]
fn a_cell_says_why_it_shows_hashes() {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    let pictures = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from);
    for rtl in [false, true] {
        let w = JadawelEditor::new().unwrap();
        bind_editor(&w, book(rtl), None).unwrap();
        let size = LogicalSize::new(1440., 900.);
        let window = w.window();
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
        window.set_size(size.to_physical(2.));
        window.dispatch_event(WindowEvent::Resized { size });
        w.show().unwrap();
        w.set_ui_rtl(rtl);
        w.invoke_focus_grid();

        assert!(w.invoke_navigate(1, 1, false)); // B2
        assert_eq!(w.get_narrow_note(), "", "18,500.00 fits");
        assert!(w.invoke_navigate(2, 0, false)); // B4
        let note = plain(w.get_narrow_note());
        assert!(note.contains("1,204,350.75"), "{note}");
        let command = ["Best fit columns", "ملاءمة عرض الأعمدة"][usize::from(rtl)];
        assert!(note.contains(command), "{note}");
        // The mouse says it too, in the middle of the cell.
        let at = (
            w.get_cell_x() + w.get_cell_width() / 2.,
            w.get_cell_y() + w.get_cell_height() / 2.,
        );
        assert_eq!(plain(w.invoke_chart_tip(at.0, at.1)), note);

        // No line runs through the bar with the message.
        let picture = w.window().take_snapshot().unwrap();
        let pixels = picture.as_slice();
        let column = if rtl { 560 } else { 2_300 };
        let color = |row: u32| pixels[(row * picture.width() + column) as usize];
        let middle = color(1_690);
        assert_ne!(middle, color(1_600), "the bar is there");
        assert!((1_690..1_710).all(|row| color(row) == middle));

        if let Some(dir) = &pictures {
            std::fs::create_dir_all(dir).unwrap();
            for dark in [false, true] {
                w.set_dark_theme(dark);
                let picture = w.window().take_snapshot().unwrap();
                let mut image = tiny_skia::Pixmap::new(picture.width(), picture.height()).unwrap();
                image.data_mut().copy_from_slice(picture.as_bytes());
                let language = ["en", "ar"][usize::from(rtl)];
                let page = ["light", "dark"][usize::from(dark)];
                let name = format!("cut-numbers-{language}-{page}-2x.png");
                image.save_png(dir.join(name)).unwrap();
            }
            w.set_dark_theme(false);
        }

        // The advice helps.
        assert!(w
            .global::<CellSize>()
            .invoke_apply("fit-cols".into(), "".into()));
        assert_eq!(w.get_narrow_note(), "");
        assert_eq!(w.invoke_chart_tip(at.0, at.1), "");
    }
}
