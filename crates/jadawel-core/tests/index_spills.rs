// SPDX-License-Identifier: MPL-2.0
//! Formulas that fill more than their own cell only for some values of the cells that they read,
//! such as `INDEX(B2:B4,A1)`, which gives all rows for a zero.
use jadawel_core::model::{Cell, CellValue};
use jadawel_core::EditSession;
use std::io::Cursor;

mod cells;
use cells::*;

/// 3, 9 and 5 in B2:B4, with ten and a hundred times as much beside them.
const NUMBERS: &[(&str, &str)] = &[
    ("B2", "3"),
    ("C2", "30"),
    ("D2", "300"),
    ("B3", "9"),
    ("C3", "90"),
    ("D3", "900"),
    ("B4", "5"),
    ("C4", "50"),
    ("D4", "500"),
];

/// A1 and A2, and a formula in F1.
fn book(first: &str, second: &str, formula: &str) -> EditSession {
    let mut s = session(NUMBERS);
    put(&mut s, "A1", first);
    put(&mut s, "A2", second);
    put(&mut s, "F1", formula);
    s
}

/// What F1:H4 shows, without the empty edges.
fn filled(s: &EditSession) -> String {
    let rows = (1..=4).map(|row| {
        let cells = ["F", "G", "H"].map(|col| shown(s, &format!("{col}{row}")));
        cells.join(",").trim_end_matches(',').to_owned()
    });
    let rows: Vec<String> = rows.collect();
    rows.join("|").trim_end_matches('|').to_owned()
}

fn is_marked(s: &EditSession, cell: &str) -> bool {
    let c = at(cell);
    let cell = s.workbook().sheets[0].get_cell(c.start_row, c.start_col);
    cell.unwrap().spill.is_some()
}

fn has_metadata(s: &EditSession) -> bool {
    let zip = zip::ZipArchive::new(Cursor::new(saved(s))).unwrap();
    let names: Vec<String> = zip.file_names().map(str::to_owned).collect();
    names.iter().any(|name| name == "xl/metadata.xml")
}

/// Put each value in A1, and compare what the formula gives.
fn follow(s: &mut EditSession, formula: &str, steps: &[(&str, &str)]) {
    for (value, wanted) in steps {
        put(s, "A1", value);
        assert_eq!(filled(s), *wanted, "{formula} for {value}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        assert_eq!(s.recalc_report().circular_cells, 0, "{formula}");
    }
}

#[test]
fn a_zero_in_a_cell_gives_all_rows_or_columns_and_another_number_takes_them_back() {
    for (formula, one, all) in [
        ("=INDEX(B2:B4,A1)", "9", "3|9|5"),
        ("=INDEX(B2:C4,A1,2)", "90", "30|90|50"),
        ("=INDEX(B2:C4,2,A1)", "90", "9,90"),
        ("=INDEX(B2:C4,A1,A1)", "90", "3,30|9,90|5,50"),
        ("=INDEX(B2:D2,A1)", "30", "3,30,300"),
        ("=INDEX(B2:B4,A1)*2", "18", "6|18|10"),
        ("=-INDEX(B2:B4,A1)", "-9", "-3|-9|-5"),
        ("=ROUND(INDEX(B2:B4,A1),0)", "9", "3|9|5"),
        ("=INDEX(B2:B4,INDEX(A1:A2,1))", "9", "3|9|5"),
        ("=IF(A2=7,INDEX(B2:B4,A1),1)", "9", "3|9|5"),
        ("=IFERROR(INDEX(B2:B4,A1),\"none\")", "9", "3|9|5"),
        ("=LET(r,B2:B4,INDEX(r,A1))", "9", "3|9|5"),
        ("=LET(i,A1,INDEX(B2:B4,i))", "9", "3|9|5"),
        ("=LET(r,B2:B4,i,A1,INDEX(r,i)*2)", "18", "6|18|10"),
        ("=LET(r,B2:B4,IFERROR(INDEX(r,A1),\"none\"))", "9", "3|9|5"),
    ] {
        let steps = [("2", one), ("0", all), ("2", one), ("0", all), ("2", one)];
        // It does not matter which of them it has when it is entered.
        for first in ["2", "0"] {
            let mut s = book(first, "7", formula);
            assert_eq!(
                filled(&s),
                if first == "0" { all } else { one },
                "{formula}"
            );
            follow(&mut s, formula, &steps);
        }
    }
    let mut s = book("2", "", "=INDEX(B2:B4,A1)");
    follow(
        &mut s,
        "outside",
        &[("4", "#REF!"), ("0", "3|9|5"), ("-1", "#VALUE!")],
    );
    let mut s = book("2", "", "=LET(t,B2:C4,INDEX(t,1))");
    follow(&mut s, "a row of a table", &[("2", "3,30")]);
}

#[test]
fn what_reads_the_result_follows_its_size() {
    let mut s = book("2", "", "=INDEX(B2:B4,A1)");
    put(&mut s, "J1", "=SUM(F1#)");
    put(&mut s, "J2", "=F2*2");
    put(&mut s, "J3", "=SUM(F1:F4)");
    for (value, wanted) in [
        ("2", ["9", "0", "9"]),
        ("0", ["17", "18", "17"]),
        ("3", ["5", "0", "5"]),
    ] {
        put(&mut s, "A1", value);
        assert_eq!(column(&s, "J", 1..=3), wanted, "{value}");
    }
    // The cells that are read count as well.
    put(&mut s, "A1", "0");
    put(&mut s, "B3", "10");
    assert_eq!(filled(&s), "3|10|5");
    assert_eq!(column(&s, "J", 1..=3), ["18", "20", "18"]);
}

/// One value stays one value, and only the errors that a function is for bring the other part.
#[test]
fn a_fallback_fills_its_cells_only_for_an_error() {
    for (name, divided) in [("IFERROR", "3|9|5"), ("IFNA", "#DIV/0!")] {
        for (formula, second) in [
            (format!("={name}(A1,INDEX(B2:B4,1-1))"), ""),
            (format!("={name}(A1,INDEX(B2:B4,A2))"), "0"),
        ] {
            let steps = [
                ("7", "7"),
                ("=NA()", "3|9|5"),
                ("8", "8"),
                ("=1/0", divided),
                ("text", "text"),
                ("=NA()", "3|9|5"),
                ("7", "7"),
            ];
            let mut s = book("7", second, &formula);
            follow(&mut s, &formula, &steps);
            let mut s = EditSession::from_workbook(reopened(s.workbook()));
            follow(&mut s, &formula, &steps);
        }
        let formula = format!("={name}(A1,INDEX(B2:B4,A2))");
        let mut s = book("=NA()", "3", &formula);
        assert_eq!(filled(&s), "5", "{formula}");
        put(&mut s, "A2", "0");
        assert_eq!(filled(&s), "3|9|5", "{formula}");
    }
}

/// Errors in a block have the fallback in their own places.
#[test]
fn a_block_with_errors_gets_the_fallback_for_each_of_them() {
    for (formula, one, all) in [
        ("=IFERROR(INDEX(B2:B4,A1),0)", "0", "3|0|0"),
        ("=IFNA(INDEX(B2:B4,A1),0)", "0", "3|0|#DIV/0!"),
        ("=IFERROR(INDEX(B2:B4,A1),C2:C4)", "30|90|50", "3|90|50"),
    ] {
        let mut s = book("1", "", formula);
        put(&mut s, "B3", "=NA()");
        put(&mut s, "B4", "=1/0");
        follow(&mut s, formula, &[("2", one), ("0", all), ("2", one)]);
    }
}

#[test]
fn a_cell_in_the_way_is_kept_and_undo_brings_each_state_back() {
    for formula in ["=INDEX(B2:B4,A1)", "=IFERROR(1/A1,INDEX(B2:B4,A1))"] {
        let mut s = session(NUMBERS);
        put(&mut s, "A1", "1");
        put(&mut s, "F2", "keep");
        put(&mut s, "F1", formula);
        let one = filled(&s);
        assert!(!one.contains("SPILL"), "{formula}: {one}");
        put(&mut s, "A1", "0");
        assert_eq!(filled(&s), "#SPILL!|keep", "{formula}");
        put(&mut s, "F2", "");
        assert_eq!(filled(&s), "3|9|5", "{formula}");
        put(&mut s, "A1", "1");
        let last = filled(&s);
        assert!(!last.contains('|'), "{formula}: {last}");

        let states = [one.as_str(), "#SPILL!|keep", "3|9|5", last.as_str()];
        for state in states.iter().rev().skip(1) {
            assert!(s.undo());
            assert_eq!(filled(&s), *state, "{formula} undone");
        }
        for state in &states[1..] {
            assert!(s.redo());
            assert_eq!(filled(&s), *state, "{formula} redone");
        }
    }
}

#[test]
fn a_file_keeps_the_formula_in_every_state() {
    for formula in [
        "=INDEX(B2:B4,A1)",
        "=LET(r,B2:B4,INDEX(r,A1))",
        "=IFERROR(INDEX(B2:B4,A1),\"none\")",
    ] {
        for (value, blocker) in [("2", ""), ("0", ""), ("2", "keep"), ("0", "keep")] {
            let mut s = book(value, "", formula);
            if !blocker.is_empty() {
                put(&mut s, "F3", blocker);
            }
            let mut again = EditSession::from_workbook(reopened(s.workbook()));
            let what = format!("{formula} with {value} and {blocker:?}");
            assert!(is_marked(&again, "F1"), "{what}");
            assert_eq!(shown(&again, "F3"), shown(&s, "F3"), "{what}");
            if !blocker.is_empty() {
                put(&mut again, "F3", "");
            }
            follow(
                &mut again,
                &what,
                &[("2", "9"), ("0", "3|9|5"), ("3", "5"), ("0", "3|9|5")],
            );
        }
    }
}

/// A formula of a file that does not say that it fills other cells is the one of an older Excel.
#[test]
fn a_formula_of_an_older_file_stays_in_its_cell() {
    for formula in ["INDEX(B2:B4,A1)", "IFERROR(A1,INDEX(B2:B4,A2))"] {
        let mut wb = session(NUMBERS).workbook().clone();
        let cell = Cell {
            value: CellValue::Number(9.),
            formula: Some(formula.into()),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(0, 5, cell);
        let mut s = EditSession::from_workbook(wb);
        for value in ["2", "0", "2"] {
            put(&mut s, "A1", value);
            assert_eq!(column(&s, "F", 2..=4), ["", "", ""], "{formula}");
            assert!(!is_marked(&s, "F1"), "{formula}");
        }
        assert!(!has_metadata(&s), "{formula}");
    }
}

#[test]
fn formulas_that_always_have_one_value_get_no_mark() {
    for (formula, wanted) in [
        ("=INDEX(B2:B4,2)", "9"),
        ("=INDEX(B2:C4,2,2)", "90"),
        ("=INDEX(B2:B4,MATCH(9,B2:B4,0))", "9"),
        ("=INDEX(B2:B2,A1)", "3"),
        ("=SUM(INDEX(B2:B4,A1))", "3"),
        ("=ROWS(INDEX(B2:B4,A1))", "1"),
        ("=SINGLE(INDEX(B2:B4,A1))", "3"),
        ("=IFERROR(7,INDEX(B2:B4,A1))", "7"),
        // Whole columns stay the one value that they were.
        ("=INDEX(C:C,A1+1)", "30"),
    ] {
        let s = book("1", "", formula);
        assert_eq!(filled(&s), wanted, "{formula}");
        assert!(!is_marked(&s, "F1"), "{formula}");
        assert!(!has_metadata(&s), "{formula}");
    }
}

/// A whole column beside it is still the one cell in the row of the formula.
#[test]
fn a_whole_column_beside_it_stays_one_value() {
    let mut s = session(NUMBERS);
    put(&mut s, "A1", "2");
    put(&mut s, "F2", "=C:C+INDEX(B2:B4,A1)");
    assert_eq!(column(&s, "F", 1..=4), ["", "39", "", ""]);
    assert!(!is_marked(&s, "F2"));
}

/// An array of an older Excel has a fixed size.
#[test]
fn a_fixed_array_keeps_its_size() {
    let mut wb = session(NUMBERS).workbook().clone();
    let cell = Cell {
        formula: Some("INDEX(B2:B4,A1)".into()),
        array_range: Some(at("F1:F2")),
        ..Cell::default()
    };
    wb.sheets[0].set_cell(0, 5, cell);
    let mut s = EditSession::from_workbook(wb);
    for value in ["2", "0", "2"] {
        put(&mut s, "A1", value);
        assert_eq!(shown(&s, "F3"), "", "{value}");
        let cell = s.workbook().sheets[0].get_cell(0, 5).unwrap();
        assert_eq!(cell.array_range, Some(at("F1:F2")), "{value}");
        assert!(cell.spill.is_none(), "{value}");
    }
}
