// SPDX-License-Identifier: MPL-2.0
//! Printing and "Save as PDF" from the editor. The printers only take notes.
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jadawel_core::model::{FreezePanes, MergedRange, SourceFormat, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use jadawel_core::rules::SheetRules;
use jadawel_core::{
    write_xlsx, Cell, CellValue, EditSession, GridLayout, Sheet, Viewport, Workbook,
};
use jadawel_render::{RenderTheme, Renderer};
use jadawel_slint::print::{to_pdf, Desktop, Paper};
use jadawel_slint::{
    bind_editor_with_desktop, demo_workbook, ClipboardProvider, EditAction, JadawelEditor,
    PrintState,
};
use maktab_kit::files::{self, Answer};
use maktab_kit::print::{
    preview::Preview,
    session::Printers,
    setup::{Margins, Orientation, Paper as Sized, Scale},
    system::{JobOptions, Printer},
    Cancel, Error, Printout, Result, Setup, Source,
};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize};

fn build(paper: &Paper, setup: &Setup) -> Printout {
    paper.build(setup, &Cancel::default()).unwrap()
}

fn first(paper: &Paper) -> Setup {
    paper.config(false).setup
}

/// A sheet of this many rows and columns under a row of headings.
fn ledger(rows: u32, cols: u32, rtl: bool) -> Workbook {
    let mut sheet = Sheet::new(if rtl { "الدفتر" } else { "Ledger" });
    sheet.right_to_left = rtl;
    for r in 0..rows {
        for c in 0..cols {
            let value = if r > 0 {
                CellValue::Number(f64::from(r * 100 + c))
            } else if rtl {
                CellValue::Text(format!("عمود {}", c + 1).into())
            } else {
                CellValue::Text(format!("Heading {}", c + 1).into())
            };
            let cell = Cell {
                value,
                ..Cell::default()
            };
            sheet.set_cell(r, c, cell);
        }
    }
    let mut book = Workbook::new("Ledger", SourceFormat::Xlsx);
    book.sheets.push(sheet);
    book
}

/// A sheet whose rules color its cells and draw bars and icons.
fn ruled(rtl: bool) -> Workbook {
    let points = |values: &[u32]| -> String {
        let point = |v: &u32| format!(r#"<cfvo type="percent" val="{v}"/>"#);
        values.iter().map(point).collect()
    };
    let icons = |set: &str, values: &[u32]| {
        format!(
            r#"type="iconSet"><iconSet iconSet="{set}">{}</iconSet>"#,
            points(values)
        )
    };
    let ends = r#"<cfvo type="min"/><cfvo type="max"/>"#;
    let rules = [
        format!(r#"type="dataBar"><dataBar>{ends}<color rgb="FF1F5FA8"/></dataBar>"#),
        format!(
            r#"type="colorScale"><colorScale>{ends}<color rgb="FFFFFFFF"/><color rgb="FF1E7B45"/></colorScale>"#
        ),
        icons("3Arrows", &[0, 33, 67]),
        icons("3Flags", &[0, 33, 67]),
        icons("5Quarters", &[0, 20, 40, 60, 80]),
        icons("3Symbols", &[0, 33, 67]),
        icons("5Rating", &[0, 20, 40, 60, 80]),
    ];
    let rules = rules.iter().enumerate().map(|(i, rule)| {
        let col = char::from(b'A' + i as u8);
        format!(
            r#"<conditionalFormatting sqref="{col}2:{col}12"><cfRule priority="{}" {rule}</cfRule></conditionalFormatting>"#,
            i + 1
        )
    });
    let rules: String = rules.collect();

    let plain = write_xlsx(&ledger(12, 7, rtl)).unwrap();
    let mut old = zip::ZipArchive::new(Cursor::new(plain)).unwrap();
    let mut new = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..old.len() {
        let mut part = old.by_index(index).unwrap();
        let name = part.name().unwrap().into_owned();
        let mut data = Vec::new();
        part.read_to_end(&mut data).unwrap();
        if name == "xl/worksheets/sheet1.xml" {
            let text = String::from_utf8(data).unwrap();
            assert_eq!(text.matches("</sheetData>").count(), 1);
            let with = format!("</sheetData>{rules}");
            data = text.replace("</sheetData>", &with).into_bytes();
        }
        new.start_file(&*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        new.write_all(&data).unwrap();
    }
    let bytes = new.finish().unwrap().into_inner();
    let session = EditSession::open(&bytes, Some("rules.xlsx"), &Default::default()).unwrap();
    session.workbook().clone()
}

/// Keeps the file for other PDF readers, with the text they must find.
fn keep(name: &str, job: &Printout, pages: &[Vec<String>]) {
    let Some(folder) = std::env::var_os("JADAWEL_PRINT_OUT") else {
        return;
    };
    let folder = PathBuf::from(folder);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(name).with_extension("pdf"), &job.pdf).unwrap();
    let pages: Vec<String> = pages.iter().map(|lines| lines.join("\n")).collect();
    std::fs::write(
        folder.join(name).with_extension("txt"),
        pages.join("\n\u{c}\n"),
    )
    .unwrap();
}

/// At its real size a sheet is on paper what it is on screen: cells, colours,
/// borders, charts and text, from the right in Arabic.
#[test]
fn a_page_is_the_sheet_on_screen() {
    same_as_on_screen("demo", demo_workbook());
}

/// So are the colors, bars and icons of formatting rules.
#[test]
fn rules_are_printed() {
    for (name, rtl) in [("rules-en", false), ("rules-ar", true)] {
        let book = ruled(rtl);
        assert!(SheetRules::for_sheet(&book, 0, None, None).is_some());
        same_as_on_screen(name, book);
    }
}

fn same_as_on_screen(name: &str, mut book: Workbook) {
    for sheet in &mut book.sheets {
        sheet.freeze_panes = FreezePanes::default();
        sheet.show_gridlines = false;
    }
    let renderer = Renderer::new();
    for index in 0..book.sheets.len() {
        let paper = Paper::new(book.clone(), index, Vec::new(), "Demo");
        let mut setup = first(&paper);
        setup.scale = Scale::Actual;
        setup.paper = Sized::A3;
        setup.orientation = Orientation::Landscape;
        setup.margins = Margins::None;
        setup.options.insert("repeat", 0);
        let job = build(&paper, &setup);
        let pdf = Preview::open(Arc::new(job.pdf.clone())).unwrap();
        let printed = pdf.page(0, 96. / 72., &Cancel::default()).unwrap();

        let sheet = &book.sheets[index];
        let mut grid = GridLayout::for_editor(sheet);
        grid.set_rules(SheetRules::for_sheet(&book, index, None, None));
        // The same columns from the same edge of the paper.
        let paper_width = f64::from(job.sheets[0].0) / 0.75;
        let cols = grid.col_at_x(paper_width.min(grid.col_offset(sheet.extent_cols())) - 1.);
        let end = (0..=cols + 1)
            .map(|c| grid.col_offset(c))
            .filter(|&x| x <= paper_width)
            .fold(0., f64::max);
        let view = Viewport {
            width: end as f32,
            height: 700.,
            show_headers: false,
            selection: None,
            ..Viewport::default()
        };
        let list = grid.build_display_list(&book, sheet, &view, renderer.shaper());
        let shown = renderer.render(&list, &RenderTheme::light(), 1.);
        // Only down to the last row the paper shows.
        let bottom = grid.row_offset(sheet.max_row + 1).min(690.) as u32;
        let right = printed.width;
        let mut far = 0;
        let (w, h) = (shown.width(), bottom.min(printed.height));
        assert!(w > 200 && h > 100, "sheet {index}: {w} by {h}");
        for y in 2..h - 2 {
            for x in 2..w - 2 {
                let at = |x: u32, y: u32| {
                    // A sheet from right to left ends at the right of both.
                    let x = if sheet.right_to_left {
                        (x + right).saturating_sub(w)
                    } else {
                        x
                    };
                    let i = ((y * printed.width + x.min(right - 1)) * 4) as usize;
                    printed.rgba[i..i + 3]
                        .iter()
                        .map(|&v| i32::from(v))
                        .sum::<i32>()
                };
                let here = shown.pixel(x, y).unwrap();
                let here = i32::from(here.red()) + i32::from(here.green()) + i32::from(here.blue());
                let near = (y - 2..=y + 2)
                    .flat_map(|y| (x - 2..=x + 2).map(move |x| (x, y)))
                    .map(|(x, y)| (at(x, y) - here).abs())
                    .min()
                    .unwrap();
                far += u32::from(near > 200);
            }
        }
        assert!(
            far * 200 < w * h,
            "sheet {index}: {far} pixels of {}",
            w * h
        );
        keep(&format!("{name}-{index}"), &job, &[]);
    }
}

#[test]
fn pages_follow_the_choices() {
    for rtl in [false, true] {
        let book = ledger(120, 14, rtl);
        let paper = Paper::new(book.clone(), 0, Vec::new(), "Ledger");
        let mut setup = first(&paper);
        setup.orientation = Orientation::Portrait;
        // All columns on each page.
        assert_eq!(setup.scale, Scale::Width);
        let wide = build(&paper, &setup);
        assert!(!wide.partial);
        assert_eq!(wide.sheets.len(), 3);
        // At its real size the columns go on over more pages.
        setup.scale = Scale::Actual;
        let actual = build(&paper, &setup);
        assert!(actual.sheets.len() > wide.sheets.len());
        assert_eq!(actual.sheets.len() % 2, 0);
        setup.scale = Scale::Fit;
        assert_eq!(build(&paper, &setup).sheets.len(), 1);

        // The headings are on every page.
        setup.scale = Scale::Width;
        setup.options.insert("repeat", 1);
        setup.options.insert("names", 1);
        setup.options.insert("gridlines", 1);
        let job = build(&paper, &setup);
        let headings: Vec<String> = (0..14)
            .map(|c| book.sheets[0].formatted_cell_text(0, c, &book))
            .collect();
        let mut pages = vec![headings; job.sheets.len()];
        pages[0].push(book.sheets[0].formatted_cell_text(1, 13, &book));
        let last = pages.len() - 1;
        pages[last].push(book.sheets[0].formatted_cell_text(119, 0, &book));
        keep(if rtl { "ledger-ar" } else { "ledger-en" }, &job, &pages);

        // Only what is selected.
        let selection = MergedRange::clamped(3, 1, 8, 2);
        let paper = Paper::new(book.clone(), 0, vec![selection], "Ledger");
        let mut setup = first(&paper);
        setup.options.insert("what", 1);
        assert_eq!(build(&paper, &setup).sheets.len(), 1);
        setup.pages = "2".into();
        let cancel = Cancel::default();
        assert_eq!(paper.build(&setup, &cancel), Err(Error::NoPages));
        cancel.cancel();
        setup.pages.clear();
        assert_eq!(paper.build(&setup, &cancel), Err(Error::Cancelled));

        // Each selected area starts a page.
        let areas = vec![selection, MergedRange::clamped(20, 3, 21, 3)];
        let paper = Paper::new(book, 0, areas, "Ledger");
        let mut setup = first(&paper);
        setup.options.insert("what", 1);
        assert_eq!(build(&paper, &setup).sheets.len(), 2);
    }
}

/// What is in a hidden row or column leaves no trace on paper, and an area
/// with nothing else has no page.
#[test]
fn hidden_rows_and_columns_are_not_printed() {
    for rtl in [false, true] {
        let pages = |secret: &str| {
            let mut book = ledger(12, 5, rtl);
            let sheet = &mut book.sheets[0];
            for (row, col) in [(4, 1), (7, 0), (2, 3)] {
                let cell = Cell {
                    value: CellValue::Text(secret.into()),
                    ..Cell::default()
                };
                sheet.set_cell(row, col, cell);
            }
            // By hand, by a filter, and a column.
            sheet.rows.entry(4).or_default().hidden = true;
            sheet.hidden_row_ranges.push((7, 8));
            sheet.columns.entry(3).or_default().hidden = true;
            let areas = vec![
                MergedRange::clamped(0, 0, 11, 4),
                MergedRange::clamped(7, 0, 8, 4),
                MergedRange::clamped(0, 3, 11, 3),
            ];
            let paper = Paper::new(book, 0, areas, "Ledger");
            let mut setup = first(&paper);
            setup.options.insert("names", 1);
            let sheet = build(&paper, &setup);
            setup.options.insert("what", 1);
            let selection = build(&paper, &setup);
            assert_eq!((sheet.sheets.len(), selection.sheets.len()), (1, 1));
            [sheet, selection].map(|job| {
                let pdf = Preview::open(Arc::new(job.pdf)).unwrap();
                pdf.page(0, 1., &Cancel::default()).unwrap().rgba
            })
        };
        assert!(pages("Secret") == pages("Other words"), "rtl {rtl}");
    }
}

/// A hidden sheet is no part of the printed workbook, and a copy of a sheet has
/// its print area.
#[test]
fn hidden_sheets_are_not_printed_and_copies_are() {
    let mut session = EditSession::from_workbook(ledger(120, 3, false));
    let area = [MergedRange::clamped(0, 0, 4, 2)];
    session.set_print_area(0, &area).unwrap();
    assert_eq!(session.duplicate_sheet(0).unwrap(), 1);
    let book = |session: &EditSession| session.workbook().clone();
    let pages = |book, sheet| to_pdf(book, sheet, "Ledger").unwrap().sheets.len();
    assert_eq!(pages(book(&session), Some(1)), 1);
    assert_eq!(pages(book(&session), None), 2);
    session.set_print_area(0, &[]).unwrap();
    let whole = pages(book(&session), Some(0));
    assert!(whole > 1);
    assert_eq!(pages(book(&session), None), whole + 1);
    // The other one alone is all that is left of the workbook.
    session.hide_sheet(0).unwrap();
    assert_eq!(pages(book(&session), None), 1);
    let third = session.duplicate_sheet(1).unwrap();
    assert_eq!(pages(book(&session), None), 2);
    session.hide_sheet(third).unwrap();
    assert_eq!(pages(book(&session), None), 1);
}

/// A sheet from right to left starts at the right margin, the other at the left.
#[test]
fn a_sheet_starts_on_its_own_side() {
    for rtl in [false, true] {
        let paper = Paper::new(ledger(4, 2, rtl), 0, Vec::new(), "Ledger");
        let job = build(&paper, &first(&paper));
        let pdf = Preview::open(Arc::new(job.pdf)).unwrap();
        let page = pdf.page(0, 1., &Cancel::default()).unwrap();
        let ink = |columns: std::ops::Range<u32>| {
            columns
                .flat_map(|x| (0..page.height).map(move |y| (x, y)))
                .filter(|(x, y)| page.rgba[((y * page.width + x) * 4) as usize] < 128)
                .count()
        };
        let (left, right) = (ink(0..page.width / 2), ink(page.width / 2..page.width));
        assert_eq!(rtl, right > left, "{left} {right}");
        assert_eq!(left.min(right), 0);
    }
}

#[test]
fn empty_and_strange_sheets_print() {
    let mut book = ledger(3, 3, false);
    book.sheets.push(Sheet::new("Empty"));
    let paper = Paper::new(book.clone(), 1, Vec::new(), "Empty");
    assert_eq!(build(&paper, &first(&paper)).sheets.len(), 1);

    // One row far higher than a page, one hidden, one merged over pages.
    let mut session = EditSession::from_workbook(book);
    session.set_row_height(0, 1, 400.).unwrap();
    session.set_row_height(0, 2, 0.).unwrap();
    session.merge_cells(0, 3, 0, 90, 2).unwrap();
    session.set_cell_input(0, 3, 0, "Tall").unwrap();
    let paper = Paper::new(session.workbook().clone(), 0, Vec::new(), "Strange");
    for scale in [
        Scale::Fit,
        Scale::Width,
        Scale::Percent(400),
        Scale::Percent(10),
    ] {
        for margins in Margins::ALL {
            let setup = Setup {
                scale,
                margins,
                paper: Sized::A5,
                ..first(&paper)
            };
            assert!(!build(&paper, &setup).sheets.is_empty());
        }
    }

    // A forgotten cell in the last corner is not worth millions of pages.
    session
        .set_cell_input(0, MAX_EXCEL_ROWS - 1, MAX_EXCEL_COLS - 1, "x")
        .unwrap();
    let paper = Paper::new(session.workbook().clone(), 0, Vec::new(), "Far");
    let result = paper.build(&first(&paper), &Cancel::default());
    assert_eq!(result.err(), Some(Error::TooManyPages));
}

static JOBS: Mutex<Vec<(usize, JobOptions)>> = Mutex::new(vec![]);
struct Notes;
impl Printers for Notes {
    fn list(&self) -> Result<Vec<Printer>> {
        Ok(vec![Printer {
            name: "Office".into(),
            title: "Office".into(),
            default: true,
            duplex: true,
            color: true,
        }])
    }
    fn print(&self, job: &Printout, options: &JobOptions, _: &Cancel) -> Result<()> {
        JOBS.lock()
            .unwrap()
            .push((job.sheets.len(), options.clone()));
        Ok(())
    }
}

struct NoClipboard;
impl ClipboardProvider for NoClipboard {
    fn set_text(&self, _: &str) -> std::result::Result<(), String> {
        Ok(())
    }
}

fn saved_to() -> PathBuf {
    std::env::temp_dir().join(format!("jadawel-print-{}.pdf", std::process::id()))
}

fn ctrl_p(ui: &JadawelEditor) {
    let send = |event| ui.window().dispatch_event(event);
    send(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    send(WindowEvent::KeyPressed { text: "p".into() });
    send(WindowEvent::KeyReleased { text: "p".into() });
    send(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
}

fn wait(ui: &JadawelEditor, ready: impl Fn(&PrintState<'_>) -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    let state = ui.global::<PrintState>();
    loop {
        // The panel comes with the next turn of the event loop.
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(5));
        state.invoke_refresh();
        if ready(&state) {
            return;
        }
        assert!(Instant::now() < end, "never ready");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn ctrl_p_prints_and_saves() {
    i_slint_backend_testing::init_no_event_loop();
    files::stand_in_save(|save| {
        assert_eq!(save.name, "Ledger.pdf");
        assert_eq!(save.title, "Save as PDF");
        Answer::Files(vec![saved_to()])
    });
    let ui = JadawelEditor::new().unwrap();
    let desktop = Desktop {
        printers: || Arc::new(Notes),
    };
    let session = EditSession::from_workbook(ledger(5, 3, false));
    let source = Some(Path::new("Ledger.xlsx").into());
    bind_editor_with_desktop(&ui, session, source, Arc::new(NoClipboard), desktop).unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.set_ui_rtl(false);
    ui.set_dark_theme(true);
    ui.show().unwrap();
    ui.invoke_focus_grid();
    let state = ui.global::<PrintState>();
    ctrl_p(&ui);
    assert!(state.get_open());
    wait(&ui, |s| {
        !s.get_busy() && s.get_can_print() && s.get_preview().size().width > 0
    });
    // The dark page is only for the screen.
    let corner = state.get_preview().to_rgba8().unwrap().as_slice()[0];
    assert_eq!((corner.r, corner.g, corner.b), (255, 255, 255));
    // Typing goes to the window and not into the sheet.
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
    assert!(!ui.get_dirty() && ui.get_draft() == "Heading 1");
    state.invoke_write("copies".into(), "2".into());
    state.invoke_print();
    wait(&ui, |s| !s.get_open());
    assert_eq!(ui.get_notice(), "Sent to the printer.");
    let jobs = JOBS.lock().unwrap();
    assert_eq!((jobs.len(), jobs[0].1.copies), (1, 2));
    assert_eq!(jobs[0].1.title, "Ledger");
    drop(jobs);
    assert!(ui.get_grid_has_focus());

    ctrl_p(&ui);
    wait(&ui, |s| s.get_can_save());
    state.invoke_save();
    wait(&ui, |s| !s.get_open());
    let pdf = std::fs::read(saved_to()).unwrap();
    std::fs::remove_file(saved_to()).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    assert!(ui.get_notice().starts_with("Saved as "));

    // The next command takes the news away, and the print area can be undone.
    assert!(ui.invoke_navigate(1, 1, true));
    assert_eq!(ui.get_notice(), "");
    assert!(ui.invoke_action(EditAction::SetPrintArea, 0));
    assert!(ui.get_dirty());
    assert!(ui.invoke_action(EditAction::Undo, 0));
    assert!(!ui.get_dirty());

    ctrl_p(&ui);
    wait(&ui, |s| s.get_can_save());
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    assert!(!state.get_open());

    // Closing with unsaved changes asks where the question can be seen.
    assert!(ui.invoke_action(EditAction::SetPrintArea, 0));
    ctrl_p(&ui);
    assert!(state.get_open());
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    assert!(!state.get_open() && ui.get_dialog() == "discard");
}

/// The print window at twice the size, in both languages and appearances.
/// Alone in its process, for the renderer.
#[test]
#[ignore = "writes PNG files; set JADAWEL_PRINT_OUT"]
fn print_window_captures() {
    use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
    let folder = PathBuf::from(std::env::var_os("JADAWEL_PRINT_OUT").unwrap());
    std::fs::create_dir_all(&folder).unwrap();
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let desktop = || Desktop {
        printers: || Arc::new(Notes),
    };
    for arabic in [false, true] {
        let session = EditSession::from_workbook(ledger(60, 6, arabic));
        let name = if arabic {
            "الدفتر.xlsx"
        } else {
            "Ledger.xlsx"
        };
        let source = Some(Path::new(name).into());
        let ui = JadawelEditor::new().unwrap();
        bind_editor_with_desktop(&ui, session, source, Arc::new(NoClipboard), desktop()).unwrap();
        ui.set_ui_rtl(arabic);
        ui.show().unwrap();
        let window = ui.window();
        let size = slint::PhysicalSize::new(2720, 1680);
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
        window.set_size(size);
        window.dispatch_event(WindowEvent::Resized {
            size: size.to_logical(2.),
        });
        ui.invoke_focus_grid();
        ctrl_p(&ui);
        for (look, dark) in [("dark", true), ("light", false)] {
            ui.set_dark_theme(dark);
            wait(&ui, |s| {
                !s.get_busy() && s.get_can_print() && s.get_preview().size().width > 0
            });
            let shot = ui.window().take_snapshot().unwrap();
            assert_eq!((shot.width(), shot.height()), (2720, 1680));
            let name = format!("window-{}-{look}@2x.png", if arabic { "ar" } else { "en" });
            let file = folder.join(name);
            let whole = tiny_skia::IntSize::from_wh(shot.width(), shot.height()).unwrap();
            tiny_skia::Pixmap::from_vec(shot.as_bytes().to_vec(), whole)
                .unwrap()
                .save_png(file)
                .unwrap();
        }
        ui.hide().unwrap();
    }
}
