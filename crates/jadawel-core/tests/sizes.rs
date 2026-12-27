//! Row heights and column widths: exact, fitted, hidden, and kept in a saved file.
use jadawel_core::edit::{
    StylePatch, HIDE_ALL_MESSAGE, MAX_COL_WIDTH_PX, MAX_RANGE_EDIT_CELLS, MAX_ROW_HEIGHT_PX,
};
use jadawel_core::layout::{HeaderHit, Viewport};
use jadawel_core::model::{MergedRange, Sheet, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use jadawel_core::text::MetricTextMeasurer;
use jadawel_core::write::write_xlsx;
use jadawel_core::{
    parse_bytes, Clip, EditSession, FillDirection, GridLayout, PasteMode, SecurityLimits, Workbook,
};
use std::io::{Cursor, Read, Write};
use std::sync::Arc;

const LAST_ROW: u32 = MAX_EXCEL_ROWS - 1;
const LAST_COL: u32 = MAX_EXCEL_COLS - 1;

fn session() -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.set_text_measurer(Arc::new(MetricTextMeasurer));
    s
}

fn sheet(s: &EditSession) -> &Sheet {
    &s.workbook().sheets[0]
}

fn save(book: &Workbook) -> Vec<u8> {
    let bytes = write_xlsx(book).unwrap();
    // CI checks these files with the validator of the Open XML SDK.
    if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
        let test = std::thread::current().name().unwrap_or("test").to_owned();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(std::path::Path::new(&dir).join(test + ".xlsx"), &bytes).unwrap();
    }
    bytes
}

fn open(bytes: &[u8]) -> Workbook {
    parse_bytes(bytes, Some("copy.xlsx"), &SecurityLimits::default()).unwrap()
}

fn part(bytes: &[u8], name: &str) -> String {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut text = String::new();
    let mut file = archive.by_name(name).unwrap();
    file.read_to_string(&mut text).unwrap();
    text
}

/// The same package with another first sheet.
fn with_sheet(bytes: &[u8], xml: &str) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).unwrap();
        let mut data = Vec::new();
        file.read_to_end(&mut data).unwrap();
        if file.name().unwrap() == "xl/worksheets/sheet1.xml" {
            data = xml.as_bytes().to_vec();
        }
        out.start_file(
            file.name().unwrap().into_owned(),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        out.write_all(&data).unwrap();
    }
    out.finish().unwrap().into_inner()
}

fn wrap() -> StylePatch {
    StylePatch {
        wrap_text: Some(true),
        ..StylePatch::default()
    }
}

#[test]
fn several_lines_take_one_size_in_one_undo_step() {
    let mut s = session();
    let usual = (sheet(&s).col_width_px(0), sheet(&s).row_height_px(0));
    s.set_col_widths(0, 1..=3, 120.0).unwrap();
    s.set_row_heights(0, 2..=4, 40.0).unwrap();
    for i in 0..6 {
        let width = if (1..=3).contains(&i) { 120.0 } else { usual.0 };
        let height = if (2..=4).contains(&i) { 40.0 } else { usual.1 };
        assert_eq!(sheet(&s).col_width_px(i), width);
        assert_eq!(sheet(&s).row_height_px(i), height);
    }
    assert!(s.undo());
    assert_eq!(sheet(&s).row_height_px(3), usual.1);
    assert_eq!(sheet(&s).col_width_px(2), 120.0);
    assert!(s.undo());
    assert_eq!(sheet(&s).col_width_px(2), usual.0);
    assert!(s.redo());
    assert_eq!(sheet(&s).col_width_px(2), 120.0);

    s.set_col_widths(0, 0..=0, 1e9).unwrap();
    s.set_row_heights(0, 0..=0, 1e9).unwrap();
    assert_eq!(sheet(&s).col_width_px(0), MAX_COL_WIDTH_PX);
    assert_eq!(sheet(&s).row_height_px(0), MAX_ROW_HEIGHT_PX);
    for wrong in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert!(s.set_col_widths(0, 0..=0, wrong).is_err());
        assert!(s.set_row_heights(0, 0..=0, wrong).is_err());
    }
}

#[test]
fn the_whole_sheet_takes_one_height() {
    let mut s = session();
    s.set_row_heights(0, 3..=3, 90.0).unwrap();
    s.hide_rows(0, 5..=6).unwrap();
    s.set_row_heights(0, 0..=LAST_ROW, 32.0).unwrap();
    for row in [0, 3, 5, 700_000, LAST_ROW] {
        assert_eq!(sheet(&s).row_height_px(row), 32.0);
        assert!(!sheet(&s).is_row_hidden(row));
    }
    let bytes = save(s.workbook());
    assert!(part(&bytes, "xl/worksheets/sheet1.xml").contains("customHeight=\"1\""));
    assert_eq!(open(&bytes).sheets[0].row_height_px(9), 32.0);
    assert!(s
        .set_row_heights(0, 0..=MAX_RANGE_EDIT_CELLS as u32, 30.0)
        .is_err());
}

#[test]
fn best_fit_follows_the_longest_text() {
    let mut s = session();
    s.set_cell_input(0, 0, 0, "short").unwrap();
    s.set_cell_input(
        0,
        0,
        1,
        "a text that is much longer than the column is wide",
    )
    .unwrap();
    s.set_cell_input(0, 1, 1, "tiny").unwrap();
    s.set_cell_input(
        0,
        0,
        2,
        "a text that is much longer than the column is wide",
    )
    .unwrap();
    s.set_cell_input(0, 5, 2, "=1+1").unwrap();
    let usual = sheet(&s).col_width_px(3);
    s.fit_cols(0, 0..=3).unwrap();
    let widths: Vec<f32> = (0..4).map(|c| sheet(&s).col_width_px(c)).collect();
    assert!(widths[0] < usual && widths[0] > 20.0, "{widths:?}");
    assert!(widths[1] > 3.0 * usual, "{widths:?}");
    assert_eq!(widths[1], widths[2]);
    assert_eq!(widths[3], usual, "an empty column stays as it is");
    assert!(s.undo());
    assert_eq!(sheet(&s).col_width_px(1), usual);

    // A larger bold font needs more room.
    let style = StylePatch {
        bold: Some(true),
        font_size_pt: Some(24.0),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 0, 0, 0, &style).unwrap();
    s.fit_cols(0, 0..=0).unwrap();
    assert!(sheet(&s).col_width_px(0) > 1.5 * widths[0]);

    // A title over several columns does not widen the first one, and hidden rows do not count.
    let mut s = session();
    s.set_cell_input(0, 0, 0, "a title across the whole table, long enough")
        .unwrap();
    s.merge_cells(0, 0, 0, 0, 3).unwrap();
    s.set_cell_input(0, 1, 0, "hidden but very long text in the column")
        .unwrap();
    s.hide_rows(0, 1..=1).unwrap();
    s.set_cell_input(0, 2, 0, "ab").unwrap();
    s.fit_cols(0, 0..=0).unwrap();
    assert!(sheet(&s).col_width_px(0) < 40.0);
}

#[test]
fn wrapped_rows_grow_and_shrink_with_their_text() {
    let mut s = session();
    let usual = sheet(&s).row_height_px(0);
    let long = "one two three four five six seven eight nine ten eleven twelve";
    s.set_cell_input(0, 0, 0, long).unwrap();
    assert_eq!(sheet(&s).row_height_px(0), usual);
    s.set_range_style(0, 0, 0, 1, 0, &wrap()).unwrap();
    let wrapped = sheet(&s).row_height_px(0);
    assert!(wrapped > 3.0 * usual, "{wrapped}");
    assert_eq!(sheet(&s).row_height_px(1), usual);
    // The style and the height are one step.
    assert!(s.undo());
    assert_eq!(sheet(&s).row_height_px(0), usual);
    assert!(s.redo());
    assert_eq!(sheet(&s).row_height_px(0), wrapped);

    s.set_cell_input(0, 0, 0, "one").unwrap();
    assert_eq!(sheet(&s).row_height_px(0), usual);
    s.set_cell_input(0, 1, 0, "one\ntwo\nthree").unwrap();
    assert!(sheet(&s).row_height_px(1) > 2.0 * usual);

    // A height that the user chose stays, until the row is fitted again.
    s.set_row_heights(0, 0..=0, 30.0).unwrap();
    s.set_cell_input(0, 0, 0, long).unwrap();
    assert_eq!(sheet(&s).row_height_px(0), 30.0);
    s.fit_rows(0, 0..=0).unwrap();
    assert_eq!(sheet(&s).row_height_px(0), wrapped);

    // The file says which heights are the user's.
    s.set_row_heights(0, 4..=4, 50.0).unwrap();
    let bytes = save(s.workbook());
    let xml = part(&bytes, "xl/worksheets/sheet1.xml");
    let row = |n: u32| {
        let start = xml.find(&format!("<row r=\"{n}\"")).unwrap();
        xml[start..].split('>').next().unwrap().to_owned()
    };
    assert!(!row(1).contains("customHeight"), "{}", row(1));
    assert!(row(5).contains("customHeight=\"1\""), "{}", row(5));
    let mut again = EditSession::from_workbook(open(&bytes));
    again.set_text_measurer(Arc::new(MetricTextMeasurer));
    again.set_cell_input(0, 0, 0, "one").unwrap();
    assert_eq!(sheet(&again).row_height_px(0), usual);
}

#[test]
fn hidden_lines_come_back_with_their_size() {
    let mut s = session();
    s.set_col_widths(0, 1..=1, 130.0).unwrap();
    s.set_row_heights(0, 1..=1, 50.0).unwrap();
    s.hide_cols(0, 1..=2).unwrap();
    s.hide_rows(0, 1..=2).unwrap();
    for i in 1..=2 {
        assert!(sheet(&s).is_col_hidden(i) && sheet(&s).is_row_hidden(i));
    }
    let book = open(&save(s.workbook()));
    assert!(book.sheets[0].is_col_hidden(2) && book.sheets[0].is_row_hidden(2));
    let mut s = EditSession::from_workbook(book);
    s.show_cols(0, 0..=3).unwrap();
    s.show_rows(0, 0..=3).unwrap();
    assert!((0..5).all(|i| !sheet(&s).is_col_hidden(i) && !sheet(&s).is_row_hidden(i)));
    assert!((sheet(&s).col_width_px(1) - 130.0).abs() < 1.0);
    assert_eq!(sheet(&s).row_height_px(1), 50.0);
}

#[test]
fn something_always_stays_visible() {
    let mut s = session();
    for result in [s.hide_rows(0, 0..=LAST_ROW), s.hide_cols(0, 0..=LAST_COL)] {
        assert!(result.unwrap_err().to_string().contains(HIDE_ALL_MESSAGE));
    }
    s.hide_cols(0, 1..=LAST_COL).unwrap();
    s.hide_rows(0, 1..=LAST_ROW).unwrap();
    assert!(s.hide_cols(0, 0..=0).is_err() && s.hide_rows(0, 0..=0).is_err());
    assert!(!s.workbook().sheets[0].is_row_hidden(0));
}

#[test]
fn the_rest_of_a_sheet_can_be_hidden_and_saved() {
    let mut s = session();
    s.set_cell_input(0, 0, 0, "a").unwrap();
    s.set_cell_input(0, 9, 3, "b").unwrap();
    s.hide_rows(0, 10..=LAST_ROW).unwrap();
    s.hide_cols(0, 4..=LAST_COL).unwrap();
    let bytes = save(s.workbook());
    let xml = part(&bytes, "xl/worksheets/sheet1.xml");
    assert!(xml.len() < 5_000, "{} bytes", xml.len());
    assert!(xml.contains("zeroHeight=\"1\""));
    assert!(xml.contains("min=\"5\" max=\"16384\""), "{xml}");
    let book = open(&bytes);
    let hidden = |row| book.sheets[0].is_row_hidden(row);
    assert!((0..10).all(|row| !hidden(row)));
    assert!([10, 11, 5_000, LAST_ROW].into_iter().all(hidden));
    assert!(book.sheets[0].is_col_hidden(LAST_COL) && !book.sheets[0].is_col_hidden(3));

    // Rows and columns can still be inserted, and the rest stays hidden.
    let mut s = EditSession::from_workbook(book);
    s.insert_rows(0, 5, 2).unwrap();
    s.insert_cols(0, 1, 1).unwrap();
    assert!(!sheet(&s).is_col_hidden(4) && sheet(&s).is_col_hidden(5));
    s.delete_cols(0, 1, 1).unwrap();
    assert!(!sheet(&s).is_col_hidden(3) && sheet(&s).is_col_hidden(LAST_COL));
    assert!(!sheet(&s).is_row_hidden(11) && sheet(&s).is_row_hidden(12));
    s.delete_rows(0, 5, 2).unwrap();
    assert!(!sheet(&s).is_row_hidden(9));
    assert!(sheet(&s).is_row_hidden(10) && sheet(&s).is_row_hidden(LAST_ROW));
    s.show_rows(0, 0..=LAST_ROW).unwrap();
    assert!(!sheet(&s).is_row_hidden(LAST_ROW));
}

#[test]
fn a_run_of_many_rows_is_hidden_in_the_file() {
    let mut s = session();
    s.set_cell_input(0, 5_000, 0, "end").unwrap();
    s.hide_rows(0, 1_000..=3_999).unwrap();
    s.show_rows(0, 2_000..=2_000).unwrap();
    let book = open(&save(s.workbook()));
    for (row, hidden) in [
        (999, false),
        (1_000, true),
        (1_999, true),
        (2_000, false),
        (2_001, true),
        (3_999, true),
        (4_000, false),
    ] {
        assert_eq!(book.sheets[0].is_row_hidden(row), hidden, "{row}");
    }
}

#[test]
fn a_filter_keeps_the_rows_that_it_hides() {
    let mut s = session();
    for (r, text) in ["Kind", "a", "b", "a"].iter().enumerate() {
        s.set_cell_input(0, r as u32, 0, text).unwrap();
    }
    let usual = sheet(&s).row_height_px(2);
    let range = MergedRange::clamped(0, 0, 3, 0);
    s.filter_values(0, range, 0, ["a".to_string()].into())
        .unwrap();
    s.set_row_heights(0, 1..=3, 60.0).unwrap();
    s.show_rows(0, 0..=5).unwrap();
    assert!(sheet(&s).is_row_hidden(2), "the filter still hides it");
    // Whole columns, too, change only what is shown.
    let bold = StylePatch {
        bold: Some(true),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 0, LAST_ROW, 0, &bold).unwrap();
    s.clear_filter(0).unwrap();
    assert_eq!(sheet(&s).row_height_px(1), 60.0);
    assert_eq!(sheet(&s).row_height_px(2), usual);
    let book = s.workbook();
    let is_bold = |row| book.style(sheet(&s).get_cell(row, 0).unwrap().style_id);
    assert!(is_bold(1).font.bold && !is_bold(2).font.bold && is_bold(3).font.bold);
}

#[test]
fn whole_rows_and_columns_have_a_format() {
    let mut s = session();
    s.set_cell_input(0, 2, 1, "kept").unwrap();
    let bold = StylePatch {
        bold: Some(true),
        ..StylePatch::default()
    };
    let italic = StylePatch {
        italic: Some(true),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 1, LAST_ROW, 1, &bold).unwrap();
    s.set_range_style(0, 2, 0, 2, LAST_COL, &italic).unwrap();
    assert!(sheet(&s).cells.len() < 5, "no cell for every empty place");
    s.set_cell_input(0, 900_000, 1, "far").unwrap();
    s.set_cell_input(0, 2, 7, "right").unwrap();
    let check = |book: &Workbook| {
        let look = |row, col| {
            let id = book.sheets[0].get_cell(row, col).unwrap().style_id;
            (book.style(id).font.bold, book.style(id).font.italic)
        };
        assert_eq!(look(900_000, 1), (true, false));
        assert_eq!(look(2, 7), (false, true));
        assert_eq!(look(2, 1), (true, true), "where they cross, both");
    };
    check(s.workbook());
    check(&open(&save(s.workbook())));
    // Clearing a cell keeps the format of its line.
    s.clear_range(0, 900_000, 1, 900_000, 1).unwrap();
    s.set_cell_input(0, 900_000, 1, "again").unwrap();
    check(s.workbook());
}

#[test]
fn sheets_that_hide_missing_rows_open_the_same() {
    let s = session();
    let base = save(s.workbook());
    let head = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#;
    let xml = format!(
        r#"{head}<sheetFormatPr defaultRowHeight="15" zeroHeight="1"/><cols><col min="1" max="16384" width="20" customWidth="1"/></cols><sheetData><row r="1"/><row r="3"><c r="A3"><v>1</v></c></row></sheetData></worksheet>"#
    );
    let book = open(&with_sheet(&base, &xml));
    let first = &book.sheets[0];
    let hidden: Vec<bool> = (0..5).map(|row| first.is_row_hidden(row)).collect();
    assert_eq!(hidden, [false, true, false, true, true]);
    assert_eq!(first.col_width_px(0), first.col_width_px(LAST_COL));
    // Columns that overlap in a damaged file do not take forever.
    let cols = r#"<col min="1" max="16384" width="9"/>"#.repeat(20_000);
    let xml = format!("{head}<cols>{cols}</cols><sheetData/></worksheet>");
    let _ = parse_bytes(
        &with_sheet(&base, &xml),
        Some("a.xlsx"),
        &SecurityLimits::default(),
    );
}

#[test]
fn saved_panes_follow_freeze_edits_without_reviving_a_split() {
    for state in ["split", "frozenSplit"] {
        let xml = format!(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetPr><tabColor theme="4" tint="0.25"/></sheetPr><sheetViews><sheetView workbookViewId="0" zoomScale="120" topLeftCell="C3"><pane state="{state}" xSplit="2" ySplit="1" activePane="bottomRight" topLeftCell="F7"/><selection pane="bottomRight" activeCell="G8" sqref="G8:H9"/></sheetView></sheetViews><sheetData/></worksheet>"#
        );
        let file = with_sheet(&save(session().workbook()), &xml);
        for rebuild in [false, true] {
            let mut book = open(&file);
            if rebuild {
                book.forget_source();
            }
            let mut s = EditSession::from_workbook(book);
            let text = part(&save(s.workbook()), "xl/worksheets/sheet1.xml");
            assert!(text.contains(&format!("state=\"{state}\"")));
            for attr in [
                r#"theme="4""#,
                r#"tint="0.25""#,
                r#"sqref="G8:H9""#,
                r#"topLeftCell="F7""#,
            ] {
                assert!(text.contains(attr));
            }
            s.set_freeze_panes(0, 3, 0).unwrap();
            let frozen = open(&save(s.workbook()));
            assert_eq!(frozen.sheets[0].freeze_panes.frozen_rows, 3);
            s.set_freeze_panes(0, 0, 0).unwrap();
            let text = part(&save(s.workbook()), "xl/worksheets/sheet1.xml");
            assert!(!text.contains("<pane") && !text.contains("G8:H9"));
            assert!(text.contains(r#"zoomScale="120""#));
        }
    }
}

#[test]
fn excel_view_and_groups_survive_both_save_paths() {
    let xml = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetPr><tabColor rgb="FF226688"/><outlinePr summaryBelow="0" summaryRight="0"/><pageSetUpPr fitToPage="1" autoPageBreaks="0"/></sheetPr><sheetViews><sheetView workbookViewId="0" rightToLeft="1" view="pageLayout" showRowColHeaders="0" showZeros="0" zoomScale="85" zoomScalePageLayoutView="85"><pane state="split" xSplit="2010.5" ySplit="900" activePane="bottomRight" topLeftCell="D8"/><selection pane="topLeft" activeCell="A1" sqref="A1"/><selection pane="bottomRight" activeCell="E9" sqref="E9:F10"/></sheetView></sheetViews><cols><col min="1" max="1" collapsed="1"/><col min="2" max="16384" width="12.345" customWidth="0" bestFit="1" style="0" hidden="1" outlineLevel="2"/></cols><sheetData><row r="1" collapsed="1"/><row r="2" hidden="1" outlineLevel="1"/></sheetData></worksheet>"#;
    let file = with_sheet(&save(session().workbook()), xml);
    for rebuild in [false, true] {
        let mut book = open(&file);
        if rebuild {
            book.forget_source();
        }
        let mut s = EditSession::from_workbook(book);
        s.set_cell_input(0, 0, 0, "changed").unwrap();
        s.set_col_widths(0, 1025..=1025, 140.).unwrap();
        let bytes = save(s.workbook());
        let text = part(&bytes, "xl/worksheets/sheet1.xml");
        let doc = roxmltree::Document::parse(&text).unwrap();
        let node = |name: &str| doc.descendants().find(|n| n.has_tag_name(name)).unwrap();
        for (tag, name, value) in [
            ("tabColor", "rgb", "FF226688"),
            ("outlinePr", "summaryBelow", "0"),
            ("pageSetUpPr", "fitToPage", "1"),
            ("pageSetUpPr", "autoPageBreaks", "0"),
            ("sheetView", "showZeros", "0"),
            ("sheetView", "showRowColHeaders", "0"),
            ("sheetView", "view", "pageLayout"),
            ("sheetView", "zoomScalePageLayoutView", "85"),
            ("pane", "xSplit", "2010.5"),
        ] {
            assert_eq!(node(tag).attribute(name), Some(value));
        }
        let changed = doc
            .descendants()
            .find(|n| n.attribute("min") == Some("1026"))
            .unwrap();
        assert_eq!(changed.attribute("customWidth"), Some("1"));
        assert!(!changed.has_attribute("bestFit"));
        let end = doc
            .descendants()
            .find(|n| n.attribute("max") == Some("16384"))
            .unwrap();
        for (name, value) in [
            ("width", "12.345"),
            ("customWidth", "0"),
            ("bestFit", "1"),
            ("style", "0"),
        ] {
            assert_eq!(end.attribute(name), Some(value));
        }
        let saved = open(&bytes);
        let sh = &saved.sheets[0];
        assert!(sh.right_to_left && sh.tab_color.is_some());
        assert_eq!(sh.opening_view(), (Some(85), Some((7, 3)), Some((8, 4))));
        assert!(sh.columns[&LAST_COL].hidden && sh.columns[&0].collapsed);
        assert_eq!(sh.columns[&LAST_COL].outline, 2);
        assert!(sh.rows[&0].collapsed && sh.rows[&1].hidden);
        assert_eq!(sh.rows[&1].outline, 1);
    }
}

#[test]
fn sizes_are_changed_in_the_opened_file() {
    let base = save(session().workbook());
    let xml = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetFormatPr defaultRowHeight="15" thickBottom="1" zeroHeight="1"/><cols><col min="1" max="16384" width="20" customWidth="1" bestFit="1"/></cols><sheetData><row r="1"/><row r="3"><c r="A3"><v>1</v></c></row></sheetData></worksheet>"#;
    let file = with_sheet(&base, xml);
    let shape = |book: &Workbook| {
        let first = &book.sheets[0];
        let rows: Vec<bool> = (0..6).map(|row| first.is_row_hidden(row)).collect();
        (rows, first.row_height_px(0), first.col_width_px(LAST_COL))
    };

    // Typing changes neither.
    let mut s = EditSession::from_workbook(open(&file));
    let before = shape(s.workbook());
    s.set_cell_input(0, 0, 0, "x").unwrap();
    assert_eq!(shape(&open(&save(s.workbook()))), before);

    // Rows that were hidden by default are shown, and one column gets another width.
    s.show_rows(0, 0..=LAST_ROW).unwrap();
    s.set_col_widths(0, 3..=3, 200.0).unwrap();
    let now = open(&save(s.workbook()));
    assert_eq!(shape(&now), shape(s.workbook()));
    assert!((0..6).all(|row| !now.sheets[0].is_row_hidden(row)));
    let width = |col| now.sheets[0].col_width_px(col);
    assert_eq!((width(2), width(LAST_COL)), (before.2, before.2));
    assert!((width(3) - 200.0).abs() < 1.0);

    // All rows but the first ones are hidden, and the others get one height.
    let mut s = EditSession::from_workbook(open(&base));
    s.hide_rows(0, 5..=LAST_ROW).unwrap();
    s.set_row_heights(0, 0..=LAST_ROW, 40.0).unwrap();
    let now = open(&save(s.workbook()));
    assert_eq!(shape(&now), shape(s.workbook()));
    assert!((now.sheets[0].row_height_px(2) - 40.0).abs() < 1.0);
}

#[test]
fn the_headers_are_found_from_both_sides() {
    for rtl in [false, true] {
        let mut s = EditSession::new_blank(rtl);
        s.set_col_widths(0, 0..=9, 100.0).unwrap();
        s.set_row_heights(0, 0..=9, 40.0).unwrap();
        s.hide_cols(0, 2..=2).unwrap();
        let layout = GridLayout::for_editor(sheet(&s));
        for zoom in [1.0, 2.0] {
            let vp = Viewport {
                width: 1_000.0,
                height: 800.0,
                zoom,
                show_headers: true,
                ..Viewport::default()
            };
            let (left, top) = (layout.header_col_width(), layout.header_row_height());
            // From where the headers meet, whatever the direction.
            let at = |x: f32, y: f32| {
                let x = x * zoom;
                layout.header_at(if rtl { vp.width - x } else { x }, y * zoom, &vp)
            };
            assert_eq!(at(2.0, 2.0), Some(HeaderHit::Corner));
            assert_eq!(at(left + 50.0, 5.0), Some(HeaderHit::Column(0)));
            assert_eq!(at(left + 99.0, 5.0), Some(HeaderHit::ColumnEdge(0)));
            assert_eq!(at(left + 101.0, 5.0), Some(HeaderHit::ColumnEdge(0)));
            assert_eq!(at(left + 250.0, 5.0), Some(HeaderHit::Column(3)));
            assert_eq!(at(5.0, top + 20.0), Some(HeaderHit::Row(0)));
            assert_eq!(at(5.0, top + 79.0), Some(HeaderHit::RowEdge(1)));
            assert_eq!(at(left + 50.0, top + 20.0), None);
        }
    }
}

#[test]
fn pasted_cells_fit_their_column_and_row() {
    let mut s = session();
    let patch = StylePatch {
        bold: Some(true),
        ..wrap()
    };
    s.set_range_style(0, 0, 1, LAST_ROW, 1, &patch).unwrap();
    let usual = sheet(&s).row_height_px(0);
    let clip = Clip::from_text("\"one\ntwo\nthree\"").unwrap();
    let at = MergedRange::clamped(3, 1, 3, 1);
    s.paste(0, at, &clip, PasteMode::Values).unwrap();
    let cell = sheet(&s).get_cell(3, 1).unwrap();
    assert!(s.workbook().style(cell.style_id).font.bold);
    assert!(sheet(&s).row_height_px(3) > 2.0 * usual);
    assert!(s.undo());
    assert_eq!(sheet(&s).row_height_px(3), usual);
}

fn bold() -> StylePatch {
    StylePatch {
        bold: Some(true),
        ..StylePatch::default()
    }
}

/// A selection cannot start in a hidden row, so all of the sheet comes without it.
#[test]
fn all_of_a_sheet_with_hidden_edges_is_formatted_as_a_whole() {
    let mut s = session();
    s.set_cell_input(0, 1, 1, "a").unwrap();
    s.hide_rows(0, 0..=1).unwrap();
    s.hide_rows(0, LAST_ROW - 5_000..=LAST_ROW).unwrap();
    s.show_rows(0, 1..=1).unwrap();
    s.hide_cols(0, 0..=0).unwrap();
    s.set_range_style(0, 1, 1, LAST_ROW - 5_001, LAST_COL, &bold())
        .unwrap();
    assert!(sheet(&s).rows.len() < 5, "{} rows", sheet(&s).rows.len());
    let at = |s: &EditSession, row, col| {
        let style = sheet(s).empty_style(row, col).unwrap_or(0);
        s.workbook().style(style).font.bold
    };
    assert!(at(&s, 0, 0) && at(&s, 900_000, 7_000));
    s.set_cell_input(0, 1, 1, "b").unwrap();
    assert!(s.can_undo());
    save(s.workbook());

    // One whole column, and one whole row.
    let mut s = session();
    s.hide_rows(0, 0..=0).unwrap();
    s.set_range_style(0, 1, 2, LAST_ROW, 2, &bold()).unwrap();
    assert!(at(&s, 500, 2) && !at(&s, 500, 3));
    s.hide_cols(0, 0..=0).unwrap();
    s.set_range_style(0, 5, 1, 5, LAST_COL, &bold()).unwrap();
    assert!(at(&s, 5, 9_000) && !at(&s, 6, 9_000));
    assert_eq!(sheet(&s).cells.len(), 1, "only where the two cross");
    // The height of all the rows.
    s.set_row_heights(0, 1..=LAST_ROW, 30.0).unwrap();
    assert_eq!(sheet(&s).row_height_px(700_000), 30.0);

    // A selection that ends sooner is no whole column, and too long for rows of its own.
    let mut s = session();
    s.hide_rows(0, 0..=0).unwrap();
    let most = s.set_range_style(0, 1, 0, LAST_ROW - 1, LAST_COL, &bold());
    assert!(most.is_err());
    assert!(sheet(&s).rows.len() < 5);
}

/// Pixels of a width in a file, as ECMA-376 part 1, 18.3.1.13 has it.
fn excel_pixels(width: f64) -> f64 {
    let digit = 7.0_f64;
    ((256.0 * width + (128.0 / digit).trunc()) / 256.0 * digit).trunc()
}

fn widths_in_file(bytes: &[u8]) -> Vec<f64> {
    let xml = part(bytes, "xl/worksheets/sheet1.xml");
    let columns = xml.split("<col ").skip(1);
    columns
        .map(|col| col.split("width=\"").nth(1).unwrap())
        .map(|rest| rest.split('"').next().unwrap().parse().unwrap())
        .collect()
}

#[test]
fn columns_are_as_wide_in_excel_and_numbers_fit_there() {
    let mut s = session();
    let sizes = [3.0_f32, 11.0, 12.0, 64.0, 145.0, 333.0, MAX_COL_WIDTH_PX];
    for (col, px) in (0..).zip(sizes) {
        s.set_col_widths(0, col..=col, px).unwrap();
    }
    let bytes = save(s.workbook());
    let found: Vec<f64> = widths_in_file(&bytes);
    let pixels: Vec<f32> = found.iter().map(|&w| excel_pixels(w) as f32).collect();
    assert_eq!(pixels, sizes);
    let xml = part(&bytes, "xl/worksheets/sheet1.xml");
    assert!(xml.contains("defaultColWidth=\"9.140625\""), "{xml}");
    let book = open(&bytes);
    for (col, px) in (0..).zip(sizes) {
        assert_eq!(book.sheets[0].col_width_px(col), px);
    }

    // Excel shows #### when a number is wider than its column without the padding.
    let mut s = session();
    for (col, digits) in (0..).zip([1_usize, 5, 11]) {
        s.set_cell_input(0, 0, col, &"8".repeat(digits)).unwrap();
        s.fit_cols(0, col..=col).unwrap();
        let width = widths_in_file(&save(s.workbook()))[col as usize];
        let room = excel_pixels(width) - 5.0;
        assert!(room >= 7.0 * digits as f64, "{digits} digits in {room} px");
    }
}

#[test]
fn undo_steps_share_the_columns_that_they_have_in_common() {
    let mut s = session();
    s.set_col_widths(0, 0..=LAST_COL, 90.0).unwrap();
    // Each step held half a megabyte of widths, of 16 in all.
    for i in 0..100 {
        s.set_cell_input(0, i, 0, "1").unwrap();
    }
    for _ in 0..100 {
        assert!(s.undo());
    }
    assert_eq!(sheet(&s).col_width_px(5), 90.0);
    assert!(s.undo());
    assert_eq!(sheet(&s).col_width_px(5), 64.0);
}

#[test]
fn all_rows_can_be_as_high_as_one() {
    let mut s = session();
    s.set_cell_input(0, 0, 0, "x").unwrap();
    s.set_row_heights(0, 0..=LAST_ROW, MAX_ROW_HEIGHT_PX)
        .unwrap();
    assert_eq!(sheet(&s).default_row_height_px, MAX_ROW_HEIGHT_PX);
    let bytes = save(s.workbook());
    assert!(part(&bytes, "xl/worksheets/sheet1.xml").contains("defaultRowHeight=\"409.5"));
    let book = open(&bytes);
    assert_eq!(book.sheets[0].default_row_height_px, MAX_ROW_HEIGHT_PX);
}

#[test]
fn a_whole_column_is_filled_down_to_the_last_used_row() {
    let mut s = session();
    s.set_cell_input(0, 0, 0, "=B1*2").unwrap();
    for row in 0..5 {
        s.set_cell_input(0, row, 1, "4").unwrap();
    }
    s.fill_range(0, 0, 0, LAST_ROW, 0, FillDirection::Down)
        .unwrap();
    let book = s.workbook();
    assert_eq!(book.sheets[0].formatted_cell_text(4, 0, book), "8");
    assert_eq!(book.sheets[0].cells.len(), 10);
    // A whole row goes to the last used column.
    s.fill_range(0, 0, 0, 0, LAST_COL, FillDirection::Right)
        .unwrap();
    let cell = sheet(&s).get_cell(0, 1).unwrap();
    assert_eq!(cell.formula.as_deref(), Some("C1*2"));
    assert_eq!(sheet(&s).cells.len(), 10);
}

#[test]
fn folded_outlines_survive_both_excel_paths_and_ods() {
    use jadawel_core::edit::outline::Outline;
    let mut s = session();
    s.set_cell_input(0, 2, 2, "summary").unwrap();
    let base = save(s.workbook());
    for keep in [true, false] {
        let mut wb = open(&base);
        if !keep {
            wb.forget_source();
        }
        let mut s = EditSession::from_workbook(wb);
        for cols in [false, true] {
            s.outline(0, cols, 0, 1, Outline::Group).unwrap();
            s.outline(0, cols, 2, 2, Outline::Detail(false)).unwrap();
        }
        let bytes = save(s.workbook());
        let ods = jadawel_core::write_ods(s.workbook()).unwrap();
        for wb in [
            open(&bytes),
            parse_bytes(&ods, Some("groups.ods"), &SecurityLimits::default()).unwrap(),
        ] {
            let sh = &wb.sheets[0];
            assert_eq!(sh.outline_depths(), [1, 1]);
            assert!(sh.rows[&2].collapsed && sh.columns[&2].collapsed);
            assert!(sh.rows[&0].hidden && sh.columns[&1].hidden);
            let mut edit = EditSession::from_workbook(wb);
            edit.outline(0, false, 2, 2, Outline::Detail(true)).unwrap();
            assert!(!sheet(&edit).is_row_hidden(1));
            assert!(sheet(&edit).is_col_hidden(1));
            edit.outline(0, false, 0, 0, Outline::Clear).unwrap();
            assert_eq!(sheet(&edit).outline_depths(), [0, 0]);
        }
    }
}

#[test]
fn automatic_outlines_and_mirrored_level_buttons() {
    use jadawel_core::edit::outline::Outline;
    for rtl in [false, true] {
        let mut s = EditSession::new_blank(rtl);
        s.set_cell_input(0, 2, 0, "=SUM(A1:A2)").unwrap();
        s.set_cell_input(0, 0, 2, "=SUBTOTAL(9,A1:B1)").unwrap();
        s.outline(0, false, 0, 0, Outline::Auto).unwrap();
        assert_eq!(sheet(&s).outline_depths(), [1, 1]);
        s.outline(0, false, 0, 0, Outline::Level(1)).unwrap();
        let vp = Viewport {
            width: 800.,
            height: 400.,
            show_headers: true,
            ..Viewport::default()
        };
        let dl = GridLayout::for_editor(sheet(&s)).build_display_list(
            s.workbook(),
            sheet(&s),
            &vp,
            &MetricTextMeasurer,
        );
        let plus = dl
            .outline
            .iter()
            .find(|m| !m.columns && m.symbol == "+")
            .unwrap();
        assert_eq!(plus.rect.x > 400., rtl);
        assert!(dl.outline.iter().any(|m| m.columns && m.symbol == "2"));
        s.outline(0, false, 0, 0, Outline::Level(2)).unwrap();
        assert!(!sheet(&s).is_row_hidden(0));
        s.outline(0, true, 0, 1, Outline::Ungroup).unwrap();
        assert_eq!(sheet(&s).outline_depths(), [1, 0]);
    }
}

#[test]
fn subtotal_steps_and_nested_visibility() {
    use jadawel_core::{edit::outline::Outline, CellValue};
    let mut s = session();
    for (r, (name, amount)) in [
        ("Region", "Value"),
        ("East", "2"),
        ("East", "4"),
        ("West", "9"),
    ]
    .into_iter()
    .enumerate()
    {
        s.set_cell_input(0, r as u32, 0, name).unwrap();
        s.set_cell_input(0, r as u32, 1, amount).unwrap();
    }
    let a = MergedRange::clamped(0, 0, 3, 1);
    s.subtotals(0, a, 1, 2, "SUM", false).unwrap();
    assert_eq!(
        sheet(&s).cells[&(3, 1)].formula.as_deref(),
        Some("SUBTOTAL(9,B2:B3)")
    );
    assert_eq!(sheet(&s).cells[&(6, 1)].value, CellValue::Number(15.));
    assert!(s.undo());
    assert_eq!(sheet(&s).cells.len(), 8);
    assert!(s.redo());
    s.outline(0, false, 3, 3, Outline::Detail(false)).unwrap();
    s.outline(0, false, 6, 6, Outline::Detail(false)).unwrap();
    s.outline(0, false, 6, 6, Outline::Detail(true)).unwrap();
    assert!(sheet(&s).is_row_hidden(1));
    assert!(!sheet(&s).is_row_hidden(4));
    s.remove_subtotals(0, a).unwrap();
    assert_eq!(sheet(&s).cells.len(), 8);
    assert_eq!(sheet(&s).outline_depths(), [0, 0]);
    assert!(s.undo());
    assert_eq!(sheet(&s).cells[&(6, 1)].value, CellValue::Number(15.));
}

#[test]
fn consolidate_reorders_labels_and_rejects_overwrite() {
    use jadawel_core::CellValue;
    let mut s = session();
    s.add_sheet("Other data", true).unwrap();
    for (i, key, x, y) in [(0, "North", "2", "4"), (1, "North", "8", "6")] {
        s.set_cell_input(i, 0, 1, if i == 0 { "Q1" } else { "Q2" })
            .unwrap();
        s.set_cell_input(i, 0, 2, if i == 0 { "Q2" } else { "Q1" })
            .unwrap();
        s.set_cell_input(i, 1, 0, key).unwrap();
        s.set_cell_input(i, 1, 1, x).unwrap();
        s.set_cell_input(i, 1, 2, y).unwrap();
    }
    let command = "AVERAGE both A1:C2; 'Other data'!A1:C2";
    s.consolidate(0, 4, 0, command).unwrap();
    assert_eq!(sheet(&s).cells[&(5, 1)].value, CellValue::Number(4.));
    assert_eq!(sheet(&s).cells[&(5, 2)].value, CellValue::Number(6.));
    assert!(s.consolidate(0, 4, 0, command).is_err());
    assert!(s.undo());
    assert!(sheet(&s).get_cell(5, 1).is_none());
    s.consolidate(0, 4, 0, "SUM position B2:C2; 'Other data'!B2:C2")
        .unwrap();
    assert_eq!(sheet(&s).cells[&(4, 0)].value, CellValue::Number(10.));
}

#[test]
fn reopening_a_group_keeps_manually_hidden_detail() {
    use jadawel_core::edit::outline::Outline;
    let mut s = session();
    s.hide_rows(0, 1..=1).unwrap();
    s.outline(0, false, 0, 2, Outline::Group).unwrap();
    for show in [false, true] {
        s.outline(0, false, 3, 3, Outline::Detail(show)).unwrap();
    }
    assert!(sheet(&s).is_row_hidden(1));
    assert!(!sheet(&s).is_row_hidden(2));
}
