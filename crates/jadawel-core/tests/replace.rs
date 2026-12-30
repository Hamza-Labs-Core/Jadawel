//! Find and replace: what is changed, what is left alone, and one undo for all of it.
use jadawel_core::edit::{ReplaceIn, ReplaceReport, StylePatch};
use jadawel_core::model::{
    CellValue, FindMatcher, FindOptions, FontStyle, MergedRange, RichTextRun, MAX_CELL_TEXT_CHARS,
};
use jadawel_core::typing::Region;
use jadawel_core::write::write_xlsx;
use jadawel_core::{parse_bytes, EditSession, SecurityLimits, TableCreateOptions};

const VALUES: FindOptions = FindOptions {
    match_case: false,
    whole_cell: false,
    formulas: false,
    exact: false,
};
const FORMULAS: FindOptions = FindOptions {
    formulas: true,
    ..VALUES
};

fn session(rows: &[&[&str]]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    fill(&mut s, 0, rows);
    s
}

fn fill(s: &mut EditSession, sheet: usize, rows: &[&[&str]]) {
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            s.set_cell_input(sheet, r as u32, c as u32, text).unwrap();
        }
    }
}

fn typed(s: &EditSession, sheet: usize, row: u32, col: u32) -> String {
    let book = s.workbook();
    let cell = book.sheets[sheet].get_cell(row, col);
    cell.map(|cell| book.input_text(cell)).unwrap_or_default()
}

fn shown(s: &EditSession, row: u32, col: u32) -> String {
    let book = s.workbook();
    book.sheets[0].formatted_cell_text(row, col, book)
}

fn report(cells: usize, left: usize) -> ReplaceReport {
    ReplaceReport { cells, left }
}

fn swap(
    s: &mut EditSession,
    query: &str,
    with: &str,
    options: FindOptions,
    place: ReplaceIn,
) -> ReplaceReport {
    s.replace(query, with, options, place).unwrap()
}

const SHEET: ReplaceIn = ReplaceIn::Sheet(0);

#[test]
fn every_place_is_replaced_in_one_undo_step() {
    let mut s = session(&[
        &["old Old", "=\"old\"&1", "12"],
        &["new", "older", "=LEN(A1)"],
    ]);
    assert_eq!(swap(&mut s, "old", "new", VALUES, SHEET), report(2, 1));
    assert_eq!(typed(&s, 0, 0, 0), "new new");
    assert_eq!(typed(&s, 0, 1, 1), "newer");
    assert_eq!(typed(&s, 0, 0, 1), "=\"old\"&1", "a result is not typed");
    assert_eq!(swap(&mut s, "old", "new", FORMULAS, SHEET), report(1, 0));
    assert_eq!(shown(&s, 0, 1), "new1");
    assert!(s.undo() && s.undo());
    assert_eq!(typed(&s, 0, 0, 0), "old Old");
    assert_eq!(typed(&s, 0, 1, 1), "older");
    // Nothing found is no step.
    let revision = s.revision();
    assert_eq!(swap(&mut s, "xyz", "", VALUES, SHEET), report(0, 0));
    assert_eq!(swap(&mut s, "", "x", VALUES, SHEET), report(0, 0));
    assert_eq!(s.revision(), revision);
}

/// A space that does not break a line is replaced alone, and never the usual ones with it.
#[test]
fn special_spaces_are_not_the_usual_ones() {
    let rows: &[&[&str]] = &[&["John Smith"], &["a\u{a0}b"]];
    for (query, wanted) in [
        ("\u{a0}", ["John Smith", "ab"]),
        (" ", ["JohnSmith", "a\u{a0}b"]),
    ] {
        let mut s = session(rows);
        assert_eq!(swap(&mut s, query, "", VALUES, SHEET), report(1, 0));
        assert_eq!([typed(&s, 0, 0, 0), typed(&s, 0, 1, 0)], wanted);
    }
    // Between words, the usual one finds both.
    let mut s = session(&[&["1\u{a0}234 m"], &["1 234 m"]]);
    assert_eq!(swap(&mut s, "1 234", "5", VALUES, SHEET), report(2, 0));
}

#[test]
fn arabic_is_replaced_with_its_marks() {
    let mut s = session(&[&["الأُسْتاذ أحمد"], &["احمد"], &["كتـاب"]]);
    let exact = FindOptions {
        exact: true,
        ..VALUES
    };
    assert_eq!(swap(&mut s, "احمد", "محمود", exact, SHEET), report(1, 0));
    assert_eq!(swap(&mut s, "احمد", "محمود", VALUES, SHEET), report(1, 0));
    assert_eq!(typed(&s, 0, 0, 0), "الأُسْتاذ محمود");
    assert_eq!(
        swap(&mut s, "الاستاذ", "الدكتور", VALUES, SHEET),
        report(1, 0)
    );
    assert_eq!(typed(&s, 0, 0, 0), "الدكتور محمود");
    assert_eq!(swap(&mut s, "ـ", "", VALUES, SHEET), report(1, 0));
    assert_eq!(typed(&s, 0, 2, 0), "كتاب");
}

#[test]
fn formulas_stay_formulas() {
    let mut s = session(&[
        &["1", "2", "=A1+10", "=SUM(A1:B1)"],
        &["#=A1*2", "=1/4", "'=A1"],
    ]);
    assert_eq!(swap(&mut s, "A1", "B1", FORMULAS, SHEET), report(4, 0));
    assert_eq!(typed(&s, 0, 0, 2), "=B1+10");
    assert_eq!(shown(&s, 0, 2), "12");
    assert_eq!(typed(&s, 0, 0, 3), "=SUM(B1:B1)");
    let literal = s.workbook().sheets[0].get_cell(1, 2).unwrap();
    assert_eq!(literal.value, CellValue::text("=B1"), "text stays text");
    // A formula that would be broken is left, and the text becomes one.
    assert_eq!(swap(&mut s, ")", "", FORMULAS, SHEET), report(0, 1));
    assert_eq!(swap(&mut s, "#=", "=", FORMULAS, SHEET), report(1, 0));
    assert_eq!(shown(&s, 1, 0), "4");
}

#[test]
fn numbers_and_dates_keep_their_format() {
    let mut s = session(&[&["1500", "46071", "7 SAR", "1500"]]);
    let format = |code: &str| StylePatch {
        num_fmt_id: Some(0),
        num_fmt_code: Some(Some(code.into())),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 0, 0, 0, &format("#,##0.00"))
        .unwrap();
    s.set_range_style(0, 0, 1, 0, 1, &format("yyyy-mm-dd"))
        .unwrap();
    assert_eq!(swap(&mut s, "15", "27", VALUES, SHEET), report(1, 0));
    assert_eq!(swap(&mut s, "1,5", "2", VALUES, SHEET), report(0, 1));
    assert_eq!(typed(&s, 0, 0, 3), "2700");
    assert_eq!(shown(&s, 0, 0), "1,500.00", "the comma is only shown");
    assert_eq!(swap(&mut s, "15", "27", FORMULAS, SHEET), report(1, 0));
    assert_eq!(shown(&s, 0, 0), "2,700.00");
    assert_eq!(swap(&mut s, "2026", "2027", VALUES, SHEET), report(1, 0));
    assert_eq!(shown(&s, 0, 1), "2027-02-18");
    assert_eq!(swap(&mut s, " SAR", "", VALUES, SHEET), report(1, 0));
    let number = s.workbook().sheets[0].get_cell(0, 2).unwrap();
    assert_eq!(number.value, CellValue::Number(7.0));
}

/// The search is in what is shown. What is typed can be far from that.
#[test]
fn a_replaced_number_shows_what_was_asked_for() {
    for (code, value, query, with, wanted) in [
        ("0%", "0.05", "5", "15", "15%"),
        ("0%", "0.15", "15", "5", "5%"),
        // Shown as 5%, but typed as 5.12% and 4.55%.
        ("0%", "0.0512", "5", "15", "15%"),
        ("0%", "0.0455", "5", "15", "5%"),
        // 2025-08-12, Hijri 1447-02-18.
        ("[$-1170000]yyyy-mm-dd", "45881", "02", "03", "1447-02-18"),
        // A time is typed as it is shown, so 16:00 becomes the time that was asked for.
        ("h:mm", "0.6666666666666666", "6", "7", "17:00"),
        // The clock hides 15 seconds. Replacing 12 with 30 would give
        // 30:00:15, which is not the requested 30:00.
        ("h:mm", "12:00:15", "12", "30", "12:00"),
        ("#,##0.00", "1234.5", "5", "6", "1,234.60"),
        ("yyyy-mm-dd", "45881", "2025", "2026", "2026-08-12"),
        ("0.0", "2.26", "2", "3", "2.3"),
    ] {
        let mut s = session(&[&[value]]);
        let patch = StylePatch {
            num_fmt_id: Some(0),
            num_fmt_code: Some(Some(code.into())),
            ..StylePatch::default()
        };
        s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
        let before = shown(&s, 0, 0);
        assert!(before.contains(query), "{before}");
        let found = swap(&mut s, query, with, VALUES, SHEET);
        assert_eq!(shown(&s, 0, 0), wanted, "{code}: {before}");
        let changes = usize::from(before != wanted);
        assert_eq!(found, report(changes, 1 - changes), "{code}: {before}");
    }
}

/// It gets the number and the format that typing gives it.
#[test]
fn a_replaced_time_does_not_become_a_text() {
    for (code, value, query, with, wanted, number) in [
        ("h:mm", "0.4166666666666667", "10", "30", "6:00", 1.25),
        ("h:mm:ss", "0.5", "12", "30", "6:00:00", 1.25),
        ("h:mm", "0.5", "12:00", "50%", "50%", 0.5),
        ("0%", "0.5", "50%", "10:30", "10:30", 0.4375),
        ("yyyy-mm-dd", "46022", "2025-12-31", "12:00", "12:00", 0.5),
        ("h:mm", "0.5", "12:00", "2025-12-31", "2025-12-31", 46_022.),
        ("0", "15", "15", "2025-12-31", "2025-12-31", 46_022.),
    ] {
        let mut s = session(&[&[value], &["=SUM(A1)"]]);
        let patch = StylePatch {
            num_fmt_id: Some(0),
            num_fmt_code: Some(Some(code.into())),
            ..StylePatch::default()
        };
        s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
        let before = shown(&s, 0, 0);
        // Only this cell: the result of the sum can have the same text.
        let cell = ReplaceIn::Cell(0, 0, 0);
        let found = swap(&mut s, query, with, VALUES, cell);
        assert_eq!(found, report(1, 0), "{before}");
        assert_eq!(shown(&s, 0, 0), wanted, "{before}");
        // The sum still has it.
        for row in 0..2 {
            let cell = s.workbook().sheets[0].get_cell(row, 0).unwrap();
            assert_eq!(cell.value, CellValue::Number(number), "{before}");
        }
        assert!(s.undo());
        assert_eq!(shown(&s, 0, 0), before);
    }
}

#[test]
fn a_phone_number_or_a_code_stays_a_text() {
    for (old, query, with, new) in [
        ("0501234567", "05", "9665", "966501234567"),
        ("007", "00", "", "7"),
        ("٠٠٧", "٠٠", "", "٧"),
        ("050 123 4567", " ", "", "0501234567"),
        ("+966 50 123 4567", "+966 50 123 ", "", "4567"),
        ("050-123-4567", "050-123-", "", "4567"),
        ("(050) 123.4567", "(050) 123.", "", "4567"),
    ] {
        let mut s = session(&[&[old]]);
        let cell = |s: &EditSession| s.workbook().sheets[0].get_cell(0, 0).unwrap().clone();
        assert_eq!(cell(&s).value, CellValue::text(old));
        assert_eq!(swap(&mut s, query, with, VALUES, SHEET), report(1, 0));
        assert_eq!(cell(&s).value, CellValue::text(new), "{old}");
    }
}

/// As if it was typed.
#[test]
fn a_replaced_text_can_become_a_number_or_a_date() {
    for (old, query, with, wanted, number) in [
        ("SAR 1,500", "SAR ", "", "1,500", 1_500.),
        ("on 2025-12-31", "on ", "", "2025-12-31", 46_022.),
        (
            "05-12-2025",
            "05-12-2025",
            "2025-12-05",
            "2025-12-05",
            45_996.,
        ),
    ] {
        let mut s = EditSession::new_blank(false);
        s.set_region(Region {
            has_decimal_comma: Some(false),
            thousands: Some(','),
            ..Default::default()
        });
        fill(&mut s, 0, &[&[old]]);
        let cell = |s: &EditSession| s.workbook().sheets[0].get_cell(0, 0).unwrap().clone();
        assert_eq!(cell(&s).value, CellValue::text(old));
        assert_eq!(swap(&mut s, query, with, VALUES, SHEET), report(1, 0));
        assert_eq!(cell(&s).value, CellValue::Number(number), "{old}");
        assert_eq!(shown(&s, 0, 0), wanted);
    }
}

#[test]
fn an_undo_step_of_a_large_workbook_has_all_that_was_replaced() {
    let mut s = session(&[&["1"]]);
    let text = format!("old {}", "x".repeat(30_000));
    for row in 1..700 {
        s.set_cell_input(0, row, 0, &text).unwrap();
    }
    s.set_cell_input(0, 700, 0, "old").unwrap();
    s.set_cell_input(0, 701, 0, "a word").unwrap();
    s.set_cell_input(0, 0, 0, "=LEN(A702)&A701").unwrap();
    // The workbook is too large to be kept as a whole, but not what one edit changes.
    assert!(s.undo() && s.workbook().sheets[0].cells[&(0, 0)].formula.is_none());
    assert!(s.redo());
    let revision = s.revision();
    assert_eq!(swap(&mut s, "word", "text", VALUES, SHEET), report(1, 0));
    assert_eq!(typed(&s, 0, 701, 0), "a text");
    assert_eq!(swap(&mut s, "a text", "none", VALUES, SHEET), report(1, 0));
    assert_eq!(shown(&s, 0, 0), "4old");
    assert!(s.undo());
    assert_eq!(shown(&s, 0, 0), "6old");
    assert!(s.undo());
    assert_eq!(
        (typed(&s, 0, 701, 0), s.revision()),
        ("a word".into(), revision)
    );
    assert!(s.redo() && s.undo());

    // Too much to be undone is not done.
    assert!(s.replace("old", "new", VALUES, SHEET).is_err());
    assert_eq!(
        (typed(&s, 0, 700, 0), s.revision()),
        ("old".into(), revision)
    );
    assert!(s.can_redo());
}

#[test]
fn whole_cells_and_empty_ones() {
    let mut s = session(&[&["0", "10", "a"], &["a b", "A", ""]]);
    let whole = FindOptions {
        whole_cell: true,
        ..VALUES
    };
    assert_eq!(swap(&mut s, "0", "-", whole, SHEET), report(1, 0));
    assert_eq!(typed(&s, 0, 0, 1), "10");
    assert_eq!(swap(&mut s, "a", "", whole, SHEET), report(2, 0));
    assert_eq!(typed(&s, 0, 0, 2), "");
    assert_eq!(typed(&s, 0, 1, 0), "a b");
}

#[test]
fn hidden_rows_and_sheets_are_left_alone() {
    let mut s = session(&[&["Kind"], &["cat"], &["cats"], &["cat"]]);
    let range = MergedRange::clamped(0, 0, 3, 0);
    s.filter_values(0, range, 0, ["cat".to_string()].into())
        .unwrap();
    let second = s.add_sheet("Second", false).unwrap();
    fill(&mut s, second, &[&["cat"]]);
    assert_eq!(swap(&mut s, "cat", "dog", VALUES, SHEET), report(2, 0));
    assert_eq!(typed(&s, 0, 2, 0), "cats");
    assert_eq!(typed(&s, second, 0, 0), "cat");
    let all = ReplaceIn::Workbook;
    assert_eq!(swap(&mut s, "cat", "dog", VALUES, all), report(1, 0));
    assert_eq!(typed(&s, second, 0, 0), "dog");
    assert!(s.undo());
    assert_eq!(typed(&s, second, 0, 0), "cat");
    let one = ReplaceIn::Cell(second, 0, 0);
    assert_eq!(swap(&mut s, "cat", "hen", VALUES, one), report(1, 0));
    assert_eq!(typed(&s, second, 0, 0), "hen");
}

#[test]
fn a_table_header_renames_its_column() {
    let mut s = session(&[&["City", "Total"], &["Riyadh", "3"], &["Jeddah", "4"]]);
    s.create_table(0, 0, 0, 2, 1, TableCreateOptions::default())
        .unwrap();
    let name = s.workbook().sheets[0].tables[0].display_name.clone();
    s.set_cell_input(0, 5, 0, &format!("=SUM({name}[Total])"))
        .unwrap();
    assert_eq!(swap(&mut s, "Total", "Sum", VALUES, SHEET), report(1, 0));
    assert_eq!(s.workbook().sheets[0].tables[0].columns[1].name, "Sum");
    assert_eq!(typed(&s, 0, 5, 0), format!("=SUM({name}[Sum])"));
    let bytes = write_xlsx(s.workbook()).unwrap();
    if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(std::path::Path::new(&dir).join("replaced.xlsx"), &bytes).unwrap();
    }
    let book = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(book.sheets[0].tables[0].columns[1].name, "Sum");
}

#[test]
fn fonts_inside_a_text_stay() {
    let mut book = session(&[]).workbook().clone();
    let bold = FontStyle {
        bold: true,
        ..FontStyle::default()
    };
    let run = |text: &str, font: Option<&FontStyle>| RichTextRun {
        text: text.into(),
        font: font.cloned(),
    };
    let runs = vec![run("Pay ", None), run("now", Some(&bold)), run("!", None)];
    book.sheets[0].set_cell(
        0,
        0,
        jadawel_core::Cell {
            value: CellValue::RichText(runs.into()),
            ..Default::default()
        },
    );
    let mut s = EditSession::from_workbook(book);
    assert_eq!(swap(&mut s, "now", "later", VALUES, SHEET), report(1, 0));
    let cell = s.workbook().sheets[0].get_cell(0, 0).unwrap();
    let CellValue::RichText(runs) = &cell.value else {
        panic!("the fonts are gone");
    };
    assert_eq!(runs[1].text.as_ref(), "later");
    assert!(runs[1].font.as_ref().unwrap().bold);
}

#[test]
fn a_text_that_would_be_too_long_changes_nothing() {
    let mut s = session(&[&["ab", "aaaa"]]);
    let long = "x".repeat(MAX_CELL_TEXT_CHARS / 2);
    assert!(s.replace("a", &long, VALUES, SHEET).is_err());
    // This would be a gigabyte.
    let full = "a".repeat(MAX_CELL_TEXT_CHARS);
    s.set_cell_input(0, 1, 0, &full).unwrap();
    assert!(s.replace("a", &full, VALUES, SHEET).is_err());
    assert!(s.undo());
    assert_eq!(typed(&s, 0, 0, 0), "ab");
    assert!(s.undo(), "the step before is that of the typing");
}

#[test]
fn the_viewer_still_finds_formulas_and_values() {
    let s = session(&[&["=1+1", "total"]]);
    let book = s.workbook();
    let hits = |query: &str| book.sheets[0].find_cells(query, book);
    assert_eq!(hits("1+1"), [(0, 0)]);
    assert_eq!(hits(" TOTAL "), [(0, 1)]);
    assert!(FindMatcher::new("  ").is_empty());
}

#[test]
fn a_cell_for_text_keeps_the_digits_that_it_gets() {
    let mut s = EditSession::new_blank(false);
    let patch = jadawel_core::StylePatch {
        num_fmt_id: Some(0),
        num_fmt_code: Some(Some("@".into())),
        ..Default::default()
    };
    s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
    s.set_cell_input(0, 0, 0, "007").unwrap();
    let value = |s: &EditSession| s.workbook().sheets[0].get_cell(0, 0).unwrap().value.clone();
    assert_eq!(value(&s), CellValue::text("007"));
    s.replace("7", "8", Default::default(), ReplaceIn::Sheet(0))
        .unwrap();
    assert_eq!(value(&s), CellValue::text("008"));
}

/// A file has `_xlfn.` before newer functions, which nobody sees or looks for.
#[test]
fn formulas_are_searched_as_they_are_shown() {
    let mut s = session(&[&["1", "one", "=XLOOKUP(1,A1:A2,B1:B2)"], &["2", "two", ""]]);
    let bytes = write_xlsx(s.workbook()).unwrap();
    let book = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    s = EditSession::from_workbook(book);
    assert_eq!(typed(&s, 0, 0, 2), "=XLOOKUP(1,A1:A2,B1:B2)");
    assert_eq!(swap(&mut s, "_xlfn", "", FORMULAS, SHEET), report(0, 0));
    let found = swap(&mut s, "=xlookup(1", "=XLOOKUP(2", FORMULAS, SHEET);
    assert_eq!(found, report(1, 0));
    assert_eq!(shown(&s, 0, 2), "two");
    let bytes = write_xlsx(s.workbook()).unwrap();
    let book = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let formula = book.sheets[0].get_cell(0, 2).unwrap().formula.clone();
    assert_eq!(formula.as_deref(), Some("_xlfn.XLOOKUP(2,A1:A2,B1:B2)"));
}

#[test]
fn a_sheet_with_many_results_is_replaced_at_once() {
    // 20,000 formulas that fill two cells each: looking through all of them for each cell
    // would be 800 million steps.
    let mut book = session(&[]).workbook().clone();
    for row in 0..20_000 {
        let of = |value: &str| jadawel_core::model::Cell {
            value: CellValue::text(value),
            ..Default::default()
        };
        let mut first = of("old");
        first.formula = Some("Z1:AA1".into());
        first.array_range = Some(MergedRange::clamped(row, 0, row, 1));
        book.sheets[0].set_cell(row, 0, first);
        book.sheets[0].set_cell(row, 1, of("old"));
        book.sheets[0].set_cell(row, 2, of("old"));
    }
    let mut s = EditSession::from_workbook(book);
    let start = std::time::Instant::now();
    let report = swap(&mut s, "old", "new", VALUES, SHEET);
    assert_eq!(report.cells, 20_000);
    assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
    assert_eq!(typed(&s, 0, 19_999, 2), "new");
}
