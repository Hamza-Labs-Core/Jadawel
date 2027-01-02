// SPDX-License-Identifier: MPL-2.0
//! Formulas that cannot be worked out here: a result of the file stays, and nothing that was
//! worked out before is shown once it is out of date.
use std::io::Read;

use jadawel_core::{
    edit::TableSetup,
    model::{Cell, CellError, CellValue, MergedRange, Sheet, SourceFormat, Workbook},
    parse_bytes, write_xlsx, EditSession, FillDirection, PasteMode, SecurityLimits,
};

mod cells;
use cells::*;

const UNKNOWN: &str = "#UNKNOWN!";

/// Nobody knows whether `TRUE` counts in a sum with conditions.
const SUM: &str = "=SUMIFS(A1:A3,B1:B3,\"x\")";
const TABLE: &[(&str, &str)] = &[
    ("A1", "1"),
    ("A2", "2"),
    ("A3", "TRUE"),
    ("B1", "x"),
    ("B2", "x"),
    ("B3", "x"),
];

/// A file with this formula in E1, and its result.
fn file(cells: &[(&str, &str)], formula: &str, result: CellValue) -> EditSession {
    let mut wb = session(cells).workbook().clone();
    let cell = Cell {
        value: result,
        formula: Some(formula.trim_start_matches('=').into()),
        ..Cell::default()
    };
    wb.sheets[0].set_cell(0, 4, cell);
    EditSession::from_workbook(wb)
}

#[test]
fn a_typed_formula_never_shows_a_guess() {
    let mut s = session(TABLE);
    for formula in [
        SUM,
        "=IFERROR(CUBEVALUE(\"Sales\",5),-1)",
        "=ROUND(INDEX(MOD(ROW(A:A),999999),5000),0)",
        "=IF(CUBEVALUE(\"Sales\",5)>1,1,2)&\"\"",
    ] {
        put(&mut s, "E1", formula);
        let found = shown(&s, "E1");
        assert!(found == UNKNOWN || found == "#NAME?", "{formula}: {found}");
        put(&mut s, "A1", "5");
        put(&mut s, "A1", "1");
        let found = shown(&s, "E1");
        assert!(found == UNKNOWN || found == "#NAME?", "{formula}: {found}");
    }
    put(&mut s, "E1", "=IFERROR(CUBEVALUE(\"Sales\",5),-1)");
    assert_eq!(shown(&s, "E1"), UNKNOWN);
    // An unknown name is its own reason.
    put(&mut s, "E1", "=CUBEVALUE(\"Sales\",5)");
    assert_eq!(shown(&s, "E1"), "#NAME?");
}

/// A cell that shows that there is no result counts as one that kept an older result does.
#[test]
fn a_formula_without_a_result_is_counted() {
    let mut s = session(TABLE);
    let count = |s: &EditSession| s.recalc_report().unsupported_cells;
    put(&mut s, "E1", SUM);
    assert_eq!((shown(&s, "E1").as_str(), count(&s)), (UNKNOWN, 1));
    assert!(s.recalc_report().incomplete());
    put(&mut s, "F1", "=E1*2");
    assert_eq!((shown(&s, "F1").as_str(), count(&s)), (UNKNOWN, 2));
    s.recalculate_with_date(None).unwrap();
    assert_eq!(count(&s), 2);
    put(&mut s, "A3", "4");
    assert_eq!((shown(&s, "F1").as_str(), count(&s)), ("14", 0));
    assert!(!s.recalc_report().incomplete());
    put(&mut s, "A3", "TRUE");
    assert_eq!(count(&s), 2);
    // An unknown name says itself what is wrong.
    put(&mut s, "F1", "");
    put(&mut s, "E1", "=NOSUCHTHING(1)");
    assert_eq!((shown(&s, "E1").as_str(), count(&s)), ("#NAME?", 0));
}

/// A function that wants a number passes on the error that it gets, and the first one of two.
#[test]
fn a_function_of_numbers_passes_on_an_error() {
    let mut s = session(&[("A1", "=NA()"), ("B1", "=1/0"), ("C1", "2")]);
    for (formula, wanted) in [
        ("=ABS(A1)", "#N/A"),
        ("=INT(B1)", "#DIV/0!"),
        ("=SIGN(A1)", "#N/A"),
        ("=EXP(A1)", "#N/A"),
        ("=SQRT(A1)", "#N/A"),
        ("=LN(B1)", "#DIV/0!"),
        ("=LOG10(A1)", "#N/A"),
        ("=LOG(C1,A1)", "#N/A"),
        ("=ROUND(A1,B1)", "#N/A"),
        ("=ROUND(C1,B1)", "#DIV/0!"),
        ("=MOD(A1,C1)", "#N/A"),
        ("=MOD(C1,A1)", "#N/A"),
        ("=MOD(B1,A1)", "#DIV/0!"),
        ("=POWER(C1,A1)", "#N/A"),
        ("=CHOOSE(A1,1,2)", "#N/A"),
        ("=DATE(2020,A1,B1)", "#N/A"),
        ("=HIJRI.YEAR(A1)", "#N/A"),
        ("=HIJRI.DATE(1446,B1,A1)", "#DIV/0!"),
        ("=IFNA(ABS(A1),7)", "7"),
        ("=IFNA(ABS(B1),7)", "#DIV/0!"),
    ] {
        put(&mut s, "E1", formula);
        assert_eq!(shown(&s, "E1"), wanted, "{formula}");
    }
}

/// After the first error nothing else is worked out, so a part that is not known does not matter.
/// One before it does.
#[test]
fn nothing_after_the_first_error_is_worked_out() {
    let mut s = session(&[("A1", "=NA()"), ("C1", "2")]);
    for (call, before) in [
        ("MOD(A1,#)", "MOD(#,A1)"),
        ("POWER(A1,#)", "POWER(#,A1)"),
        ("DATE(A1,#,#)", "DATE(#,A1,1)"),
        ("DATE(2020,A1,#)", "DATE(2020,#,A1)"),
        ("HIJRI.DATE(A1,#,#)", "HIJRI.DATE(#,A1,1)"),
        ("HIJRI.DATE(1446,A1,#)", "HIJRI.DATE(1446,#,A1)"),
        ("HIJRI.DAYS.IN.MONTH(A1,#)", "HIJRI.DAYS.IN.MONTH(#,A1)"),
        ("ROUND(A1,#)", "ROUND(#,A1)"),
    ] {
        // A function that nobody knows, and the same with a value in its place.
        for part in ["NOSUCHTHING(1)", "IFERROR(NOSUCHTHING(1),C1)"] {
            let formula = format!("=IFNA({},7)", call.replace('#', part));
            put(&mut s, "E1", &formula);
            assert_eq!(value(&s, "E1"), CellValue::Number(7.), "{formula}");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        }
        let formula = format!(
            "=IFNA({},7)",
            before.replace('#', "IFERROR(NOSUCHTHING(1),C1)")
        );
        put(&mut s, "E1", &formula);
        assert_eq!(shown(&s, "E1"), UNKNOWN, "{formula}");
        assert_eq!(s.recalc_report().unsupported_cells, 1, "{formula}");
    }
    let mut s = session(&[("C1", "2")]);
    for (formula, wanted) in [
        // The rest is as before.
        ("=MOD(-7,3)", "2"),
        ("=MOD(7,0)", "#DIV/0!"),
        ("=MOD(7)", "#VALUE!"),
        ("=POWER(C1,3)", "8"),
        ("=MONTH(DATE(2020,14,1))", "2"),
        ("=HIJRI.MONTH(HIJRI.DATE(1446,9,1))", "9"),
        ("=HIJRI.DAYS.IN.MONTH(1446,13)", "#NUM!"),
    ] {
        put(&mut s, "E1", formula);
        assert_eq!(shown(&s, "E1"), wanted, "{formula}");
    }
}

#[test]
fn a_result_goes_when_it_can_no_longer_be_worked_out() {
    let mut s = session(TABLE);
    put(&mut s, "A3", "4");
    put(&mut s, "E1", SUM);
    put(&mut s, "F1", "=E1*2");
    assert_eq!(
        (shown(&s, "E1"), shown(&s, "F1")),
        ("7".into(), "14".into())
    );
    put(&mut s, "A3", "TRUE");
    assert_eq!(
        (shown(&s, "E1"), shown(&s, "F1")),
        (UNKNOWN.into(), UNKNOWN.into())
    );
    assert!(s.undo());
    assert_eq!(
        (shown(&s, "E1"), shown(&s, "F1")),
        ("7".into(), "14".into())
    );
    assert!(s.redo());
    assert_eq!(shown(&s, "E1"), UNKNOWN);
    put(&mut s, "A3", "5");
    assert_eq!(
        (shown(&s, "E1"), shown(&s, "F1")),
        ("8".into(), "16".into())
    );
}

#[test]
fn the_result_of_a_file_stays() {
    let mut s = file(TABLE, SUM, CellValue::Number(4.));
    put(&mut s, "H9", "1");
    assert_eq!(shown(&s, "E1"), "4");
    put(&mut s, "A1", "10");
    assert_eq!(shown(&s, "E1"), "4");
    // The same number again is still the one of the file.
    let known: Vec<_> = TABLE
        .iter()
        .filter(|(cell, _)| *cell != "A3")
        .copied()
        .collect();
    let mut s = file(&known, SUM, CellValue::Number(3.));
    put(&mut s, "H9", "1");
    put(&mut s, "A3", "TRUE");
    assert_eq!(shown(&s, "E1"), "3");
    // Another one is not.
    put(&mut s, "A3", "4");
    assert_eq!(shown(&s, "E1"), "7");
    put(&mut s, "A3", "TRUE");
    assert_eq!(shown(&s, "E1"), UNKNOWN);
}

#[test]
fn a_file_without_a_result_shows_no_guess() {
    let mut s = file(TABLE, SUM, CellValue::Empty);
    put(&mut s, "H9", "1");
    assert_eq!(shown(&s, "E1"), UNKNOWN);
}

#[test]
fn filled_and_pasted_formulas_show_no_guess() {
    let mut s = file(
        TABLE,
        "=SUMIFS(A$1:A$3,B$1:B$3,\"x\")",
        CellValue::Number(4.),
    );
    s.fill_range(0, 0, 4, 1, 4, FillDirection::Down).unwrap();
    assert_eq!(
        (shown(&s, "E1"), shown(&s, "E2")),
        ("4".into(), UNKNOWN.into())
    );
    let clip = copy(&s, "E1");
    paste(&mut s, "E5", &clip);
    assert_eq!(shown(&s, "E5"), UNKNOWN);
}

#[test]
fn a_formula_that_fills_cells_lets_go_of_its_old_ones() {
    let mut s = session(TABLE);
    put(&mut s, "A3", "4");
    put(
        &mut s,
        "E1",
        "=FILTER(A1:A3,(SUMIFS(A1:A3,B1:B3,\"x\")>0)*(A1:A3>0))",
    );
    let block = |s: &EditSession| ["E1", "E2", "E3"].map(|cell| shown(s, cell));
    assert_eq!(block(&s), ["1", "2", "4"]);
    put(&mut s, "A3", "TRUE");
    assert_eq!(block(&s), [UNKNOWN, "", ""]);
    put(&mut s, "A3", "6");
    assert_eq!(block(&s), ["1", "2", "6"]);
}

/// Excel does not know the error, and works the formula out when it opens the file.
#[test]
fn the_saved_file_has_an_error_that_excel_knows() {
    let mut s = session(TABLE);
    put(&mut s, "E1", SUM);
    assert_eq!(shown(&s, "E1"), UNKNOWN);
    let bytes = write_xlsx(s.workbook()).unwrap();
    let wb = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let s = EditSession::from_workbook(wb);
    assert_eq!(shown(&s, "E1"), UNKNOWN);
    assert_eq!(formula(&s, "E1"), SUM.trim_start_matches('='));
    let parts = parts(&s);
    let (_, sheet) = parts
        .iter()
        .find(|(name, _)| name == "xl/worksheets/sheet1.xml")
        .unwrap();
    assert!(sheet.contains("<v>#VALUE!</v>"), "{sheet}");
}

fn parts(s: &EditSession) -> Vec<(String, String)> {
    let bytes = write_xlsx(s.workbook()).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    (0..zip.len())
        .map(|index| {
            let mut file = zip.by_index(index).unwrap();
            let mut text = String::new();
            file.read_to_string(&mut text).unwrap();
            (file.name().unwrap().into_owned(), text)
        })
        .collect()
}

#[test]
fn what_reads_an_unknown_cell_is_unknown() {
    for unknown in [SUM, "=CUBEVALUE(\"Sales\",5)"] {
        let mut s = session(TABLE);
        put(&mut s, "E1", unknown);
        for formula in [
            "=IFERROR(E1,0)",
            "=ISERROR(E1)",
            "=COUNT(E1)",
            "=COUNT(E1:E2)",
            "=COUNTA(E1:E2)",
            "=COUNTBLANK(E1:E2)",
            "=COUNTIF(E1:E1,\">0\")",
            "=COUNTIFS(E1:E2,\">0\")",
            "=SUMIF(E1:E2,\">0\")",
            "=IFERROR(SUMIF(B1:B2,\"x\",E1:E2),0)",
            "=IFERROR(SUMIF(D1:D2,\"\",E1:E2),0)",
            "=IFERROR(SUMIFS(E1:E2,B1:B2,\"x\"),0)",
            "=SUBTOTAL(2,E1:E1)",
            "=IFERROR(VLOOKUP(\"x\",B1:E2,4,FALSE),0)",
            "=IFERROR(SUMPRODUCT(E1:E2*1),0)",
        ] {
            put(&mut s, "F1", formula);
            assert_eq!(shown(&s, "F1"), UNKNOWN, "{unknown}: {formula}");
            // The next one uses what the first one found out about the range.
            put(&mut s, "F2", formula);
            put(&mut s, "F3", "=IFERROR(F2,0)");
            assert_eq!(shown(&s, "F2"), UNKNOWN, "{unknown}: {formula}");
            assert_eq!(shown(&s, "F3"), UNKNOWN, "{unknown}: {formula}");
            put(&mut s, "F2", "");
            put(&mut s, "F3", "");
        }
        // What does not read the cell is known.
        put(&mut s, "F1", "=SUM(A1:A2)");
        assert_eq!(shown(&s, "F1"), "3");
        put(&mut s, "F1", "=SUMIF(B1:B2,\"y\",E1:E2)");
        assert_eq!(shown(&s, "F1"), "0");
        put(&mut s, "E1", "4");
        put(&mut s, "F1", "=COUNT(E1:E2)");
        assert_eq!(shown(&s, "F1"), "1");
    }
}

#[test]
fn a_saved_result_stays_when_it_reads_an_unknown_cell() {
    let mut s = session(TABLE);
    put(&mut s, "F1", SUM);
    let mut wb = s.workbook().clone();
    let cell = Cell {
        value: CellValue::Number(9.),
        formula: Some("IFERROR(F1,0)".into()),
        ..Cell::default()
    };
    wb.sheets[0].set_cell(0, 4, cell);
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "H9", "1");
    assert_eq!(
        (shown(&s, "F1"), shown(&s, "E1")),
        (UNKNOWN.into(), "9".into())
    );
}

/// Excel may take `May 5` for a date and find it in `5 May`, so there may be an average.
#[test]
fn an_error_can_be_a_guess_too() {
    let mut s = session(&[("A1", "1")]);
    put(&mut s, "B1", "'5 May");
    put(&mut s, "E1", "=AVERAGEIFS(A1:A1,B1:B1,\"May 5\")");
    assert_eq!(shown(&s, "E1"), UNKNOWN);
    put(&mut s, "E1", "=AVERAGEIFS(A1:A1,B1:B1,\"x\")");
    assert_eq!(shown(&s, "E1"), "#DIV/0!");
}

#[test]
fn an_old_sum_goes_when_its_range_is_too_long() {
    let mut wb = Workbook::new("Long", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Long");
    for row in 0..200_000 {
        let cell = Cell {
            value: CellValue::Number(1.),
            ..Cell::default()
        };
        sheet.set_cell(row, 0, cell);
    }
    wb.sheets.push(sheet);
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "E1", "=SUM(A:A)");
    assert_eq!(shown(&s, "E1"), "200000");
    put(&mut s, "A201000", "5");
    assert_eq!(shown(&s, "E1"), "#LIMIT!");
    put(&mut s, "E1", "=SUM(A1:A1000)");
    assert_eq!(shown(&s, "E1"), "1000");
}

/// Excel only works everything out if the file says so.
#[test]
fn a_new_workbook_asks_excel_to_work_it_out() {
    let mut s = session(TABLE);
    put(&mut s, "E1", SUM);
    let parts = parts(&s);
    let (_, book) = parts
        .iter()
        .find(|(name, _)| name == "xl/workbook.xml")
        .unwrap();
    assert!(book.contains("<calcPr fullCalcOnLoad=\"1\"/>"), "{book}");
}

/// Excel refuses a formula with an error that it does not know.
#[test]
fn no_part_of_a_file_has_an_error_of_our_own() {
    let mut s = session(&[
        ("A1", "Name"),
        ("B1", "Units"),
        ("C1", "Price"),
        ("A2", "Tea"),
        ("B2", "3"),
        ("C2", "4"),
    ]);
    let setup = TableSetup {
        name: String::new(),
        header_row: true,
        total_row: true,
        banded_rows: true,
        banded_columns: false,
        first_column: false,
        last_column: false,
        style: None,
        total_label: "Total".into(),
    };
    s.format_as_table(0, at("A1:C2"), &setup).unwrap();
    put(&mut s, "B3", "#LIMIT!");
    put(&mut s, "C3", "=IFERROR(SUM(C2:C2),#UNKNOWN!)");
    put(&mut s, "F1", "=IFERROR(C2,#CIRC!)");
    let mut errors = 0;
    for (name, text) in parts(&s) {
        for ours in [CellError::Unknown, CellError::Limit, CellError::Circular] {
            assert!(!text.contains(ours.as_str()), "{name}: {text}");
        }
        errors += text.matches("#VALUE!").count();
    }
    assert!(errors >= 4, "{errors}");
}

/// An older array formula: `{=B1:B2*2}` in C1:C2, with nothing known about B2.
fn older_array(reader: &str, result: Option<CellValue>) -> EditSession {
    let cells = [("B1", "1"), ("B2", "=IFERROR(CUBEVALUE(\"Sales\",5),1)")];
    let mut wb = session(&cells).workbook().clone();
    let array = Cell {
        formula: Some("B1:B2*2".into()),
        array_range: Some(MergedRange::clamped(0, 2, 1, 2)),
        ..Cell::default()
    };
    wb.sheets[0].set_cell(0, 2, array);
    let reader = Cell {
        value: result.unwrap_or_default(),
        formula: Some(reader.into()),
        ..Cell::default()
    };
    wb.sheets[0].set_cell(0, 3, reader);
    EditSession::from_workbook(wb)
}

#[test]
fn what_reads_an_older_array_stays_unknown_after_each_edit() {
    for reader in ["IFERROR(C2,0)", "COUNT(C2:C2)"] {
        let mut s = older_array(reader, None);
        let mut saved = older_array(reader, Some(CellValue::Number(9.)));
        for edit in ["1", "2", "3"] {
            put(&mut s, "H9", edit);
            assert_eq!(shown(&s, "C2"), UNKNOWN, "{reader} {edit}");
            assert_eq!(shown(&s, "D1"), UNKNOWN, "{reader} {edit}");
            put(&mut saved, "H9", edit);
            assert_eq!(shown(&saved, "D1"), "9", "{reader} {edit}");
        }
        put(&mut s, "B2", "4");
        let known = if reader.starts_with("COUNT") {
            "1"
        } else {
            "8"
        };
        assert_eq!(shown(&s, "D1"), known, "{reader}");
    }
}

/// The cells that Excel fills look empty here, and are no zeros.
#[test]
fn what_reads_the_cells_of_an_unknown_block_is_unknown() {
    for (block, known) in [
        ("=B1:B3*2", "10"),
        ("=FILTER(B1:B3,B1:B3>0)", "5"),
        ("=TRANSPOSE(TRANSPOSE(B1:B3))", "5"),
        ("=LET(x,B1:B3,SORT(x))", "5"),
        ("=SEQUENCE(B2+1)", "5"),
    ] {
        let mut s = session(&[("B1", "1"), ("B2", "2"), ("B3", "3")]);
        put(&mut s, "C1", block);
        put(&mut s, "D1", "=SUM(C2:C3)");
        put(&mut s, "D2", "=IFERROR(C2,0)");
        put(&mut s, "D3", "=COUNTIF(C2:C3,\">0\")");
        put(&mut s, "D4", "=SUM(E1:E3)");
        assert_eq!(shown(&s, "D1"), known, "{block}");
        put(&mut s, "B2", "=IFERROR(CUBEVALUE(\"Sales\",5),1)");
        for edit in ["1", "2", "3"] {
            for cell in ["C1", "D1", "D2", "D3"] {
                assert_eq!(shown(&s, cell), UNKNOWN, "{block} {cell} {edit}");
            }
            assert_eq!(shown(&s, "D4"), "0", "{block}: these are not its cells");
            put(&mut s, "H9", edit);
        }
        put(&mut s, "B2", "2");
        assert_eq!(shown(&s, "D1"), known, "{block}");
    }
    // It may as well be typed with nothing known from the start.
    let mut s = session(&[("B1", "1"), ("B2", "=CUBEVALUE(\"Sales\",5)"), ("B3", "3")]);
    put(&mut s, "D1", "=SUM(C2:C3)");
    assert_eq!(shown(&s, "D1"), "0");
    put(&mut s, "C1", "=SORT(B1:B3)");
    assert_eq!(shown(&s, "D1"), UNKNOWN);
    // How many cells it fills is not known either.
    for reader in [
        "=ROWS(C1#)",
        "=COLUMNS(C1#)",
        "=IFERROR(INDEX(C1#,2),0)",
        "=SUBTOTAL(9,C2:C3)",
        "=SUBTOTAL(3,C2:C3)",
        "=COUNTBLANK(C2:C3)",
        "=IFERROR(VLOOKUP(1,C2:C3,1,FALSE),0)",
        "=SUMIF(B1:B3,\">0\",C1:C3)",
        "=SUMPRODUCT(C2:C3*1)",
    ] {
        put(&mut s, "D1", reader);
        assert_eq!(shown(&s, "D1"), UNKNOWN, "{reader}");
        put(&mut s, "H9", reader);
        assert_eq!(shown(&s, "D1"), UNKNOWN, "{reader} again");
    }
    // What somebody types there is known.
    put(&mut s, "C1", "");
    put(&mut s, "C2", "7");
    put(&mut s, "C1", "=SORT(B1:B3)");
    put(&mut s, "D1", "=C2");
    assert_eq!(shown(&s, "D1"), "7");
}

#[test]
fn an_unknown_result_is_pasted_as_an_error_that_excel_knows() {
    let mut s = session(TABLE);
    put(&mut s, "E1", SUM);
    let clip = copy(&s, "E1");
    s.paste(0, at("F1"), &clip, PasteMode::Values).unwrap();
    assert_eq!(shown(&s, "F1"), "#VALUE!");
}

/// An unknown block cannot fill what is there already, and what follows that is known.
#[test]
fn an_unknown_block_ends_before_the_next_cell_with_something_in_it() {
    let mut s = EditSession::new_blank(false);
    for row in 20..=60 {
        put(&mut s, &format!("C{row}"), &row.to_string());
    }
    put(&mut s, "C30", "=IFERROR(CUBEVALUE(\"Sales\",5),1)");
    put(&mut s, "C1", "=SORT(C20:C60)");
    put(&mut s, "G1", "=C20:C25*2");
    put(&mut s, "H1", "=SUM(G2:G6)");
    put(&mut s, "D1", "=IFERROR(C2,0)");
    for edit in ["1", "2"] {
        put(&mut s, "K9", edit);
        let block = ["G1", "G2", "G3", "G4", "G5", "G6"].map(|cell| shown(&s, cell));
        assert_eq!(block, ["40", "42", "44", "46", "48", "50"]);
        assert_eq!(shown(&s, "H1"), "230");
        assert_eq!(shown(&s, "D1"), UNKNOWN);
    }

    let mut s = session(&[
        ("B1", "=IFERROR(CUBEVALUE(\"Sales\",5),1)"),
        ("C1", "=SEQUENCE(B1)"),
    ]);
    for row in 10..=20 {
        put(&mut s, &format!("C{row}"), "2");
    }
    put(&mut s, "D1", "=SUM(C12:C20)");
    put(&mut s, "D2", "=SUM(C5:C6)");
    assert_eq!(shown(&s, "D1"), "18");
    assert_eq!(shown(&s, "D2"), UNKNOWN);
}

/// A block that may need the cells that it fills does not make the others circular.
#[test]
fn a_circle_that_is_in_doubt_stays_with_its_own_formula() {
    let mut s = session(&[
        ("B1", "=IFERROR(CUBEVALUE(\"Sales\",5),1)"),
        ("D1", "=SUM(C2:C3)"),
        ("G1", "=A1:A3+1"),
    ]);
    put(&mut s, "C1", "=SEQUENCE(B1+D1)");
    put(&mut s, "H1", "=SUM(G1:G3)");
    for edit in ["1", "2"] {
        put(&mut s, "K9", edit);
        assert_eq!(shown(&s, "C1"), UNKNOWN);
        assert_eq!(shown(&s, "D1"), UNKNOWN);
        assert_eq!(shown(&s, "H1"), "3");
    }
    put(&mut s, "B1", "1");
    assert_eq!((shown(&s, "C1"), shown(&s, "D1")), ("1".into(), "0".into()));
}

#[test]
fn an_ambiguous_number_keeps_the_xlsx_result_when_inputs_change() {
    for expression in [r#"=VALUE(A1)"#, r#"=A1+1"#, r#"=TEXT(A1,"0.0")"#] {
        let original = file(&[("A1", "1")], expression, CellValue::Number(42.5));
        let bytes = write_xlsx(original.workbook()).unwrap();
        let wb = parse_bytes(&bytes, Some("regional.xlsx"), &SecurityLimits::default()).unwrap();
        let mut s = EditSession::from_workbook(wb);
        put(
            &mut s,
            "A1",
            if expression.contains("TEXT") {
                "2"
            } else {
                "'1,5"
            },
        );
        assert_eq!(shown(&s, "E1"), "42.5", "{expression}");
    }
}
