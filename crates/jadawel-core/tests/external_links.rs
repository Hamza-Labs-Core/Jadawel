// SPDX-License-Identifier: MPL-2.0
//! Formulas with a link to another workbook, or to several sheets at once: the result that
//! Excel saved stays, on the screen and in the file.
use jadawel_core::{write_xlsx, EditSession};

mod cells;
mod package;
use cells::*;
use package::{Package, SALES};

/// A file with these cells in the row below the numbers, from A20 on.
fn file(cells: &str, names: &str) -> Package {
    let mut package = Package::new().before(
        SALES,
        "</sheetData>",
        &format!(r#"<row r="20">{cells}</row>"#),
    );
    if !names.is_empty() {
        package = package.after(
            "xl/workbook.xml",
            "</sheets>",
            &format!("<definedNames>{names}</definedNames>"),
        );
    }
    package
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("a.xlsx"), &Default::default()).unwrap()
}

fn saved(s: &EditSession) -> Vec<u8> {
    write_xlsx(s.workbook()).unwrap()
}

const FORMULAS: &[&str] = &[
    "[1]Data!$B$2",
    "[1]Data!$B$2*2+A1",
    "'[1]My data'!B2",
    "'[1]البيانات'!B2",
    "SUM([1]Data!$B$2:$B$40)",
    "SUM('[1]My data'!B2:B40,A1)",
    "SUM('[1]My data'!B:B)",
    "SUMIFS([1]Data!$B$2:$B$9,[1]Data!$A$2:$A$9,A1)",
    "COUNTIF([1]Data!$A$2:$A$9,A1)",
    "VLOOKUP(A1,[1]Data!$A$2:$C$9,3,FALSE)",
    "INDEX([1]Data!$A$2:$C$9,A1,2)",
    "MATCH(A1,'[1]My data'!A:A,0)",
    "SUMPRODUCT([1]Data!$A$2:$A$9*[1]Data!$B$2:$B$9)",
    "SUBTOTAL(9,[1]Data!$B$2:$B$9)",
    "IFERROR([1]Data!$B$2,0)",
    "IF(ISERROR([1]Data!$B$2),0,1)",
    "IF(ISNUMBER([1]Data!$B$2),5,6)",
    "COUNT([1]Data!$B$2:$B$9)",
    "ROWS([1]Data!$B$2:$B$9)",
    "ROW([1]Data!$B$2)",
    "COLUMNS('[1]My data'!B2:D2)",
    "[1]!Rate*A1",
    "Rate*A1",
    "SUM(Prices)",
    "INDEX(Prices,2)",
    // Several sheets at once.
    "SUM('Jan 1:Mar 3'!B2)",
    "SUM('Jan 1:Mar 3'!B2:C9)",
    "AVERAGE('Jan 1:Mar 3'!B2,A1)",
    "SUM(Quarter)",
];

const NAMES: &str = "<definedName name=\"Rate\">[1]Data!$B$1</definedName>\
    <definedName name=\"Prices\">'[1]My data'!$B$2:$B$9</definedName>\
    <definedName name=\"Quarter\">'Jan 1:Mar 3'!$B$2:$B$9</definedName>";

#[test]
fn the_result_of_the_file_stays_after_an_edit_and_in_the_saved_file() {
    for formula in FORMULAS {
        let cells = format!(
            r#"<c r="A20"><f>{formula}</f><v>1234.5</v></c><c r="B20"><f>A20*2</f><v>2469</v></c>"#
        );
        let mut s = open(&file(&cells, NAMES).bytes());
        for typed in ["7", "8"] {
            put(&mut s, "A1", typed);
            assert_eq!(shown(&s, "A20"), "1234.5", "{formula}");
            assert_eq!(shown(&s, "B20"), "2469", "{formula}");
        }
        let bytes = saved(&s);
        let sheet = Package::read(&bytes);
        let sheet = sheet.text(SALES);
        assert!(sheet.contains("<v>1234.5</v>"), "{formula}: {sheet}");
        assert!(!sheet.contains("#REF!"), "{formula}: {sheet}");
        let mut s = open(&bytes);
        put(&mut s, "A1", "9");
        assert_eq!(shown(&s, "A20"), "1234.5", "{formula}");
        assert_eq!(shown(&s, "A1"), "9", "{formula}");
    }
}

#[test]
fn texts_and_errors_of_the_file_stay_too() {
    let cells = r#"<c r="A20" t="str"><f>[1]Data!A1</f><v>Riyadh</v></c><c r="B20" t="e"><f>[1]Data!A2</f><v>#N/A</v></c><c r="C20" t="b"><f>[1]Data!A3</f><v>1</v></c>"#;
    let mut s = open(&file(cells, "").bytes());
    put(&mut s, "A1", "7");
    let found = ["A20", "B20", "C20"].map(|cell| shown(&s, cell));
    assert_eq!(found, ["Riyadh", "#N/A", "TRUE"]);
}

#[test]
fn each_cell_of_an_older_array_formula_stays() {
    let cells = r#"<c r="A20"><f t="array" ref="A20:C20">[1]Data!A1:C1*2</f><v>2</v></c><c r="B20"><v>4</v></c><c r="C20"><v>6</v></c>"#;
    let mut s = open(&file(cells, "").bytes());
    put(&mut s, "A1", "7");
    let found = ["A20", "B20", "C20"].map(|cell| shown(&s, cell));
    assert_eq!(found, ["2", "4", "6"]);
}

/// What does not need the link has a result like any other formula.
#[test]
fn a_formula_that_does_not_need_the_link_is_worked_out() {
    let cells = r#"<c r="A20"><f>IF(A1&gt;5,A1*2,[1]Data!A1)</f><v>3</v></c>"#;
    let mut s = open(&file(cells, "").bytes());
    put(&mut s, "A1", "7");
    assert_eq!(shown(&s, "A20"), "14");
}

#[test]
fn a_new_link_has_no_result_and_a_missing_sheet_is_still_an_error() {
    let mut s = session(&[("A1", "1")]);
    put(&mut s, "B1", "=[1]Data!A1+1");
    assert_eq!(shown(&s, "B1"), "#UNKNOWN!");
    put(&mut s, "B1", "=SUM('Jan 1:Mar 3'!A1)");
    assert_eq!(shown(&s, "B1"), "#UNKNOWN!");
    put(&mut s, "B1", "=Nowhere!A1+1");
    assert_eq!(shown(&s, "B1"), "#REF!");
}
