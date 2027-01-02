// SPDX-License-Identifier: MPL-2.0
//! What the cells of a header row keep when a range becomes a table, and what is refused.
use std::io::{Cursor, Write};
use std::sync::Arc;

use jadawel_core::calculation::Mode;
use jadawel_core::clipboard::Clip;
use jadawel_core::edit::{
    PasteMode, TableSetup, FORMULA_LENGTH_MESSAGE, INPUT_HEADER_MESSAGE, INPUT_SPILL_MESSAGE,
    TABLE_CHARACTER_MESSAGE, TABLE_HEADER_MESSAGE, TABLE_NAME_MESSAGE,
};
use jadawel_core::model::{col_index_to_name, FontStyle, Hyperlink, MergedRange, RichTextRun};
use jadawel_core::table::{
    column_key, unique_column_name_against, TableCreateOptions, TableOptionsPatch,
};
use jadawel_core::table_xml::{rewrite_structured_refs_in_formula, StructuredRefRewrite};
use jadawel_core::{
    parse_bytes, write_xlsx, Cell, CellInput, CellValue, CivilDate, EditSession, SecurityLimits,
    StylePatch, Workbook,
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

/// The return is in one font and the line feed in the next one. It is one line break.
#[test]
fn a_line_break_in_a_header_keeps_the_fonts_around_it() {
    for way in WAYS {
        let mut wb = book("x").workbook().clone();
        let run = |text: &str, bold: bool| RichTextRun {
            text: text.into(),
            font: Some(FontStyle {
                bold,
                ..FontStyle::default()
            }),
        };
        let runs = vec![
            run("السعر\r", false),
            run("\n", true),
            run("é😀\r\nx", true),
        ];
        wb.sheets[0].get_cell_mut(0, 0).unwrap().value = CellValue::RichText(runs.into());
        let mut s = EditSession::from_workbook(wb);
        way(&mut s).unwrap();
        for wb in [s.workbook(), &reopened(s.workbook())] {
            let value = value(wb, 0, 0);
            assert_eq!(value.to_plain_string(), "السعر\né😀\nx");
            let CellValue::RichText(runs) = value else {
                panic!("the fonts are gone");
            };
            let bold = |run: &RichTextRun| run.font.as_ref().is_some_and(|font| font.bold);
            assert_eq!([bold(&runs[0]), bold(&runs[1])], [false, true]);
        }
    }
}

/// A new total goes under a link without text, as it goes under any other cell.
#[test]
fn a_total_row_leaves_a_blank_link_below_the_table() {
    let mut wb = book("Price").workbook().clone();
    let hyperlink = Hyperlink {
        target: LINK.into(),
        display: None,
        tooltip: None,
        is_external: true,
    };
    let blank = Cell {
        hyperlink: Some(Arc::new(hyperlink)),
        ..Cell::default()
    };
    wb.sheets[0].set_cell(3, 0, blank);
    let link = |wb: &Workbook, row: u32| {
        let cell = wb.sheets[0].get_cell(row, 0);
        cell.and_then(|cell| Some(cell.hyperlink.as_ref()?.target.to_string()))
    };
    let on = TableSetup {
        total_row: true,
        ..setup()
    };
    let range = MergedRange::clamped(0, 0, 2, 1);
    for at_once in [true, false] {
        let mut s = EditSession::from_workbook(wb.clone());
        if at_once {
            s.format_as_table(0, range, &on).unwrap();
        } else {
            let id = s.format_as_table(0, range, &setup()).unwrap();
            s.change_table(0, id, &on).unwrap();
        }
        for wb in [s.workbook(), &reopened(s.workbook())] {
            assert_eq!(value(wb, 3, 0), CellValue::text("Total"));
            assert_eq!(link(wb, 3), None);
            assert_eq!(link(wb, 4).as_deref(), Some(LINK));
        }
        assert!(s.undo());
        assert_eq!(link(s.workbook(), 3).as_deref(), Some(LINK));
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
        // Exactly, however small the rest is beside the number.
        ("80000000000000.5", "0", None),
        ("45000.0000001", "yyyy-mm-dd", None),
        ("0.25", "h:mm", Some("6:00")),
        ("0.2500001", "h:mm", None),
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

/// The number that a name needs can be longer than the one that it ends with. The name must not
/// give up its own end for it, even if the two look the same.
#[test]
fn a_header_is_not_cut_for_a_longer_number() {
    let start = "x".repeat(253);
    // Without 19 there is a free name with as many characters as Excel allows.
    for (last, fits) in [(18, true), (19, false)] {
        let mut headers = vec![format!("{start}1")];
        headers.extend((12..=last).map(|number| format!("{start}{number}")));
        headers.push(format!("{start}1"));
        let end = headers.len() as u32 - 1;
        let create = |s: &mut EditSession, header_row: bool| {
            let options = TableCreateOptions {
                header_row,
                ..TableCreateOptions::default()
            };
            s.create_table(0, 0, 0, 2, end, options)
        };
        for is_new in [true, false] {
            let mut s = book(&headers[0]);
            for (col, text) in (0..).zip(&headers) {
                s.set_cell_input(0, 0, col, text).unwrap();
            }
            if !is_new {
                create(&mut s, false).unwrap();
            }
            let before = s.workbook().clone();
            let result = match is_new {
                true => create(&mut s, true).map(drop),
                false => s.update_table_options(0, before.sheets[0].tables[0].id, &ON),
            };
            if fits {
                result.unwrap();
                let mut wanted = headers.clone();
                *wanted.last_mut().unwrap() = format!("{start}19");
                let file = reopened(s.workbook());
                for wb in [s.workbook(), &file] {
                    assert_eq!(names(wb), wanted);
                    assert_eq!(
                        value(wb, 0, end),
                        CellValue::text(&**wanted.last().unwrap())
                    );
                }
                assert!(s.undo());
            } else {
                let error = result.unwrap_err().to_string();
                assert!(error.contains(TABLE_NAME_MESSAGE), "{error}");
            }
            let (old, new) = (&before.sheets[0], &s.workbook().sheets[0]);
            assert!(old.cells == new.cells && old.tables == new.tables);
        }
    }
}

/// An array formula in one cell can be in a table, but not where the table has a header or a
/// total.
#[test]
fn a_single_cell_array_stays_an_array() {
    let with_array = |row: u32| {
        let mut wb = book("Price").workbook().clone();
        let cell = Cell {
            value: CellValue::Number(4.),
            formula: Some("SUM(A2:A3*1)".into()),
            array_range: Some(MergedRange::clamped(row, 1, row, 1)),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(row, 1, cell);
        EditSession::from_workbook(reopened(&wb))
    };
    let is_array = |wb: &Workbook, row: u32| {
        let cell = wb.sheets[0].get_cell(row, 1).unwrap();
        assert_eq!(cell.formula.as_deref(), Some("SUM(A2:A3*1)"));
        cell.fixed_array() == Some(MergedRange::clamped(row, 1, row, 1))
    };
    let options = |header_row, total_row| TableCreateOptions {
        header_row,
        total_row,
        ..TableCreateOptions::default()
    };
    // In the last row, which is one of data or the total.
    let mut s = with_array(2);
    let error = s.create_table(0, 0, 0, 2, 1, options(true, true));
    let error = error.unwrap_err().to_string();
    assert!(error.contains(INPUT_SPILL_MESSAGE), "{error}");
    assert!(s.workbook().sheets[0].tables.is_empty() && !s.can_undo());
    s.create_table(0, 0, 0, 2, 1, options(true, false)).unwrap();
    assert!(is_array(s.workbook(), 2) && is_array(&reopened(s.workbook()), 2));

    // Where the header is.
    for way in WAYS {
        let mut s = with_array(0);
        refused(&mut s, way, TABLE_HEADER_MESSAGE);
        assert!(is_array(s.workbook(), 0));
    }

    // Right below, where a total would go.
    let mut s = with_array(3);
    let id = s.create_table(0, 0, 0, 2, 1, options(true, false)).unwrap();
    let total = TableOptionsPatch {
        total_row: Some(true),
        ..TableOptionsPatch::default()
    };
    let before = s.workbook().clone();
    let error = s.update_table_options(0, id, &total).unwrap_err();
    assert!(error.to_string().contains(INPUT_SPILL_MESSAGE), "{error}");
    let (old, new) = (&before.sheets[0], &s.workbook().sheets[0]);
    assert!(old.cells == new.cells && old.tables == new.tables);
    assert!(is_array(&reopened(s.workbook()), 3));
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

const ON: TableOptionsPatch = TableOptionsPatch {
    header_row: Some(true),
    total_row: None,
    banded_rows: None,
    banded_columns: None,
    first_column: None,
    last_column: None,
    style_id: None,
};

/// `Sales` in A1:B3 without a header, and formulas with its columns in the table, beside it, in
/// a name and on another sheet.
fn sales(first: &str, second: &str) -> (EditSession, u32) {
    let mut s = book(first);
    s.set_cell_input(0, 0, 1, second).unwrap();
    let options = TableCreateOptions {
        name: Some("Sales".into()),
        header_row: false,
        ..TableCreateOptions::default()
    };
    let id = s.create_table(0, 0, 0, 2, 1, options).unwrap();
    s.add_sheet("Other", false).unwrap();
    for (sheet, row, col, formula) in [
        (0, 2, 1, "=[@Column1]*2"),
        (0, 4, 3, "=SUM(Sales[Column2])"),
        (1, 0, 0, "=SUM(Sales[Column1])"),
        (1, 1, 0, "=SUM(Sales[[Column1]:[Column2]])"),
        (1, 2, 0, "=SUM(Price)"),
    ] {
        s.set_cell_input(sheet, row, col, formula).unwrap();
    }
    let mut wb = s.workbook().clone();
    let price = "Sales[Column1]".to_string();
    wb.defined_names.insert("Price".into(), price);
    let mut s = EditSession::from_workbook(wb);
    s.recalculate_with_date(None).unwrap();
    (s, id)
}

fn formulas(wb: &Workbook) -> Vec<String> {
    let cells = [(0, 2, 1), (0, 4, 3), (1, 0, 0), (1, 1, 0)];
    let formula = |(sheet, row, col): (usize, u32, u32)| {
        let cell = wb.sheets[sheet].get_cell(row, col).unwrap();
        cell.formula.as_deref().unwrap().to_owned()
    };
    let mut out: Vec<String> = cells.map(formula).into();
    out.push(wb.defined_names["Price"].clone());
    out
}

/// What the formulas of [`sales`] show.
fn sums(wb: &Workbook) -> [CellValue; 5] {
    let cells = [(0, 2, 1), (0, 4, 3), (1, 0, 0), (1, 1, 0), (1, 2, 0)];
    cells.map(|(sheet, row, col)| wb.sheets[sheet].get_cell(row, col).unwrap().value.clone())
}

/// The formulas with these names for the two columns.
fn with_names(first: &str, second: &str) -> [String; 5] {
    [
        format!("[@{first}]*2"),
        format!("SUM(Sales[{second}])"),
        format!("SUM(Sales[{first}])"),
        format!("SUM(Sales[[{first}]:[{second}]])"),
        format!("Sales[{first}]"),
    ]
}

#[test]
fn formulas_follow_the_names_that_a_header_gives() {
    let values = [6., 8., 4., 12., 4.].map(CellValue::Number);
    for mode in [Mode::Automatic, Mode::Manual] {
        // The second pair swaps the names that the columns had.
        for (first, second) in [("Price", "Units"), ("Column2", "Column1")] {
            let (mut s, id) = sales(first, second);
            let mut wb = s.workbook().clone();
            wb.calculation.mode = mode;
            s = EditSession::from_workbook(wb);
            let old = with_names("Column1", "Column2");
            assert_eq!(formulas(s.workbook()), old);
            assert_eq!(sums(s.workbook()), values);

            s.update_table_options(0, id, &ON).unwrap();
            let new = with_names(first, second);
            let check = |wb: &Workbook| {
                assert_eq!(names(wb), [first, second]);
                assert_eq!(formulas(wb), new);
                assert_eq!(sums(wb), values);
            };
            check(s.workbook());
            s.recalculate_in_place_with_date(None).unwrap();
            check(s.workbook());

            // All of it is one step.
            assert!(s.undo());
            assert_eq!(names(s.workbook()), ["Column1", "Column2"]);
            assert_eq!(formulas(s.workbook()), old);
            assert!(!s.workbook().sheets[0].tables[0].header_row);
            assert!(!s.undo());
            assert!(s.redo());
            s.recalculate_in_place_with_date(None).unwrap();
            check(s.workbook());

            let mut again = EditSession::from_workbook(reopened(s.workbook()));
            again.recalculate_with_date(None).unwrap();
            let wb = again.workbook();
            assert_eq!(names(wb), [first, second]);
            assert_eq!(sums(wb), values);
            // In the table, the file has another way to say the same.
            assert_eq!(formulas(wb)[1..], new[1..]);
        }
    }
}

#[test]
fn a_refused_header_leaves_the_names_in_formulas() {
    let (mut s, id) = sales("Price", "Units");
    // The name in B1 would give D1 a third result, where there is no room.
    for (row, col, input) in [(0, 1, ""), (2, 3, "x"), (0, 3, "=SEQUENCE(2+COUNTA(B1))")] {
        s.set_cell_input(0, row, col, input).unwrap();
    }
    let before = s.workbook().clone();
    let error = s.update_table_options(0, id, &ON).unwrap_err().to_string();
    assert!(error.contains(INPUT_SPILL_MESSAGE), "{error}");
    let now = s.workbook();
    assert_eq!(formulas(now), with_names("Column1", "Column2"));
    for (old, new) in before.sheets.iter().zip(&now.sheets) {
        assert!(old.cells == new.cells && old.tables == new.tables);
    }
    assert_eq!(before.defined_names, now.defined_names);
}

#[test]
fn a_header_does_not_make_a_formula_too_long() {
    let long = "A".repeat(255);
    // 31 columns with this name fit in a formula, and 32 need 8,420 characters.
    for (count, in_name, fits) in [(31, false, true), (32, false, false), (32, true, false)] {
        for mode in [Mode::Automatic, Mode::Manual] {
            let (s, id) = sales(&long, "Units");
            let formula = format!("SUM({})", vec!["Sales[Column1]"; count].join(","));
            let mut wb = s.workbook().clone();
            if in_name {
                wb.defined_names.insert("Many".into(), formula);
            } else {
                let cell = Cell {
                    formula: Some(formula.into()),
                    ..Cell::default()
                };
                wb.sheets[1].set_cell(5, 0, cell);
            }
            wb.calculation.mode = mode;
            let mut s = EditSession::from_workbook(wb);
            s.recalculate_in_place_with_date(None).unwrap();
            let before = s.workbook().clone();
            let result = s.update_table_options(0, id, &ON);
            if fits {
                result.unwrap();
                let mut again = EditSession::from_workbook(reopened(s.workbook()));
                again.recalculate_with_date(None).unwrap();
                let total = again.workbook().sheets[1].get_cell(5, 0).unwrap();
                assert_eq!(total.value, CellValue::Number(4. * count as f64));
                continue;
            }
            let error = result.unwrap_err().to_string();
            assert!(error.contains(FORMULA_LENGTH_MESSAGE), "{error}");
            let now = s.workbook();
            for (old, new) in before.sheets.iter().zip(&now.sheets) {
                assert!(old.cells == new.cells && old.tables == new.tables);
            }
            assert_eq!(before.defined_names, now.defined_names);
            assert_eq!(s.revision(), 0);
            assert!(!s.can_undo());
        }
    }
}

/// In a file, a table without a column has brackets too.
#[test]
fn the_length_of_a_formula_is_that_in_the_file() {
    let long = "A".repeat(255);
    // With 31 columns, this is 8,189 characters in the file for 4 tables, and 8,197 for 5.
    for (tables, is_name, fits) in [(4, false, true), (5, false, false), (5, true, true)] {
        for in_name in [false, true] {
            let (s, id) = sales(&long, "Units");
            let mut parts = vec!["Sales[Column1]"; 31];
            parts.extend(vec!["Sales"; tables]);
            let formula = format!("SUM({})", parts.join(","));
            let mut wb = s.workbook().clone();
            if is_name {
                // It goes before the table, and has no brackets.
                wb.defined_names.insert("Sales".into(), "Other!$Z$1".into());
            }
            let typed = if in_name { "Many" } else { &formula };
            let cell = Cell {
                formula: Some(typed.into()),
                ..Cell::default()
            };
            wb.sheets[1].set_cell(5, 0, cell);
            if in_name {
                wb.defined_names.insert("Many".into(), formula);
            }
            let mut s = EditSession::from_workbook(wb);
            s.recalculate_in_place_with_date(None).unwrap();
            let before = s.workbook().clone();
            let result = s.update_table_options(0, id, &ON);
            if fits {
                result.unwrap();
                let mut again = EditSession::from_workbook(reopened(s.workbook()));
                again.recalculate_with_date(None).unwrap();
                let total = again.workbook().sheets[1].get_cell(5, 0).unwrap();
                let whole = if is_name { 0. } else { 12. };
                let wanted = 31. * 4. + tables as f64 * whole;
                assert_eq!(total.value, CellValue::Number(wanted));
                continue;
            }
            let error = result.unwrap_err().to_string();
            assert!(error.contains(FORMULA_LENGTH_MESSAGE), "{error}");
            let now = s.workbook();
            for (old, new) in before.sheets.iter().zip(&now.sheets) {
                assert!(old.cells == new.cells && old.tables == new.tables);
            }
            assert_eq!(before.defined_names, now.defined_names);
            assert!(!s.can_undo());
        }
    }
}

#[test]
fn a_header_that_formulas_cannot_name_in_a_file_is_refused() {
    for hidden in ['\u{1}', '\u{b}', '\u{1f}', '\u{fffe}'] {
        for way in WAYS {
            // Without the hidden letter, this would be the other column.
            let mut wb = book("x").workbook().clone();
            for (col, text) in [(0, format!("Net{hidden}Price")), (1, "NetPrice".into())] {
                wb.sheets[0].get_cell_mut(0, col).unwrap().value = CellValue::text(text);
            }
            refused(
                &mut EditSession::from_workbook(wb),
                way,
                TABLE_CHARACTER_MESSAGE,
            );
        }
    }
    // Formulas keep these, and a text that only looks like a hidden letter.
    for first in ["Net\nPrice", "Net\tPrice", "Net_x000B_Price"] {
        let (mut s, id) = sales(first, "NetPrice");
        s.update_table_options(0, id, &ON).unwrap();
        let mut again = EditSession::from_workbook(reopened(s.workbook()));
        again.recalculate_with_date(None).unwrap();
        for wb in [s.workbook(), again.workbook()] {
            assert_eq!(value(wb, 0, 0), CellValue::text(first));
            let values = [6., 8., 4., 12., 4.].map(CellValue::Number);
            assert_eq!(sums(wb), values, "{first:?}");
        }
    }
}

/// The dialog takes no row of data for a header. The names stay, and get a row of their own.
#[test]
fn a_header_from_the_dialog_keeps_the_names_of_the_columns() {
    let (mut s, id) = sales("Price", "Units");
    let now = TableSetup::of(&s.workbook().sheets[0].tables[0]);
    let on = TableSetup {
        header_row: true,
        ..now
    };
    s.change_table(0, id, &on).unwrap();
    let wb = s.workbook();
    assert_eq!(names(wb), ["Column1", "Column2"]);
    assert_eq!(value(wb, 0, 0), CellValue::text("Column1"));
    assert_eq!(value(wb, 1, 0), CellValue::text("Price"));
    let other = wb.sheets[1].get_cell(0, 0).unwrap();
    assert_eq!(other.formula.as_deref(), Some("SUM(Sales[Column1])"));
    assert_eq!(other.value, CellValue::Number(4.));
}

/// Turn on the header of [`sales`] when `formula` is in this cell, which then has to be `after`.
/// It gives `old` all the time, and `new` when A2 is 10 and not 1.
fn follows(
    headers: (&str, &str),
    at: (usize, u32, u32),
    (formula, after): (&str, &str),
    (old, new): (CellValue, CellValue),
) {
    let (mut s, id) = sales(headers.0, headers.1);
    s.set_cell_input(at.0, at.1, at.2, &format!("={formula}"))
        .unwrap();
    let check = |wb: &Workbook, text: Option<&str>, value: &CellValue| {
        let cell = wb.sheets[at.0].get_cell(at.1, at.2).unwrap();
        assert_eq!(cell.value, *value, "{formula}");
        if let Some(text) = text {
            assert_eq!(cell.formula.as_deref(), Some(text));
        }
    };
    check(s.workbook(), Some(formula), &old);
    let others = sums(s.workbook());
    s.update_table_options(0, id, &ON).unwrap();
    for _ in 0..2 {
        check(s.workbook(), Some(after), &old);
        assert_eq!(sums(s.workbook()), others, "{formula}");
        s.recalculate_in_place_with_date(None).unwrap();
        check(s.workbook(), Some(after), &old);
        assert_eq!(sums(s.workbook()), others, "{formula}");

        assert!(s.undo());
        assert_eq!(names(s.workbook()), ["Column1", "Column2"]);
        check(s.workbook(), Some(formula), &old);
        s.recalculate_in_place_with_date(None).unwrap();
        check(s.workbook(), Some(formula), &old);
        assert!(s.redo());
    }
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    again.recalculate_with_date(None).unwrap();
    check(again.workbook(), None, &old);
    assert_eq!(sums(again.workbook()), others, "{formula}");
    for s in [&mut s, &mut again] {
        s.set_cell_input(0, 1, 0, "10").unwrap();
        check(s.workbook(), None, &new);
        assert!(s.undo());
        check(s.workbook(), None, &old);
        assert!(s.redo());
        check(s.workbook(), None, &new);
        let mut file = EditSession::from_workbook(reopened(s.workbook()));
        file.recalculate_with_date(None).unwrap();
        check(file.workbook(), None, &new);
        file.set_cell_input(0, 1, 0, "1").unwrap();
        check(file.workbook(), None, &old);
    }
}

#[test]
fn a_parameter_is_no_column() {
    let number = CellValue::Number;
    for (formula, after, old, new) in [
        (
            "LAMBDA(x,[Column1],x+Column1)(1,2)",
            "LAMBDA(x,[Column1],x+Column1)(1,2)",
            number(3.),
            number(3.),
        ),
        // In the last argument it is a column again.
        (
            "LAMBDA( [Column1] ,SUM([Column1])+Column1)(2)",
            "LAMBDA( [Column1] ,SUM([x])+Column1)(2)",
            number(6.),
            number(15.),
        ),
        // In parentheses it is a parameter as well.
        (
            "LAMBDA(x,([Column1]),x+Column1)(1,2)",
            "LAMBDA(x,([Column1]),x+Column1)(1,2)",
            number(3.),
            number(3.),
        ),
        (
            "LAMBDA(x, ( ( [Column1] ) ) ,SUM(([Column1]))+Column1)(1,2)",
            "LAMBDA(x, ( ( [Column1] ) ) ,SUM(([x]))+Column1)(1,2)",
            number(6.),
            number(15.),
        ),
        (
            "LAMBDA(x,LAMBDA(([Column1]),SUM([Column1])+Column1)(x))(2)",
            "LAMBDA(x,LAMBDA(([Column1]),SUM([x])+Column1)(x))(2)",
            number(6.),
            number(15.),
        ),
        // The result of a function is a column, also when a parameter has its new name.
        (
            "SUM(LAMBDA(x,[[Column1]])(42))",
            "SUM(LAMBDA(x,[x])(42))",
            number(4.),
            number(13.),
        ),
        (
            "SUM(LAMBDA(x, ( [[Column1]] ) )(42))",
            "SUM(LAMBDA(x, ( [x] ) )(42))",
            number(4.),
            number(13.),
        ),
        (
            "SUM(LAMBDA(x,LAMBDA(([y]),[[Column1]])(x))(42))",
            "SUM(LAMBDA(x,LAMBDA(([y]),[x])(x))(42))",
            number(4.),
            number(13.),
        ),
        (
            "SUM([Column1],[Column1])&\"[Column1]\"",
            "SUM([x],[x])&\"[Column1]\"",
            CellValue::text("8[Column1]"),
            CellValue::text("26[Column1]"),
        ),
    ] {
        follows(("x", "Units"), (0, 1, 1), (formula, after), (old, new));
    }
}

#[test]
fn a_column_after_a_space_belongs_to_its_table() {
    let number = CellValue::Number;
    for (at, formula, after, old, new) in [
        ((1, 5, 0), "SUM(Sales [Column1])", "SUM(Sales[x])", 4., 13.),
        ((0, 1, 1), "SUM(Sales  [Column1])", "SUM(Sales[x])", 4., 13.),
        (
            (1, 5, 0),
            "SUM(Sales [Column1] : Sales [Column2])",
            "SUM(Sales[x] : Sales[Units])",
            12.,
            21.,
        ),
        (
            (0, 1, 1),
            "LAMBDA(x,Column1,SUM(Sales [Column1])+Column1)(1,2)",
            "LAMBDA(x,Column1,SUM(Sales[x])+Column1)(1,2)",
            6.,
            15.,
        ),
    ] {
        follows(
            ("x", "Units"),
            at,
            (formula, after),
            (number(old), number(new)),
        );
    }
}

#[test]
fn a_range_of_columns_can_have_any_names() {
    for (first, second, [a, b]) in [
        ("Price", "Units!", ["[Price]", "[[Units!]]"]),
        ("Price!", "Units", ["[[Price!]]", "[Units]"]),
        ("a!b", "c'!", ["[[a!b]]", "[[c''!]]"]),
    ] {
        for (formula, after) in [
            (
                "SUM(Sales[Column1]:Sales[Column2])",
                format!("SUM(Sales{a}:Sales{b})"),
            ),
            (
                "SUM(Sales[Column2]:Sales[Column1])",
                format!("SUM(Sales{b}:Sales{a})"),
            ),
        ] {
            let values = (CellValue::Number(12.), CellValue::Number(21.));
            follows(
                (first, second),
                (1, 5, 0),
                (formula, after.as_str()),
                values,
            );
        }
    }
}

/// `_x0043_` is a C in a file, and `_x0043_olumn1` means Column1 while no header says just that.
#[test]
fn a_name_in_the_way_of_a_file_stays_with_its_column() {
    for first in ["Price", "Column1"] {
        for (formula, after) in [
            ("SUM(Sales[_x0043_olumn1])", format!("SUM(Sales[{first}])")),
            (
                "SUM(Sales[[#Data],[_x0043_olumn1]])",
                format!("SUM(Sales[[#Data],[{first}]])"),
            ),
        ] {
            let values = (CellValue::Number(4.), CellValue::Number(13.));
            let headers = (first, "_x0043_olumn1");
            follows(headers, (1, 5, 0), (formula, after.as_str()), values);
        }
    }
    // What the header says goes first from then on.
    let (mut s, id) = sales("Price", "_x0043_olumn1");
    s.update_table_options(0, id, &ON).unwrap();
    s.set_cell_input(1, 5, 0, "=SUM(Sales[_x0043_olumn1])")
        .unwrap();
    s.set_cell_input(0, 0, 0, "Cost").unwrap();
    let cell = s.workbook().sheets[1].get_cell(5, 0).unwrap();
    assert_eq!(cell.value, CellValue::Number(8.));
    let formula = cell.formula.as_deref();
    assert_eq!(formula, Some("SUM(Sales[_x0043_olumn1])"));
}

#[test]
fn only_references_to_the_table_get_new_names() {
    let [old, new] = [["a", "b", "c"], ["b", "a", "c"]].map(|names| names.map(String::from));
    let action = StructuredRefRewrite::RenameColumns {
        table_name: "Sales",
        old: &old,
        new: &new,
        rewrite_unqualified: true,
    };
    for (formula, after) in [
        // Two columns that swap their names.
        (
            "Sales[a]+[@b]+sales[[A]:[c]]",
            "Sales[b]+[@a]+sales[[b]:[c]]",
        ),
        ("[a]:Sales[b]", "[b]:Sales[a]"),
        (
            "Sales [a]:Sales\n[[#Data],[b]]+Other [a]",
            "Sales[b]:Sales[[#Data],[a]]+Other [a]",
        ),
        ("Sales [a]Jan!A1+[a]", "Sales [a]Jan!A1+[b]"),
        (
            "LAMBDA([a],[a])+_xlfn.LAMBDA(x,[b],1)",
            "LAMBDA([a],[b])+_xlfn.LAMBDA(x,[b],1)",
        ),
    ] {
        assert_eq!(rewrite_structured_refs_in_formula(formula, &action), after);
    }
    for same in [
        "Other[a]+Sales[c]+Sales[none]+Sales[#All]+\"Sales[a]\"",
        "[1]Sheet1!A1+[a]Sheet1!A1+[a]Jan:Mar!A1",
        "[1]!Sales[a]+[Book.xlsx]!Sales[[#Data],[a b]:[a]]",
        "Book.xlsx!Sales[a]+'[a]Sheet1'!A1+'C:\\Book.xlsx'!Sales[a]",
        "[1]!Sales [a]+Book.xlsx!Sales [a]+'C:\\Book.xlsx'!Sales [[#Data],[a]]",
        "Other [a]+Other\t[[a]:[b]]+Sales [c]+\"Sales [a]\"",
    ] {
        assert_eq!(rewrite_structured_refs_in_formula(same, &action), same);
    }
}

/// What a file writes as `_x005F_x0041_` is `_x0041_` in its header, and references find that
/// in any case.
#[test]
fn headers_that_only_a_file_tells_apart_get_a_number() {
    for (headers, shown, stored) in [
        (
            ["_x0041_", "_X0041_"],
            ["_x0041_", "_X0041_2"],
            ["_x005F_x0041_", "_X0041_2"],
        ),
        (
            ["_X0041_", "_x0041_"],
            ["_X0041_", "_x0041_2"],
            ["_X0041_", "_x005F_x0041_2"],
        ),
        // Names that nobody can mix up stay as they are.
        (["_x0041_", "A"], ["_x0041_", "A"], ["_x005F_x0041_", "A"]),
        (["_X0041_", "a"], ["_X0041_", "a"], ["_X0041_", "a"]),
    ] {
        for way in WAYS {
            let mut s = book(headers[0]);
            s.set_cell_input(0, 0, 1, headers[1]).unwrap();
            way(&mut s).unwrap();
            let table = s.workbook().sheets[0].tables[0].display_name.clone();
            for (row, name) in shown.iter().enumerate() {
                let sum = format!("=SUM({table}[{name}])");
                s.set_cell_input(0, row as u32, 3, &sum).unwrap();
            }
            let check = |wb: &Workbook, sums: [f64; 2]| {
                assert_eq!(names(wb), stored);
                for col in [0, 1] {
                    let at = col as usize;
                    assert_eq!(value(wb, 0, col), CellValue::text(shown[at]));
                    let cell = wb.sheets[0].get_cell(col, 3).unwrap();
                    let wanted = format!("SUM({table}[{}])", shown[at]);
                    assert_eq!(cell.formula.as_deref(), Some(wanted.as_str()));
                    assert_eq!(cell.value, CellValue::Number(sums[at]), "{wanted}");
                }
            };
            check(s.workbook(), [4., 6.]);
            let mut again = EditSession::from_workbook(reopened(s.workbook()));
            again.recalculate_with_date(None).unwrap();
            check(again.workbook(), [4., 6.]);
            // Each column has a sum of its own.
            again.set_cell_input(0, 1, 1, "10").unwrap();
            check(again.workbook(), [4., 14.]);
            again.set_cell_input(0, 1, 0, "20").unwrap();
            check(again.workbook(), [23., 14.]);
        }
    }
}

#[test]
fn formulas_stay_with_a_column_that_gets_a_number() {
    for (first, second, numbered) in [
        ("_x0041_", "_X0041_", "_X0041_2"),
        ("_X0041_", "_x0041_", "_x0041_2"),
    ] {
        let first_sum = format!("SUM(Sales[{first}])");
        let second_sum = format!("SUM(Sales[{numbered}])");
        for (formula, after, old, new) in [
            ("SUM(Sales[Column1])", &first_sum, 4., 13.),
            ("SUM(Sales[Column2])", &second_sum, 8., 8.),
        ] {
            follows(
                (first, second),
                (1, 5, 0),
                (formula, after.as_str()),
                (CellValue::Number(old), CellValue::Number(new)),
            );
        }
    }
}

/// The number has to be free in the same sense.
#[test]
fn a_number_is_not_one_that_only_a_file_tells_apart() {
    let mut s = EditSession::new_blank(false);
    for (col, text) in ["_x0041_", "_x0041_2", "_X0041_"].into_iter().enumerate() {
        let col = col as u32;
        s.set_cell_input(0, 0, col, text).unwrap();
        s.set_cell_input(0, 1, col, &(3 + 2 * col).to_string())
            .unwrap();
    }
    let options = TableCreateOptions {
        name: Some("Tbl".into()),
        ..TableCreateOptions::default()
    };
    s.create_table(0, 0, 0, 1, 2, options).unwrap();
    s.set_cell_input(0, 3, 0, "=SUM(Tbl[_X0041_3])").unwrap();
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    again.recalculate_with_date(None).unwrap();
    for wb in [s.workbook(), again.workbook()] {
        assert_eq!(names(wb), ["_x005F_x0041_", "_x005F_x0041_2", "_X0041_3"]);
        assert_eq!(value(wb, 3, 0), CellValue::Number(7.));
    }

    // The same where a file or a new column gives the names.
    for (own, wanted, free) in [
        ("_x0041_", Some("a"), "a2"),
        ("A", Some("_x0041_"), "_x0041_2"),
        ("_x0043_olumn1", None, "Column2"),
    ] {
        let used = std::iter::once(column_key(own)).collect();
        assert_eq!(unique_column_name_against(wanted, &used), free);
    }
}

/// A table that has headers already: typing takes a number, and many inputs at once are refused.
#[test]
fn a_new_header_does_not_take_the_place_of_another_column() {
    let (mut s, id) = sales("_x0041_", "Price");
    s.update_table_options(0, id, &ON).unwrap();
    let values = sums(s.workbook());
    let old = with_names("_x0041_", "Price");
    assert_eq!(formulas(s.workbook()), old);

    let before = s.workbook().clone();
    let typed = [CellInput {
        row: 0,
        col: 1,
        raw: "_X0041_",
    }];
    let day = CivilDate::new(2026, 6, 15).unwrap();
    let error = s.set_cell_inputs_on(0, &typed, day).unwrap_err();
    assert!(error.to_string().contains(INPUT_HEADER_MESSAGE), "{error}");
    for (old, new) in before.sheets.iter().zip(&s.workbook().sheets) {
        assert!(old.cells == new.cells && old.tables == new.tables);
    }

    s.set_cell_input(0, 0, 1, "_X0041_").unwrap();
    let new = with_names("_x0041_", "_X0041_2");
    for _ in 0..2 {
        assert_eq!(names(s.workbook()), ["_x005F_x0041_", "_X0041_2"]);
        assert_eq!(formulas(s.workbook()), new);
        s.recalculate_in_place_with_date(None).unwrap();
        assert_eq!(sums(s.workbook()), values);
        assert!(s.undo());
        assert_eq!(names(s.workbook()), ["_x005F_x0041_", "Price"]);
        assert_eq!(formulas(s.workbook()), old);
        assert!(s.redo());
    }
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    again.recalculate_with_date(None).unwrap();
    assert_eq!(names(again.workbook()), ["_x005F_x0041_", "_X0041_2"]);
    assert_eq!(sums(again.workbook()), values);

    // Once the other column has another name, this one can have it as it is.
    s.set_cell_input(0, 0, 0, "Price").unwrap();
    s.set_cell_inputs_on(0, &typed, day).unwrap();
    assert_eq!(names(s.workbook()), ["Price", "_X0041_"]);
    assert_eq!(formulas(s.workbook()), with_names("Price", "_X0041_"));
    assert_eq!(sums(s.workbook()), values);
}

fn zipped(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// What a header says, as the name of its column in a file.
fn stored(header: &str) -> String {
    header.replace("_x00", "_x005F_x00")
}

/// The value below the header in this column.
fn first_value(col: usize) -> f64 {
    3. + 2. * col as f64
}

fn letter(col: usize) -> String {
    col_index_to_name(col as u32)
}

/// A file with `Tbl` from A1 on, and its headers as a file has them, with one row of data, and the formulas from A5 down.
fn xlsx_file(headers: &[String], formulas: &[String]) -> Vec<u8> {
    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const KINDS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const LINKS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    let (mut top, mut data, mut columns) = (String::new(), String::new(), String::new());
    for (col, header) in headers.iter().enumerate() {
        let (at, name, id) = (letter(col), header, col + 1);
        top += &format!("<c r=\"{at}1\" t=\"inlineStr\"><is><t>{name}</t></is></c>");
        data += &format!("<c r=\"{at}2\"><v>{}</v></c>", first_value(col));
        columns += &format!("<tableColumn id=\"{id}\" name=\"{name}\"/>");
    }
    let rows = (5..).zip(formulas).map(|(row, formula)| {
        format!("<row r=\"{row}\"><c r=\"A{row}\"><f>{formula}</f><v>0</v></c></row>")
    });
    let rows: String = rows.collect();
    let (count, last) = (headers.len(), letter(headers.len() - 1));
    zipped(&[
        (
            "xl/workbook.xml",
            &format!(
                "<workbook xmlns=\"{MAIN}\" xmlns:r=\"{KINDS}\"><sheets>\
                 <sheet name=\"S\" sheetId=\"1\" r:id=\"r1\"/></sheets></workbook>"
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            &format!(
                "<Relationships xmlns=\"{LINKS}\"><Relationship Id=\"r1\" \
                 Type=\"{KINDS}/worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>"
            ),
        ),
        (
            "xl/worksheets/sheet1.xml",
            &format!(
                "<worksheet xmlns=\"{MAIN}\" xmlns:r=\"{KINDS}\"><sheetData>\
                 <row r=\"1\">{top}</row><row r=\"2\">{data}</row>{rows}</sheetData>\
                 <tableParts count=\"1\"><tablePart r:id=\"t1\"/></tableParts></worksheet>"
            ),
        ),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            &format!(
                "<Relationships xmlns=\"{LINKS}\"><Relationship Id=\"t1\" \
                 Type=\"{KINDS}/table\" Target=\"../tables/table1.xml\"/></Relationships>"
            ),
        ),
        (
            "xl/tables/table1.xml",
            &format!(
                "<table xmlns=\"{MAIN}\" id=\"1\" name=\"Tbl\" displayName=\"Tbl\" \
                 ref=\"A1:{last}2\"><tableColumns count=\"{count}\">{columns}</tableColumns></table>"
            ),
        ),
    ])
}

/// The same table as another program saves it, without formulas.
fn ods_file(headers: &[&str]) -> Vec<u8> {
    const NS: &str = "urn:oasis:names:tc:opendocument:xmlns";
    let (mut top, mut data) = (String::new(), String::new());
    for (col, header) in headers.iter().enumerate() {
        top += &format!(
            "<table:table-cell office:value-type=\"string\"><text:p>{header}</text:p>\
             </table:table-cell>"
        );
        data += &format!(
            "<table:table-cell office:value-type=\"float\" office:value=\"{}\"/>",
            first_value(col)
        );
    }
    let last = letter(headers.len() - 1);
    let content = format!(
        "<office:document-content xmlns:office=\"{NS}:office:1.0\" \
         xmlns:table=\"{NS}:table:1.0\" xmlns:text=\"{NS}:text:1.0\"><office:body>\
         <office:spreadsheet><table:table table:name=\"S\"><table:table-row>{top}\
         </table:table-row><table:table-row>{data}</table:table-row></table:table>\
         <table:database-ranges><table:database-range table:name=\"Tbl\" \
         table:target-range-address=\"S.A1:S.{last}2\" table:contains-header=\"true\"/>\
         </table:database-ranges></office:spreadsheet></office:body></office:document-content>"
    );
    zipped(&[
        ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
        ("content.xml", &content),
    ])
}

/// What the headers say, what the names are after that, and references with the columns that
/// they meant before any name was repaired.
type Repaired = (
    &'static [&'static str],
    &'static [&'static str],
    &'static [(&'static str, usize)],
);

const REPAIRED: [Repaired; 11] = [
    (
        &["_x0041_", "_X0041_", "_X0041_2"],
        &["_x0041_", "_X0041_3", "_X0041_2"],
        &[("_X0041_2", 2), ("_x0041_2", 2), ("_X0041_", 0)],
    ),
    (
        &["_x0041_", "_X0041_", "_X0041_2", "_x0041_3", "_X0041_"],
        &["_x0041_", "_X0041_4", "_X0041_2", "_x0041_3", "_X0041_5"],
        &[("_X0041_2", 2), ("_X0041_3", 3), ("_x0041_", 0)],
    ),
    (
        &["Qty", "qty", "QTY2", "qty"],
        &["Qty", "qty3", "QTY2", "qty4"],
        &[("qty2", 2), ("qty", 0)],
    ),
    // Names for columns without one.
    (
        &["", "Column1", "column2"],
        &["Column3", "Column1", "column2"],
        &[("Column1", 1), ("Column2", 2)],
    ),
    (
        &["Column", "column", "", "Column1", "Column2"],
        &["Column", "column3", "Column4", "Column1", "Column2"],
        &[("Column1", 3), ("Column2", 4), ("column", 0)],
    ),
    // `_x0042_2` is B2 in the way of a file, and has to stay that.
    (
        &["_x0042_", "_X0042_", "B2"],
        &["_x0042_", "_X0042_3", "B2"],
        &[("_x0042_2", 2), ("B2", 2), ("_X0042_", 0)],
    ),
    // Only a small `x` starts such a letter, and each one can be small or large.
    (
        &["_X0041__X0042_", "_x0041__X0042_", "A_X0042_2"],
        &["_X0041__X0042_", "_x0041__X0042_3", "A_X0042_2"],
        &[
            ("_x0041__X0042_2", 2),
            ("a_x0042_2", 2),
            ("_x0041__X0042_", 0),
        ],
    ),
    (
        &[
            "_X0041__X0042_",
            "_x0041__X0042_",
            "A_X0042_2",
            "_X0041_B3",
            "AB4",
        ],
        &[
            "_X0041__X0042_",
            "_x0041__X0042_5",
            "A_X0042_2",
            "_X0041_B3",
            "AB4",
        ],
        &[
            ("_x0041__X0042_2", 2),
            ("_X0041__x0042_3", 3),
            ("_x0041__x0042_4", 4),
            ("_x0041__x0042_", 0),
        ],
    ),
    // One `_` for two of them, which only one can use.
    (
        &["_X0041_X0042_", "_x0041_X0042_", "AX0042_2", "_X0041B3"],
        &["_X0041_X0042_", "_x0041_X0042_4", "AX0042_2", "_X0041B3"],
        &[
            ("_x0041_X0042_2", 2),
            ("_X0041_x0042_3", 3),
            ("_x0041_x0042_", 0),
        ],
    ),
    // A number at the end of another name is free if no way to write the new one means that.
    (
        &["_x0041_", "_X0041_", "Price2"],
        &["_x0041_", "_X0041_2", "Price2"],
        &[("price2", 2), ("_X0041_", 0)],
    ),
    (
        &["box_x", "Box_X", "Price2"],
        &["box_x", "Box_X2", "Price2"],
        &[("price2", 2), ("BOX_X", 0)],
    ),
];

/// Edit the columns, save and open again, a few times. Each formula from A5 down keeps to the
/// column that it has here.
fn check_cycles(s: EditSession, names_now: &[&str], meant: &[(String, usize)]) {
    let wanted: Vec<String> = names_now.iter().map(|name| stored(name)).collect();
    check_stored(s, names_now, &wanted, meant);
}

/// The same with the names as the file has them in `wanted`.
fn check_stored(
    mut s: EditSession,
    names_now: &[&str],
    wanted: &[String],
    meant: &[(String, usize)],
) {
    let mut values: Vec<f64> = (0..names_now.len()).map(first_value).collect();
    let check = |s: &EditSession, values: &[f64]| {
        let wb = s.workbook();
        assert_eq!(names(wb), wanted);
        for (row, (formula, col)) in (4..).zip(meant) {
            let cell = wb.sheets[0].get_cell(row, 0).unwrap();
            assert_eq!(cell.formula.as_deref(), Some(formula.as_str()));
            assert_eq!(cell.value, CellValue::Number(values[*col]), "{formula}");
        }
    };
    for round in 1..=3 {
        s.recalculate_with_date(None).unwrap();
        check(&s, &values);
        for col in [1, 2] {
            values[col] += f64::from(round * 10);
            let input = values[col].to_string();
            s.set_cell_input(0, 1, col as u32, &input).unwrap();
            check(&s, &values);
        }
        let file = reopened(s.workbook());
        for (col, name) in (0..).zip(names_now) {
            assert_eq!(value(&file, 0, col), CellValue::text(*name));
        }
        s = EditSession::from_workbook(file);
    }
    s.recalculate_with_date(None).unwrap();
    check(&s, &values);
}

fn sums_of(refs: &[(&str, usize)]) -> Vec<(String, usize)> {
    let sum = |(name, col): &(&str, usize)| (format!("SUM(Tbl[{name}])"), *col);
    refs.iter().map(sum).collect()
}

#[test]
fn a_repaired_name_in_a_file_takes_none_from_a_later_column() {
    for (headers, after, refs) in REPAIRED {
        let meant = sums_of(refs);
        let formulas: Vec<String> = meant.iter().map(|(text, _)| text.clone()).collect();
        let open = || {
            let headers: Vec<String> = headers.iter().map(|header| stored(header)).collect();
            let bytes = xlsx_file(&headers, &formulas);
            parse_bytes(&bytes, Some("book.xlsx"), &SecurityLimits::default()).unwrap()
        };
        check_cycles(EditSession::from_workbook(open()), after, &meant);
        // Saved at once, before anything is edited.
        let again = EditSession::from_workbook(reopened(&open()));
        check_cycles(again, after, &meant);
    }
}

/// A file may write a letter that it does not have to.
#[test]
fn a_name_with_a_written_letter_keeps_its_references() {
    let headers = ["_X0041__X0042_", "_x005F_x0041__X0042_", "_x0041__X0042_2"];
    let refs = [
        ("_x0041__X0042_2", 2),
        ("A_X0042_2", 2),
        ("_x0041__X0042_", 0),
        ("_X0041__X0042_", 0),
    ];
    let meant = sums_of(&refs);
    let formulas: Vec<String> = meant.iter().map(|(text, _)| text.clone()).collect();
    let bytes = xlsx_file(&headers.map(String::from), &formulas);
    let open = || parse_bytes(&bytes, Some("book.xlsx"), &SecurityLimits::default()).unwrap();
    let shown = ["_X0041__X0042_", "_x0041__X0042_3", "A_X0042_2"];
    let wanted = [headers[0], "_x005F_x0041__X0042_3", headers[2]].map(String::from);
    for wb in [open(), reopened(&open())] {
        check_stored(EditSession::from_workbook(wb), &shown, &wanted, &meant);
    }
}

#[test]
fn a_repaired_name_in_an_ods_file_takes_none_from_a_later_column() {
    for (headers, after, refs) in REPAIRED {
        let bytes = ods_file(headers);
        let wb = parse_bytes(&bytes, Some("book.ods"), &SecurityLimits::default()).unwrap();
        let mut s = EditSession::from_workbook(wb);
        // Each column has one by its name as well.
        let mut meant = sums_of(refs);
        meant.extend(sums_of(&after.iter().copied().zip(0..).collect::<Vec<_>>()));
        for (row, (formula, _)) in (4..).zip(&meant) {
            s.set_cell_input(0, row, 0, &format!("={formula}")).unwrap();
        }
        check_cycles(s, after, &meant);
    }
}

#[test]
fn a_name_that_is_repaired_for_a_file_takes_none_from_a_later_column() {
    for (headers, after, _) in REPAIRED {
        let mut s = EditSession::new_blank(false);
        for (col, _) in (0..).zip(headers) {
            s.set_cell_input(0, 0, col, &format!("Name{col}")).unwrap();
            s.set_cell_input(0, 1, col, &first_value(col as usize).to_string())
                .unwrap();
        }
        let last = headers.len() as u32 - 1;
        s.create_table(0, 0, 0, 1, last, TableCreateOptions::default())
            .unwrap();
        let mut wb = s.workbook().clone();
        for (col, header) in (0..).zip(headers) {
            let name = stored(header);
            wb.sheets[0].tables[0].columns[col as usize].name = name;
            wb.sheets[0].get_cell_mut(0, col).unwrap().value = CellValue::text(*header);
        }
        let wanted: Vec<String> = after.iter().map(|name| stored(name)).collect();
        let once = reopened(&wb);
        assert_eq!(names(&once), wanted);
        assert_eq!(names(&reopened(&once)), wanted);
    }
}

/// New headers, all at once: what a later one says is not for an earlier one.
#[test]
fn a_new_header_takes_no_name_from_a_later_one() {
    for (headers, after, _) in REPAIRED {
        let last = headers.len() as u32 - 1;
        for header_row in [true, false] {
            let mut s = EditSession::new_blank(false);
            for (col, header) in headers.iter().enumerate() {
                let at = col as u32;
                s.set_cell_input(0, 0, at, header).unwrap();
                s.set_cell_input(0, 1, at, &first_value(col).to_string())
                    .unwrap();
            }
            let options = TableCreateOptions {
                name: Some("Tbl".into()),
                header_row,
                ..TableCreateOptions::default()
            };
            let id = s.create_table(0, 0, 0, 1, last, options).unwrap();
            let meant = sums_of(&after.iter().copied().zip(0..).collect::<Vec<_>>());
            for (col, (formula, _)) in meant.iter().enumerate() {
                let input = match header_row {
                    true => format!("={formula}"),
                    false => format!("=SUM(Tbl[Column{}])", col + 1),
                };
                s.set_cell_input(0, 4 + col as u32, 0, &input).unwrap();
            }
            if !header_row {
                s.update_table_options(0, id, &ON).unwrap();
            }
            // A blank header of a table without names keeps the one that it had.
            if header_row || headers.iter().all(|header| !header.is_empty()) {
                check_cycles(s, after, &meant);
            }
        }
    }
}

/// The same letter for names in any case, but a reference with one in ASCII finds either of them,
/// and with the other only a name that has it as well.
const KELVIN: &str = "\u{212a}";

fn opened_xlsx(headers: &[&str], meant: &[(String, usize)]) -> Workbook {
    let headers: Vec<String> = headers.iter().map(|header| header.to_string()).collect();
    let formulas: Vec<String> = meant.iter().map(|(text, _)| text.clone()).collect();
    let bytes = xlsx_file(&headers, &formulas);
    parse_bytes(&bytes, Some("book.xlsx"), &SecurityLimits::default()).unwrap()
}

#[test]
fn a_letter_that_is_only_like_an_ascii_one_keeps_its_column() {
    let (own, other) = (format!("{KELVIN}_x0041_"), format!("{KELVIN}A"));
    let second = format!("{KELVIN}_X0041_");
    for (headers, shown, wanted, refs) in [
        (
            ["K_X0041_", "_x212A__X0041_", "_x212A_A"],
            ["K_X0041_", &*second, &*other],
            ["K_X0041_", "_x212A__X0041_", "_x212A_A"],
            [(&*own, 1), ("K_x0041_", 0), (&*other, 2), ("ka", 2)],
        ),
        (
            ["_x212A__X0041_", "K_X0041_", "_x212A_A"],
            [&*second, "K_X0041_2", &*other],
            ["_x212A__X0041_", "K_X0041_2", "_x212A_A"],
            [(&*own, 0), ("K_x0041_", 0), (&*other, 2), ("ka", 2)],
        ),
    ] {
        let meant = sums_of(&refs);
        let wanted = wanted.map(String::from);
        let open = || opened_xlsx(&headers, &meant);
        for wb in [open(), reopened(&open())] {
            check_stored(EditSession::from_workbook(wb), &shown, &wanted, &meant);
        }

        // Typing the same headers again moves no formula either.
        let mut s = EditSession::from_workbook(open());
        for _ in 0..3 {
            for (col, text) in (0..).zip(shown) {
                s.set_cell_input(0, 0, col, text).unwrap();
                assert_eq!(value(s.workbook(), 0, col), CellValue::text(text));
                s.recalculate_in_place_with_date(None).unwrap();
                for (row, (formula, col)) in (4..).zip(&meant) {
                    let sum = CellValue::Number(first_value(*col));
                    assert_eq!(value(s.workbook(), row, 0), sum, "{formula}");
                }
            }
            s = EditSession::from_workbook(reopened(s.workbook()));
        }
    }
}

/// Headers of a table in which a long one is there twice.
struct Long {
    headers: Vec<String>,
    /// What they are called then.
    shown: Vec<String>,
    /// The second one of the long ones, which gets a 2 and is not cut for it.
    at: usize,
    refs: Vec<(String, usize)>,
}

impl Long {
    fn new(headers: Vec<String>, at: usize, refs: &[(&str, usize)]) -> Self {
        let mut shown = headers.clone();
        shown[at] += "2";
        let refs = refs.iter().map(|(name, col)| (name.to_string(), *col));
        Self {
            refs: refs.chain([(headers[at].clone(), at - 1)]).collect(),
            headers,
            shown,
            at,
        }
    }

    fn sums(&self) -> Vec<(String, usize)> {
        let refs: Vec<_> = self.refs.iter().map(|(name, at)| (&**name, *at)).collect();
        sums_of(&refs)
    }
}

fn strs(texts: &[String]) -> Vec<&str> {
    texts.iter().map(String::as_str).collect()
}

/// The longest headers that have room for a number of one digit, next to names with all of them.
fn long_headers() -> Vec<Long> {
    let middle = "n".repeat(246);
    let two = |own: &str| [own.to_owned(), own.to_owned()];
    let numbered = |own: &str| (2..10).map(|i| format!("{own}{i}")).collect::<Vec<_>>();

    // No reference means any of these.
    let own = format!("_X0041_{middle}Z");
    let small = own.replace("_X", "_x");
    let headers = [two(&own).to_vec(), numbered("Price")].concat();
    let prices = Long::new(headers, 1, &[(&*small, 0), ("price2", 2), ("Price9", 9)]);

    // `_x212A_` is the sign for Kelvin, which finds no K in ASCII.
    let own = format!("_X212A_{middle}Z");
    let small = own.replace("_X", "_x");
    let like = format!("K{middle}Z");
    let (second, last) = (format!("k{middle}z2"), format!("{like}9"));
    let headers = [two(&own).to_vec(), numbered(&like)].concat();
    let before = Long::new(headers, 1, &[(&*small, 0), (&*second, 2), (&*last, 9)]);
    let headers = [numbered(&like), two(&own).to_vec()].concat();
    let after = Long::new(headers, 9, &[(&*small, 8), (&*second, 0), (&*last, 7)]);

    // The sign itself, which is another name after those in ASCII.
    let middle = "n".repeat(252);
    let (own, like) = (format!("{KELVIN}{middle}Z"), format!("K{middle}Z"));
    let (second, last) = (format!("k{middle}z2"), format!("{like}9"));
    let headers = [numbered(&like), two(&own).to_vec()].concat();
    let sign = Long::new(headers, 9, &[(&*second, 0), (&*last, 7)]);

    // Two long names with one number that both could have, and only one of them another one.
    let short = "n".repeat(253);
    let long = format!("{short}1");
    let others = (2..20).filter(|i| *i != 12).map(|i| format!("{short}{i}"));
    let headers = two(&short).into_iter().chain(two(&long)).chain(others);
    let other = format!("{short}13");
    let refs = [(&*short, 0), (&*other, 14)];
    let mut both = Long::new(headers.collect(), 3, &refs);
    both.shown[1] += "20";
    vec![prices, before, after, sign, both]
}

/// The long header after so many others that not all of them can be compared with each other.
fn long_header_after_many() -> Long {
    let own = format!("_X0041_{}Z", "n".repeat(246));
    let pairs = (0..1_000).flat_map(|i| vec![format!("_X0041_v{i}q2"); 2]);
    let prices = (3..10).map(|i| format!("Price{i}"));
    let headers = pairs.chain([own.clone(), own]).chain(prices).collect();
    let refs = [
        ("_x0041_v0q2", 0),
        ("_X0041_v999q2", 1_998),
        ("price3", 2_002),
    ];
    let mut long = Long::new(headers, 2_001, &refs);
    for shown in long.shown[1..2_000].iter_mut().step_by(2) {
        *shown += "2";
    }
    long
}

fn check_files(long: &Long) {
    let (headers, shown, at) = (strs(&long.headers), strs(&long.shown), long.at);
    let mut meant = long.sums();
    let open = || opened_xlsx(&headers, &meant);
    for wb in [open(), reopened(&open())] {
        check_stored(EditSession::from_workbook(wb), &shown, &long.shown, &meant);
    }

    // The writer repairs names that no file had.
    let mut wb = open();
    wb.sheets[0].tables[0].columns[at].name = headers[at].to_owned();
    wb.sheets[0].get_cell_mut(0, at as u32).unwrap().value = CellValue::text(headers[at]);
    wb.sheets[0].tables[0].dirty = true;
    let once = EditSession::from_workbook(reopened(&wb));
    check_stored(once, &shown, &long.shown, &meant);

    let bytes = ods_file(&headers);
    let wb = parse_bytes(&bytes, Some("book.ods"), &SecurityLimits::default()).unwrap();
    let again = reopened(&wb);
    meant.extend(sums_of(&[(shown[at], at)]));
    for wb in [wb, again] {
        let mut s = EditSession::from_workbook(wb);
        for (row, (formula, _)) in (4..).zip(&meant) {
            s.set_cell_input(0, row, 0, &format!("={formula}")).unwrap();
        }
        check_stored(s, &shown, &long.shown, &meant);
    }
}

#[test]
fn a_long_header_keeps_its_last_letter_next_to_names_with_numbers() {
    for long in long_headers() {
        check_files(&long);
    }
}

#[test]
fn a_long_header_keeps_its_last_letter_after_many_others() {
    check_files(&long_header_after_many());
}

/// So many names could mean others that not all of them can be followed. Columns that are there
/// twice get a plain name then, and every formula keeps its column.
#[test]
fn formulas_keep_their_columns_when_names_in_a_file_are_too_many_to_follow() {
    let (pairs, letter) = (1_000, "_X0041_");
    let own = |bits: usize| -> String {
        let end = (0..10).map(|bit| [letter, "A"][(bits >> bit) & 1]);
        letter.repeat(20) + &end.collect::<String>()
    };
    let others = (2..2_048).map(|number| format!("{}{number}", "A".repeat(30)));
    let headers: Vec<String> = (0..pairs)
        .flat_map(|bits| vec![own(bits); 2])
        .chain(others)
        .chain(["Price", "Price"].map(String::from))
        .collect();
    let (first, last) = (2 * pairs, headers.len() - 1);
    let small = |bits: usize, more: &str| own(bits).replace("_X", "_x") + more;
    let refs = [
        (own(0), 0),
        (own(pairs - 1), 2 * pairs - 2),
        (small(pairs - 1, ""), 2 * pairs - 2),
        // These mean names of other columns, and a number after this one would take them.
        (small(0, "2"), first),
        (small(1, "7"), first + 5),
        (small(pairs - 1, "2047"), last - 2),
        (headers[first + 97].clone(), first + 97),
        ("price".to_owned(), last - 1),
    ];
    let refs: Vec<_> = refs.iter().map(|(name, at)| (&**name, *at)).collect();
    let meant = sums_of(&refs);
    let check = |mut s: EditSession| {
        let now: Vec<String> = names(s.workbook()).into_iter().map(String::from).collect();
        let mut plain = 0;
        for (at, (name, header)) in now.iter().zip(&headers).enumerate() {
            if at == last {
                assert_eq!(name, "Price2");
            } else if at >= first || at % 2 == 0 {
                assert_eq!(name, header);
            } else if name.starts_with("Column") {
                plain += 1;
            } else {
                assert_eq!(*name, format!("{header}2048"));
            }
        }
        // Only the first ones were followed.
        assert!(plain > 900 && plain < pairs, "{plain}");
        s.recalculate_with_date(None).unwrap();
        for (row, (formula, col)) in (4..).zip(&meant) {
            let sum = CellValue::Number(first_value(*col));
            assert_eq!(value(s.workbook(), row, 0), sum, "{formula}");
        }
        (now, s)
    };

    let wb = opened_xlsx(&strs(&headers), &meant);
    let (now, s) = check(EditSession::from_workbook(wb));
    let (again, _) = check(EditSession::from_workbook(reopened(s.workbook())));
    assert_eq!(again, now);

    let bytes = ods_file(&strs(&headers));
    let wb = parse_bytes(&bytes, Some("book.ods"), &SecurityLimits::default()).unwrap();
    let mut s = EditSession::from_workbook(wb);
    for (row, (formula, _)) in (4..).zip(&meant) {
        s.set_cell_input(0, row, 0, &format!("={formula}")).unwrap();
    }
    let (ods, s) = check(s);
    assert_eq!(ods, now);
    check(EditSession::from_workbook(reopened(s.workbook())));
}

/// A name in ASCII moves to another number for a later one, and then the sign for Kelvin may not
/// share the number that it had before.
#[test]
fn a_formula_keeps_its_column_when_the_names_of_others_move() {
    let end = "n".repeat(252);
    let (short, kelvin) = (format!("K{end}"), format!("{KELVIN}{end}"));
    let long = format!("{short}1");
    let first = [&short, &long, &long, &kelvin, &kelvin, &short, &long].map(String::clone);
    let others = (3..100).filter(|number| !(12..14).contains(number));
    let others = others.map(|number| format!("{short}{number}"));
    let headers: Vec<String> = first.into_iter().chain(others).collect();

    let mut s = EditSession::new_blank(false);
    for (col, header) in (0..).zip(&headers) {
        let value = first_value(col as usize).to_string();
        s.set_cell_input(0, 0, col, header).unwrap();
        s.set_cell_input(0, 1, col, &value).unwrap();
    }
    let options = TableCreateOptions {
        name: Some("Tbl".into()),
        header_row: false,
        ..TableCreateOptions::default()
    };
    let last = headers.len() as u32 - 1;
    let id = s.create_table(0, 0, 0, 1, last, options).unwrap();
    let rows = 4..11;
    for (col, row) in (1..).zip(rows.clone()) {
        let formula = format!("=SUM(Tbl[Column{col}])");
        s.set_cell_input(0, row, 0, &formula).unwrap();
    }
    s.update_table_options(0, id, &ON).unwrap();
    let check = |s: &EditSession| {
        for (col, row) in (0..).zip(rows.clone()) {
            let sum = CellValue::Number(first_value(col));
            assert_eq!(value(s.workbook(), row, 0), sum, "{col}");
        }
        for (name, header) in names(s.workbook()).iter().zip(&headers) {
            assert!(name.starts_with(header.as_str()), "{name}");
        }
    };
    check(&s);
    s.recalculate_in_place_with_date(None).unwrap();
    check(&s);
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    check(&again);
    again.recalculate_in_place_with_date(None).unwrap();
    check(&again);
}

/// A new table, and typing and pasting the long header next to itself.
fn check_edits(long: &Long) {
    let (shown, at) = (strs(&long.shown), long.at);
    let (header, second) = (&*long.headers[at], shown[at]);
    let mut meant = long.sums();
    meant.extend(sums_of(&[(second, at)]));

    let mut s = EditSession::new_blank(false);
    let inputs: Vec<(u32, String)> = (0..).zip(long.headers.iter().cloned()).collect();
    for (col, header) in &inputs {
        let value = first_value(*col as usize).to_string();
        s.set_cell_input(0, 0, *col, header).unwrap();
        s.set_cell_input(0, 1, *col, &value).unwrap();
    }
    let options = TableCreateOptions {
        name: Some("Tbl".into()),
        ..TableCreateOptions::default()
    };
    let last = inputs.len() as u32 - 1;
    s.create_table(0, 0, 0, 1, last, options).unwrap();
    for (row, (formula, _)) in (4..).zip(&meant) {
        s.set_cell_input(0, row, 0, &format!("={formula}")).unwrap();
    }
    check_stored(s, &shown, &long.shown, &meant);

    for paste in [false, true] {
        let mut names_before = shown.clone();
        names_before[at] = "Other";
        let mut before = long.sums();
        before.extend(sums_of(&[("Other", at)]));
        let mut s = EditSession::from_workbook(opened_xlsx(&names_before, &before));
        let col = at as u32;
        if paste {
            let cell = |col| MergedRange::clamped(0, col, 0, col);
            let clip = Clip::copy(s.workbook(), &s.workbook().sheets[0], cell(col - 1));
            s.paste(0, cell(col), &clip, PasteMode::All).unwrap();
        } else {
            s.set_cell_input(0, 0, col, header).unwrap();
        }
        check_stored(s, &shown, &long.shown, &meant);
    }
}

#[test]
fn a_long_header_that_is_typed_or_pasted_keeps_its_last_letter() {
    for long in long_headers() {
        check_edits(&long);
    }
}

#[test]
fn a_long_header_that_is_typed_or_pasted_after_many_others_keeps_its_last_letter() {
    check_edits(&long_header_after_many());
}
