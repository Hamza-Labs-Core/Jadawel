// SPDX-License-Identifier: MPL-2.0
//! The app opens, edits and saves files with far more than the 500,000 cells that an
//! attachment may have.
mod large;
mod package;

use std::sync::Arc;

use jadawel_core::model::{Cell, CellValue, Color, Sheet, SourceFormat, Workbook};
use jadawel_core::{
    parse_bytes, write_fods, write_ods, write_xlsx, EditSession, ExcelKind, JadawelError,
    SecurityLimits,
};
use large::{count, million, number, numbers, open, package, round_trip, stored, COLUMNS};
use package::{Package, MAIN, SALES};

/// The sheet of `very-large.xlsx`, the stress workbook of Maktab, to the byte: three filled
/// cells without a value, and 100,000 rows of five numbers.
fn stress_book() -> Package {
    let head = r#"<sheetPr><outlinePr summaryBelow="1" summaryRight="1"/><pageSetUpPr/></sheetPr><dimension ref="A1:E100001"/><sheetViews><sheetView workbookViewId="0"><selection activeCell="A1" sqref="A1"/></sheetView></sheetViews><sheetFormatPr baseColWidth="8" defaultRowHeight="15"/>"#;
    let first = r#"<row r="1" ht="45" customHeight="1"><c r="B1" s="1" t="n"></c><c r="C1" s="2" t="n"></c><c r="D1" s="3" t="n"></c></row>"#;
    let tail =
        r#"<pageMargins left="0.75" right="0.75" top="1" bottom="1" header="0.5" footer="0.5"/>"#;
    let rows = numbers(2, 100_000, 0);
    let sheet = format!(
        r#"<worksheet xmlns="{MAIN}">{head}<sheetData>{first}{rows}</sheetData>{tail}</worksheet>"#
    );
    assert_eq!(sheet.len(), 19_978_485);
    let mut package = ["FFd0217a", "FF1aba81", "FF2546bc"].into_iter().fold(
        Package::new(),
        |package, color| {
            let styles = "xl/styles.xml";
            let fill = format!(
                r#"<fill><patternFill patternType="solid"><fgColor rgb="{color}"/></patternFill></fill>"#
            );
            package.before(styles, "</fills>", &fill)
        },
    );
    let formats: String = (2..5)
        .map(|fill| {
            format!(r#"<xf numFmtId="0" fontId="0" fillId="{fill}" borderId="0" xfId="0" applyFill="1"/>"#)
        })
        .collect();
    package = package.before("xl/styles.xml", "</cellXfs>", &formats);
    package.parts.insert(SALES.into(), sheet.into_bytes());
    package
}

fn check_stress_book(bytes: &[u8]) {
    let strict = parse_bytes(bytes, Some("very-large.xlsx"), &SecurityLimits::default());
    assert!(matches!(strict, Err(JadawelError::SecurityLimit(_))));

    let mut s = open(bytes, "very-large.xlsx");
    let sheet = &s.workbook().sheets[0];
    assert_eq!(sheet.cells.len(), 500_003);
    assert_eq!((sheet.max_row, sheet.max_col), (100_000, 4));
    let fills = [(0xd0, 0x21, 0x7a), (0x1a, 0xba, 0x81), (0x25, 0x46, 0xbc)];
    for (col, (r, g, b)) in (1..).zip(fills) {
        let cell = sheet.get_cell(0, col).unwrap();
        assert!(cell.value.is_empty());
        let fill = s.workbook().style(cell.style_id).fill.background;
        assert_eq!(fill, Some(Color { r, g, b, a: 255 }));
    }
    for row in [1, 2, 50_000, 100_000] {
        for col in 0..5 {
            let expected = f64::from(row - 1 + col);
            assert_eq!(number(s.workbook(), 0, row, col), expected);
        }
    }
    assert_eq!(number(s.workbook(), 0, 100_000, 4), 100_003.);

    s.set_cell_input(0, 0, 6, "=SUM(A2:A100001)").unwrap();
    assert_eq!(number(s.workbook(), 0, 0, 6), 4_999_950_000.);
    s.set_cell_input(0, 1, 0, "10").unwrap();
    assert_eq!(number(s.workbook(), 0, 0, 6), 4_999_950_010.);
    s.set_cell_input(0, 100_000, 0, "0").unwrap();
    assert_eq!(number(s.workbook(), 0, 0, 6), 4_999_850_011.);
    assert!(s.undo() && s.undo());
    assert_eq!(number(s.workbook(), 0, 0, 6), 4_999_950_000.);
}

#[test]
fn maktab_very_large_opens_all_500003_cells() {
    check_stress_book(&stress_book().bytes());
    // The file itself, where both projects are side by side.
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../Maktab/bench/office/results/stress/very-large.xlsx"
    );
    if let Ok(bytes) = std::fs::read(file) {
        check_stress_book(&bytes);
    }
}

#[test]
fn million_numeric_xlsx_round_trip() {
    round_trip(million());
}

#[test]
fn large_csv_and_ods_round_trip() {
    let rows = million();
    let mut text = String::new();
    for row in 0..rows {
        let line: Vec<String> = (0..5)
            .map(|col| (100_000 + row + col).to_string())
            .collect();
        text += &line.join(",");
        text.push('\n');
    }
    let mut s = open(text.as_bytes(), "large.csv");
    drop(text);
    assert_eq!(count(s.workbook()), rows as usize * 5);
    s.set_cell_input(0, rows - 1, 4, "مجموع").unwrap();

    let saved = write_ods(s.workbook()).unwrap();
    let content = Package::read_all(&saved).text("content.xml").len();
    assert!(content > 32 * 1024 * 1024, "{content} bytes");
    let flat = write_fods(s.workbook()).unwrap();
    for (bytes, name) in [(saved, "large.ods"), (flat, "large.fods")] {
        let mut again = open(&bytes, name);
        drop(bytes);
        assert_eq!(count(again.workbook()), rows as usize * 5, "{name}");
        for row in [0, rows / 2, rows - 1] {
            assert_eq!(
                number(again.workbook(), 0, row, 3),
                f64::from(100_003 + row)
            );
        }
        let last = again.workbook().sheets[0].get_cell(rows - 1, 4).unwrap();
        assert_eq!(last.value, CellValue::text("مجموع"));
        again.set_cell_input(0, 0, 0, "1").unwrap();
        assert!(again.undo());
    }
}

#[test]
fn rows_of_an_outline_are_read_in_parts() {
    // Two million rows are too many for a sheet, so each of these has many cells.
    let cell = r#"<table:table-cell office:value-type="float" office:value="3"><text:p>3</text:p></table:table-cell>"#;
    let row = format!("<table:table-row>{}</table:table-row>", cell.repeat(25));
    let rows = row.repeat(1_000);
    let xml = format!(
        r#"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:mimetype="application/vnd.oasis.opendocument.spreadsheet"><office:body><office:spreadsheet><table:table table:name="First"><table:table-header-rows>{rows}</table:table-header-rows>{rows}<table:table-row-group table:display="false">{rows}<table:table-row-group>{rows}</table:table-row-group></table:table-row-group>{row}</table:table><table:table table:name="Second">{rows}</table:table></office:spreadsheet></office:body></office:document>"#
    );
    let wb = parse_bytes(xml.as_bytes(), Some("a.fods"), &SecurityLimits::desktop()).unwrap();
    let cells: Vec<usize> = wb.sheets.iter().map(|sheet| sheet.cells.len()).collect();
    assert_eq!(cells, [4_001 * 25, 1_000 * 25]);
    let first = &wb.sheets[0];
    for (row, outline) in [
        (0, 0),
        (1_999, 0),
        (2_000, 1),
        (2_999, 1),
        (3_000, 2),
        (3_999, 2),
    ] {
        let spec = first.rows.get(&row).cloned().unwrap_or_default();
        assert_eq!(
            (spec.outline, spec.hidden),
            (outline, outline > 0),
            "row {row}"
        );
    }
    assert!(first.rows[&4_000].collapsed && !first.rows[&4_000].hidden);
}

#[test]
fn large_arabic_rtl_sheet_round_trip() {
    // In a release build these are 800,000 different texts.
    let rows = million() / if cfg!(debug_assertions) { 4 } else { 1 };
    let text = |row: u32, col: u32| format!("بند رقم {}", row * 4 + col);
    let mut wb = Workbook::new("كبير", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("المبيعات");
    sheet.right_to_left = true;
    for row in 0..rows {
        for col in 0..4 {
            let value = CellValue::text(text(row, col));
            sheet.set_cell(
                row,
                col,
                Cell {
                    value,
                    ..Cell::default()
                },
            );
        }
        let value = CellValue::Number(f64::from(row));
        sheet.set_cell(
            row,
            4,
            Cell {
                value,
                ..Cell::default()
            },
        );
    }
    wb.sheets.push(sheet);
    let mut s = EditSession::from_workbook_with_limits(wb, &SecurityLimits::desktop());
    s.set_cell_input(0, 7, 1, "كلمة جديدة").unwrap();
    let saved = write_xlsx(s.workbook()).unwrap();
    let mut again = open(&saved, "كبير.xlsx");
    let sheet = &again.workbook().sheets[0];
    assert!(sheet.right_to_left && sheet.name == "المبيعات");
    assert!(sheet.cells == s.workbook().sheets[0].cells);
    drop(s);
    // The texts of the file and a new one, in one list.
    again.set_cell_input(0, rows - 1, 3, "النهاية").unwrap();
    let saved = write_xlsx(again.workbook()).unwrap();
    let last = open(&saved, "كبير.xlsx");
    assert!(last.workbook().sheets[0].cells == again.workbook().sheets[0].cells);
}

#[test]
fn shared_formulas_and_formats_are_read_across_parts() {
    // The formula of the first row fills a column that is read in many parts.
    let rows = 60_000;
    let mut xml = String::new();
    for row in 1..=rows {
        let formula = match row {
            1 => format!(r#"<f t="shared" ref="C1:C{rows}" si="0">A1+B1</f>"#),
            _ => r#"<f t="shared" si="0"/>"#.to_owned(),
        };
        let height = if row % 7 == 0 {
            r#" ht="30" customHeight="1""#
        } else {
            ""
        };
        xml += &format!(
            r#"<row r="{row}"{height}><c r="A{row}"><v>{row}</v></c><c r="B{row}" t="inlineStr"><is><t>&lt;row&gt; نص</t></is></c><c r="C{row}">{formula}<v>0</v></c></row>"#
        );
    }
    let bytes = stored(&package(&xml));
    let wb = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::desktop()).unwrap();
    let sheet = &wb.sheets[0];
    assert_eq!(sheet.cells.len(), rows as usize * 3);
    for row in [1, 2, rows / 2, rows] {
        let formula = sheet.get_cell(row - 1, 2).unwrap().formula.as_deref();
        assert_eq!(formula, Some(&*format!("A{row}+B{row}")));
        assert_eq!(
            sheet.get_cell(row - 1, 1).unwrap().value,
            CellValue::text("<row> نص")
        );
    }
    assert_eq!(sheet.rows.len(), rows as usize / 7);
}

#[test]
fn large_sheet_cross_column_sum_recalculates() {
    let rows = million();
    let mut s = open(&stored(&package(&numbers(1, rows, 0))), "large.xlsx");
    let other = 1;
    // Each number of a column is one more than the one above it.
    let sum = |col: u32, to: u32| (0..to).map(|row| f64::from(row + col)).sum::<f64>();
    for (row, col) in (20..).zip(0..5) {
        let column = COLUMNS[col as usize];
        s.set_cell_input(
            other,
            row,
            0,
            &format!("=SUM(Sales!{column}1:{column}50000)"),
        )
        .unwrap();
        assert_eq!(number(s.workbook(), other, row, 0), sum(col, 50_000));
    }
    s.set_cell_input(other, 30, 0, "=A21+A25").unwrap();
    s.set_cell_input(0, 49_999, 4, "0").unwrap();
    let less = sum(4, 50_000) - f64::from(49_999 + 4);
    assert_eq!(number(s.workbook(), other, 24, 0), less);
    assert_eq!(number(s.workbook(), other, 30, 0), sum(0, 50_000) + less);
    assert!(s.undo());
    assert_eq!(number(s.workbook(), other, 24, 0), sum(4, 50_000));
}

#[test]
fn single_edit_copies_only_touched_pages() {
    let rows = million();
    let mut s = open(&stored(&package(&numbers(1, rows, 0))), "large.xlsx");
    s.set_cell_input(0, 0, 6, "=A1+1").unwrap();
    let before = s.workbook().sheets[0].cells.clone();
    let all = before.pages_apart(&Default::default());
    assert!(all > 1_000, "{all} pages");
    let mut times = Vec::new();
    for row in 0..20 {
        let row = row * (rows / 20) + 9;
        let was = s.workbook().sheets[0].cells.clone();
        let start = std::time::Instant::now();
        s.set_cell_input(0, row, 1, "5").unwrap();
        times.push(start.elapsed());
        // The page of the cell, and that of the formula, which is worked out again.
        let apart = s.workbook().sheets[0].cells.pages_apart(&was);
        assert!((1..=2).contains(&apart), "{apart} of {all} pages");
    }
    times.sort_unstable();
    large::log(format_args!(
        "one edit of {} cells: median {:?}, longest {:?}",
        count(s.workbook()),
        times[times.len() / 2],
        times[times.len() - 1]
    ));
    for _ in 0..20 {
        assert!(s.undo());
    }
    assert!(s.workbook().sheets[0].cells == before);
}

#[test]
fn undo_redo_large_sheet_preserves_revision() {
    let mut s = open(&stored(&package(&numbers(1, 40_000, 0))), "large.xlsx");
    let mut revisions = vec![s.revision()];
    for text in ["1", "=B1*2", "", "نص"] {
        s.set_cell_input(0, 5, 2, text).unwrap();
        revisions.push(s.revision());
    }
    let after = s.workbook().sheets[0].cells.clone();
    for revision in revisions.iter().rev().skip(1) {
        assert!(s.undo());
        assert_eq!(s.revision(), *revision);
    }
    assert!(!s.can_undo() && !s.is_dirty());
    for revision in &revisions[1..] {
        assert!(s.redo());
        assert_eq!(s.revision(), *revision);
    }
    assert!(!s.can_redo() && s.workbook().sheets[0].cells == after);
}

#[test]
fn sparse_far_corner_does_not_allocate_rectangle() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "1").unwrap();
    s.set_cell_input(0, 1_048_575, 16_383, "2").unwrap();
    s.set_cell_input(0, 1, 0, "=SUM(A1,XFD1048576)").unwrap();
    let bytes = write_xlsx(s.workbook()).unwrap();
    let again = open(&bytes, "corner.xlsx");
    for wb in [s.workbook(), again.workbook()] {
        let cells = &wb.sheets[0].cells;
        assert_eq!(cells.len(), 3);
        assert!(cells.pages_apart(&Default::default()) <= 3);
        assert_eq!(cells.keys().next_back(), Some(&(1_048_575, 16_383)));
        assert_eq!(number(wb, 0, 1, 0), 3.);
    }
}

/// 499,990 numbers and an array formula for twenty cells.
fn array_beside(numbers: u32) -> Workbook {
    let mut wb = Workbook::new("array", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Main");
    for row in 0..numbers {
        let value = CellValue::Number(1.);
        sheet.set_cell(
            row,
            0,
            Cell {
                value,
                ..Cell::default()
            },
        );
    }
    let array = Cell {
        formula: Some(Arc::from("A1:A20*2")),
        array_range: Some(jadawel_core::model::MergedRange::clamped(0, 1, 19, 1)),
        ..Cell::default()
    };
    sheet.set_cell(0, 1, array);
    wb.sheets.push(sheet);
    wb.sheets.push(Sheet::new("Other"));
    wb
}

#[test]
fn failed_array_expansion_is_atomic() {
    let mut s = EditSession::from_workbook(array_beside(499_990));
    s.set_sheet_rtl(1, true).unwrap();
    let (revision, before) = (s.revision(), s.workbook().sheets[0].cells.clone());
    assert!(s.delete_sheet(1).is_err());
    assert!(s.set_cell_input(1, 0, 0, "1").is_err());
    assert_eq!((s.revision(), s.workbook().sheets.len()), (revision, 2));
    let cells = &s.workbook().sheets[0].cells;
    assert_eq!(cells.len(), 499_991);
    assert!(*cells == before && cells.pages_apart(&before) <= 1);
    drop(s);

    let limits = SecurityLimits::desktop();
    let mut s = EditSession::from_workbook_with_limits(array_beside(499_990), &limits);
    s.delete_sheet(1).unwrap();
    assert_eq!(count(s.workbook()), 499_990 + 20);
    assert_eq!(number(s.workbook(), 0, 19, 1), 2.);
}

#[test]
fn an_edit_that_is_too_large_to_keep_clears_the_history() {
    let mut s = open(&stored(&package(&numbers(1, million(), 0))), "large.xlsx");
    s.set_cell_input(0, 0, 0, "1").unwrap();
    assert!(s.can_undo());
    // Every cell moves.
    s.insert_rows(0, 0, 1).unwrap();
    assert!(!s.can_undo() && !s.can_redo());
    assert_eq!(number(s.workbook(), 0, 1, 0), 1.);
    s.set_cell_input(0, 0, 0, "2").unwrap();
    assert!(s.undo() && !s.can_undo());
}

#[test]
fn saved_large_workbook_and_recovery_copy_reopen_under_same_policy() {
    // More than the million cells that a copy could have before.
    let rows = million() + if cfg!(debug_assertions) { 0 } else { 5_000 };
    let mut s = open(&stored(&package(&numbers(1, rows, 0))), "large.xlsx");
    s.set_cell_input(0, 3, 3, "لم يُحفظ").unwrap();
    let copy =
        jadawel_core::recovery::write(s.workbook().clone(), ExcelKind::Xlsx, &Default::default())
            .unwrap();
    assert_eq!(copy.lost, []);
    let recovered = jadawel_core::recovery::open(&copy.bytes, "large.xlsx").unwrap();
    assert!(recovered.sheets[0].cells == s.workbook().sheets[0].cells);
    // Work goes on with it, and it can be saved.
    let mut s = EditSession::from_workbook(recovered);
    s.set_cell_input(0, 4, 4, "5").unwrap();
    let saved = write_xlsx(s.workbook()).unwrap();
    let again = open(&saved, "large.xlsx");
    assert!(again.workbook().sheets[0].cells == s.workbook().sheets[0].cells);
}

#[test]
fn a_format_beside_a_million_cells_is_saved() {
    let mut s = open(&stored(&package(&numbers(1, million(), 0))), "large.xlsx");
    let patch = jadawel_core::StylePatch {
        bold: Some(true),
        ..Default::default()
    };
    s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
    let saved = write_xlsx(s.workbook()).unwrap();
    let again = open(&saved, "large.xlsx");
    let wb = again.workbook();
    let is_bold = |col| {
        let cell = wb.sheets[0].get_cell(0, col).unwrap();
        wb.style(cell.style_id).font.bold
    };
    assert!(is_bold(0) && !is_bold(1));
    assert_eq!(count(wb), million() as usize * 5 + 20);
}
