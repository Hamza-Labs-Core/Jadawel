// SPDX-License-Identifier: MPL-2.0
//! Which cells show a result that may be out of date, and why.
use jadawel_core::model::MergedRange;
use jadawel_core::{
    write_xlsx, Cell, CellValue, EditSession, EvalLimits, OldResult, SourceFormat, Workbook,
};

mod package;
use package::Package;

fn cell(value: f64, formula: Option<&str>) -> Cell {
    Cell {
        value: CellValue::Number(value),
        formula: formula.map(Into::into),
        ..Default::default()
    }
}

/// A1 is a number, and what the others show is from the file.
fn opened(formulas: &[(u32, u32, f64, &str)]) -> EditSession {
    let mut wb = Workbook::new("a", SourceFormat::Xlsx);
    let mut sheet = jadawel_core::Sheet::new("One");
    sheet.set_cell(0, 0, cell(5., None));
    for (row, col, value, formula) in formulas {
        sheet.set_cell(*row, *col, cell(*value, Some(formula)));
    }
    wb.sheets = vec![sheet];
    EditSession::from_workbook(wb)
}

/// The marked cells of the first sheet, with the reasons.
type Marks = Vec<((u32, u32), OldResult)>;

fn old(s: &EditSession) -> Marks {
    let old = &s.recalc_report().old_results;
    old.iter()
        .map(|(at, why)| ((at.1, at.2), why.clone()))
        .collect()
}

fn function(name: &str) -> OldResult {
    OldResult::Function(name.into())
}

#[test]
fn a_result_of_the_file_says_which_function_is_missing() {
    let mut s = opened(&[(0, 1, 120., "MYSTERY(A1)"), (0, 2, 10., "A1*2")]);
    assert!(old(&s).is_empty(), "an opened file is as Excel saved it");
    s.set_cell_input(0, 0, 0, "6").unwrap();
    assert_eq!(old(&s), [((0, 1), function("MYSTERY"))]);
    assert_eq!(
        s.old_result(0, 0, 1),
        Some(((0, 0, 1), &function("MYSTERY")))
    );
    assert!(s.old_result(0, 0, 2).is_none());
    // A formula that is known has a new result.
    s.set_cell_input(0, 0, 1, "=A1*20").unwrap();
    assert!(old(&s).is_empty());
    s.undo();
    assert_eq!(old(&s), [((0, 1), function("MYSTERY"))]);
}

#[test]
fn what_reads_an_old_result_is_old_too() {
    let mut s = opened(&[
        (0, 1, 120., "MYSTERY(A1)"),
        (0, 2, 121., "B1+1"),
        (0, 3, 122., "C1+1"),
        (0, 4, 6., "A1+1"),
    ]);
    s.set_cell_input(0, 0, 0, "6").unwrap();
    let reads = || OldResult::Reads((0, 0, 1));
    assert_eq!(
        old(&s),
        [
            ((0, 1), function("MYSTERY")),
            ((0, 2), reads()),
            ((0, 3), reads())
        ]
    );
}

#[test]
fn a_name_and_other_gaps_are_told_apart() {
    let mut s = opened(&[(0, 1, 9., "A1+No_such_name"), (1, 1, 9., "A1+(")]);
    s.set_cell_input(0, 0, 0, "6").unwrap();
    assert_eq!(
        old(&s),
        [
            ((0, 1), OldResult::Name("No_such_name".into())),
            ((1, 1), OldResult::Formula)
        ]
    );
}

/// An error that says itself that there is no result needs no mark.
#[test]
fn a_new_formula_without_a_result_is_not_marked() {
    let mut s = opened(&[]);
    s.set_cell_input(0, 0, 1, "=MYSTERY(A1)").unwrap();
    assert!(old(&s).is_empty(), "{:?}", old(&s));
}

#[test]
fn a_calculation_without_time_leaves_old_results() {
    let mut s = opened(&[(0, 1, 6., "A1+1"), (0, 2, 7., "B1+1")]);
    s.set_eval_limits(EvalLimits {
        max_duration: std::time::Duration::ZERO,
        ..Default::default()
    });
    s.set_cell_input(0, 0, 0, "6").unwrap();
    let old = old(&s);
    assert_eq!(old[0], ((0, 1), OldResult::TooLarge));
    assert_eq!(old.len(), 2);
}

fn cells(s: &EditSession) -> Vec<(u32, u32)> {
    old(s).into_iter().map(|(at, _)| at).collect()
}

fn set(s: &mut EditSession, row: u32, col: u32, text: &str) {
    s.set_cell_input(0, row, col, text).unwrap();
}

/// Cells of the file without a formula, and an older array formula in B1.
fn with_array(last_row: u32, formula: &str, reader: &str) -> EditSession {
    let mut wb = opened(&[(0, 2, 9., reader)]).workbook().clone();
    for row in 0..=last_row {
        wb.sheets[0].set_cell(row, 1, cell(3., (row == 0).then_some(formula)));
    }
    let first = wb.sheets[0].get_cell_mut(0, 1).unwrap();
    first.array_range = Some(MergedRange::clamped(0, 1, last_row, 1));
    EditSession::from_workbook(wb)
}

#[test]
fn a_range_over_a_formula_that_cannot_be_read_is_old() {
    let mut s = opened(&[
        (0, 1, 5., "SUM(A1:INDEX(A1:A9,1))"),
        (0, 2, 5., "SUM(B1:B2)"),
        (0, 3, 6., "B1+1"),
    ]);
    set(&mut s, 0, 0, "6");
    assert_eq!(cells(&s), [(0, 1), (0, 2), (0, 3)]);
}

#[test]
fn a_formula_that_cannot_be_read_is_old_with_what_it_names() {
    let mut s = opened(&[
        (0, 1, 5., "SUM(A1:INDEX(A1:A9,1))"),
        (0, 2, 5., "SUM(B1:INDEX(B1:B9,1))"),
        (0, 3, 5., "SUM(H1:INDEX(H1:H9,1))"),
    ]);
    set(&mut s, 0, 0, "6");
    assert_eq!(cells(&s), [(0, 1), (0, 2)]);
    // Text in quotes is no reference, and nothing else says what this reads.
    let mut s = opened(&[(0, 1, 5., "(\"A1\"")]);
    set(&mut s, 6, 6, "note");
    assert_eq!(cells(&s), [(0, 1)]);
}

#[test]
fn every_cell_of_an_older_array_formula_is_old() {
    let mut s = with_array(2, "MYSTERY(A1)", "SUM(B2:B3)");
    set(&mut s, 0, 0, "6");
    assert_eq!(cells(&s), [(0, 1), (0, 2), (1, 1), (2, 1)]);
    // One that cannot be read.
    let mut s = with_array(2, "SUM(A1:INDEX(A1:A9,1))", "B3+1");
    set(&mut s, 0, 0, "6");
    assert_eq!(cells(&s), [(0, 1), (0, 2), (1, 1), (2, 1)]);
}

#[test]
fn an_older_array_formula_that_is_too_large_is_old() {
    let mut s = with_array(4999, "A1:A5000*2", "B4000+1");
    set(&mut s, 0, 0, "6");
    let old = cells(&s);
    assert!(
        old.contains(&(3999, 1)) && old.contains(&(0, 2)),
        "{}",
        old.len()
    );
    assert_eq!(s.old_result(0, 3999, 1).unwrap().1, &OldResult::TooLarge);
    assert!(s.undo());
    assert!(cells(&s).is_empty());
}

#[test]
fn only_what_depends_on_a_change_is_old() {
    let formulas = [
        (0, 1, 120., "MYSTERY(A1)"),
        (0, 2, 121., "B1+1"),
        (0, 3, 7., "MYSTERY(H1:H9)"),
        (0, 4, 8., "OTHER(D1,5)"),
        (0, 5, 9., "MYSTERY(5)"),
    ];
    let mut s = opened(&formulas);
    set(&mut s, 20, 20, "note");
    assert!(cells(&s).is_empty(), "{:?}", old(&s));
    set(&mut s, 4, 7, "1");
    assert_eq!(cells(&s), [(0, 3), (0, 4)]);
    set(&mut s, 0, 0, "6");
    assert_eq!(cells(&s), [(0, 1), (0, 2), (0, 3), (0, 4)]);
    // The number of the file again: its result is right again.
    set(&mut s, 0, 0, "5");
    assert_eq!(cells(&s), [(0, 3), (0, 4)]);
    assert!(s.undo() && s.undo() && s.undo());
    assert!(cells(&s).is_empty());
}

#[test]
fn moved_rows_take_their_marks_along() {
    let mut s = opened(&[(0, 1, 120., "MYSTERY(A1)"), (3, 1, 7., "MYSTERY(A4)")]);
    s.insert_rows(0, 0, 2).unwrap();
    assert!(cells(&s).is_empty(), "{:?}", old(&s));
    set(&mut s, 2, 0, "6");
    assert_eq!(cells(&s), [(2, 1)]);
    s.insert_rows(0, 0, 1).unwrap();
    assert_eq!(cells(&s), [(3, 1)]);
}

/// Such a formula can have another result after any edit.
#[test]
fn a_volatile_formula_is_old_after_any_edit() {
    let mut s = opened(&[(0, 1, 5., "MYSTERY(NOW())"), (0, 2, 5., "MYSTERY(A1)")]);
    set(&mut s, 20, 20, "note");
    assert_eq!(cells(&s), [(0, 1)]);
}

#[test]
fn the_unknown_cell_in_a_long_range_is_named() {
    let mut formulas: Vec<(u32, u32, f64, &str)> = (0..40).map(|r| (r, 1, 5., "A1*1")).collect();
    formulas[30].3 = "MYSTERY(A1)";
    formulas.push((0, 2, 9., "SUM(B1:B40)+MYSTERY2(1)"));
    let mut s = opened(&formulas);
    set(&mut s, 0, 0, "6");
    assert_eq!(old(&s)[0], ((0, 2), function("MYSTERY2")));
    formulas.pop();
    formulas.push((0, 2, 9., "SUM(B1:B40)"));
    let mut s = opened(&formulas);
    set(&mut s, 0, 0, "6");
    let reads = OldResult::Reads((0, 30, 1));
    assert_eq!(old(&s), [((0, 2), reads), ((30, 1), function("MYSTERY"))]);
}

#[test]
fn another_workbook_and_several_sheets_have_a_reason() {
    let mut s = opened(&[
        (0, 1, 5., "[1]Data!A1*A1"),
        (0, 2, 5., "[1]Data!A1"),
        (0, 3, 6., "MEDIAN('One:Two'!A1)"),
    ]);
    let mut wb = s.workbook().clone();
    let mut other = jadawel_core::Sheet::new("Two");
    other.set_cell(0, 0, cell(1., None));
    wb.sheets.push(other);
    s = EditSession::from_workbook(wb);
    set(&mut s, 0, 0, "6");
    // Nothing in this workbook changes the second one.
    assert_eq!(
        old(&s),
        [((0, 1), OldResult::OtherFile), ((0, 3), OldResult::Formula)]
    );
    assert!(s.undo());
    s.set_cell_input(1, 0, 0, "2").unwrap();
    assert_eq!(cells(&s), [(0, 3)]);
}

#[test]
fn an_unsupported_formula_only_goes_stale_at_the_shifted_input() {
    let mut wb = opened(&[(4, 3, 7., "MYSTERY(NextValue)")])
        .workbook()
        .clone();
    wb.defined_names.insert("NextValue".into(), "One!B2".into());
    wb.sheets[0].set_cell(5, 4, cell(8., None));
    let mut s = EditSession::from_workbook(wb);
    set(&mut s, 1, 1, "4");
    assert!(old(&s).is_empty());
    set(&mut s, 5, 4, "9");
    assert_eq!(old(&s), [((4, 3), function("MYSTERY"))]);
    assert!(s.undo());
    assert!(old(&s).is_empty());
}

/// The cell that it reads keeps its number, but this number is out of date.
#[test]
fn a_sum_over_sheets_that_reads_an_old_result_is_old() {
    for formula in ["SUM(One:Two!B1)", "SUM('One:Two'!B1)", "SUM(Quarter)"] {
        let s = opened(&[(0, 1, 5., "[1]Data!A1*A1"), (0, 3, 6., formula)]);
        let mut wb = s.workbook().clone();
        let mut other = jadawel_core::Sheet::new("Two");
        other.set_cell(0, 1, cell(1., None));
        wb.sheets.push(other);
        let name = "One:Two!$B$1".to_owned();
        wb.defined_names.insert("Quarter".into(), name);
        let mut s = EditSession::from_workbook(wb);
        set(&mut s, 0, 0, "6");
        assert_eq!(cells(&s), [(0, 1), (0, 3)], "{formula}");
    }
}

#[test]
fn the_names_inside_a_formula_are_not_unknown() {
    let mut s = opened(&[
        (0, 1, 5., "MYSTERY(LET(x,A1,y,x*2,x+y))"),
        (0, 2, 5., "MYSTERY(_xlfn.LET(_xlpm.x,A1,_xlpm.x*2))"),
        (0, 3, 5., "MYSTERY(A1,LAMBDA(a,b,a+b))"),
    ]);
    set(&mut s, 20, 20, "note");
    assert!(cells(&s).is_empty(), "{:?}", old(&s));
    set(&mut s, 0, 0, "6");
    assert_eq!(cells(&s), [(0, 1), (0, 2), (0, 3)]);
}

/// A1 is not all that it reads.
#[test]
fn an_unknown_part_makes_a_formula_old_after_any_edit() {
    let mut s = opened(&[
        (0, 1, 5., "MYSTERY(A1)+No_such_name"),
        (0, 2, 5., "MYSTERY(A1)"),
    ]);
    set(&mut s, 20, 20, "note");
    assert_eq!(cells(&s), [(0, 1)]);
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("a.xlsx"), &Default::default()).unwrap()
}

/// A saved file with old results of each kind.
fn saved() -> (Marks, Vec<u8>) {
    let mut s = opened(&[
        (0, 1, 120.5, "MYSTERY(A1)"),
        (0, 2, 121.5, "B1+1"),
        (1, 1, 7., "A1+No_such_name"),
        (2, 1, 7., "[1]Data!A1*A1"),
        (3, 1, 7., "MYSTERY(H1)"),
        (4, 1, 7., "MYSTERY(A1)&\"<\""),
    ]);
    set(&mut s, 0, 0, "6");
    set(&mut s, 5, 3, "=B1*2");
    assert_eq!(old(&s).len(), 6, "{:?}", old(&s));
    (old(&s), write_xlsx(s.workbook()).unwrap())
}

#[test]
fn the_marks_are_there_when_the_file_is_opened_again() {
    let (before, bytes) = saved();
    let mut s = open(&bytes);
    assert_eq!(old(&s), before);
    // Any edit leaves them as they are, and the next file has them too.
    set(&mut s, 20, 20, "note");
    assert_eq!(old(&s), before);
    let bytes = write_xlsx(s.workbook()).unwrap();
    let mut s = open(&bytes);
    assert_eq!(old(&s), before);
    set(&mut s, 0, 1, "1");
    let left = cells(&s);
    assert!(
        !left.contains(&(0, 1)) && !left.contains(&(0, 2)),
        "{left:?}"
    );
    assert!(left.contains(&(1, 1)), "{left:?}");
}

#[test]
fn an_array_formula_keeps_its_marks_in_the_file() {
    let mut s = with_array(2, "MYSTERY(A1)", "SUM(B2:B3)");
    set(&mut s, 0, 0, "6");
    let before = old(&s);
    let mut s = open(&write_xlsx(s.workbook()).unwrap());
    assert_eq!(old(&s), before);
    set(&mut s, 20, 20, "note");
    assert_eq!(old(&s), before);
}

/// Excel takes the request out once it has worked out the file and saved it.
#[test]
fn the_marks_are_gone_once_the_file_was_worked_out() {
    let (_, bytes) = saved();
    let package = Package::read_all(&bytes);
    let book = package.text("xl/workbook.xml");
    assert!(book.contains(" fullCalcOnLoad=\"1\""), "{book}");
    let book = book.replace(" fullCalcOnLoad=\"1\"", "");
    let mut package = package.clone();
    package.parts.insert("xl/workbook.xml".into(), book.into());
    let mut s = open(&package.bytes());
    assert!(old(&s).is_empty(), "nobody has edited it: {:?}", old(&s));
    // An edit marks only the formula with a name that nobody knows.
    set(&mut s, 20, 20, "note");
    assert_eq!(old(&s), [((1, 1), OldResult::Name("No_such_name".into()))]);
}

#[test]
fn a_value_that_another_program_changed_has_no_mark() {
    let (before, bytes) = saved();
    let sheet = "xl/worksheets/sheet1.xml";
    let package = Package::read_all(&bytes).replace(sheet, "<v>120.5</v>", "<v>130.5</v>");
    let s = open(&package.bytes());
    let mut left = before;
    left.retain(|(at, _)| *at != (0, 1));
    assert_eq!(old(&s), left);
}

/// Every formula with a result of the file is read once more for the first edit.
#[test]
fn many_growing_ranges_are_read_at_once() {
    let formulas: Vec<String> = (1..=8000).map(|n| format!("MYSTERY(A$1:A{n})")).collect();
    let rows = formulas.iter().enumerate();
    let formulas: Vec<_> = rows.map(|(r, f)| (r as u32, 1, 5., f.as_str())).collect();
    let mut s = opened(&formulas);
    let start = std::time::Instant::now();
    set(&mut s, 0, 0, "6");
    assert_eq!(cells(&s).len(), 8000);
    set(&mut s, 9000, 0, "1");
    assert_eq!(cells(&s).len(), 8000);
    let taken = start.elapsed();
    assert!(taken.as_secs() < 20, "{taken:?}");
}
