// SPDX-License-Identifier: MPL-2.0
//! Deleting a column of a table breaks the formulas that used it, and no others, also if another
//! column has a name that is almost the same.
use jadawel_core::table::TableCreateOptions;
use jadawel_core::EditSession;

mod cells;
use cells::{at, formula, put, reopened, session, shown};

/// A K in any case for a name in ASCII, but references with it find only names that have it.
const KELVIN: &str = "\u{212a}";

fn table(s: &mut EditSession, name: &str, range: &str) {
    let area = at(range);
    let options = TableCreateOptions {
        name: Some(name.into()),
        ..TableCreateOptions::default()
    };
    let (start, end) = (
        (area.start_row, area.start_col),
        (area.end_row, area.end_col),
    );
    s.create_table(0, start.0, start.1, end.0, end.1, options)
        .unwrap();
}

fn names(s: &EditSession, table: usize) -> Vec<&str> {
    let columns = s.workbook().sheets[0].tables[table].columns.iter();
    columns.map(|column| column.name.as_str()).collect()
}

/// `Tbl` in C1:F2 with these headers over 3, 5, 7 and 11, `Other` in H1:I2 with both letters
/// over 20 and 30, and a sum of each reference in column A.
fn book(headers: [&str; 4], refs: &[&str]) -> EditSession {
    let mut s = session(&[
        ("C1", headers[0]),
        ("D1", headers[1]),
        ("E1", headers[2]),
        ("F1", headers[3]),
        ("C2", "3"),
        ("D2", "5"),
        ("E2", "7"),
        ("F2", "11"),
        ("H1", "K"),
        ("I1", KELVIN),
        ("H2", "20"),
        ("I2", "30"),
    ]);
    table(&mut s, "Tbl", "C1:F2");
    table(&mut s, "Other", "H1:I2");
    for (row, reference) in (1..).zip(refs) {
        put(&mut s, &format!("A{row}"), &format!("=SUM({reference})"));
    }
    s
}

/// The sums in column A, with `-` for a reference that is gone.
fn check(s: &EditSession, wanted: &[&str], when: &str) {
    for (row, wanted) in (1..).zip(wanted) {
        let cell = format!("A{row}");
        let text = formula(s, &cell);
        if *wanted == "-" {
            assert_eq!(text, "SUM(#REF!)", "{cell} {when}");
            assert_eq!(shown(s, &cell), "#REF!", "{cell} {when}");
        } else {
            assert!(!text.contains("#REF!"), "{cell} {when}: {text}");
            assert_eq!(shown(s, &cell), *wanted, "{cell} {when}: {text}");
        }
    }
}

/// Delete `count` columns from `first` on, and look at the formulas after everything that can
/// come next.
fn check_deleted(mut s: EditSession, (first, count): (u32, u32), before: &[&str], after: &[&str]) {
    let when = |what: &str| format!("{what}, without {count} from {first}");
    let texts = |s: &EditSession| -> Vec<String> {
        let rows = 1..=before.len();
        rows.map(|row| formula(s, &format!("A{row}"))).collect()
    };
    let old = texts(&s);
    check(&s, before, &when("before"));
    s.delete_cols(0, first, count).unwrap();
    check(&s, after, &when("deleted"));
    // What stays is written as it was.
    for ((old, new), wanted) in old.iter().zip(texts(&s)).zip(after) {
        if *wanted != "-" {
            assert_eq!(new, *old, "{}", when("text"));
        }
    }
    assert!(s.undo());
    assert_eq!(texts(&s), old);
    check(&s, before, &when("undone"));
    assert!(s.redo());
    check(&s, after, &when("done again"));
    s.recalculate_in_place_with_date(None).unwrap();
    check(&s, after, &when("worked out"));
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    check(&again, after, &when("opened"));
    again.recalculate_in_place_with_date(None).unwrap();
    check(&again, after, &when("opened and worked out"));
}

#[test]
fn a_column_that_goes_away_leaves_its_twin_alone() {
    let [kelvin, to_two, twice, part, other] = [
        format!("Tbl[{KELVIN}]"),
        format!("Tbl[[{KELVIN}]:[Two]]"),
        format!("Tbl[[K]:[{KELVIN}]]"),
        format!("Tbl[[#Data],[{KELVIN}]]"),
        format!("Other[{KELVIN}]"),
    ];
    let refs = [
        "Tbl[K]",
        "Tbl[k]",
        // The same letters as files can write them.
        "Tbl[_x004b_]",
        &*kelvin,
        "Tbl[_x212A_]",
        &*part,
        "Tbl[[K]:[Two]]",
        &*to_two,
        &*twice,
        "Tbl[[K]:[End]]",
        "Tbl[Two]",
        "Other[K]",
        &*other,
    ];
    let before = [
        "3", "3", "3", "5", "5", "5", "15", "12", "8", "26", "7", "20", "30",
    ];
    for (deleted, after) in [
        (
            (2, 1),
            [
                "-", "-", "-", "5", "5", "5", "-", "12", "-", "-", "7", "20", "30",
            ],
        ),
        (
            (3, 1),
            [
                "3", "3", "3", "-", "-", "-", "10", "-", "-", "21", "7", "20", "30",
            ],
        ),
        (
            (2, 2),
            [
                "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "7", "20", "30",
            ],
        ),
        (
            (4, 1),
            [
                "3", "3", "3", "5", "5", "5", "-", "-", "8", "19", "-", "20", "30",
            ],
        ),
    ] {
        let s = book(["K", KELVIN, "Two", "End"], &refs);
        assert_eq!(names(&s, 0), ["K", KELVIN, "Two", "End"]);
        check_deleted(s, deleted, &before, &after);
    }
}

/// With the other letter first, both letters mean that column, and the K after it has a number.
#[test]
fn a_twin_that_comes_first_has_all_references() {
    let kelvin = format!("Tbl[{KELVIN}]");
    let refs = ["Tbl[K]", &*kelvin, "Tbl[K2]", "Tbl[[K]:[K2]]", "Tbl[Two]"];
    let before = ["3", "3", "5", "8", "7"];
    for (deleted, after) in [
        ((2, 1), ["-", "-", "5", "-", "7"]),
        ((3, 1), ["3", "3", "-", "-", "7"]),
    ] {
        let s = book([KELVIN, "K", "Two", "End"], &refs);
        assert_eq!(names(&s, 0), [KELVIN, "K2", "Two", "End"]);
        check_deleted(s, deleted, &before, &after);
    }
}

/// References without the name of the table, and those of a name in the workbook.
#[test]
fn a_twin_keeps_its_references_in_its_table_and_in_names() {
    for (deleted, cell, reference, is_gone) in [
        (2, "E2", KELVIN, false),
        (3, "E2", KELVIN, true),
        (2, "E2", "K", true),
        (3, "E2", "K", false),
    ] {
        let mut wb = book(["K", KELVIN, "Two", "End"], &[]).workbook().clone();
        let name = format!("Tbl[{reference}]");
        wb.defined_names.insert("Twin".into(), name.clone());
        let mut s = EditSession::from_workbook(wb);
        put(&mut s, "F2", &format!("=[@{reference}]*2"));
        let old = formula(&s, "F2");
        let value = if reference == "K" { "6" } else { "10" };
        assert_eq!(shown(&s, "F2"), value);
        let check = |s: &EditSession| {
            let twin = &s.workbook().defined_names["Twin"];
            if is_gone {
                assert_eq!(twin, "#REF!", "{reference}");
                assert_eq!(formula(s, cell), "#REF!*2", "{reference}");
                assert_eq!(shown(s, cell), "#REF!", "{reference}");
            } else {
                assert_eq!(*twin, name);
                assert_eq!(formula(s, cell), old);
                assert_eq!(shown(s, cell), value, "{reference}");
            }
        };
        s.delete_cols(0, deleted, 1).unwrap();
        check(&s);
        assert!(s.undo());
        assert_eq!(s.workbook().defined_names["Twin"], name);
        assert_eq!(formula(&s, "F2"), old);
        assert!(s.redo());
        check(&s);
        if !is_gone {
            // The column that stays is now the first one.
            put(&mut s, "C2", "50");
            assert_eq!(shown(&s, cell), "100", "{reference}");
        }
    }
}
