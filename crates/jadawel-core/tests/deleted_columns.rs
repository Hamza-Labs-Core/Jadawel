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

/// The book with these names, in the program and in formulas, for its two tables. Files can have
/// names that are alike in small letters, and an edit cannot make them.
fn renamed(names: [(&str, &str); 2], refs: &[String]) -> EditSession {
    let mut wb = book(["K", KELVIN, "Two", "End"], &[]).workbook().clone();
    for (table, (name, shown)) in wb.sheets[0].tables.iter_mut().zip(names) {
        table.name = name.into();
        table.display_name = shown.into();
    }
    let mut s = EditSession::from_workbook(wb);
    for (row, reference) in (1..).zip(refs) {
        put(&mut s, &format!("A{row}"), &format!("=SUM({reference})"));
    }
    s
}

/// A table with a K in ASCII has no references with the other letter, which mean no table or
/// another one. A table with the other letter has both.
#[test]
fn a_deleted_column_breaks_only_references_to_its_table() {
    let other = format!("{KELVIN}tbl");
    let other = other.as_str();
    let refs = [
        "Ktbl[K]".to_owned(),
        format!("{other}[K]"),
        "ktbl[_x004b_]".to_owned(),
        format!("{other}[_x004b_]"),
    ];
    let apart = ["3", "20", "3", "20"];
    let first = ["3"; 4];
    let second = ["20"; 4];
    for (names, before, without_first, without_second) in [
        // Another name in the program, or the one that is shown.
        (
            [("Ktbl", "Ktbl"), (other, "Other")],
            apart,
            ["-", "20", "-", "20"],
            ["3", "-", "3", "-"],
        ),
        (
            [("Ktbl", "Shown"), ("Inner", other)],
            apart,
            ["-", "20", "-", "20"],
            ["3", "-", "3", "-"],
        ),
        (
            [("Inner", "Ktbl"), (other, other)],
            apart,
            ["-", "20", "-", "20"],
            ["3", "-", "3", "-"],
        ),
        // The first table that fits has all of them.
        ([(other, "Shown"), ("Ktbl", "Ktbl")], first, ["-"; 4], first),
        (
            [("Inner", other), ("Ktbl", "Other")],
            first,
            ["-"; 4],
            first,
        ),
        // There is no other table for them.
        (
            [("Shown", "Shown"), (other, "Other")],
            second,
            second,
            ["-"; 4],
        ),
    ] {
        let twins = [(3, before), (8, before)];
        let columns = [(2, without_first), (7, without_second)];
        for (deleted, after) in columns.into_iter().chain(twins) {
            let when = format!("{names:?} without {deleted}");
            let mut s = renamed(names, &refs);
            check(&s, &before, &when);
            s.delete_cols(0, deleted, 1).unwrap();
            check(&s, &after, &when);
            assert!(s.undo());
            check(&s, &before, &when);
            assert!(s.redo());
            check(&s, &after, &when);
            s.recalculate_in_place_with_date(None).unwrap();
            check(&s, &after, &when);
        }
    }
}

/// A reference to no table is not one to the deleted column.
#[test]
fn a_reference_without_a_table_keeps_its_text() {
    let refs = ["K", "_x004b_", KELVIN].map(|column| format!("{KELVIN}tbl[{column}]"));
    for names in [
        [("Ktbl", "Ktbl"), ("Other", "Other")],
        [("Ktbl", "Shown"), ("Other", "Other")],
        [("Inner", "Ktbl"), ("Other", "Other")],
    ] {
        for (first, count) in [(2, 1), (3, 1), (2, 2)] {
            let mut s = renamed(names, &refs);
            put(&mut s, "A4", "=SUM(Ktbl[K])");
            let texts = |s: &EditSession| ["A1", "A2", "A3"].map(|cell| formula(s, cell));
            let old = texts(&s);
            assert!(old.iter().all(|text| !text.contains("#REF!")), "{old:?}");
            s.delete_cols(0, first, count).unwrap();
            assert_eq!(texts(&s), old, "{names:?}");
            let gone = formula(&s, "A4") == "SUM(#REF!)";
            assert_eq!(gone, first == 2, "{names:?}");
            assert!(s.undo());
            assert_eq!(texts(&s), old);
            assert!(s.redo());
            assert_eq!(texts(&s), old);
            s.recalculate_in_place_with_date(None).unwrap();
            assert_eq!(texts(&s), old);
        }
    }
}

/// After the K is gone, a new reference with it finds the other letter, and goes away with that.
#[test]
fn columns_can_go_away_one_after_the_other() {
    let kelvin = format!("Tbl[{KELVIN}]");
    let refs = ["Tbl[K]", &*kelvin, "Tbl[Two]", "Tbl[[K]:[End]]"];
    let mut s = book(["K", KELVIN, "Two", "End"], &refs);
    let before = ["3", "5", "7", "26"];
    let once = ["-", "5", "7", "-", "5"];
    let twice = ["-", "-", "7", "-", "-"];
    check(&s, &before, "before");
    s.delete_cols(0, 2, 1).unwrap();
    check(&s, &once[..4], "without one");
    put(&mut s, "A5", "=SUM(Tbl[K])");
    check(&s, &once, "with a new one");
    s.delete_cols(0, 2, 1).unwrap();
    check(&s, &twice, "without two");
    assert!(s.undo());
    check(&s, &once, "undone");
    assert!(s.undo());
    assert!(s.undo());
    check(&s, &before, "all undone");
    for _ in 0..3 {
        assert!(s.redo());
    }
    check(&s, &twice, "done again");
    s.recalculate_in_place_with_date(None).unwrap();
    check(&s, &twice, "worked out");
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    check(&again, &twice, "opened");
    again.recalculate_in_place_with_date(None).unwrap();
    check(&again, &twice, "opened and worked out");
}

/// The names that only one sheet has.
#[test]
fn a_twin_keeps_its_references_in_names_of_a_sheet() {
    let mut s = book(["K", KELVIN, "Two", "End"], &[]);
    let kelvin = format!("Tbl[{KELVIN}]");
    s.set_name(Some(0), None, "First", "Tbl[K]", "").unwrap();
    s.set_name(Some(0), None, "Second", &kelvin, "").unwrap();
    put(&mut s, "A1", "=SUM(First)");
    put(&mut s, "A2", "=SUM(Second)");
    let check = |s: &EditSession, texts: [&str; 2], sums: [&str; 2], when: &str| {
        let names = s.workbook().sheets[0].local_names();
        assert_eq!(
            ["First", "Second"].map(|name| &*names[name]),
            texts,
            "{when}"
        );
        assert_eq!(["A1", "A2"].map(|cell| shown(s, cell)), sums, "{when}");
    };
    let before = (["Tbl[K]", kelvin.as_str()], ["3", "5"]);
    let once = (["#REF!", kelvin.as_str()], ["#REF!", "5"]);
    let twice = (["#REF!"; 2], ["#REF!"; 2]);
    check(&s, before.0, before.1, "before");
    s.delete_cols(0, 2, 1).unwrap();
    check(&s, once.0, once.1, "without one");
    s.delete_cols(0, 2, 1).unwrap();
    check(&s, twice.0, twice.1, "without two");
    assert!(s.undo());
    check(&s, once.0, once.1, "undone");
    assert!(s.undo());
    check(&s, before.0, before.1, "all undone");
    assert!(s.redo());
    check(&s, once.0, once.1, "done again");
    s.recalculate_in_place_with_date(None).unwrap();
    check(&s, once.0, once.1, "worked out");
    let again = EditSession::from_workbook(reopened(s.workbook()));
    check(&again, once.0, once.1, "opened");
}

/// Functions and values that `LET` and `LAMBDA` give a name are neither the column nor the table
/// with that name, and what they get from other columns stays.
#[test]
fn a_deleted_column_leaves_the_names_in_a_formula_alone() {
    // Each formula, what it gives, and what it is without the first column.
    let cases = [
        (
            "LET(f,LAMBDA(x,x*2),f(SUM(Tbl[Levy])))",
            "6",
            "LET(f,LAMBDA(x,x*2),f(SUM(#REF!)))",
        ),
        ("LET(f,LAMBDA(x,x*2),f(SUM(Tbl[Levy2])))", "10", ""),
        ("LET(f,LAMBDA(x,x*2),f(SUM(Tbl[Levy'[x']])))", "14", ""),
        ("LET(Levy,LAMBDA(x,x*2),Levy(SUM(Tbl[Levy2])))", "10", ""),
        (
            "LET(Levy,4,f,LAMBDA(x,x*Levy),f(SUM(Tbl[Levy2])))",
            "20",
            "",
        ),
        ("LET(Tbl,LAMBDA(Levy,Levy+1),Tbl(SUM(Tbl[Levy2])))", "6", ""),
        ("LET(Fee,LAMBDA(x,x+1),Fee(SUM(Tbl[Levy2])))", "6", ""),
        ("LAMBDA([Levy],Levy+1)(SUM(Tbl[Levy2]))", "6", ""),
    ];
    let mut s = book(["Levy", "Levy2", "Levy[x]", "End"], &[]);
    s.set_name(None, None, "Fee", "Tbl[Levy]", "").unwrap();
    for (row, (text, ..)) in (1..).zip(cases) {
        put(&mut s, &format!("A{row}"), &format!("={text}"));
    }
    // In the table a parameter looks like a column without the name of the table.
    let inside = "LET(g,LAMBDA([Levy],Levy*2),g([@Levy2]))";
    put(&mut s, "F2", &format!("={inside}"));
    let check = |s: &EditSession, is_gone: bool, has_text: bool, when: &str| {
        for (row, (text, value, without)) in (1..).zip(cases) {
            let cell = format!("A{row}");
            let is_broken = is_gone && !without.is_empty();
            let (text, value) = if is_broken {
                (without, "#REF!")
            } else {
                (text, value)
            };
            assert_eq!(shown(s, &cell), value, "{text} {when}");
            if has_text {
                assert_eq!(formula(s, &cell), text, "{when}");
            }
        }
        let cell = if is_gone { "E2" } else { "F2" };
        assert_eq!(shown(s, cell), "10", "{when}");
        if has_text {
            assert_eq!(formula(s, cell), inside, "{when}");
        }
        let fee = &s.workbook().defined_names["Fee"];
        assert_eq!(fee, if is_gone { "#REF!" } else { "Tbl[Levy]" }, "{when}");
    };
    check(&s, false, true, "before");
    s.delete_cols(0, 2, 1).unwrap();
    check(&s, true, true, "deleted");
    assert_eq!(names(&s, 0), ["Levy2", "Levy[x]", "End"]);
    assert!(s.undo());
    check(&s, false, true, "undone");
    assert!(s.redo());
    check(&s, true, true, "done again");
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    check(&again, true, false, "opened");
    again.recalculate_in_place_with_date(None).unwrap();
    check(&again, true, false, "opened and worked out");
}
