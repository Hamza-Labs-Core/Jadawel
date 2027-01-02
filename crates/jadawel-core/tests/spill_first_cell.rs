// SPDX-License-Identifier: MPL-2.0
//! A file can have the results around a formula that fills several cells, and none for the cell of
//! the formula itself. The others stay as long as nobody knows better ones.
use jadawel_core::clock::{CalcClock, CivilDate, ClockError};
use jadawel_core::formula::{audit, recalculate_workbook_with_clock};
use jadawel_core::validation::{EntryRule, EntryTest};
use jadawel_core::{evaluate_formula_str, CellError, EditSession, EvalLimits, OldResult};
use jadawel_core::{model::CellValue, model::ColumnSpec, Cell, SecurityLimits, Workbook};
use jadawel_core::{parse_bytes, recalculate_workbook};
use std::sync::atomic::{AtomicUsize, Ordering};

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

/// A formula that is in no cell knows as well that the first one has no result.
#[test]
fn what_is_not_in_a_cell_does_not_take_it_for_an_empty_one() {
    let mut s = file(OPEN, true);
    put(&mut s, "Z9", "1");
    let limits = EvalLimits::default();
    let work_out = |wb: &Workbook, text: &str| evaluate_formula_str(wb, 0, 9, 9, text, &limits);
    let unknown = CellValue::Error(CellError::Unknown);
    for text in ["F1", "F1+1", "SUM(F1:F3)", "IFERROR(F1,0)", "F1=0"] {
        assert_eq!(work_out(s.workbook(), text), unknown, "{text}");
    }
    for (text, number) in [("F3+1", 10.), ("SUM(F2:F3)", 17.), ("B2+1", 8.)] {
        let result = work_out(s.workbook(), text);
        assert_eq!(result, CellValue::Number(number), "{text}");
    }
    // Other things that are not known here are as they are in a workbook without such a cell.
    let other = session(&[("F2", "8"), ("F3", "9"), ("B2", "7")]);
    for (text, wanted) in [
        ("IFERROR(NOSUCHTHING(1),42)", CellValue::Number(42.)),
        ("IFERROR(NOSUCHTHING(1),42)+F3", CellValue::Number(51.)),
        (
            "IF(B2>5,IFERROR(NOSUCHTHING(1),42),F1)",
            CellValue::Number(42.),
        ),
        ("NOSUCHTHING(1)", CellValue::Error(CellError::Name)),
    ] {
        assert_eq!(work_out(other.workbook(), text), wanted, "{text}");
        assert_eq!(work_out(s.workbook(), text), wanted, "{text}");
    }
    let both = "IFERROR(NOSUCHTHING(1),42)+F1";
    assert_eq!(work_out(s.workbook(), both), unknown);

    put(&mut s, "L1", "=F1+1");
    put(&mut s, "L2", "=F3+1+F1");
    let steps = |s: &EditSession, row| audit::steps(s.workbook(), (0, row, 11));
    let first = ["F1 → #UNKNOWN!", "(F1 + 1) → #UNKNOWN!"];
    assert_eq!(steps(&s, 0), first);
    let second = ["F3 → 9", "F1 → #UNKNOWN!", "(F3 + 1 + F1) → #UNKNOWN!"];
    assert_eq!(steps(&s, 1), second);
    // Each step says it for itself, also where a range was read before.
    put(
        &mut s,
        "L3",
        "=SUM(F1:F3)+SUM(F1:F3)+IFERROR(NOSUCHTHING(1),42)",
    );
    let third = steps(&s, 2);
    let count = |end: &str| third.iter().filter(|step| step.ends_with(end)).count();
    assert_eq!([count("→ #UNKNOWN!"), count("→ 42")], [3, 1], "{third:?}");

    // A rule that nobody can check refuses nothing, and one about the others does.
    for (row, text, fits) in [
        (0, "=$F$1+1>1", true),
        (1, "=$F$3>8", true),
        (2, "=$F$3>9", false),
    ] {
        let rule = EntryRule {
            test: EntryTest::Formula(text.into()),
            ..Default::default()
        };
        let place = at(&format!("N{}", row + 1));
        s.add_entry_rule(0, &[place], &rule).unwrap();
        let misfit = s.check_entry(0, row, 13, "5").unwrap();
        assert_eq!(misfit.is_none(), fits, "{text}");
    }
    check(&s, false, "only a look");

    // Once there is a result all of them have it.
    put(&mut s, "A1", "1");
    assert_eq!(work_out(s.workbook(), "F1+1"), CellValue::Number(8.));
    assert_eq!(steps(&s, 0), ["F1 → 7", "(F1 + 1) → 8"]);
    assert!(s.check_entry(0, 0, 13, "5").unwrap().is_none());
}

/// Where `INDIRECT` and `OFFSET` point is tried before anybody knows whether they are needed. Only
/// those that are needed have read the cell without a result.
#[test]
fn a_reference_that_is_only_tried_has_not_read_it() {
    let mut s = file(OPEN, true);
    let limits = EvalLimits::default();
    let work_out =
        |s: &EditSession, text: &str| evaluate_formula_str(s.workbook(), 0, 9, 9, text, &limits);
    for (text, number) in [
        ("IF(TRUE,IFERROR(NOSUCHTHING(1),42),INDIRECT(F1))", 42.),
        ("IF(TRUE,IFERROR(NOSUCHTHING(1),42),OFFSET(B2,F1,0))", 42.),
        (
            "IF(TRUE,IFERROR(NOSUCHTHING(1),42),LET(x,F1&\"\",INDIRECT(x)))",
            42.,
        ),
        ("IF(FALSE,INDIRECT(F1),7)", 7.),
        (
            "IF(TRUE,IFERROR(NOSUCHTHING(1),42),SUMIF(INDIRECT(F1),1))",
            42.,
        ),
        ("IFERROR(SUMIF(INDIRECT(\"B2:B4\"),8),42)", 8.),
        ("IFERROR(SUMIF(INDIRECT(\"F\"&3),9),42)", 9.),
        ("IFERROR(SUBTOTAL(9,INDIRECT(\"B2:B4\")),42)", 24.),
        ("INDIRECT(\"F\"&3)+1", 10.),
        // This asks where F1 is, and not what it has.
        ("OFFSET(F1,2,0)+1", 10.),
        // What was found out about the cells for the one that is not needed is no matter of others.
        (
            "IF(TRUE,IFERROR(NOSUCHTHING(1),42),INDIRECT(SUM(F1:F3)))",
            42.,
        ),
        ("IF(FALSE,INDIRECT(SUM(F1:F3)),SUM(B2:B4))", 24.),
        ("IF(FALSE,INDIRECT(MEDIAN(F1:F3)),MEDIAN(B2:B4))", 8.),
    ] {
        assert_eq!(work_out(&s, text), CellValue::Number(number), "{text}");
    }
    let needed = [
        "INDIRECT(F1)",
        "IFERROR(INDIRECT(F1),42)",
        "IFERROR(OFFSET(B2,F1,0),42)",
        // These want cells and not values.
        "IFERROR(SUMIF(INDIRECT(F1),1),42)",
        "IFERROR(SUMIF(B2:B4,8,INDIRECT(F1)),42)",
        "IFERROR(COUNTIF(OFFSET(B2,F1,0),8),42)",
        "IFERROR(SUBTOTAL(9,INDIRECT(F1)),42)",
        "IFERROR(DSUM(INDIRECT(F1),1,B2:B4),42)",
        "IFERROR(DSUM(B2:B4,1,INDIRECT(F1)),42)",
        "IFERROR(SUM(INDIRECT(INDIRECT(F1))),42)",
        "IF(TRUE,IFERROR(INDIRECT(F1),42),7)",
        "IFERROR(LET(x,F1&\"\",INDIRECT(x)),42)",
        "LET(x,F1&\"\",IFERROR(INDIRECT(x),42))",
        // The same cells again, whose total is known since the first time.
        "IF(FALSE,INDIRECT(SUM(F1:F3)),SUM(F1:F3))",
        "IFERROR(INDIRECT(SUM(F1:F3)),42)",
        "IF(FALSE,INDIRECT(MEDIAN(F1:F3)),MEDIAN(F1:F3))",
        "IF(FALSE,INDIRECT(LARGE(F1:F3,1)),LARGE(F1:F3,2))",
        "IFERROR(INDIRECT(MEDIAN(F1:F3)),42)",
    ];
    for text in needed {
        let result = work_out(&s, text);
        assert_eq!(result, CellValue::Error(CellError::Unknown), "{text}");
        put(&mut s, "M1", &format!("={text}"));
        let steps = audit::steps(s.workbook(), (0, 0, 12));
        let last = steps.last().unwrap();
        assert!(last.ends_with("→ #UNKNOWN!"), "{text}: {steps:?}");
        assert!(
            !steps.iter().any(|step| step.ends_with("→ 42")),
            "{text}: {steps:?}"
        );
    }
    // Once F1 has a result, it is no place, and then these have the other one.
    put(&mut s, "A1", "1");
    for text in [
        "IFERROR(INDIRECT(F1),42)",
        "LET(x,F1&\"\",IFERROR(INDIRECT(x),42))",
        "IFERROR(SUMIF(INDIRECT(F1),1),42)",
        "IFERROR(SUBTOTAL(9,INDIRECT(F1)),42)",
        "IFERROR(DSUM(INDIRECT(F1),1,B2:B4),42)",
    ] {
        assert_eq!(work_out(&s, text), CellValue::Number(42.), "{text}");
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

/// An older array formula reads the results, so it changes after they are back. The formula then
/// has its turn once more, and what it said about the value in its way is not true any more.
#[test]
fn a_value_in_the_way_leaves_nothing_behind() {
    let mut s = file(OPEN, true);
    put(&mut s, "D1", "8");
    put(&mut s, "D2", "9");
    let file = Package::read_all(&saved(&s));
    let array = "<c r=\"D1\"><f t=\"array\" ref=\"D1:D2\">F2:F3</f><v>8</v></c>";
    let file = file.replace(SALES, "<c r=\"D1\"><v>8</v></c>", array);
    let mut s = open(&file.bytes());
    for round in 0..2 {
        put(&mut s, "F3", "50");
        assert_eq!(column(&s, "F", 1..=4), ["#SPILL!", "", "50", ""], "{round}");
        assert_eq!([shown(&s, "D2"), shown(&s, "K1")], ["50", "51"], "{round}");
        put(&mut s, "F3", "");
        // The last one only reads what is there, and so does a formula in no cell.
        for input in ["1", "2"] {
            assert_eq!(value(&s, "F1"), CellValue::Empty, "{round}");
            assert_eq!(column(&s, "F", 2..=4), ["8", "9", ""], "{round}");
            assert_eq!(column(&s, "D", 1..=2), ["8", "9"], "{round}");
            // The sum said that there was an error, and that is no result to go back to.
            assert_eq!([shown(&s, "J1"), shown(&s, "K1")], [UNKNOWN, "10"]);
            let work_out =
                |text: &str| evaluate_formula_str(s.workbook(), 0, 9, 9, text, &Default::default());
            assert_eq!(work_out("F1+1"), CellValue::Error(CellError::Unknown));
            assert_eq!(work_out("F3+1"), CellValue::Number(10.));
            put(&mut s, "Z9", input);
        }
        s = again(&s);
    }
    // The result of our own fills them all.
    put(&mut s, "A1", "1");
    assert_eq!(column(&s, "F", 1..=3), ["7", "8", "9"]);
    assert_eq!([shown(&s, "J1"), shown(&s, "K1")], ["24", "10"]);
}

/// A name of `LET` only reads the cell without a result if something needs the name.
#[test]
fn a_name_that_nothing_needs_has_not_read_it() {
    let mut s = file(OPEN, true);
    let limits = EvalLimits::default();
    let place = (0, 0, 12);
    let rule = |text: &str| EntryRule {
        test: EntryTest::Formula(text.replace("F1", "$F$1").replace("F3", "$F$3")),
        ..Default::default()
    };
    for (text, is_needed) in [
        ("LET(x,F1+1,7)", false),
        ("LET(x,SUM(F1:F3),7)", false),
        ("LET(x,RAND()+F1,7)", false),
        ("LET(x,F1+1,y,x*2,7)", false),
        ("LET(x,F1+1,IF(TRUE,7,x))", false),
        ("LET(x,F1:F3*2,IF(TRUE,7,SUM(x)))", false),
        ("IF(TRUE,7,LET(x,F1&\"\",INDIRECT(x)))", false),
        ("LET(x,INDIRECT(F1)&\"\",7)", false),
        // Another number each time, so it is only worked out once.
        ("IF(TRUE,7,LET(x,F1+RAND(),INDIRECT(x)))", false),
        ("IF(TRUE,7,LET(x,F1+RAND(),y,x&\"\",INDIRECT(y)))", false),
        ("LET(x,F1+RAND(),IF(TRUE,7,x))", false),
        ("LET(x,F1+RAND(),y,x*2,7)", false),
        ("LET(x,F3+RAND(),IF(x=x,7,8))", false),
        ("LET(x,F1+RAND(),x)", true),
        ("LET(x,F1+RAND(),IF(TRUE,x,7))", true),
        ("IFERROR(LET(x,F1+RAND(),INDIRECT(x)),7)", true),
        ("LET(x,F1+1,x)", true),
        ("LET(x,F1+1,y,x*2,y)", true),
        ("LET(x,F1+1,IF(TRUE,x,7))", true),
        ("LET(x,F1:F3*2,IF(TRUE,SUM(x),7))", true),
        ("IFERROR(LET(x,F1+1,x),7)", true),
    ] {
        let wanted = if is_needed { UNKNOWN } else { "7" };
        put(&mut s, "M1", &format!("={text}"));
        assert_eq!(shown(&s, "M1"), wanted, "{text}");
        // A formula in no cell has no blocks that were not written as such.
        if !text.contains("F1:F3*2") {
            let result = evaluate_formula_str(s.workbook(), 0, 9, 9, text, &limits);
            assert_eq!(result.to_plain_string(), wanted, "{text}");
            let steps = audit::steps(s.workbook(), place);
            let last = steps.last().unwrap();
            assert!(last.ends_with(&format!("→ {wanted}")), "{text}: {steps:?}");
        }
        // A rule that is known refuses this, and one that nobody can check refuses nothing.
        let rule = rule(&format!("=({text})>9"));
        s.add_entry_rule(0, &[at("N1")], &rule).unwrap();
        let misfit = s.check_entry(0, 0, 13, "5").unwrap();
        assert_eq!(misfit.is_none(), is_needed, "{text}");
    }

    // Something else that is not known here still is not.
    for text in ["LET(x,NOSUCHTHING(1),7)", "LET(x,F1+NOSUCHTHING(1),7)"] {
        put(&mut s, "M1", &format!("={text}"));
        assert_eq!(shown(&s, "M1"), UNKNOWN, "{text}");
    }
    // And a limit is one wherever it is met.
    let with_steps = |max_steps: usize| {
        let limits = EvalLimits {
            max_steps,
            ..Default::default()
        };
        evaluate_formula_str(s.workbook(), 0, 9, 9, "LET(x,F1+1,7)", &limits)
    };
    let limit = CellValue::Error(CellError::Limit);
    let enough = (1..100).find(|&steps| with_steps(steps) != limit).unwrap();
    assert!(enough > 3, "{enough}");
    for steps in enough..enough + 5 {
        assert_eq!(with_steps(steps), CellValue::Number(7.), "{steps}");
    }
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

/// A formula that cannot be read is late as well if something that it reads has changed.
#[test]
fn a_calculation_without_time_marks_what_cannot_be_read() {
    let mut s = file(UNREAD, true);
    s.set_eval_limits(EvalLimits {
        max_duration: std::time::Duration::ZERO,
        ..Default::default()
    });
    put(&mut s, "A1", "7");
    assert!(s.recalc_report().timed_out);
    stays(&s, "no time");
    let old = s.recalc_report().old_results.iter();
    let old: Vec<_> = old.map(|(&at, why)| (at, why.clone())).collect();
    let late = [(0, 0, 5), (0, 0, 9), (0, 0, 10)].map(|at| (at, OldResult::TooLarge));
    assert_eq!(old, late);
    assert_eq!(s.old_result(0, 2, 5).unwrap().0, (0, 0, 5));
    s.set_eval_limits(EvalLimits::default());
    put(&mut s, "Z9", "1");
    check(&s, true, "with time");
}

#[test]
fn a_formula_that_cannot_be_read_keeps_them_too() {
    let mut s = file(UNREAD, true);
    for _ in 0..2 {
        for (cell, input) in [("Z9", "1"), ("Z9", "2"), ("A1", "7"), ("Z9", "3")] {
            put(&mut s, cell, input);
            assert_eq!(value(&s, "F1"), CellValue::Empty);
            assert_eq!(column(&s, "F", 2..=3), ["8", "9"]);
            stays(&s, input);
        }
        assert!(s.old_result(0, 0, 5).is_some(), "A1 is another number");
        check(&s, true, "another number");
        s = again(&s);
    }
}

/// The others are worked out from the results of such a formula and not from empty cells, also
/// if its own cell has one.
#[test]
fn a_formula_that_cannot_be_read_has_its_results_before_the_others() {
    let bytes = saved(&file(UNREAD, true));
    let file = Package::read_all(&bytes);
    let old = first(file.text(SALES)).to_owned();
    let new = old.replace("</f>", "</f><v>7</v>");
    let mut s = open(&file.replace(SALES, &old, &new).bytes());
    // One of these fills cells itself.
    put(&mut s, "L1", "=F1:F3*2");
    put(&mut s, "M1", "=SUM(F2:F3)");
    for input in ["1", "2"] {
        put(&mut s, "Z9", input);
        assert_eq!(column(&s, "F", 1..=4), ["7", "8", "9", ""], "{input}");
        assert_eq!(column(&s, "L", 1..=4), ["14", "16", "18", ""], "{input}");
        assert_eq!([shown(&s, "J1"), shown(&s, "K1")], ["24", "10"], "{input}");
        assert_eq!(shown(&s, "M1"), "17", "{input}");
    }
    // What is typed over one of them takes the others out of sight, and then they come back.
    put(&mut s, "F3", "50");
    assert_eq!([shown(&s, "F2"), shown(&s, "F3")], ["", "50"]);
    assert_eq!([shown(&s, "K1"), shown(&s, "M1")], ["51", "50"]);
    assert!(s.undo());
    assert_eq!(column(&s, "F", 1..=3), ["7", "8", "9"]);
    assert_eq!([shown(&s, "K1"), shown(&s, "M1")], ["10", "17"]);
}

/// The nine cells of the file are all that there may be. Two of them come back into their places.
#[test]
fn a_workbook_without_room_for_more_keeps_them_too() {
    let limits = SecurityLimits {
        max_materialized_cells: 9,
        ..Default::default()
    };
    for formula in [OPEN, UNREAD] {
        let bytes = saved(&file(formula, true));
        let open = |bytes: &[u8]| EditSession::open(bytes, Some("a.xlsx"), &limits).unwrap();
        let mut s = open(&bytes);
        stays(&s, "opened");
        for input in ["7", "8"] {
            put(&mut s, "A1", input);
            check(&s, true, input);
            let bytes = saved(&s);
            let cell = first(Package::read_all(&bytes).text(SALES)).to_owned();
            assert!(cell.contains("ref=\"F1:F3\""), "{cell}");
            s = open(&bytes);
            stays(&s, "opened again");
        }
        // There is still no room for another cell.
        assert!(s.set_cell_input(0, 20, 20, "1").is_err());
        stays(&s, "refused");
    }
}

/// New results take as much room as they add cells, and not one more.
#[test]
fn results_fill_the_last_cells_that_there_may_be() {
    for (most, fits) in [(5, false), (6, true), (7, true)] {
        let mut wb = session(&[("A1", "1"), ("A2", "2"), ("A3", "3")])
            .workbook()
            .clone();
        let limits = SecurityLimits {
            max_materialized_cells: most,
            ..Default::default()
        };
        // One of the cells is there, as it has a format.
        wb.sheets[0].set_cell(1, 2, Cell::default());
        let mut s = EditSession::from_workbook(wb);
        s.set_workbook_limits(&limits);
        put(&mut s, "C1", "=A1:A3*2");
        let all = column(&s, "C", 1..=3);
        assert_eq!(all == ["2", "4", "6"], fits, "{most}: {all:?}");
    }
}

/// An older array formula adds a cell for D2, and with that the other one fills three. Both of them
/// count what the other one has added.
#[test]
fn older_and_newer_results_share_the_cells_that_there_may_be() {
    let s = session(&[("D1", "2"), ("F1", "=SEQUENCE(3)")]);
    let file = Package::read_all(&saved(&s));
    let array = "<c r=\"D1\"><f t=\"array\" ref=\"D1:D2\">1+1</f><v>2</v></c>";
    let file = file.replace(SALES, "<c r=\"D1\"><v>2</v></c>", array);
    let file = file.replace(SALES, "SEQUENCE(3)", "SEQUENCE(D2+1)");
    let bytes = file.bytes();
    for most in [4, 5, 6] {
        let limits = SecurityLimits {
            max_materialized_cells: most,
            ..Default::default()
        };
        let mut wb = parse_bytes(&bytes, Some("a.xlsx"), &limits).unwrap();
        let count = |wb: &Workbook| wb.sheets.iter().map(|s| s.cells.len()).sum::<usize>();
        assert_eq!(count(&wb), 4);
        for round in 0..3 {
            recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
            assert!(count(&wb) <= most, "{most}, {round}: {}", count(&wb));
            if most > 4 {
                let s = EditSession::from_workbook(wb.clone());
                assert_eq!(column(&s, "D", 1..=2), ["2", "2"], "{most}, {round}");
                assert_eq!(column(&s, "F", 1..=3), ["1", "2", "3"], "{most}, {round}");
            }
        }
    }
}

/// It always says the same time, and an earlier one when it is asked for the `breaks`th time.
struct BrokenClock {
    breaks: usize,
    asked: AtomicUsize,
}

impl CalcClock for BrokenClock {
    fn monotonic_ms(&self) -> Result<f64, ClockError> {
        let asked = self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(if asked == self.breaks { 1. } else { 2. })
    }

    fn local_date(&self) -> Result<CivilDate, ClockError> {
        Err(ClockError::Unavailable)
    }
}

/// F1 has three results in the file and one now, which takes two passes. The first one gives D2 a
/// cell. Wherever the clock breaks, the workbook is as it was, and no larger than it may be.
#[test]
fn a_broken_clock_leaves_no_cells_of_an_earlier_pass() {
    let s = session(&[("D1", "2"), ("F1", "=SEQUENCE(3)")]);
    let file = Package::read_all(&saved(&s));
    let array = "<c r=\"D1\"><f t=\"array\" ref=\"D1:D2\">1+1</f><v>7</v></c>";
    let file = file.replace(SALES, "<c r=\"D1\"><v>2</v></c>", array);
    let file = file.replace(SALES, "SEQUENCE(3)", "SEQUENCE(1)");
    let limits = SecurityLimits {
        max_materialized_cells: 4,
        ..Default::default()
    };
    let before = parse_bytes(&file.bytes(), Some("a.xlsx"), &limits).unwrap();
    let calculate = |breaks: usize| {
        let mut wb = before.clone();
        let clock = BrokenClock {
            breaks,
            asked: AtomicUsize::new(0),
        };
        let result = recalculate_workbook_with_clock(&mut wb, &EvalLimits::default(), &clock);
        (wb, result.is_ok(), clock.asked.into_inner())
    };
    let look = |wb: &Workbook| {
        let sheet = &wb.sheets[0];
        let s = EditSession::from_workbook(wb.clone());
        let columns = [column(&s, "D", 1..=3), column(&s, "F", 1..=4)];
        let size = (sheet.cells.len(), sheet.max_row, sheet.max_col);
        (columns, sheet.get_cell(1, 3).is_some(), size)
    };
    let (done, is_done, asked) = calculate(usize::MAX);
    assert!(is_done);
    assert_eq!(look(&done).0, [vec!["2", "2", ""], vec!["1", "", "", ""]]);
    let old = look(&before);
    assert_eq!(old.0, [vec!["7", "", ""], vec!["1", "2", "3", ""]]);
    assert_eq!((old.1, old.2 .0), (false, 4));
    let mut broken = 0;
    for breaks in 1..asked {
        let (mut wb, is_ok, _) = calculate(breaks);
        if is_ok {
            continue;
        }
        broken += 1;
        assert_eq!(look(&wb), old, "{breaks}");
        // And nothing is in the way of the next calculation.
        recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
        assert_eq!(look(&wb), look(&done), "{breaks}");
    }
    assert!(broken > 0);
}

/// All that there is in the first cells of the sheet, and how far it goes.
type Look = (Vec<Option<(CellValue, usize, bool)>>, (usize, u32, u32));

fn look_at(wb: &Workbook) -> Look {
    let sheet = &wb.sheets[0];
    let cells = (0..5).flat_map(|row| (0..12).map(move |col| (row, col)));
    let cells = cells.map(|(row, col)| {
        let cell = sheet.get_cell(row, col)?;
        Some((cell.value.clone(), cell.style_id, cell.formula.is_some()))
    });
    let size = (sheet.cells.len(), sheet.max_row, sheet.max_col);
    (cells.collect(), size)
}

/// F1 has two results below each other in the file and next to each other now. The new one in G1
/// gets the format of its column. That is no reason to leave its cell there, and the cells that
/// were there before stay, also those with nothing in them.
#[test]
fn a_broken_clock_leaves_each_cell_with_its_format() {
    let s = session(&[("F1", "=SEQUENCE(2)")]);
    let file = Package::read_all(&saved(&s));
    let bytes = file.replace(SALES, "SEQUENCE(2)", "SEQUENCE(1,2)").bytes();
    for (what, most) in [
        ("only the format of G", 2),
        ("a plain F2 in a column with a format", 3),
        ("an F2 with a format", 3),
        ("a plain G1", 3),
        ("a G1 with a format", 3),
    ] {
        let limits = SecurityLimits {
            max_materialized_cells: most,
            ..Default::default()
        };
        let mut before = parse_bytes(&bytes, Some("a.xlsx"), &limits).unwrap();
        let mut bold = before.style(0).clone();
        bold.font.bold = true;
        let id = before.add_style(bold);
        assert_ne!(id, 0);
        let column = ColumnSpec {
            default_style_id: Some(id),
            ..Default::default()
        };
        let sheet = &mut before.sheets[0];
        sheet.columns.insert(6, column);
        let styled = Cell {
            style_id: id,
            ..Default::default()
        };
        match what {
            "a plain F2 in a column with a format" => {
                sheet.columns.insert(5, column);
            }
            "an F2 with a format" => sheet.get_cell_mut(1, 5).unwrap().style_id = id,
            "a plain G1" => sheet.set_cell(0, 6, Cell::default()),
            "a G1 with a format" => sheet.set_cell(0, 6, styled),
            _ => {}
        }
        let old = look_at(&before);
        assert!(old.1 .0 <= most, "{what}");
        let calculate = |breaks: usize| {
            let mut wb = before.clone();
            let clock = BrokenClock {
                breaks,
                asked: AtomicUsize::new(0),
            };
            let result = recalculate_workbook_with_clock(&mut wb, &EvalLimits::default(), &clock);
            (wb, result.is_ok(), clock.asked.into_inner())
        };
        let (done, is_done, asked) = calculate(usize::MAX);
        assert!(is_done, "{what}");
        let value = |row, col| done.sheets[0].get_cell(row, col).map(|c| c.value.clone());
        assert_eq!(value(0, 5), Some(CellValue::Number(1.)), "{what}");
        assert_eq!(value(0, 6), Some(CellValue::Number(2.)), "{what}");
        let style = if what == "a plain G1" { 0 } else { id };
        assert_eq!(done.sheets[0].get_cell(0, 6).unwrap().style_id, style);
        let mut broken = 0;
        for breaks in 1..asked {
            let (mut wb, is_ok, _) = calculate(breaks);
            if is_ok {
                continue;
            }
            broken += 1;
            assert_eq!(look_at(&wb), old, "{what}: {breaks}");
            recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
            assert_eq!(look_at(&wb), look_at(&done), "{what}: {breaks}");
        }
        assert!(broken > 0, "{what}");
    }
}

/// F1 has three results in the file and another one now. Before its turn comes, an older array
/// formula or a newer one can take the room of the three. If the steps run out then, they are still
/// needed, and come back into their cells.
#[test]
fn results_of_a_calculation_that_stops_do_not_take_the_room_of_others() {
    let older = session(&[("D1", "2"), ("F1", "=SEQUENCE(3)")]);
    let older = Package::read_all(&saved(&older));
    let array = "<c r=\"D1\"><f t=\"array\" ref=\"D1:D2\">1+1</f><v>7</v></c>";
    let older = older.replace(SALES, "<c r=\"D1\"><v>2</v></c>", array);
    let newer = session(&[("C1", "=SEQUENCE(1,1,5)"), ("F1", "=SEQUENCE(3)")]);
    let newer = Package::read_all(&saved(&newer));
    let newer = newer.replace(SALES, "SEQUENCE(1,1,5)", "SEQUENCE(3,1,5)");
    for (what, file) in [("older", older), ("newer", newer)] {
        let file = file.replace(SALES, "SEQUENCE(3)", "SEQUENCE(1,1,9)");
        let limits = SecurityLimits {
            max_materialized_cells: 4,
            ..Default::default()
        };
        let before = parse_bytes(&file.bytes(), Some("a.xlsx"), &limits).unwrap();
        let old = look_at(&before);
        assert_eq!(old.1 .0, 4, "{what}");
        let mut done = before.clone();
        let report = recalculate_workbook(&mut done, &EvalLimits::default()).unwrap();
        assert!(!report.timed_out, "{what}");
        let results = |wb: &Workbook| {
            let s = EditSession::from_workbook(wb.clone());
            column(&s, "F", 1..=3)
        };
        assert_eq!(results(&done), ["9", "", ""], "{what}");
        let (mut stopped, mut kept) = (0, 0);
        for max_steps in 1..=report.steps_used {
            let limits = EvalLimits {
                max_steps,
                ..Default::default()
            };
            let mut wb = before.clone();
            let report = recalculate_workbook(&mut wb, &limits).unwrap();
            assert!(wb.sheets[0].cells.len() <= 4, "{what}: {max_steps}");
            let now = results(&wb);
            if !report.timed_out {
                assert_eq!(now, ["9", "", ""], "{what}: {max_steps}");
                continue;
            }
            stopped += 1;
            if now == ["1", "2", "3"] {
                kept += 1;
                // There is no room for anything that is new.
                assert_eq!(look_at(&wb).1, old.1, "{what}: {max_steps}");
            } else {
                assert_eq!(now, ["9", "", ""], "{what}: {max_steps}");
            }
            recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
            assert_eq!(look_at(&wb), look_at(&done), "{what}: {max_steps}");
        }
        assert!(stopped > 0 && kept > 0, "{what}: {stopped}, {kept}");
    }
}

/// D1 wants more cells than it has in the file. F1 comes later and has no new result, so its older
/// one needs the cells that it had. If there are not enough for both, D1 stays as it is.
#[test]
fn a_larger_result_does_not_take_the_cells_of_an_older_one() {
    for (old, new) in [(1, 3), (2, 4)] {
        let input = format!("=SEQUENCE({old},1,5)");
        let s = session(&[("D1", input.as_str()), ("F1", "=SEQUENCE(2,1,8)")]);
        let file = Package::read_all(&saved(&s));
        let file = file.replace(SALES, &input[1..], &format!("SEQUENCE({new},1,6)"));
        let file = file.replace(SALES, "SEQUENCE(2,1,8)", "IFERROR(NOSUCHTHING(1),0)");
        for most in old + 2..=new + 2 {
            let limits = SecurityLimits {
                max_materialized_cells: most,
                ..Default::default()
            };
            let (from, count) = if most == new + 2 { (6, new) } else { (5, old) };
            let mut wanted: Vec<String> = (from..from + count).map(|n| n.to_string()).collect();
            wanted.resize(5, String::new());
            let mut bytes = file.bytes();
            for round in 0..3 {
                let what = format!("{old} to {new}, {most}, {round}");
                let mut wb = parse_bytes(&bytes, Some("a.xlsx"), &limits).unwrap();
                for _ in 0..2 {
                    let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
                    assert!(!report.timed_out, "{what}");
                    let lacks = &report.unsupported_coords;
                    assert!(lacks.contains(&(0, 0, 5)), "{what}: {lacks:?}");
                    let is_old = lacks.contains(&(0, 0, 3));
                    assert_eq!(is_old, count == old, "{what}: {lacks:?}");
                    assert_eq!(wb.sheets[0].cells.len(), count + 2, "{what}");
                    let s = EditSession::from_workbook(wb.clone());
                    assert_eq!(column(&s, "D", 1..=5), wanted, "{what}");
                    assert_eq!(column(&s, "F", 1..=3), ["8", "9", ""], "{what}");
                    bytes = saved(&s);
                }
                let sheet = Package::read_all(&bytes).text(SALES).to_owned();
                assert!(first(&sheet).contains("ref=\"F1:F2\""), "{what}: {sheet}");
            }
        }
    }
}

/// D1 gets three values for a 3 in A1, and comes before F1, which reads it. F1 stays as it is, so it
/// still needs its three cells. If there is no room for both, each stays as it was, with steps enough
/// for new ones.
#[test]
fn a_larger_result_does_not_take_the_cells_of_one_that_is_worked_out_as_well() {
    let s = session(&[
        ("A1", "1"),
        ("B2", "3"),
        ("D1", "=SEQUENCE(A1,1,B2)"),
        ("F1", "=SEQUENCE(3,1,D1)"),
    ]);
    let file = saved(&s);
    let with_most = |file: &[u8], most: usize| {
        let limits = SecurityLimits {
            max_materialized_cells: most,
            ..Default::default()
        };
        parse_bytes(file, Some("a.xlsx"), &limits).unwrap()
    };
    let (one, all) = (["3", "", ""], ["3", "4", "5"]);
    let look = |s: &EditSession, wanted: [&str; 3], what: &str| {
        assert_eq!(column(s, "D", 1..=3), wanted, "{what}");
        assert_eq!(column(s, "F", 1..=4), ["3", "4", "5", ""], "{what}");
        let count = if wanted == all { 8 } else { 6 };
        assert_eq!(s.workbook().sheets[0].cells.len(), count, "{what}");
        let sheet = Package::read_all(&saved(s)).text(SALES).to_owned();
        assert!(first(&sheet).contains("ref=\"F1:F3\""), "{what}: {sheet}");
    };
    // Whether the results are those of the file or were worked out here.
    for is_own in [false, true] {
        for most in [6, 7, 8] {
            let what = format!("{is_own}, {most}");
            let mut s = EditSession::from_workbook(with_most(&file, most));
            if is_own {
                put(&mut s, "B2", "9");
                assert_eq!(column(&s, "F", 1..=4), ["9", "10", "11", ""], "{what}");
                put(&mut s, "B2", "3");
            }
            look(&s, one, &what);
            put(&mut s, "A1", "3");
            let has_room = most == 8;
            let wanted = if has_room { all } else { one };
            look(&s, wanted, &what);
            assert_eq!(s.recalc_report().incomplete(), !has_room, "{what}");
            assert!(s.recalc_report().blocked_coords.is_empty(), "{what}");

            let file = saved(&s);
            let mut wb = with_most(&file, most);
            for _ in 0..2 {
                let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
                assert_eq!(report.incomplete(), !has_room, "{what}");
                look(&EditSession::from_workbook(wb.clone()), wanted, &what);
            }
            // With more room the results are there.
            let mut wb = with_most(&file, 8);
            let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
            assert!(!report.incomplete(), "{what}");
            look(&EditSession::from_workbook(wb), all, &what);

            put(&mut s, "A1", "1");
            look(&s, one, &what);
            assert!(!s.recalc_report().incomplete(), "{what}");
        }
    }
}

/// A result that is too large by itself says so, and so does one with something in its way. The
/// others are worked out all the same.
#[test]
fn a_result_without_room_or_with_a_cell_in_its_way_still_says_so() {
    let with_most = |s: &EditSession, most: usize| {
        let limits = SecurityLimits {
            max_materialized_cells: most,
            ..Default::default()
        };
        let wb = parse_bytes(&saved(s), Some("a.xlsx"), &limits).unwrap();
        EditSession::from_workbook(wb)
    };
    // It never had more than its own cell.
    let mut s = with_most(&session(&[("A1", "3")]), 3);
    put(&mut s, "F1", "=SEQUENCE(A1)");
    assert_eq!(column(&s, "F", 1..=3), ["#LIMIT!", "", ""]);
    assert!(!s.recalc_report().timed_out);

    // It had two, and wants a third one.
    let mut s = with_most(&session(&[("A1", "2"), ("F1", "=SEQUENCE(A1)")]), 3);
    put(&mut s, "A1", "1");
    put(&mut s, "A1", "2");
    assert_eq!(column(&s, "F", 1..=3), ["1", "2", ""]);
    put(&mut s, "A1", "3");
    assert_eq!(column(&s, "F", 1..=3), ["#LIMIT!", "", ""]);
    assert!(!s.recalc_report().timed_out);

    let s = session(&[
        ("A1", "1"),
        ("D1", "=SEQUENCE(A1,1,3)"),
        ("F1", "=SEQUENCE(3,1,D1)"),
    ]);
    let mut s = with_most(&s, 6);
    put(&mut s, "F3", "7");
    put(&mut s, "A1", "3");
    assert_eq!(column(&s, "D", 1..=3), ["3", "4", "5"]);
    assert_eq!(column(&s, "F", 1..=3), ["#SPILL!", "", "7"]);
    assert!(!s.recalc_report().timed_out);
    assert!(s.recalc_report().blocked_coords.contains(&(0, 0, 5)));
}

/// D2 has no cell in the file, and J1 reads it. If the newer results take the last room, there is
/// still none for it, and nobody may take it for an empty one.
#[test]
fn an_older_result_without_a_cell_is_not_read_as_an_empty_one() {
    let s = session(&[("D1", "2"), ("F1", "=SEQUENCE(3)"), ("J1", "=D2+1")]);
    let file = Package::read_all(&saved(&s));
    let array = "<c r=\"D1\"><f t=\"array\" ref=\"D1:D2\">1+1</f><v>2</v></c>";
    let file = file.replace(SALES, "<c r=\"D1\"><v>2</v></c>", array);
    let without = file
        .clone()
        .replace(SALES, "<f>D2+1</f><v>1</v>", "<f>D2+1</f>");
    for (file, has_result) in [(file, true), (without, false)] {
        for most in [5, 6] {
            let limits = SecurityLimits {
                max_materialized_cells: most,
                ..Default::default()
            };
            let mut wb = parse_bytes(&file.bytes(), Some("a.xlsx"), &limits).unwrap();
            let what = format!("{most}, {has_result}");
            for _ in 0..3 {
                let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
                let cells: usize = wb.sheets.iter().map(|s| s.cells.len()).sum();
                assert!(cells <= most, "{what}: {cells}");
                let s = EditSession::from_workbook(wb.clone());
                assert_eq!(column(&s, "F", 1..=3), ["1", "2", "3"], "{what}");
                let lacks = &report.unsupported_coords;
                if most == 6 {
                    assert_eq!([shown(&s, "D2"), shown(&s, "J1")], ["2", "3"], "{what}");
                    assert!(lacks.is_empty(), "{what}: {lacks:?}");
                    continue;
                }
                assert!(wb.sheets[0].get_cell(1, 3).is_none(), "{what}");
                for place in [(0, 1, 3), (0, 0, 9)] {
                    assert!(lacks.contains(&place), "{what}: {lacks:?}");
                }
                assert!(report.incomplete(), "{what}");
                // Nothing takes the place of the result of the file.
                let wanted = if has_result { "1" } else { "#LIMIT!" };
                assert_eq!(shown(&s, "J1"), wanted, "{what}");
            }
        }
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
