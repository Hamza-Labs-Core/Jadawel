// SPDX-License-Identifier: MPL-2.0
//! What the cells of a header row keep when a range becomes a table, and what is refused.
use std::sync::Arc;

use jadawel_core::edit::{
    TableSetup, INPUT_SPILL_MESSAGE, TABLE_HEADER_MESSAGE, TABLE_NAME_MESSAGE,
};
use jadawel_core::model::{FontStyle, MergedRange, RichTextRun};
use jadawel_core::table::{TableCreateOptions, TableOptionsPatch};
use jadawel_core::{
    parse_bytes, write_xlsx, CellValue, EditSession, SecurityLimits, StylePatch, Workbook,
};

const LINK: &str = "https://example.org/prices";

/// A1:B3 with two columns and no table yet.
fn book(first: &str) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (row, col, text) in [
        (0, 0, first),
        (0, 1, "Units"),
        (1, 0, "1"),
        (1, 1, "2"),
        (2, 0, "3"),
        (2, 1, "4"),
    ] {
        s.set_cell_input(0, row, col, text).unwrap();
    }
    s
}

fn setup() -> TableSetup {
    TableSetup {
        name: String::new(),
        header_row: true,
        total_row: false,
        banded_rows: true,
        banded_columns: false,
        first_column: false,
        last_column: false,
        style: None,
        total_label: "Total".into(),
    }
}

type Way = fn(&mut EditSession) -> jadawel_core::Result<()>;

/// The ways to get a header out of cells that are there: both calls for a new table, and the
/// header row of a table that had none.
const WAYS: [Way; 3] = [
    |s| {
        s.create_table(0, 0, 0, 2, 1, TableCreateOptions::default())
            .map(drop)
    },
    |s| {
        s.format_as_table(0, MergedRange::clamped(0, 0, 2, 1), &setup())
            .map(drop)
    },
    |s| {
        let plain = TableCreateOptions {
            header_row: false,
            ..TableCreateOptions::default()
        };
        s.as_one_step(|s| {
            let id = s.create_table(0, 0, 0, 2, 1, plain)?;
            let header = TableOptionsPatch {
                header_row: Some(true),
                ..TableOptionsPatch::default()
            };
            s.update_table_options(0, id, &header)
        })
    },
];

fn reopened(wb: &Workbook) -> Workbook {
    let bytes = write_xlsx(wb).unwrap();
    parse_bytes(&bytes, Some("book.xlsx"), &SecurityLimits::default()).unwrap()
}

fn value(wb: &Workbook, row: u32, col: u32) -> CellValue {
    let cell = wb.sheets[0].get_cell(row, col);
    cell.map_or(CellValue::Empty, |cell| cell.value.clone())
}

fn link(wb: &Workbook) -> Option<String> {
    let cell = wb.sheets[0].get_cell(0, 0)?;
    Some(cell.hyperlink.as_ref()?.target.to_string())
}

fn names(wb: &Workbook) -> Vec<&str> {
    let columns = wb.sheets[0].tables[0].columns.iter();
    columns.map(|column| column.name.as_str()).collect()
}

fn refused(s: &mut EditSession, way: Way, why: &str) {
    let before = s.workbook().clone();
    let error = way(s).unwrap_err().to_string();
    assert!(error.contains(why), "{error}");
    let (old, new) = (&before.sheets[0], &s.workbook().sheets[0]);
    assert!(old.cells == new.cells && new.tables.is_empty());
}

#[test]
fn a_header_keeps_its_link_in_the_file() {
    for way in WAYS {
        let mut s = book("Price");
        s.set_hyperlink(0, 0, 0, Some(LINK), "").unwrap();
        // A new workbook, and one that was opened.
        for mut s in [
            EditSession::from_workbook(reopened(s.workbook())),
            EditSession::from_workbook(s.workbook().clone()),
        ] {
            way(&mut s).unwrap();
            let check = |wb: &Workbook| {
                assert_eq!(names(wb), ["Price", "Units"]);
                assert_eq!(value(wb, 0, 0), CellValue::text("Price"));
                assert_eq!(link(wb).as_deref(), Some(LINK));
            };
            check(s.workbook());
            check(&reopened(s.workbook()));
            assert!(s.undo());
            assert!(s.workbook().sheets[0].tables.is_empty());
            assert_eq!(link(s.workbook()).as_deref(), Some(LINK));
            assert!(s.redo());
            s.recalculate_with_date(None).unwrap();
            check(s.workbook());
        }
    }
}

#[test]
fn a_header_keeps_the_fonts_of_its_text() {
    let run = |text: &str, bold: bool| RichTextRun {
        text: text.into(),
        font: bold.then(|| FontStyle {
            bold: true,
            ..FontStyle::default()
        }),
    };
    for way in WAYS {
        let mut wb = book("x").workbook().clone();
        for col in [0, 1] {
            let cell = wb.sheets[0].get_cell_mut(0, col).unwrap();
            let runs: Arc<[RichTextRun]> = vec![run("Unit ", false), run("price", true)].into();
            cell.value = CellValue::RichText(runs);
        }
        let mut s = EditSession::from_workbook(wb);
        way(&mut s).unwrap();
        for wb in [s.workbook(), &reopened(s.workbook())] {
            assert_eq!(names(wb), ["Unit price", "Unit price2"]);
            for (col, last) in [(0, "price"), (1, "price2")] {
                let CellValue::RichText(runs) = value(wb, 0, col) else {
                    panic!("the fonts are gone");
                };
                assert_eq!(runs.len(), 2);
                assert_eq!(runs[1].text.as_ref(), last);
                assert!(runs[1].font.as_ref().unwrap().bold);
            }
        }
    }
}

#[test]
fn a_number_becomes_a_header_only_if_all_of_it_is_shown() {
    for (raw, format, wanted) in [
        ("2024", "General", Some("2024")),
        ("1234.5", "#,##0.00", Some("1,234.50")),
        ("0.5", "0%", Some("50%")),
        ("TRUE", "General", Some("TRUE")),
        ("45000", "yyyy-mm-dd", Some("2023-03-15")),
        ("2024.456", "0", None),
        ("0.123", "0%", None),
        ("45000.25", "yyyy-mm-dd", None),
        ("45000", "mmm", None),
        ("5", ";;;", None),
    ] {
        for way in WAYS {
            let mut s = book(raw);
            let patch = StylePatch {
                num_fmt_code: Some(Some(format.into())),
                ..StylePatch::default()
            };
            s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
            let Some(wanted) = wanted else {
                let before = value(s.workbook(), 0, 0);
                refused(&mut s, way, TABLE_HEADER_MESSAGE);
                assert_eq!(value(s.workbook(), 0, 0), before);
                // Without a header row it stays a number.
                let plain = TableSetup {
                    header_row: false,
                    ..setup()
                };
                let range = MergedRange::clamped(0, 0, 2, 1);
                s.format_as_table(0, range, &plain).unwrap();
                assert_eq!(value(&reopened(s.workbook()), 0, 0), before);
                continue;
            };
            way(&mut s).unwrap();
            assert_eq!(value(s.workbook(), 0, 0), CellValue::text(wanted));
            assert_eq!(names(s.workbook())[0], wanted);
        }
    }
}

#[test]
fn a_text_is_the_name_whatever_its_format_shows() {
    for way in WAYS {
        let mut s = book("Price");
        let patch = StylePatch {
            num_fmt_code: Some(Some(";;;".into())),
            ..StylePatch::default()
        };
        s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
        way(&mut s).unwrap();
        assert_eq!(names(s.workbook()), ["Price", "Units"]);
        assert_eq!(value(s.workbook(), 0, 0), CellValue::text("Price"));
    }
}

#[test]
fn a_formula_does_not_become_a_header() {
    for way in WAYS {
        refused(&mut book("=\"Q\"&1"), way, TABLE_HEADER_MESSAGE);
        refused(&mut book("=SEQUENCE(3)"), way, "");
    }
}

#[test]
fn a_header_is_not_cut() {
    let long = "n".repeat(255);
    for way in WAYS {
        let mut s = book(&long);
        way(&mut s).unwrap();
        assert_eq!(names(&reopened(s.workbook()))[0], long);

        refused(&mut book(&format!("{long}n")), way, TABLE_NAME_MESSAGE);
        // Two characters of UTF-16 each.
        refused(&mut book(&"😀".repeat(128)), way, TABLE_NAME_MESSAGE);
        // The second one would need a number.
        let mut s = book(&long);
        s.set_cell_input(0, 0, 1, &long).unwrap();
        refused(&mut s, way, TABLE_NAME_MESSAGE);
    }
}

#[test]
fn results_in_a_file_are_still_there_after_a_refused_table() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 2, "=SEQUENCE(3)").unwrap();
    for mut s in [
        EditSession::from_workbook(reopened(s.workbook())),
        EditSession::from_workbook(s.workbook().clone()),
    ] {
        // The formula in C1 is outside.
        for header_row in [true, false] {
            let options = TableCreateOptions {
                header_row,
                ..TableCreateOptions::default()
            };
            let error = s.create_table(0, 1, 2, 2, 2, options).unwrap_err();
            assert!(error.to_string().contains(INPUT_SPILL_MESSAGE), "{error}");
        }
        s.recalculate_with_date(None).unwrap();
        for wb in [s.workbook(), &reopened(s.workbook())] {
            let column = [0, 1, 2].map(|row| value(wb, row, 2));
            assert_eq!(column, [1., 2., 3.].map(CellValue::Number));
        }
    }
}
