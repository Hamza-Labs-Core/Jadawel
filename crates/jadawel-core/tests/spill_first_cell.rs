// SPDX-License-Identifier: MPL-2.0
//! A file can have the results around a formula that fills several cells, and none for the cell of
//! the formula itself. The others stay as long as nobody knows better ones.
use jadawel_core::{model::CellValue, EditSession, EvalLimits, OldResult};

mod cells;
mod package;
use cells::*;
use package::{Package, SALES};

const UNKNOWN: &str = "#UNKNOWN!";

/// It needs a function that is not there, unless A1 is small.
const OPEN: &str = "IF(A1&gt;5,IFERROR(NOSUCHTHING(A1),0),B2:B4)";
/// It cannot be read at all.
const UNREAD: &str = "B2:B4+SUM(A1:INDEX(A1:A9,1))";

/// The cell F1 in the XML of a sheet.
fn first(sheet: &str) -> &str {
    let start = sheet.find("<c r=\"F1\"").unwrap();
    let end = start + sheet[start..].find("</c>").unwrap() + "</c>".len();
    &sheet[start..end]
}

/// F1 has no result in the file, F2 and F3 are 8 and 9, J1 is the sum of all of them and K1 reads
/// the last one. `others` says whether F2 and F3 are there.
fn file(formula: &str, others: bool) -> EditSession {
    let s = session(&[
        ("A1", "6"),
        ("B2", "7"),
        ("B3", "8"),
        ("B4", "9"),
        ("F1", "=SEQUENCE(3,1,7)"),
        ("J1", "=SUM(F1:F3)"),
        ("K1", "=F3+1"),
    ]);
    assert_eq!(column(&s, "F", 1..=3), ["7", "8", "9"]);
    let file = Package::read_all(&saved(&s));
    let before = first(file.text(SALES)).to_owned();
    assert!(before.contains(" cm=\"1\"") && before.contains("<v>7</v>"));
    let start = before.find("<f").unwrap();
    let after = format!(
        "{}<f t=\"array\" ref=\"F1:F3\">{formula}</f></c>",
        &before[..start]
    );
    let mut file = file.replace(SALES, &before, &after);
    if !others {
        for cell in ["<c r=\"F2\"><v>8</v></c>", "<c r=\"F3\"><v>9</v></c>"] {
            file = file.replace(SALES, cell, "");
        }
    }
    open(&file.bytes())
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("a.xlsx"), &Default::default()).unwrap()
}

/// What is left of the file.
fn stays(s: &EditSession, what: &str) {
    assert_eq!(value(s, "F1"), CellValue::Empty, "{what}");
    assert!(!formula(s, "F1").is_empty(), "{what}");
    assert_eq!(column(s, "F", 2..=4), ["8", "9", ""], "{what}");
    assert_eq!([shown(s, "J1"), shown(s, "K1")], ["24", "10"], "{what}");
}

/// The same, and the cells with a mark.
fn check(s: &EditSession, is_old: bool, what: &str) {
    stays(s, what);
    let old = &s.recalc_report().old_results;
    let places: Vec<_> = old.keys().copied().collect();
    if !is_old {
        assert!(places.is_empty(), "{what}: {places:?}");
        return;
    }
    assert_eq!(places, [(0, 0, 5), (0, 0, 9), (0, 0, 10)], "{what}");
    for reader in [(0, 0, 9), (0, 0, 10)] {
        assert_eq!(old[&reader], OldResult::Reads((0, 0, 5)), "{what}");
    }
    // The other cells of the result say the same as the one of the formula.
    let (from, _) = s.old_result(0, 2, 5).unwrap();
    assert_eq!(from, (0, 0, 5), "{what}");
}

/// The same file again, in which the formula still has no result of its own.
fn again(s: &EditSession) -> EditSession {
    let bytes = saved(s);
    let file = Package::read_all(&bytes);
    let cell = first(file.text(SALES));
    assert!(cell.contains("ref=\"F1:F3\""), "{cell}");
    assert!(!cell.contains("<v>"), "{cell}");
    open(&bytes)
}

#[test]
fn results_around_an_empty_first_cell_stay() {
    let mut s = file(OPEN, true);
    check(&s, false, "opened");
    for round in 0..3 {
        for input in ["1", "2", "3"] {
            put(&mut s, "Z9", input);
            check(&s, false, &format!("{round}: {input}"));
            let unsupported = &s.recalc_report().unsupported_coords;
            assert!(unsupported.contains(&(0, 0, 5)), "{round}: {input}");
        }
        assert!(s.undo());
        check(&s, false, "undone");
        s = again(&s);
        check(&s, false, "opened again");
    }
    s.recalculate_with_date(None).unwrap();
    check(&s, false, "worked out again");

    // What reads the first cell now has no result, and what reads another one does.
    put(&mut s, "L1", "=SUM(F1:F3)");
    put(&mut s, "L2", "=IFERROR(F1,0)");
    put(&mut s, "L3", "=F2*2");
    for input in ["4", "5"] {
        put(&mut s, "Z9", input);
        check(&s, false, "with readers");
        assert_eq!(column(&s, "L", 1..=3), [UNKNOWN, UNKNOWN, "16"]);
    }
}

#[test]
fn results_around_an_empty_first_cell_get_old_and_are_replaced() {
    let mut s = file(OPEN, true);
    put(&mut s, "Z9", "1");
    put(&mut s, "A1", "7");
    check(&s, true, "another number");
    // This is the number of the file again.
    put(&mut s, "A1", "6");
    check(&s, false, "the same number");

    put(&mut s, "A1", "7");
    for input in ["2", "3"] {
        put(&mut s, "Z9", input);
        check(&s, true, input);
        s = again(&s);
        check(&s, true, "opened again");
    }
    let why = &s.recalc_report().old_results[&(0, 0, 5)];
    assert_eq!(why, &OldResult::Function("NOSUCHTHING".into()));

    // A new result takes the place of all of it.
    put(&mut s, "B3", "20");
    check(&s, true, "before the new result");
    let mut next = again(&s);
    for s in [&mut s, &mut next] {
        put(s, "A1", "1");
        assert_eq!(column(s, "F", 1..=3), ["7", "20", "9"]);
        assert_eq!([shown(s, "J1"), shown(s, "K1")], ["36", "10"]);
        assert!(s.recalc_report().old_results.is_empty());
        assert!(s.recalc_report().unsupported_coords.is_empty());
        // That one is ours, and goes once nobody knows it.
        put(s, "A1", "8");
        assert_eq!(column(s, "F", 1..=3), [UNKNOWN, "", ""]);
        assert_eq!(shown(s, "J1"), UNKNOWN);
    }
}

/// The formula reads D2, which an older array formula fills. The file has 1 in there, and with
/// that it has a result of our own for a moment. Then D2 gets its 6.
#[test]
fn a_result_on_the_way_does_not_take_their_place() {
    let mut s = file(OPEN, true);
    for (cell, input) in [("A2", "6"), ("D1", "6"), ("D2", "1")] {
        put(&mut s, cell, input);
    }
    let file = Package::read_all(&saved(&s));
    let array = "<c r=\"D1\"><f t=\"array\" ref=\"D1:D2\">A1:A2</f><v>6</v></c>";
    let file = file.replace(SALES, "<c r=\"D1\"><v>6</v></c>", array);
    let old = first(file.text(SALES)).to_owned();
    let new = old.replace("A1", "D2");
    assert_eq!(new.matches("D2").count(), 2, "{new}");
    let mut s = open(&file.replace(SALES, &old, &new).bytes());
    stays(&s, "opened");
    assert_eq!(column(&s, "D", 1..=2), ["6", "1"]);
    for round in 0..2 {
        for input in ["1", "2", "3"] {
            put(&mut s, "Z9", input);
            assert_eq!(column(&s, "D", 1..=2), ["6", "6"]);
            stays(&s, &format!("{round}: {input}"));
        }
        s = again(&s);
        stays(&s, "opened again");
    }
    // With a small number the result is ours for good.
    put(&mut s, "A2", "1");
    assert_eq!(column(&s, "F", 1..=3), ["7", "8", "9"]);
}

/// Without any time nothing is worked out, and nothing is lost.
#[test]
fn a_calculation_without_time_keeps_them_too() {
    let mut s = file(OPEN, true);
    s.set_eval_limits(EvalLimits {
        max_duration: std::time::Duration::ZERO,
        ..Default::default()
    });
    for input in ["1", "2"] {
        put(&mut s, "Z9", input);
        assert_eq!(value(&s, "F1"), CellValue::Empty);
        assert_eq!(column(&s, "F", 2..=3), ["8", "9"]);
    }
    s.set_eval_limits(EvalLimits::default());
    for input in ["3", "4"] {
        put(&mut s, "Z9", input);
        check(&s, false, input);
    }
}

#[test]
fn a_formula_that_cannot_be_read_keeps_them_too() {
    let mut s = file(UNREAD, true);
    for _ in 0..2 {
        for (cell, input) in [("Z9", "1"), ("Z9", "2"), ("A1", "7"), ("Z9", "3")] {
            put(&mut s, cell, input);
            assert_eq!(value(&s, "F1"), CellValue::Empty);
            assert_eq!(column(&s, "F", 2..=3), ["8", "9"]);
        }
        assert!(s.old_result(0, 0, 5).is_some(), "A1 is another number");
        s = again(&s);
    }
}

/// If the file has no result at all, there is nothing to keep, and the cell says so.
#[test]
fn a_formula_without_any_result_still_says_so() {
    let mut s = file(OPEN, false);
    for input in ["1", "2"] {
        put(&mut s, "Z9", input);
        assert_eq!(column(&s, "F", 1..=3), [UNKNOWN, "", ""]);
    }
}
