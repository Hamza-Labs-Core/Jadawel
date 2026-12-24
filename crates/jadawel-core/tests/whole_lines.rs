// SPDX-License-Identifier: MPL-2.0
//! Formulas with whole columns and rows, which older versions of Jadawel did not read and
//! left as they were in the file. Each one now has the result of Excel, or still keeps
//! the one of the file.
use jadawel_core::model::{Cell, CellValue, MergedRange, Workbook};
use jadawel_core::EditSession;

mod cells;
use cells::*;

const HELP: &str = "https://support.microsoft.com/en-us/office/";
const COLUMN: &str = "column-function-44e8c754-711c-4df3-9da4-47a55042554b";
const COLUMNS: &str = "columns-function-4e8e7b4e-e603-43e8-b177-956088fa48ca";
const ROW: &str = "row-function-3a63b74a-c4d0-4093-b49a-e76eb49a6d8d";
const ROWS: &str = "rows-function-b592593e-3fc2-47f2-bec1-bda493811597";
const VLOOKUP: &str = "vlookup-function-0bbc8083-26fe-4963-8ab8-93a18ad188a1";
const MATCH: &str = "match-function-e8dffd45-c762-47d6-bf89-533f4a37673a";
const INDEX: &str = "index-function-a5dcf0dd-996d-40a4-a822-b56b061328bd";
const XLOOKUP: &str = "xlookup-function-b7fd680e-6d10-43e6-84f9-88eae8bf5929";
const SUMIF: &str = "sumif-function-169b8c99-c05c-4483-a712-1697a653039b";
const SUMPRODUCT: &str = "sumproduct-function-16753e75-9f68-4874-94ac-4d2145a2fd2e";
const COUNTBLANK: &str = "countblank-function-6a92d772-675c-4bee-b346-24af6bd3ac22";
const ONE_CELL: &str = "implicit-intersection-operator-ce3be07b-0101-4450-a24e-c1c999be2b34";
const COUNTA: &str = "counta-function-7dc98875-d5c1-46f1-9a82-53f3219e2509";
const IF: &str = "if-function-69aed7c9-4e8a-4755-a9bc-aa8bbff73be2";
const CHOOSE: &str = "choose-function-fc5c184f-cb62-4ec7-a46e-38653b98f5bc";
const LET: &str = "let-function-34842dd8-b92b-4d3f-b325-b8b8f9908999";
const ARRAYS: &str =
    "guidelines-and-examples-of-array-formulas-7d94a64e-3ff3-4686-9372-ecfd5caa57c7";

/// The file's own result, which stays.
const KEPT: &str = "from the file";

const TABLE: &[(&str, &str, &str)] = &[
    // They ask where the cells are and not what is in them. Column L has the formulas.
    ("COLUMN(L:L)", "12", COLUMN),
    ("COLUMN(B:B)", "2", COLUMN),
    ("COLUMNS(K:M)", "3", COLUMNS),
    ("ROWS(L:L)", "1048576", ROWS),
    ("ROW(8:8)", "8", ROW),
    ("ROW(2:3)", "2", ROW),
    ("VLOOKUP(\"Date\",A:C,COLUMN(C:C),FALSE)", "20", VLOOKUP),
    ("SUM(ROW(A:A))", KEPT, ROW),
    ("SUM(COLUMN(A:C))", KEPT, COLUMN),
    // Exact matches.
    ("VLOOKUP(\"date\",A:C,3,FALSE)", "20", VLOOKUP),
    ("VLOOKUP(\"Fig ?ree\",A:C,2,FALSE)", "5", VLOOKUP),
    ("VLOOKUP(\"D*\",A:C,2,FALSE)", "4", VLOOKUP),
    ("VLOOKUP(\"Date\",A:C,0,FALSE)", "#VALUE!", VLOOKUP),
    ("VLOOKUP(\"Date\",A:C,4,FALSE)", "#REF!", VLOOKUP),
    ("VLOOKUP(NA(),A:C,2,FALSE)", "#N/A", VLOOKUP),
    ("VLOOKUP(H2,A:C,2,FALSE)", "#N/A", VLOOKUP),
    ("VLOOKUP(\"\",A:C,2,FALSE)", "#N/A", VLOOKUP),
    ("MATCH(\"date\",A:A,0)", "3", MATCH),
    ("MATCH(\"*ree\",A:A,0)", "5", MATCH),
    ("MATCH(0,B:B,0)", "4", MATCH),
    ("MATCH(0,C:C,0)", "#N/A", MATCH),
    ("MATCH(\"Date\",A:B,0)", "#N/A", MATCH),
    ("MATCH(\"Price\",1:1,0)", "3", MATCH),
    // The last of several equal ones, or the next one below.
    ("MATCH(2,D:D)", "3", MATCH),
    ("MATCH(4,D:D,1)", "3", MATCH),
    ("VLOOKUP(2,D:E,2)", "c", VLOOKUP),
    ("VLOOKUP(9,D:E,2,TRUE)", "d", VLOOKUP),
    ("VLOOKUP(0,D:E,2)", "#N/A", VLOOKUP),
    // What Excel finds in a list that is not sorted is not described.
    ("MATCH(8,G:G,1)", "3", MATCH),
    ("MATCH(4,G:G,1)", KEPT, MATCH),
    ("MATCH(6,G:G,-1)", KEPT, MATCH),
    ("INDEX(C:C,MATCH(\"Date\",A:A,0))", "20", INDEX),
    ("INDEX(A:C,3,3)", "20", INDEX),
    ("INDEX(3:3,2)", "4", INDEX),
    ("INDEX(C:C,4)", "0", INDEX),
    ("INDEX(C:C,H2)", "#N/A", INDEX),
    ("INDEX(A:C,3,4)", "#REF!", INDEX),
    ("INDEX(A:C,3)", KEPT, INDEX),
    ("INDEX(A:C,0,3)", KEPT, INDEX),
    // A row or column of zero, or none, is all of them.
    ("SUM(INDEX(A:C,0,3))", "60", INDEX),
    ("SUM(INDEX(A:C,,3))", "60", INDEX),
    ("SUM(INDEX(A1:C3,2,))", "13", INDEX),
    ("COUNTA(INDEX(A:C,0,3))", "4", INDEX),
    ("INDEX(B:B,MATCH(1,(A:A=\"Fig\")*(B:B>1),0))", KEPT, INDEX),
    ("XLOOKUP(\"Date\",A:A,C:C)", "20", XLOOKUP),
    ("XLOOKUP(\"D*\",A:A,C:C,\"none\")", "none", XLOOKUP),
    ("XLOOKUP(0,C:C,A:A,\"none\")", "none", XLOOKUP),
    ("XLOOKUP(J1,C2:C4,A2:A4,\"none\")", "0", XLOOKUP),
    ("XLOOKUP(\"Date\",A:A,B:C)", KEPT, XLOOKUP),
    ("XLOOKUP(\"D*\",A:A,C:C,\"none\",2)", "20", XLOOKUP),
    ("XLOOKUP(3,D:D,E:E,,-1)", "b", XLOOKUP),
    ("XLOOKUP(3,D:D,E:E,,1)", "d", XLOOKUP),
    ("XLOOKUP(2,D:D,E:E,,0,-1)", "c", XLOOKUP),
    ("SUM(XLOOKUP(\"Date\",A:A,B:C))", "24", XLOOKUP),
    // Where a search by halves looks first is not described.
    ("XLOOKUP(7,G:G,G:G,,0,2)", KEPT, XLOOKUP),
    ("SUMIF(A:A,\"Date\",B:B)", "4", SUMIF),
    ("SUMIF(A:A,\"Date\",H:H)", "1", SUMIF),
    ("SUMIF(A:A,\"Fig\",H:H)", "#N/A", SUMIF),
    ("SUMIF(A:A,\"<>x\",H:H)", "#N/A", SUMIF),
    ("SUMIF(A:A,A:A,B:B)", KEPT, SUMIF),
    ("COUNTBLANK(J:J)", "1048576", COUNTBLANK),
    // Row by row.
    ("SUMPRODUCT(B2:B1048576,C2:C1048576)", "260", SUMPRODUCT),
    ("SUMPRODUCT(D:D,G:G)", "21", SUMPRODUCT),
    ("SUMPRODUCT(D:D,G1:G6)", "#VALUE!", SUMPRODUCT),
    ("SUMPRODUCT((A:A=\"Fig\")*D:D)", "2", SUMPRODUCT),
    ("SUMPRODUCT(--(A:A=\"Fig\"),D:D)", "2", SUMPRODUCT),
    (
        "SUMPRODUCT(--ISNUMBER(MATCH(A:A,{\"Fig\",\"Date\"},0)),D:D)",
        "4",
        SUMPRODUCT,
    ),
    ("SUMPRODUCT((A:A=\"\")*1)", KEPT, SUMPRODUCT),
    ("SUMPRODUCT(IF(A1:A3=\"Fig\",D1:D3))", KEPT, SUMPRODUCT),
    ("SUMPRODUCT(LEN(A1:A3))", "11", SUMPRODUCT),
    ("SUM(SUMIF(A:A,{\"Fig\",\"Date\"},B:B))", "7", ARRAYS),
    ("SUM((A:A=\"Fig\")*D:D)", KEPT, ARRAYS),
    ("SUM(IF(A:A=\"Fig\",D:D))", KEPT, ARRAYS),
    ("MAX(LEN(A:A))", KEPT, ARRAYS),
    ("IFERROR(SUM(1/D:D),0)", KEPT, ARRAYS),
    ("SUM(fruits=\"Fig\")", KEPT, ARRAYS),
    ("COUNTA(fruits)", "4", ARRAYS),
    // One value: the cell of the same row or column. The formula is in column 12.
    ("1:1&\"\"", "L", ONE_CELL),
    ("fruits&\"!\"", "Fig!", ONE_CELL),
    // The same goes for any other range.
    ("C1:C3*2", "20", ONE_CELL),
    ("C3:C5*2", "#VALUE!", ONE_CELL),
    ("B1:C3*2", "#VALUE!", ONE_CELL),
    ("A5:L5&\"\"", "", ONE_CELL),
    ("SUM(IF(1,C2:C3,B2:B3))", KEPT, ARRAYS),
    ("SUMPRODUCT((A1:A3=\"Fig\")*D1:D3)", "2", SUMPRODUCT),
];

fn book() -> Workbook {
    let s = session(&[
        ("A1", "Item"),
        ("B1", "Sold"),
        ("C1", "Price"),
        ("A2", "Fig"),
        ("B2", "3"),
        ("C2", "10"),
        ("A3", "Date"),
        ("B3", "4"),
        ("C3", "20"),
        ("B4", "0"),
        ("A5", "Fig tree"),
        ("B5", "5"),
        ("C5", "30"),
        ("D1", "1"),
        ("D2", "2"),
        ("D3", "2"),
        ("D4", "5"),
        ("E1", "a"),
        ("E2", "b"),
        ("E3", "c"),
        ("E4", "d"),
        ("G1", "5"),
        ("G2", "1"),
        ("G3", "7"),
        ("H2", "#N/A"),
        ("H3", "1"),
        ("L1", "L"),
    ]);
    let mut wb = s.workbook().clone();
    let sheet = wb.sheets[0].name.clone();
    wb.defined_names
        .insert("fruits".into(), format!("'{sheet}'!$A:$A"));
    wb
}

/// What a formula of a file shows after something else was typed.
fn result(formula: &str, array: bool) -> String {
    let mut wb = book();
    // In row 2, away from the columns that are read.
    let (row, col) = (1, 11);
    wb.sheets[0].set_cell(
        row,
        col,
        Cell {
            value: CellValue::text(KEPT),
            formula: Some(formula.into()),
            array_range: array.then(|| MergedRange::clamped(row, col, row, col)),
            ..Cell::default()
        },
    );
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "R9", "1");
    let kept = shown(&s, "L2") == KEPT;
    assert_eq!(kept, s.recalc_report().unsupported_cells == 1, "{formula}");
    shown(&s, "L2")
}

#[test]
fn results_are_those_of_excel_or_of_the_file() {
    let mut wrong = Vec::new();
    for (formula, expected, source) in TABLE {
        let found = result(formula, false);
        if found != *expected {
            wrong.push(format!(
                "{formula}: {found}, not {expected} ({HELP}{source})"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// With Ctrl+Shift+Enter in the file, or typed into a workbook now, a formula works with all
/// of the cells one by one.
const BLOCKS: &[(&str, &str, &str)] = &[
    ("SUM(D:D)", "10", ARRAYS),
    ("SUM((A:A=\"Fig\")*D:D)", "2", ARRAYS),
    ("SUM(IF(A:A=\"Fig\",D:D))", "2", ARRAYS),
    ("SUM((fruits=\"Fig\")*D:D)", "2", ARRAYS),
    ("MAX(LEN(A:A))", "8", ARRAYS),
    ("MAX((A:A<>\"\")*ROW(A:A))", "5", ARRAYS),
    ("INDEX(B:B,MATCH(1,(A:A=\"Fig\")*(B:B>1),0))", "3", ARRAYS),
    // A blank cell is a zero once something was worked out with it, and none is lost.
    ("MIN(IF(E1:E5<>\"x\",D1:D5))", "0", ARRAYS),
    ("AVERAGE(IF(D1:D3>1,D1:D3))", "2", ARRAYS),
    ("COUNT(IF(D:D>1,D:D))", "3", ARRAYS),
    // Text and TRUE do not count in a block.
    ("SUM(D1:D3>1)", "0", ARRAYS),
    ("SUM(--(D1:D3>1))", "2", ARRAYS),
    // Braces, and results that are put next to each other.
    ("SUM({1,2,3}*{1;10})", "66", ARRAYS),
    ("VLOOKUP(\"b\",{\"a\",1;\"b\",2},2,FALSE)", "2", VLOOKUP),
    ("VLOOKUP(4,CHOOSE({1,2},B:B,A:A),2,FALSE)", "Date", CHOOSE),
    (
        "VLOOKUP(\"Date\",IF({1,0},A1:A5,D1:D5),2,FALSE)",
        "2",
        VLOOKUP,
    ),
    ("MATCH(4,{1,3,5})", "2", MATCH),
    ("SUM(VLOOKUP(\"Date\",A:C,{2,3},FALSE))", "24", VLOOKUP),
    // An argument that is left out.
    ("IF(D1>0,,5)", "0", IF),
    ("IF(D1>5,1,)", "0", IF),
    ("CHOOSE(1,,2)", "0", CHOOSE),
    ("MATCH(4,B:B,)", "3", MATCH),
    ("SUM(1,,2)", "3", ARRAYS),
    // As in the file: whether these count what is not there is not described.
    ("AVERAGE(1,,2)", KEPT, ARRAYS),
    ("SUM((A:A=\"\")*1)", KEPT, ARRAYS),
    ("SUM(ROW(A:A))", KEPT, ROW),
    ("MIN(IF(A:A=\"\",ROW(A:A)))", KEPT, ARRAYS),
    ("ROUND(INDEX(ROW(A:A),5000),0)", KEPT, ARRAYS),
    ("IFERROR(ROUND(INDEX(ROW(A:A),5000),0),0)", KEPT, ARRAYS),
    ("POWER(INDEX(ROW(A:A),5000),2)", KEPT, ARRAYS),
    ("INDEX(ROW(A:A),5000)+1", KEPT, ARRAYS),
    ("IF(INDEX(ROW(A:A),5000)>3,1,2)", KEPT, ARRAYS),
    ("CHOOSE(INDEX(ROW(A:A),5000),1,2)", KEPT, CHOOSE),
    ("MAX(INDEX(ROW(A:A),{2;5000}))", KEPT, ARRAYS),
    ("MAX(IF(D1:D4>2,D1:D4,INDEX(ROW(A:A),5000)))", KEPT, ARRAYS),
    ("MAX(INDEX(ROW(A:A),5000),1)", KEPT, ARRAYS),
    ("LEN(INDEX(ROW(A:A),5000))", KEPT, ARRAYS),
    ("SUM(SEQUENCE(INDEX(ROW(A:A),5000)))", KEPT, ARRAYS),
    ("IF(D1>0,7,INDEX(ROW(A:A),5000))", "7", IF),
    ("ROUND(INDEX(ROW(A:A),2)/3,1)", "0.7", ARRAYS),
    // This is too large in every row.
    ("POWER(10,400)", "#NUM!", ARRAYS),
    ("SUM(ROW(D1:D4))", "10", ROW),
    ("COUNTA(IF(D1:D5>0,D1:D5,E1:E5))", "5", COUNTA),
    ("ROWS(IF(A:A=\"\",1))", "1048576", ROWS),
    ("LET(x,D1:D4,SUM(x)/COUNT(x))", "2.5", LET),
    ("LET(x,A:A,y,D:D,SUM((x=\"Fig\")*y))", "2", LET),
];

#[test]
fn an_array_formula_in_a_file_works_with_all_of_the_cells() {
    let mut wrong = Vec::new();
    for (formula, expected, source) in BLOCKS {
        let found = result(formula, true);
        if found != *expected {
            wrong.push(format!(
                "{formula}: {found}, not {expected} ({HELP}{source})"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // The first of several results.
    for formula in ["A:A&\"\"", "fruits&\"\""] {
        assert_eq!(result(formula, true), "Item", "{formula}");
    }
}

#[test]
fn a_formula_that_is_typed_works_with_all_of_the_cells() {
    let mut wrong = Vec::new();
    for (formula, expected, source) in BLOCKS {
        if *expected == KEPT {
            continue;
        }
        let mut s = EditSession::from_workbook(book());
        put(&mut s, "L9", &format!("={formula}"));
        let found = shown(&s, "L9");
        if found != *expected || s.recalc_report().unsupported_cells != 0 {
            wrong.push(format!(
                "{formula}: {found}, not {expected} ({HELP}{source})"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn whole_columns_inside_a_total_are_read_whole() {
    let mut s = session(&[
        ("A1", "x"),
        ("B1", "1"),
        ("A2", "y"),
        ("B2", "10"),
        ("A3", "x"),
        ("B3", "100"),
    ]);
    for (cell, input, expected) in [
        ("E1", "=SUMPRODUCT((A:A=\"x\")*B:B)", "101"),
        ("E2", "=SUM((A:A=\"x\")*B:B)", "101"),
        ("E3", "=SUM(IF(A:A=\"x\",B:B))", "101"),
        ("E4", "=INDEX(B:B,MATCH(1,(A:A=\"x\")*(B:B>5),0))", "100"),
    ] {
        put(&mut s, cell, input);
        assert_eq!(shown(&s, cell), expected, "{input}");
    }
}

/// A formula in a column can ask where the column is, and read one cell of it.
#[test]
fn only_what_is_read_makes_a_circle() {
    let mut s = session(&[("A1", "7"), ("B1", "=A:A*2"), ("A9", "=B1+1")]);
    assert_eq!(
        (shown(&s, "B1"), shown(&s, "A9")),
        ("14".into(), "15".into())
    );
    for (cell, input, expected) in [
        ("B5", "=COLUMN(B:B)", "2"),
        ("B6", "=ROWS(B:B)", "1048576"),
        ("B7", "=COLUMNS(A:C)", "3"),
        ("B8", "=ROW(8:8)", "8"),
        ("B9", "=VLOOKUP(7,A1:A3,COLUMN(A:A),FALSE)", "7"),
        ("B10", "=ROW(B10)", "10"),
    ] {
        put(&mut s, cell, input);
        assert_eq!(shown(&s, cell), expected, "{input}");
    }
    assert_eq!(s.recalc_report().circular_cells, 0);
}
