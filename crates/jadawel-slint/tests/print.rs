// SPDX-License-Identifier: MPL-2.0
//! Printing and "Save as PDF" from the editor. The printers only take notes.
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use i_slint_backend_testing::ElementHandle;
use jadawel_core::model::{
    FreezePanes, HorizontalAlign, MergedRange, SourceFormat, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use jadawel_core::rules::{RuleSpec, RuleTest, SheetRules};
use jadawel_core::table::{DxfStyle, TableCreateOptions};
use jadawel_core::{
    write_xlsx, Cell, CellValue, EditSession, GridLayout, Sheet, Viewport, Workbook,
};
use jadawel_render::{RenderTheme, Renderer};
use jadawel_slint::print::{export, to_pdf, Desktop, Notes, Paper};
use jadawel_slint::{
    bind_editor_with_desktop, demo_workbook, CellFormat, CellSize, ClipboardProvider, EditAction,
    FormulaHelp, JadawelEditor, PrintState, SheetTools,
};
use maktab_kit::files::{self, Answer};
use maktab_kit::print::{
    preview::Preview,
    session::Printers,
    setup::{Margins, Orientation, Paper as Sized, Scale},
    system::{JobOptions, Printer},
    Cancel, Error, Printout, Result, Setup, Source,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize};

#[path = "support/platform.rs"]
mod test_platform;
use test_platform::init_platform;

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

    let after = format!("</sheetData>{rules}");
    let sheet = "xl/worksheets/sheet1.xml";
    with_part(&ledger(12, 7, rtl), sheet, "</sheetData>", &after)
}

/// The workbook as it opens with one place in a part of its file changed.
fn with_part(book: &Workbook, changed: &str, from: &str, to: &str) -> Workbook {
    with_parts(book, changed, from, to, &[])
}

fn with_parts(
    book: &Workbook,
    changed: &str,
    from: &str,
    to: &str,
    extra: &[(&str, &[u8])],
) -> Workbook {
    let plain = write_xlsx(book).unwrap();
    let mut old = zip::ZipArchive::new(Cursor::new(plain)).unwrap();
    let mut new = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..old.len() {
        let mut part = old.by_index(index).unwrap();
        let name = part.name().unwrap().into_owned();
        let mut data = Vec::new();
        part.read_to_end(&mut data).unwrap();
        if name == changed {
            let text = String::from_utf8(data).unwrap();
            assert_eq!(text.matches(from).count(), 1);
            data = text.replace(from, to).into_bytes();
        }
        new.start_file(&*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        new.write_all(&data).unwrap();
    }
    for &(name, bytes) in extra {
        new.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        new.write_all(bytes).unwrap();
    }
    let bytes = new.finish().unwrap().into_inner();
    let session = EditSession::open(&bytes, Some("changed.xlsx"), &Default::default()).unwrap();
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

/// How much dark ink the pages have, one by one.
fn ink(job: &Printout, scale: f32) -> Vec<usize> {
    let pdf = Preview::open(Arc::new(job.pdf.clone())).unwrap();
    let pages = 0..job.sheets.len();
    let dark = pages.map(|i| {
        let page = pdf.page(i, scale, &Cancel::default()).unwrap();
        page.rgba.chunks(4).filter(|p| p[0] < 128).count()
    });
    dark.collect()
}

/// A text that runs over empty cells goes on over the pages, from its cell on
/// or back to the start of the sheet. No word is lost between two pages.
#[test]
fn a_long_text_goes_on_over_the_pages() {
    for (language, rtl) in [("en", false), ("ar", true)] {
        for back in [false, true] {
            let word = if rtl { "كلمة" } else { "word" };
            let words: Vec<String> = (10..50).map(|i| format!("{word}{i}")).collect();
            let text = words.join(" ");
            let mut book = ledger(0, 0, rtl);
            let mut cell = Cell {
                value: CellValue::Text(text.clone().into()),
                ..Cell::default()
            };
            if back {
                let mut style = book.style(0).clone();
                style.alignment.horizontal = if rtl {
                    HorizontalAlign::Left
                } else {
                    HorizontalAlign::Right
                };
                cell.style_id = book.add_style(style);
            }
            let sheet = &mut book.sheets[0];
            sheet.show_gridlines = false;
            sheet.set_cell(1, if back { 45 } else { 0 }, cell);

            // All of it, side by side.
            let grid = GridLayout::for_editor(sheet);
            let view = Viewport {
                width: grid.col_offset(46) as f32,
                height: 100.,
                show_headers: false,
                selection: None,
                on_paper: true,
                ..Viewport::default()
            };
            let renderer = Renderer::new();
            let list = grid.build_display_list(&book, &book.sheets[0], &view, renderer.shaper());
            let shown = renderer.render(&list, &RenderTheme::light(), 1.);
            let whole = shown.pixels().iter().filter(|p| p.red() < 128).count();
            assert!(whole > 1000, "{whole}");

            let paper = Paper::new(book, 0, Vec::new(), "Long");
            let setup = Setup {
                scale: Scale::Actual,
                paper: Sized::A5,
                orientation: Orientation::Portrait,
                margins: Margins::None,
                ..first(&paper)
            };
            let job = build(&paper, &setup);
            let ink = ink(&job, 96. / 72.);
            let name = format!("{language}-{}", if back { "back" } else { "on" });
            assert!(
                ink.iter().filter(|&&n| n > 0).count() >= 3,
                "{name}: {ink:?}"
            );
            if !back {
                assert!(ink.iter().rev().skip(1).all(|&n| n > 0), "{name}: {ink:?}");
            }
            let printed: usize = ink.iter().sum();
            assert!(
                printed.abs_diff(whole) * 4 < whole,
                "{name}: {ink:?} of {whole}"
            );
            if let Some(folder) = std::env::var_os("JADAWEL_PRINT_OUT") {
                let folder = PathBuf::from(folder).join("whole");
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join(&name).with_extension("pdf"), &job.pdf).unwrap();
                std::fs::write(folder.join(&name).with_extension("txt"), text).unwrap();
            }
        }
    }
}

#[test]
fn every_overflow_in_a_busy_row_can_reach_a_distant_page() {
    for rtl in [false, true] {
        let mut book = ledger(0, 0, rtl);
        let sheet = &mut book.sheets[0];
        sheet.show_gridlines = false;
        // The last is shorter than 64 others. Each page starts twenty
        // columns away from its source and ends well before the next one.
        for i in 0..70 {
            let words = if rtl { "كلمة " } else { "word " };
            sheet.set_cell(
                0,
                i * 64,
                Cell {
                    value: CellValue::text(words.repeat(160 - i as usize)),
                    ..Default::default()
                },
            );
        }
        let grid = GridLayout::for_editor(sheet);
        let renderer = Renderer::new();
        for i in 0..70 {
            let start = grid.col_offset(i * 64 + 20);
            let view = Viewport {
                scroll_x: start,
                width: (grid.col_offset(i * 64 + 23) - start) as f32,
                height: 40.,
                show_headers: false,
                selection: None,
                on_paper: true,
                ..Viewport::default()
            };
            let list = grid.build_display_list(&book, &book.sheets[0], &view, renderer.shaper());
            let shown = renderer.render(&list, &RenderTheme::light(), 1.);
            assert!(
                shown.pixels().iter().any(|p| p.red() < 128),
                "rtl={rtl}, cell {i}"
            );
        }
    }
}

#[test]
fn centered_text_crosses_both_page_edges_at_its_original_position() {
    for rtl in [false, true] {
        let mut book = ledger(0, 0, rtl);
        let mut style = book.style(0).clone();
        style.alignment.horizontal = HorizontalAlign::Center;
        let style_id = book.add_style(style);
        let sheet = &mut book.sheets[0];
        sheet.show_gridlines = false;
        let words = if rtl { "كلمة " } else { "word " };
        sheet.set_cell(
            0,
            20,
            Cell {
                value: CellValue::text(words.repeat(60)),
                style_id,
                ..Default::default()
            },
        );
        let grid = GridLayout::for_editor(sheet);
        let renderer = Renderer::new();
        let render = |first, last| {
            let start = grid.col_offset(first);
            let view = Viewport {
                scroll_x: start,
                width: (grid.col_offset(last) - start) as f32,
                height: 40.,
                show_headers: false,
                selection: None,
                on_paper: true,
                ..Viewport::default()
            };
            let list = grid.build_display_list(&book, &book.sheets[0], &view, renderer.shaper());
            renderer.render(&list, &RenderTheme::light(), 1.)
        };
        let whole = render(0, 41);
        // Two intervening columns keep the anchor out of the overscan too.
        for (first, last) in [(14, 18), (18, 23), (23, 27)] {
            let page = render(first, last);
            let left = if rtl {
                grid.col_offset(41) - grid.col_offset(last)
            } else {
                grid.col_offset(first)
            };
            let offset = left as usize;
            assert!(
                page.pixels().iter().any(|p| p.red() < 128),
                "rtl={rtl}, {first}"
            );
            // Antialiasing a clipped glyph can differ by a few edge pixels.
            let mut changed = 0;
            let mut ink = 0;
            for (y, line) in page.pixels().chunks(page.width() as usize).enumerate() {
                let x = y * whole.width() as usize + offset;
                for (actual, expected) in line.iter().zip(&whole.pixels()[x..x + line.len()]) {
                    changed += usize::from(actual.red().abs_diff(expected.red()) > 32);
                    ink += usize::from(expected.red() < 128);
                }
            }
            assert!(changed * 20 < ink, "rtl={rtl}, {first}: {changed} of {ink}");
        }
    }
}

/// Where a text goes on is decided as on screen: empty cells with a format do
/// not stop it, in a sheet from right to left Latin text goes on too, and of
/// centered text half of what does not fit is on each side.
#[test]
fn no_long_text_is_cut_off_after_the_last_column() {
    for rtl in [false, true] {
        for case in ["formatted", "direction", "centered"] {
            let name = format!("{case}, rtl {rtl}");
            // In the direction case, a text against the direction of its letters.
            let arabic = rtl != (case == "direction");
            let word = if arabic { "كلمة" } else { "word" };
            let words: Vec<String> = (10..50).map(|i| format!("{word}{i}")).collect();
            let mut book = Workbook::new("Long", SourceFormat::Xlsx);
            let mut sheet = Sheet::new("Long");
            sheet.right_to_left = rtl;
            sheet.show_gridlines = false;
            book.sheets.push(sheet);
            let mut style = book.style(0).clone();
            let col = match case {
                "direction" => {
                    style.alignment.reading_order = if rtl { 0 } else { 1 };
                    0
                }
                "centered" => {
                    style.alignment.horizontal = HorizontalAlign::Center;
                    20
                }
                _ => 0,
            };
            let style = book.add_style(style);
            let mut bold = book.style(0).clone();
            bold.font.bold = true;
            let bold = book.add_style(bold);
            let sheet = &mut book.sheets[0];
            let cell = Cell {
                value: CellValue::Text(words.join(" ").into()),
                style_id: style,
                ..Cell::default()
            };
            sheet.set_cell(1, col, cell);
            if case == "formatted" {
                for col in 1..4 {
                    let empty = Cell {
                        style_id: bold,
                        ..Cell::default()
                    };
                    sheet.set_cell(1, col, empty);
                }
            }

            let grid = GridLayout::for_editor(sheet);
            let view = Viewport {
                width: grid.col_offset(60) as f32,
                height: 100.,
                show_headers: false,
                selection: None,
                on_paper: true,
                ..Viewport::default()
            };
            let renderer = Renderer::new();
            let list = grid.build_display_list(&book, &book.sheets[0], &view, renderer.shaper());
            let shown = renderer.render(&list, &RenderTheme::light(), 1.);
            let whole = shown.pixels().iter().filter(|p| p.red() < 128).count();
            assert!(whole > 1000, "{name}: {whole}");
            let paper = Paper::new(book, 0, Vec::new(), "Long");
            let setup = Setup {
                scale: Scale::Actual,
                paper: Sized::A5,
                orientation: Orientation::Portrait,
                margins: Margins::None,
                ..first(&paper)
            };
            let ink = ink(&build(&paper, &setup), 96. / 72.);
            let printed: usize = ink.iter().sum();
            assert!(
                printed.abs_diff(whole) * 4 < whole,
                "{name}: {ink:?} of {whole}"
            );
            // And not pages with nothing after it.
            assert!(ink.iter().rev().take(2).any(|&n| n > 0), "{name}: {ink:?}");
        }
    }
}

/// A table and a rule make a text bold, and a format adds words. The pages are
/// as wide as the text that is drawn, for every length it can have.
#[test]
fn a_text_is_measured_as_it_is_drawn() {
    // With another text far away nothing can be cut off. The pages are the same
    // up to there.
    let book = |case: &str, rtl: bool, text: &str, far: bool| -> Workbook {
        let mut sheet = Sheet::new("Drawn");
        sheet.right_to_left = rtl;
        sheet.show_gridlines = false;
        let mut book = Workbook::new("Drawn", SourceFormat::Xlsx);
        book.sheets.push(sheet);
        let mut style = book.style(0).clone();
        if case == "format" {
            style.num_fmt_code = Some("@\" (draft)\"".into());
        }
        let style_id = book.add_style(style);
        let mut set = |row, col, text: &str| {
            let cell = Cell {
                value: CellValue::Text(text.into()),
                style_id,
                ..Cell::default()
            };
            book.sheets[0].set_cell(row, col, cell);
        };
        set(0, 7, text);
        if far {
            set(3, 40, "x");
        }
        let mut session = EditSession::from_workbook(book);
        if case == "table" {
            let look = TableCreateOptions {
                style_id: Some("TableStyleLight1".into()),
                ..Default::default()
            };
            session.create_table(0, 0, 5, 2, 7, look).unwrap();
        }
        if case == "rule" {
            let spec = RuleSpec {
                test: RuleTest::Formula("=TRUE".into()),
                format: DxfStyle {
                    bold: Some(true),
                    font_size_pt: Some(16.),
                    ..DxfStyle::default()
                },
                stop: false,
            };
            let area = [MergedRange::clamped(0, 7, 0, 7)];
            session.add_format_rule(0, &area, &spec).unwrap();
        }
        session.workbook().clone()
    };
    for rtl in [false, true] {
        let word = if rtl {
            "عنوان طويل "
        } else {
            "Heading WM "
        };
        for case in ["table", "rule", "format"] {
            let mut most = 0;
            for length in (4..44).step_by(3) {
                let text: String = word.chars().cycle().take(length).collect();
                let print = |far| {
                    let paper = Paper::new(book(case, rtl, text.trim(), far), 0, vec![], "Drawn");
                    let setup = Setup {
                        scale: Scale::Actual,
                        paper: Sized::A5,
                        orientation: Orientation::Portrait,
                        margins: Margins::None,
                        ..first(&paper)
                    };
                    ink(&build(&paper, &setup), 96. / 72.)
                };
                let (own, whole) = (print(false), print(true));
                let name = format!("{case}, rtl {rtl}, {length}: {own:?} of {whole:?}");
                let shown = own.len();
                assert_eq!(own[..], whole[..shown], "{name}");
                // The last page has the other text.
                let rest = &whole[shown..whole.len() - 1];
                assert!(rest.iter().all(|&n| n == 0), "{name}");
                assert!(own.iter().sum::<usize>() > 20, "{name}");
                most = most.max(shown);
            }
            assert!(most > 1, "{case}, rtl {rtl}: the text goes on");
        }
    }
}

/// An area whose cells are all hidden gives an empty page and says so. It does
/// not print A1 in their place.
#[test]
fn a_hidden_print_area_prints_nothing() {
    let mut book = ledger(8, 4, false);
    book.sheets[0].columns.entry(2).or_default().hidden = true;
    let mut session = EditSession::from_workbook(book);
    session
        .set_print_area(0, &[MergedRange::clamped(0, 2, 7, 2)])
        .unwrap();
    let paper = Paper::new(session.workbook().clone(), 0, Vec::new(), "Hidden");
    let job = build(&paper, &first(&paper));
    assert_eq!(ink(&job, 1.), [0]);
    assert!(paper.notes().hidden);
    let words = paper.notes().words(false);
    assert_eq!(
        words,
        ["All of these cells are hidden, so the page is empty."]
    );
    assert!(!paper.notes().words(true)[0].contains("hidden"));
    // The whole sheet has something to show, and an empty sheet hides nothing.
    let mut whole = first(&paper);
    whole.options.insert("what", 1);
    assert!(ink(&build(&paper, &whole), 1.)[0] > 0);
    assert!(!paper.notes().hidden);
    let mut empty = Workbook::new("Empty", SourceFormat::Xlsx);
    empty.sheets.push(Sheet::new("Empty"));
    let paper = Paper::new(empty, 0, Vec::new(), "Empty");
    build(&paper, &first(&paper));
    assert!(!paper.notes().hidden);
}

/// "Center on page, vertically" of the file.
#[test]
fn a_sheet_is_centered_between_top_and_bottom_if_the_file_says_so() {
    let middle = |parts: &str| {
        let to = format!("</sheetData>{parts}");
        let sheet = "xl/worksheets/sheet1.xml";
        let book = with_part(&ledger(5, 3, false), sheet, "</sheetData>", &to);
        let paper = Paper::new(book, 0, Vec::new(), "Ledger");
        let job = build(&paper, &first(&paper));
        let pdf = Preview::open(Arc::new(job.pdf)).unwrap();
        let page = pdf.page(0, 1., &Cancel::default()).unwrap();
        let dark = page.rgba.chunks(4).enumerate().filter(|(_, p)| p[0] < 128);
        let rows: Vec<u32> = dark.map(|(i, _)| i as u32 / page.width).collect();
        (rows[0] + rows[rows.len() - 1]) as f32 / 2. / page.height as f32
    };
    assert!(middle("") < 0.3);
    let down = middle(r#"<printOptions verticalCentered="1"/>"#);
    assert!((down - 0.5).abs() < 0.03, "{down}");
}

#[test]
fn embedded_margin_pictures_follow_page_variants_and_physical_edges() {
    let mut logo = tiny_skia::Pixmap::new(8, 4).unwrap();
    logo.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    let png = logo.encode_png().unwrap();
    let book = with_parts(&ledger(2, 2, true), "xl/worksheets/sheet1.xml", "</sheetData>",
        r#"</sheetData><pageMargins left="0.5" right="0.5" top="0.75" bottom="0.75" header="0.25" footer="0.25"/><pageSetup paperSize="9" scale="100"/><headerFooter differentFirst="1" differentOddEven="1" alignWithMargins="0" scaleWithDoc="0"><firstHeader>&amp;L&amp;G&amp;C&amp;A</firstHeader><firstFooter>&amp;R&amp;G</firstFooter><evenHeader>&amp;C&amp;G</evenHeader></headerFooter><legacyDrawingHF xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" r:id="hf"/>"#,
        &[
            ("xl/worksheets/_rels/sheet1.xml.rels", br#"<Relationships><Relationship Id="hf" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/vmlDrawing" Target="../drawings/hf.vml"/></Relationships>"#),
            ("xl/drawings/hf.vml", br#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office"><v:shape id="LHFIRST" style="width:24pt;height:12pt"><v:imagedata o:relid="img"/></v:shape><v:shape id="RFFIRST" style="width:32px;height:16px"><v:imagedata o:relid="img"/></v:shape><v:shape id="CHEVEN" style="width:10pt;height:5pt"><v:imagedata o:relid="img"/></v:shape><v:shape id="LH" style="width:10pt;height:5pt"><v:imagedata o:relid="external"/></v:shape></xml>"#),
            ("xl/drawings/_rels/hf.vml.rels", br#"<Relationships><Relationship Id="img" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/logo.png"/><Relationship Id="external" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" TargetMode="External" Target="../media/logo.png"/></Relationships>"#),
            ("xl/media/logo.png", &png),
        ]);
    let sheet = &book.sheets[0];
    assert!(sheet.images.is_empty());
    assert_eq!(sheet.page_text_layout(), [false, false]);
    assert!(sheet.page_picture(2, false, 1).is_some());
    assert!(sheet.page_picture(1, false, 1).is_none());
    assert!(sheet.page_picture(3, false, 0).is_none());
    let paper = Paper::new(book, 0, vec![], "Ledger");
    let job = build(&paper, &paper.config(true).setup);
    assert!(!paper.notes().header_pictures);
    let pdf = Preview::open(Arc::new(job.pdf)).unwrap();
    let page = pdf.page(0, 1., &Cancel::default()).unwrap();
    let red = |x: u32, y: u32| {
        let i = ((y * page.width + x) * 4) as usize;
        page.rgba[i] > 200 && page.rgba[i + 1] < 80
    };
    assert!(red(56, 20) && red(76, 28));
    assert!(!red(50, 20) && !red(80, 20));
    assert!(red(page.width - 60, page.height - 24));
}

#[test]
fn excel_margin_positions_and_print_switch() {
    // Excel PDF, A4, 0.5 inch sides, 0.75 top/bottom and 0.25 header/footer.
    // Text boxes in points: Left starts at 37, Ledger centred at 297,
    // 1 / 1 ends at 558, reference.xlsx spans y=810..822.
    for rtl in [false, true] {
        let xml = r#"</sheetData><pageMargins left="0.5" right="0.5" top="0.75" bottom="0.75" header="0.25" footer="0.25"/><pageSetup paperSize="9" scale="100" orientation="portrait"/><headerFooter><oddHeader>&amp;L&amp;"Arial,Bold"&amp;12&amp;KFF0000Left&amp;C&amp;A&amp;R&amp;P / &amp;N</oddHeader><oddFooter>&amp;C&amp;F&amp;G</oddFooter></headerFooter>"#;
        let book = with_part(
            &ledger(2, 2, rtl),
            "xl/worksheets/sheet1.xml",
            "</sheetData>",
            xml,
        );
        let paper =
            Paper::new(book, 0, vec![], "reference").with_source(Some(Path::new("reference.xlsx")));
        let mut setup = paper.config(rtl).setup;
        assert_eq!(setup.option("headers"), 1);
        for enabled in [true, false] {
            setup.options.insert("headers", enabled.into());
            let job = build(&paper, &setup);
            let pdf = Preview::open(Arc::new(job.pdf)).unwrap();
            let page = pdf.page(0, 1., &Cancel::default()).unwrap();
            let ink = |x: u32, y: u32| {
                let i = ((y * page.width + x) * 4) as usize;
                &page.rgba[i..i + 3]
            };
            let mark = |mut xs: std::ops::Range<u32>, ys: std::ops::Range<u32>| {
                xs.any(|x| ys.clone().any(|y| ink(x, y)[1] < 180))
            };
            assert_eq!(mark(35..45, 18..34), enabled);
            assert_eq!(mark(284..310, 18..34), enabled);
            assert_eq!(mark(550..560, 18..34), enabled);
            assert_eq!(mark(270..325, 807..824), enabled);
            assert!(!mark(0..page.width, 0..17));
            assert!(!mark(0..page.width, 825..page.height));
            assert_eq!(paper.notes().header_pictures, enabled);
            if enabled {
                assert!((36..60).any(|x| (18..34).any(|y| {
                    let p = ink(x, y);
                    p[0] > 200 && p[1] < 120
                })));
            }
        }
    }
}

/// A1 is changed, and B1 needs a function that is not known here.
fn with_old_results() -> EditSession {
    let mut book = ledger(1, 1, false);
    let sheet = &mut book.sheets[0];
    for (col, value, formula) in [(1, 120., "MYSTERY(A1)"), (2, 121., "B1+1")] {
        let cell = Cell {
            value: CellValue::Number(value),
            formula: Some(formula.into()),
            ..Cell::default()
        };
        sheet.set_cell(0, col, cell);
    }
    EditSession::from_workbook(book)
}

/// Old results and numbers without room are told, and marked on paper.
#[test]
fn what_is_not_right_on_paper_is_told() {
    let mut session = with_old_results();
    let made =
        |session: &EditSession| export(session.workbook().clone(), Some(0), "Ledger").unwrap();
    assert_eq!(made(&session).1, Notes::default());
    session.set_cell_input(0, 0, 0, "6").unwrap();
    let (job, notes) = made(&session);
    assert_eq!((notes.old, notes.cut), (2, 0));
    assert_eq!(
        notes.words(false),
        ["2 printed results may be out of date."]
    );
    let pdf = Preview::open(Arc::new(job.pdf)).unwrap();
    let page = pdf.page(0, 3., &Cancel::default()).unwrap();
    let marks = page.rgba.chunks(4);
    assert!(
        marks
            .filter(|p| p[0] > 150 && p[1] < 120 && p[2] < 60)
            .count()
            > 20
    );

    // The headings are on each page, and are counted once.
    let mut session = EditSession::from_workbook(ledger(90, 3, false));
    session.set_cell_input(0, 5, 1, "123456789").unwrap();
    session.set_cell_input(0, 0, 1, "123456789").unwrap();
    session.set_col_width(0, 1, 20.).unwrap();
    let paper = Paper::new(session.workbook().clone(), 0, Vec::new(), "Ledger");
    let mut setup = first(&paper);
    setup.options.insert("repeat", 1);
    assert!(build(&paper, &setup).sheets.len() > 1);
    let whole = paper.notes().cut;
    assert!(whole >= 2);
    setup.pages = "2".into();
    build(&paper, &setup);
    let second = paper.notes().cut;
    assert!(second >= 1 && second < whole, "{second} of {whole}");

    // Text headers print without a warning. Formula print areas still warn.
    let book = ledger(3, 3, false);
    let sheet = "xl/worksheets/sheet1.xml";
    let with = "</sheetData><headerFooter><oddHeader>&amp;CReport</oddHeader></headerFooter>";
    let headed = with_part(&book, sheet, "</sheetData>", with);
    let (_, notes) = export(headed, None, "Ledger").unwrap();
    assert!(notes.headers && !notes.other_area);
    assert!(notes.words(false).is_empty());
    let area = r#"</sheets><definedNames><definedName name="_xlnm.Print_Area" localSheetId="0">OFFSET(Ledger!$A$1,0,0,2,2)</definedName></definedNames>"#;
    let book = with_part(&book, "xl/workbook.xml", "</sheets>", area);
    let (_, notes) = export(book, None, "Ledger").unwrap();
    assert!(notes.other_area && !notes.headers);
    assert_eq!(notes.words(true).len(), 1);
}

/// Frozen rows and columns are headings only of a range that they are in.
#[test]
fn headings_outside_the_printed_cells_are_not_repeated() {
    let paper = |frozen: bool, area| {
        let mut book = ledger(200, 5, false);
        if frozen {
            book.sheets[0].freeze_panes = FreezePanes {
                frozen_rows: 1,
                frozen_cols: 1,
            };
        }
        let mut session = EditSession::from_workbook(book);
        session.set_print_area(0, &[area]).unwrap();
        Paper::new(session.workbook().clone(), 0, Vec::new(), "Ledger")
    };
    let inside = MergedRange::clamped(50, 2, 180, 4);
    let (with, without) = (paper(true, inside), paper(false, inside));
    assert_eq!(first(&with).option("repeat"), 0);
    assert_eq!(first(&with), first(&without));
    let mut setup = first(&with);
    setup.options.insert("repeat", 1);
    assert!(build(&with, &setup).sheets.len() > 1);
    assert!(build(&with, &setup).pdf == build(&without, &setup).pdf);
    // The first row of the sheet is one of these.
    let from_the_top = paper(true, MergedRange::clamped(0, 0, 180, 4));
    assert_eq!(first(&from_the_top).option("repeat"), 1);
}

#[test]
fn pages_are_as_the_file_asks_for() {
    let with = |rows, cols, parts: &str| {
        let to = format!("</sheetData>{parts}");
        let sheet = "xl/worksheets/sheet1.xml";
        let book = with_part(&ledger(rows, cols, false), sheet, "</sheetData>", &to);
        let paper = Paper::new(book, 0, Vec::new(), "Ledger");
        let setup = first(&paper);
        let pages = build(&paper, &setup).sheets.len();
        (setup.scale, pages)
    };
    // A break between columns has its place.
    let breaks = r#"<colBreaks count="1" manualBreakCount="1"><brk id="2" max="1048575" man="1"/></colBreaks>"#;
    assert_eq!(with(5, 4, breaks), (Scale::Actual, 2));
    let fit = |wide: u32, high: u32| {
        format!(
            r#"<sheetPr><pageSetUpPr fitToPage="1"/></sheetPr><pageSetup orientation="portrait" fitToWidth="{wide}" fitToHeight="{high}"/>"#
        )
    };
    let (scale, pages) = with(5, 40, &fit(2, 0));
    assert!(matches!(scale, Scale::Percent(p) if p < 100), "{scale:?}");
    assert_eq!(pages, 2);
    let (scale, pages) = with(300, 3, &fit(1, 2));
    assert!(matches!(scale, Scale::Percent(p) if p < 100), "{scale:?}");
    assert_eq!(pages, 2);
    // What fits is not made larger or smaller.
    assert_eq!(with(5, 3, &fit(3, 3)), (Scale::Actual, 1));
    assert_eq!(with(5, 3, &fit(1, 0)), (Scale::Width, 1));
}

#[test]
fn all_sheets_keep_their_percentages_and_page_limits_until_overridden() {
    let mut session = EditSession::from_workbook(ledger(5, 40, false));
    for i in 1..4 {
        assert_eq!(session.duplicate_sheet(i - 1).unwrap(), i);
    }
    for (index, (scale, fit)) in [
        (100, None),
        (50, None),
        (100, Some((2, 0))),
        (100, Some((1, 1))),
    ]
    .into_iter()
    .enumerate()
    {
        let mut page = session.workbook().sheets[index].page_settings();
        page.scale = scale;
        page.fit = fit;
        page.landscape = false;
        session.set_page_settings(index, &page).unwrap();
    }
    let book = session.workbook();
    let pages = |sheet| to_pdf(book.clone(), sheet, "Sheets").unwrap().sheets.len();
    let individual = [0, 1, 2, 3].map(|i| pages(Some(i)));
    assert!(individual[0] > individual[1]);
    assert_eq!(&individual[2..], &[2, 1]);
    let expected = individual.iter().sum::<usize>();
    assert_eq!(pages(None), expected);
    // Opening from the second sheet does not make its 50% the common scale.
    let paper = Paper::new(book.clone(), 1, Vec::new(), "Sheets");
    let mut setup = first(&paper);
    assert_eq!(setup.scale, Scale::Percent(50));
    setup.options.insert("what", 1);
    assert_eq!(build(&paper, &setup).sheets.len(), expected);
    setup.options.insert("uniform-scale", 1);
    assert_eq!(build(&paper, &setup).sheets.len(), 4 * individual[1]);
    setup.options.insert("uniform-scale", 0);
    setup.scale = Scale::Fit;
    assert_eq!(build(&paper, &setup).sheets.len(), 4);
    setup.scale = Scale::Actual;
    assert_eq!(build(&paper, &setup).sheets.len(), 4 * individual[0]);
}

#[test]
fn workbook_export_respects_each_height_limit() {
    let mut session = EditSession::from_workbook(ledger(300, 3, false));
    session.duplicate_sheet(0).unwrap();
    for (index, height) in [1, 2].into_iter().enumerate() {
        let mut page = session.workbook().sheets[index].page_settings();
        page.fit = Some((1, height));
        session.set_page_settings(index, &page).unwrap();
    }
    let book = session.workbook().clone();
    assert_eq!(
        to_pdf(book, None, "Different heights")
            .unwrap()
            .sheets
            .len(),
        3
    );
}

/// The window opens at once for a large sheet too, and closing it ends what it
/// was working on.
#[test]
fn a_large_sheet_opens_at_once_and_stops_at_once() {
    let mut book = ledger(1, 5, false);
    let sheet = &mut book.sheets[0];
    for r in 1..100_000 {
        for c in 0..5 {
            let value = if c < 4 {
                CellValue::Number(f64::from(r + c))
            } else {
                let words = format!("Row {r} has a note that goes on over empty cells");
                CellValue::Text(words.repeat(1 + r as usize % 4).into())
            };
            let cell = Cell {
                value,
                ..Cell::default()
            };
            sheet.set_cell(r, c, cell);
        }
    }
    let start = Instant::now();
    let copy = book.clone();
    let copied = start.elapsed();
    let start = Instant::now();
    let paper = Paper::new(copy, 0, Vec::new(), "Large");
    let setup = first(&paper);
    let ready = start.elapsed();
    println!("500,000 cells: copied in {copied:?}, ready in {ready:?}");
    assert!(ready < Duration::from_secs(2), "{ready:?}");
    let cancel = Cancel::default();
    std::thread::scope(|scope| {
        let work = scope.spawn(|| paper.build(&setup, &cancel));
        std::thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        cancel.cancel();
        let result = work.join().unwrap();
        let stopped = start.elapsed();
        println!("stopped in {stopped:?}");
        assert!(stopped < Duration::from_secs(2), "{stopped:?}");
        assert_eq!(result.err(), Some(Error::Cancelled));
    });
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
struct Notebook;
impl Printers for Notebook {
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
fn page_setup_keyboard_cancel_validation_and_undo() {
    init_platform(false);
    let ui = JadawelEditor::new().unwrap();
    let desktop = Desktop {
        printers: || Arc::new(Notebook),
    };
    let session = EditSession::from_workbook(ledger(8, 5, false));
    bind_editor_with_desktop(&ui, session, None, Arc::new(NoClipboard), desktop).unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.show().unwrap();
    let f = ui.global::<jadawel_slint::PageForm>();
    let press = |key: Key| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    };
    for (ar, title, button) in [
        (false, "Page setup", "Apply"),
        (true, "إعداد الصفحة", "تطبيق"),
    ] {
        ui.set_ui_rtl(ar);
        ui.invoke_focus_grid();
        ui.invoke_run_command(206);
        assert_eq!(ui.get_dialog(), "page");
        for label in [title, button] {
            assert!(
                ElementHandle::find_by_accessible_label(&ui, label)
                    .next()
                    .is_some(),
                "{label}"
            );
        }
        f.set_percent("81".into());
        press(Key::Tab);
        press(Key::Escape);
        assert!(ui.get_dialog().is_empty() && !ui.get_dirty());
        ui.invoke_run_command(206);
        assert_eq!(f.get_percent(), "100");
        f.set_area("A0".into());
        assert!(!f.invoke_apply());
        assert!(!f.get_error().is_empty() && !ui.get_dirty());
        f.set_area("A1:D4".into());
        f.set_hl("&A".into());
        f.invoke_switch_variant(2);
        f.set_hl("&F".into());
        f.invoke_switch_variant(0);
        assert_eq!(f.get_hl(), "&A");
        press(Key::Backtab);
        press(Key::Return);
        assert!(ui.get_dialog().is_empty() && ui.get_dirty());
        assert_eq!(
            ui.get_notice(),
            if ar {
                "تم تطبيق إعداد الصفحة."
            } else {
                "Page setup applied."
            }
        );
        assert!(ui.invoke_action(EditAction::Undo, 0));
        assert!(!ui.get_dirty());
    }
}

#[test]
fn saved_page_setup_drives_pagination_and_logo() {
    let mut logo = tiny_skia::Pixmap::new(40, 20).unwrap();
    logo.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    let png = logo.encode_png().unwrap();
    for rtl in [true, false] {
        let bytes = write_xlsx(&ledger(8, 5, rtl)).unwrap();
        let mut session =
            EditSession::open(&bytes, Some("ledger.xlsx"), &Default::default()).unwrap();
        let mut p = session.workbook().sheets[0].page_settings();
        p.area = "A1:E8".into();
        p.row_breaks = vec![4];
        p.col_breaks = vec![2];
        p.rows = "1:1".into();
        p.columns = "A:A".into();
        p.texts[0] = "&L&G&C&P / &N".into();
        p.eastern = rtl;
        p.set_png(0, 0, png.clone()).unwrap();
        session.set_page_settings(0, &p).unwrap();
        let bytes = write_xlsx(session.workbook()).unwrap();
        let book =
            jadawel_core::parse_bytes(&bytes, Some("ledger.xlsx"), &Default::default()).unwrap();
        let sheet = &book.sheets[0];
        assert_eq!(
            sheet
                .page_picture(1, false, 0)
                .unwrap()
                .picture
                .bytes
                .as_ref(),
            png.as_slice()
        );
        let paper = Paper::new(book, 0, vec![], "Ledger");
        let job = build(&paper, &first(&paper));
        assert_eq!(job.sheets.len(), 4);
        assert!(!paper.notes().header_pictures);
        let pdf = Preview::open(Arc::new(job.pdf)).unwrap();
        let page = pdf.page(0, 1., &Cancel::default()).unwrap();
        assert!(page
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0] > 220 && p[1] < 60 && p[2] < 60));
    }
}

#[test]
fn ctrl_p_prints_and_saves() {
    init_platform(false);
    files::stand_in_save(|save| {
        assert_eq!(save.name, "Ledger.pdf");
        assert_eq!(save.title, "Save as PDF");
        Answer::Files(vec![saved_to()])
    });
    let ui = JadawelEditor::new().unwrap();
    let desktop = Desktop {
        printers: || Arc::new(Notebook),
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

static SLOW_JOBS: AtomicUsize = AtomicUsize::new(0);
static STOPPED: AtomicBool = AtomicBool::new(false);
static GO: AtomicBool = AtomicBool::new(false);
/// A printer that takes its time.
struct Slow;
impl Printers for Slow {
    fn list(&self) -> Result<Vec<Printer>> {
        Notebook.list()
    }
    fn print(&self, _: &Printout, _: &JobOptions, cancel: &Cancel) -> Result<()> {
        SLOW_JOBS.fetch_add(1, Ordering::SeqCst);
        while !GO.load(Ordering::SeqCst) {
            if let Err(e) = cancel.check() {
                STOPPED.store(true, Ordering::SeqCst);
                return Err(e);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

/// The sheet behind the print window keeps its cells, whatever is pressed, and
/// "Print" does not start again over a job that is running.
#[test]
fn the_sheet_rests_behind_the_print_window() {
    init_platform(false);
    let ui = JadawelEditor::new().unwrap();
    let desktop = Desktop {
        printers: || Arc::new(Slow),
    };
    let mut session = with_old_results();
    session.set_cell_input(0, 0, 0, "6").unwrap();
    session.mark_saved();
    let source = Some(Path::new("Ledger.xlsx").into());
    bind_editor_with_desktop(&ui, session, source, Arc::new(NoClipboard), desktop).unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.set_ui_rtl(false);
    ui.show().unwrap();
    ui.invoke_focus_grid();
    let state = ui.global::<PrintState>();
    // The edge of a column that is being dragged is let go.
    let sizes = ui.global::<CellSize>();
    let edge = (0..ui.get_grid_width() as i32).find(|&x| sizes.invoke_place(x as f32, 4.) == 2);
    let edge = edge.unwrap() as f32;
    assert!(sizes.invoke_press(edge, 4., false));
    sizes.invoke_drag(edge + 30., 4.);
    assert!(sizes.get_sizing());
    ctrl_p(&ui);
    assert!(state.get_open() && !sizes.get_sizing());
    sizes.invoke_drag(edge + 60., 4.);
    assert!(!sizes.get_sizing());
    assert!(!sizes.invoke_press(edge, 4., false));
    wait(&ui, |s| !s.get_busy() && s.get_can_print());
    let told = "2 printed results may be out of date.";
    wait(&ui, |_| ui.get_print_notes() == told);
    let press = |text: slint::SharedString| {
        let window = ui.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    };
    let draft = ui.get_draft();
    // The toolbar and the formula bar are behind the line with the notes.
    let kept = || {
        (
            (ui.get_dirty(), ui.get_can_undo(), ui.get_draft()),
            (ui.get_address(), ui.get_active_sheet(), ui.get_zoom()),
            (ui.get_scroll_x_ratio(), ui.get_scroll_y_ratio()),
        )
    };
    let before = kept();
    assert!(!ui.get_dirty());
    let line = ElementHandle::find_by_accessible_label(&ui, told)
        .next()
        .expect("the line with the notes");
    let y = line.absolute_position().y + line.size().height / 2.;
    for x in (10..1360).step_by(25) {
        let position = LogicalPosition::new(x as f32, y);
        let button = PointerEventButton::Left;
        for event in [
            WindowEvent::PointerMoved { position },
            WindowEvent::PointerPressed { position, button },
            WindowEvent::PointerReleased { position, button },
            WindowEvent::PointerScrolled {
                position,
                delta_x: 0.,
                delta_y: -60.,
            },
        ] {
            ui.window().dispatch_event(event);
        }
        assert_eq!(kept(), before, "at {x}");
        assert!(state.get_open() && ui.get_dialog().is_empty(), "at {x}");
    }
    assert!(!ui.invoke_action(EditAction::Bold, 0));
    assert_eq!(kept(), before);
    // Nor do the tools that have callbacks of their own.
    let tools = ui.global::<SheetTools>();
    assert!(!tools.invoke_move_to(0, 0) && !tools.invoke_run("duplicate".into(), "".into()));
    let format = ui.global::<CellFormat>();
    assert!(!format.invoke_apply("bold".into(), "".into()));
    assert_eq!(kept(), before);
    // Save, save as, find, a table, bold, and what gives the keyboard back.
    for id in [0, 101, 40, 78, 2, 110, 206] {
        ui.invoke_run_command(id);
        ui.invoke_focus_grid();
        assert_eq!(ui.get_dialog(), "", "{id}");
    }
    assert!(!ui.get_grid_has_focus());
    press("x".into());
    press(Key::Return.into());
    assert_eq!(ui.get_draft(), draft);
    if !state.get_printing() {
        state.invoke_print();
    }
    wait(&ui, |s| {
        s.get_printing() && SLOW_JOBS.load(Ordering::SeqCst) == 1
    });
    ui.invoke_print();
    ctrl_p(&ui);
    press(Key::Return.into());
    assert!(state.get_open() && state.get_printing());
    GO.store(true, Ordering::SeqCst);
    wait(&ui, |s| !s.get_open());
    assert_eq!(ui.get_notice(), "Sent to the printer.");
    assert_eq!(SLOW_JOBS.load(Ordering::SeqCst), 1);
    assert!(!STOPPED.load(Ordering::SeqCst));
    assert_eq!(ui.get_draft(), draft);
    assert!(ui.get_grid_has_focus());

    // With changes that are not saved, a running job asks its own question
    // first, and only that one.
    GO.store(false, Ordering::SeqCst);
    ui.set_draft("7".into());
    assert!(ui.invoke_action(EditAction::Commit, 0) && ui.get_dirty());
    ctrl_p(&ui);
    wait(&ui, |s| !s.get_busy() && s.get_can_print());
    state.invoke_print();
    wait(&ui, |s| {
        s.get_printing() && SLOW_JOBS.load(Ordering::SeqCst) == 2
    });
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    assert!(state.get_open() && state.get_asking());
    assert!(!ui.get_unsaved_open() && ui.get_dialog().is_empty());
    GO.store(true, Ordering::SeqCst);
    wait(&ui, |s| !s.get_open());
    assert!(!ui.get_unsaved_open() && ui.window().is_visible());

    // An idle print window makes room for the question about the changes.
    ctrl_p(&ui);
    wait(&ui, |s| !s.get_busy() && s.get_can_print());
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(5));
    assert!(!state.get_open() && ui.get_unsaved_open());
    ui.invoke_print();
    assert!(!state.get_open(), "nothing opens over the question");
    press(Key::Escape.into());
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(5));
    assert!(!ui.get_unsaved_open() && ui.get_dirty());
    assert!(ui.window().is_visible() && ui.get_grid_has_focus());
}

/// The help at a formula and the window with the functions make room for the print window.
#[test]
fn the_help_makes_room_for_the_print_window() {
    init_platform(false);
    let ui = JadawelEditor::new().unwrap();
    let desktop = Desktop {
        printers: || Arc::new(Notebook),
    };
    let session = EditSession::from_workbook(ledger(5, 3, false));
    let source = Some(Path::new("Ledger.xlsx").into());
    bind_editor_with_desktop(&ui, session, source, Arc::new(NoClipboard), desktop).unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.set_ui_rtl(false);
    ui.show().unwrap();
    ui.invoke_focus_grid();
    let state = ui.global::<PrintState>();
    let help = ui.global::<FormulaHelp>();
    let turn = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(5));
    let press = |text: slint::SharedString| {
        let window = ui.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
        turn();
    };
    let write = |text: &str| text.chars().for_each(|c| press(c.into()));
    let leave = || {
        wait(&ui, |s| !s.get_busy() && s.get_can_print());
        press(Key::Escape.into());
        assert!(!state.get_open() && ui.get_dialog().is_empty());
        assert!(ui.get_grid_has_focus());
    };

    // What is typed is stored first.
    write("=SUM(B2:B3)");
    press(Key::F2.into());
    press(Key::LeftArrow.into());
    assert_eq!(help.get_called(), "SUM");
    ctrl_p(&ui);
    turn();
    assert!(state.get_open() && !ui.get_inline_edit());
    assert_eq!(help.get_called(), "");
    // Neither of them comes up behind it.
    ui.invoke_open_functions();
    ui.invoke_auto_sum();
    for id in [95, 96] {
        ui.invoke_run_command(id);
    }
    assert!(ui.get_dialog().is_empty() && !ui.get_inline_edit());
    assert_eq!(ui.get_draft(), "=SUM(B2:B3)");
    leave();

    // The window closes, with the keys and with the command.
    ui.invoke_open_functions();
    assert_eq!(ui.get_dialog(), "functions");
    ctrl_p(&ui);
    assert!(state.get_open() && ui.get_dialog().is_empty());
    leave();
    ui.invoke_open_functions();
    ui.invoke_run_command(110);
    assert!(state.get_open() && ui.get_dialog().is_empty());
    leave();

    // A formula that is not finished keeps the keyboard, and says why.
    write("=1+");
    ui.invoke_open_functions();
    assert_eq!(ui.get_dialog(), "functions");
    ctrl_p(&ui);
    turn();
    assert!(!state.get_open() && ui.get_dialog().is_empty());
    assert_ne!(ui.get_message(), "");
    write("2");
    assert_eq!(ui.get_draft(), "=1+2");
    press(Key::Escape.into());
    assert_eq!(ui.get_draft(), "=SUM(B2:B3)");
}

/// The print window at twice the size, in both languages and appearances.
/// Alone in its process, for the renderer.
#[test]
#[ignore = "writes PNG files; set JADAWEL_PRINT_OUT"]
fn print_window_captures() {
    let folder = PathBuf::from(std::env::var_os("JADAWEL_PRINT_OUT").unwrap());
    std::fs::create_dir_all(&folder).unwrap();
    init_platform(true);
    let desktop = || Desktop {
        printers: || Arc::new(Notebook),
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
