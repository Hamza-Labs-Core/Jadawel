// SPDX-License-Identifier: MPL-2.0
//! Formulas with whole columns and rows, which older versions of Jadawel did not read and
//! left as they were in the file. Each one now has the result of Excel, or still keeps
//! the one of the file.
use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::model::{Cell, CellError, CellValue, MergedRange, Workbook};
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
const COUNTIF: &str = "countif-function-e0de10c6-f885-4e71-abb4-1f464816df34";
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
    // Nothing in a cell changes these two, so the result of the file is never out of date.
    // An older Excel only took the first number here. See `BLOCKS` for all of them.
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
    // A whole row or column in a file without a mark for more cells: Excel shows
    // `=@INDEX(A:C,3)`, the cell of the row or column of the formula.
    ("INDEX(A:C,3)", "#VALUE!", ONE_CELL),
    ("INDEX(A:C,0,3)", "10", ONE_CELL),
    ("INDEX(A:C,,3)*2", "20", ONE_CELL),
    ("INDEX(goods,0,3)", "10", ONE_CELL),
    ("INDEX(1:1,0)", "L", ONE_CELL),
    ("SINGLE(INDEX(A:C,0,2))", "3", ONE_CELL),
    // On its way to one value it is that cell as well.
    ("LEN(INDEX(A:C,3))", "#VALUE!", ONE_CELL),
    ("LEN(INDEX(goods,3))", "#VALUE!", ONE_CELL),
    ("LEN(XLOOKUP(\"Date\",A:A,B:C))", "#VALUE!", ONE_CELL),
    ("LEN(INDEX(A:C,0,3))", "2", ONE_CELL),
    ("IFERROR(INDEX(A:C,3),\"none\")", "none", ONE_CELL),
    ("COLUMN(INDEX(A:C,3))", "1", COLUMN),
    // A total takes all of them, and only an array formula works with each one.
    ("SUM(INDEX(A:C,3)*2)", KEPT, ARRAYS),
    // A row or column of zero, or none, is all of them.
    ("SUM(INDEX(A:C,0,3))", "60", INDEX),
    ("SUM(INDEX(A:C,,3))", "60", INDEX),
    ("SUM(INDEX(A:C,3))", "24", INDEX),
    ("SUM(INDEX(goods,3))", "24", INDEX),
    ("SUMPRODUCT(INDEX(A:C,0,2),INDEX(A:C,0,3))", "260", INDEX),
    ("SUM(INDEX(A1:C3,2,))", "13", INDEX),
    ("COUNTA(INDEX(A:C,0,3))", "4", INDEX),
    ("INDEX(B:B,MATCH(1,(A:A=\"Fig\")*(B:B>1),0))", KEPT, INDEX),
    ("XLOOKUP(\"Date\",A:A,C:C)", "20", XLOOKUP),
    ("XLOOKUP(\"D*\",A:A,C:C,\"none\")", "none", XLOOKUP),
    ("XLOOKUP(0,C:C,A:A,\"none\")", "none", XLOOKUP),
    ("XLOOKUP(J1,C2:C4,A2:A4,\"none\")", "0", XLOOKUP),
    ("XLOOKUP(\"Date\",A:A,B:C)", "#VALUE!", ONE_CELL),
    ("XLOOKUP(\"Kiwi\",A:A,B:C,\"none\")", "none", XLOOKUP),
    ("XLOOKUP(\"D*\",A:A,C:C,\"none\",2)", "20", XLOOKUP),
    ("XLOOKUP(3,D:D,E:E,,-1)", "b", XLOOKUP),
    ("XLOOKUP(3,D:D,E:E,,1)", "d", XLOOKUP),
    ("XLOOKUP(2,D:D,E:E,,0,-1)", "c", XLOOKUP),
    ("SUM(XLOOKUP(\"Date\",A:A,B:C))", "24", XLOOKUP),
    // By halves, in a list that is in order.
    ("XLOOKUP(5,D:D,E:E,,0,2)", "d", XLOOKUP),
    ("XLOOKUP(3,D:D,E:E,,1,2)", "d", XLOOKUP),
    ("XLOOKUP(9,D:D,E:E,\"none\",0,2)", "none", XLOOKUP),
    ("SUM(XLOOKUP(\"d\",E:E,C:D,,0,2))", "5", XLOOKUP),
    // Which one of two equal ones it meets, and where it looks first in a list that is not
    // in order, is not described: "invalid results will be returned".
    ("XLOOKUP(2,D:D,E:E,,0,2)", KEPT, XLOOKUP),
    ("XLOOKUP(7,G:G,G:G,,0,2)", KEPT, XLOOKUP),
    // Nor what it does with a header, a gap or a value of another kind.
    ("XLOOKUP(4,B:B,A:A,,0,2)", KEPT, XLOOKUP),
    ("XMATCH(1,H:H,0,2)", KEPT, XLOOKUP),
    ("XMATCH(\"Fig\",A:A,0,2)", KEPT, XLOOKUP),
    ("SUMIF(A:A,\"Date\",B:B)", "4", SUMIF),
    ("SUMIF(A:A,\"Date\",H:H)", "1", SUMIF),
    ("SUMIF(A:A,\"Fig\",H:H)", "#N/A", SUMIF),
    ("SUMIF(A:A,\"<>x\",H:H)", "#N/A", SUMIF),
    // The condition is the cell in the row of the formula, `Fig`.
    ("SUMIF(A:A,A:A,B:B)", "3", SUMIF),
    ("SUMIF(A:A,fruits,B:B)/2", "1.5", SUMIF),
    ("COUNTIF(A:A,A:A)", "1", COUNTIF),
    ("SUMIFS(B:B,A:A,A:A)", "3", SUMIF),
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
    wb.defined_names
        .insert("goods".into(), format!("'{sheet}'!$A:$C"));
    wb
}

/// A formula of a file in L2, after something else was typed.
fn opened(formula: &str, array: bool) -> EditSession {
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
    s
}

/// What that formula shows.
fn result(formula: &str, array: bool) -> String {
    shown(&opened(formula, array), "L2")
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
    // The numbers of all rows, 549,756,338,176 together, without a list of them.
    ("SUM(ROW(A:A))", "5.49756E+11", ROW),
    ("SUM(ROW(2:4),1)", "10", ROW),
    ("SUM(COLUMN(1:1))", "134225920", COLUMN),
    ("MAX(ROW(A:A))", "1048576", ROW),
    ("MIN(ROW(A:A))", "1", ROW),
    ("SUM(INDEX(A:C,3))", "24", INDEX),
    ("SUM(XLOOKUP(\"Date\",A:A,B:C,,0))", "24", XLOOKUP),
    // One total for each cell of the column.
    ("SUM(SUMIF(A:A,A:A,B:B))", "12", SUMIF),
    ("MIN(IF(A:A=\"\",ROW(A:A)))", KEPT, ARRAYS),
    // The number of a row after the data is known as well.
    ("ROUND(INDEX(ROW(A:A),5000),0)", "5000", ARRAYS),
    ("IFERROR(ROUND(INDEX(ROW(A:A),5000),0),0)", "5000", ARRAYS),
    ("POWER(INDEX(ROW(A:A),5000),2)", "25000000", ARRAYS),
    ("INDEX(ROW(A:A),5000)+1", "5001", ARRAYS),
    ("IF(INDEX(ROW(A:A),5000)>3,1,2)", "1", ARRAYS),
    ("CHOOSE(INDEX(ROW(A:A),5000),1,2)", "#VALUE!", CHOOSE),
    ("MAX(INDEX(ROW(A:A),{2;5000}))", "5000", ARRAYS),
    (
        "MAX(IF(D1:D4>2,D1:D4,INDEX(ROW(A:A),5000)))",
        "5000",
        ARRAYS,
    ),
    ("MAX(INDEX(ROW(A:A),5000),1)", "5000", ARRAYS),
    ("LEN(INDEX(ROW(A:A),5000))", "4", ARRAYS),
    ("SUM(SEQUENCE(INDEX(ROW(A:A),5000)))", "12502500", ARRAYS),
    // What was worked out with the numbers is only kept as far as the data goes.
    ("ROUND(INDEX(MOD(ROW(A:A),999999),5000),0)", KEPT, ARRAYS),
    (
        "IFERROR(ROUND(INDEX(MOD(ROW(A:A),999999),5000),0),0)",
        KEPT,
        ARRAYS,
    ),
    ("POWER(INDEX(MOD(ROW(A:A),999999),5000),2)", KEPT, ARRAYS),
    ("INDEX(MOD(ROW(A:A),999999),5000)+1", KEPT, ARRAYS),
    ("IF(INDEX(MOD(ROW(A:A),999999),5000)>3,1,2)", KEPT, ARRAYS),
    ("CHOOSE(INDEX(MOD(ROW(A:A),999999),5000),1,2)", KEPT, CHOOSE),
    ("MAX(INDEX(MOD(ROW(A:A),999999),{2;5000}))", KEPT, ARRAYS),
    (
        "MAX(IF(D1:D4>2,D1:D4,INDEX(MOD(ROW(A:A),999999),5000)))",
        KEPT,
        ARRAYS,
    ),
    ("MAX(INDEX(MOD(ROW(A:A),999999),5000),1)", KEPT, ARRAYS),
    ("LEN(INDEX(MOD(ROW(A:A),999999),5000))", KEPT, ARRAYS),
    (
        "SUM(SEQUENCE(INDEX(MOD(ROW(A:A),999999),5000)))",
        KEPT,
        ARRAYS,
    ),
    ("IF(D1>0,7,INDEX(ROW(A:A),5000))", "7", IF),
    // The part that is not chosen is not looked at, so it does not matter that it is not known.
    ("IF(D1>0,7,INDEX(MOD(ROW(A:A),999999),5000))", "7", IF),
    ("ROUND(INDEX(ROW(A:A),2)/3,1)", "0.7", ARRAYS),
    // This is too large in every row.
    ("POWER(10,400)", "#NUM!", ARRAYS),
    ("SUM(ROW(D1:D4))", "10", ROW),
    ("COUNTA(IF(D1:D5>0,D1:D5,E1:E5))", "5", COUNTA),
    ("ROWS(IF(A:A=\"\",1))", "1048576", ROWS),
    ("LET(x,D1:D4,SUM(x)/COUNT(x))", "2.5", LET),
    ("LET(x,A:A,y,D:D,SUM((x=\"Fig\")*y))", "2", LET),
    ("SUM(LEN(INDEX(A:C,3)))", "7", ARRAYS),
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

#[test]
fn all_row_numbers_are_added_up_exactly() {
    let mut s = EditSession::from_workbook(book());
    put(&mut s, "L9", "=SUM(ROW(A:A))");
    assert_eq!(value(&s, "L9"), CellValue::Number(549_756_338_176.));
    assert_eq!(s.recalc_report().unsupported_cells, 0);
}

/// The result of the file does not stay when a cell that it was made from changes.
#[test]
fn a_formula_of_a_file_follows_the_cells_that_it_reads() {
    for (formula, before, cell, input, after) in [
        ("INDEX(A:C,0,3)", "10", "C2", "11", "11"),
        ("SUM(INDEX(A:C,3))", "24", "C3", "30", "34"),
        ("SUM(INDEX(A:C,0,3))", "60", "C9", "5", "65"),
        ("SUM(XLOOKUP(\"Date\",A:A,B:C))", "24", "B3", "5", "25"),
        ("XLOOKUP(5,D:D,E:E,,0,2)", "d", "E4", "x", "x"),
        ("XLOOKUP(5,D:D,E:E,\"none\",0,2)", "d", "D4", "6", "none"),
        ("SUMIF(A:A,A:A,B:B)", "3", "B2", "8", "8"),
        ("SUMIF(A:A,A:A,B:B)", "3", "A2", "Date", "7"),
        ("SUMIF(A:A,A:A,B:B)", "3", "A9", "Fig", "3"),
        ("COUNTIF(A:A,A:A)", "1", "A9", "Fig", "2"),
    ] {
        let mut s = opened(formula, false);
        assert_eq!(shown(&s, "L2"), before, "{formula}");
        put(&mut s, cell, input);
        assert_eq!(shown(&s, "L2"), after, "{formula} after {cell}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
        assert!(s.undo());
        assert_eq!(shown(&s, "L2"), before, "{formula} after undo");
    }
}

/// The three cells from `cell` on.
fn three(s: &EditSession, cell: &str) -> [String; 3] {
    let start = at(cell);
    [0, 1, 2].map(|more| {
        let book = s.workbook();
        book.sheets[0].formatted_cell_text(start.start_row, start.start_col + more, book)
    })
}

#[test]
fn typed_rows_of_whole_columns_fill_their_cells_and_stay_live() {
    let mut s = EditSession::from_workbook(book());
    let typed = [
        ("N20", "=XLOOKUP(\"Date\",A:A,B:C)", ["4", "20", ""]),
        ("N21", "=XLOOKUP(\"d\",E:E,B:D,,0,2)", ["0", "0", "5"]),
        ("N22", "=INDEX(A:C,3)", ["Date", "4", "20"]),
        ("N23", "=INDEX(goods,3)", ["Date", "4", "20"]),
        ("N24", "=INDEX(A:C,3,0)", ["Date", "4", "20"]),
        (
            "N25",
            "=XLOOKUP(\"Date\",fruits,goods)",
            ["Date", "4", "20"],
        ),
        ("N26", "=INDEX(A:C,3)&\"!\"", ["Date!", "4!", "20!"]),
    ];
    for (cell, input, expected) in typed {
        put(&mut s, cell, input);
        assert_eq!(three(&s, cell), expected, "{input}");
    }
    // What is worked out from the cells that were filled.
    put(&mut s, "R20", "=SUM(N20#)");
    put(&mut s, "R22", "=SUM(N22#)+O23");
    // As in Excel, a whole column has no place below the first row.
    put(&mut s, "N30", "=INDEX(A:C,0,3)");
    assert_eq!(shown(&s, "N30"), "#SPILL!");
    put(&mut s, "N30", "");
    assert_eq!(s.recalc_report().unsupported_cells, 0);

    put(&mut s, "C3", "21");
    let check = |s: &EditSession| {
        assert_eq!(three(s, "N20"), ["4", "21", ""]);
        for cell in ["N22", "N23", "N24", "N25"] {
            assert_eq!(three(s, cell), ["Date", "4", "21"], "{cell}");
        }
        assert_eq!(three(s, "N26"), ["Date!", "4!", "21!"]);
        assert_eq!(
            (shown(s, "R20"), shown(s, "R22")),
            ("25".into(), "29".into())
        );
        assert_eq!(s.recalc_report().unsupported_cells, 0);
        // No cell was made for the million blank ones.
        assert!(s.workbook().sheets[0].cells.len() < 100);
    };
    check(&s);
    // The saved file has the same results, and they still follow the cells.
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    put(&mut again, "C3", "50");
    assert_eq!(three(&again, "N22"), ["Date", "4", "50"]);
    put(&mut again, "C3", "21");
    check(&again);
}

#[test]
fn a_search_by_halves_reads_whole_columns_as_far_as_they_are_used() {
    let mut s = session(&[
        ("A1", "10"),
        ("B1", "a"),
        ("C1", "1"),
        ("A2", "20"),
        ("B2", "b"),
        ("C2", "2"),
        ("A3", "30"),
        ("B3", "c"),
        ("C3", "3"),
        ("A4", "40"),
        ("B4", "d"),
        ("C4", "4"),
        // From large to small.
        ("E1", "9"),
        ("F1", "nine"),
        ("E2", "5"),
        ("F2", "five"),
        ("E3", "1"),
        ("F3", "one"),
    ]);
    for (cell, input, expected) in [
        ("J1", "=XLOOKUP(30,A:A,B:C,,0,2)", ["c", "3", ""]),
        ("J2", "=XLOOKUP(25,A:A,B:C,,-1,2)", ["b", "2", ""]),
        ("J3", "=XLOOKUP(25,A:A,B:C,,1,2)", ["c", "3", ""]),
        ("J4", "=XLOOKUP(25,A:A,B:C,\"none\",0,2)", ["none", "", ""]),
        ("J5", "=XLOOKUP(5,E:E,F:F,,0,-2)", ["five", "", ""]),
        ("J6", "=XLOOKUP(6,E:E,F:F,,1,-2)", ["nine", "", ""]),
        ("J7", "=XLOOKUP(6,E:E,F:F,,-1,-2)", ["five", "", ""]),
        ("J8", "=XMATCH(30,A:A,0,2)", ["3", "", ""]),
        ("J9", "=XLOOKUP(\"3*\",A:A,B:C,,2,2)", ["#VALUE!", "", ""]),
    ] {
        put(&mut s, cell, input);
        assert_eq!(three(&s, cell), expected, "{input}");
    }
    assert_eq!(s.recalc_report().unsupported_cells, 0);
    put(&mut s, "B3", "new");
    assert_eq!(three(&s, "J1"), ["new", "3", ""]);
    // Two equal ones matter only to a search that ends there.
    put(&mut s, "A2", "10");
    assert_eq!(three(&s, "J1"), ["new", "3", ""]);
    // In a list that is not in order there is no result that is known. A typed formula has
    // none of a file to keep, and what it filled is gone.
    put(&mut s, "A3", "99");
    for cell in ["J1", "J2", "J3", "J4", "J8"] {
        assert_eq!(three(&s, cell), ["#UNKNOWN!", "", ""], "{cell}");
    }
    assert_eq!(three(&s, "J5"), ["five", "", ""]);
    assert_eq!(three(&s, "J6"), ["nine", "", ""]);
    assert_eq!(three(&s, "J7"), ["five", "", ""]);
    // Each of these has no result, and no other cell. None keeps an old one.
    let report = s.recalc_report();
    let without: Vec<_> = report.unsupported_coords.iter().copied().collect();
    assert_eq!(without, [0, 1, 2, 3, 7].map(|row| (0, row, 9)));
    assert_eq!(report.unsupported_cells, 5);
    assert!(report.old_results.is_empty(), "{:?}", report.old_results);
    put(&mut s, "A3", "30");
    assert_eq!(three(&s, "J1"), ["new", "3", ""]);
    // In order and without equal ones all of them have a result again.
    put(&mut s, "A2", "20");
    for (cell, expected) in [
        ("J1", ["new", "3", ""]),
        ("J2", ["b", "2", ""]),
        ("J3", ["new", "3", ""]),
        ("J4", ["none", "", ""]),
        ("J8", ["3", "", ""]),
    ] {
        assert_eq!(three(&s, cell), expected, "{cell}");
    }
    assert_eq!(s.recalc_report().unsupported_cells, 0);
}

/// A workbook with a list in column A, and three searches in it that a file has results for.
fn searched(list: &[&str]) -> EditSession {
    let mut wb = session(&[("B1", "x"), ("C1", "1")]).workbook().clone();
    for (row, input) in list.iter().enumerate() {
        let value = match (input.parse::<f64>(), *input) {
            (_, "") => continue,
            (Ok(number), _) => CellValue::Number(number),
            (_, "#N/A") => CellValue::Error(CellError::Na),
            (_, "TRUE") => CellValue::Bool(true),
            (_, text) => CellValue::text(text),
        };
        let cell = Cell {
            value,
            ..Cell::default()
        };
        wb.sheets[0].set_cell(row as u32, 0, cell);
    }
    for (row, formula, cells) in [
        (0, "XMATCH(30,A:A,0,2)", 1),
        (1, "SUM(XLOOKUP(30,A:A,B:C,,0,2))", 1),
        (2, "XLOOKUP(30,A:A,B:C,,0,2)", 2),
    ] {
        for more in 0..cells {
            let cell = Cell {
                value: CellValue::text(KEPT),
                formula: (more == 0).then(|| formula.into()),
                array_range: (more == 0 && cells > 1)
                    .then(|| MergedRange::clamped(row, 9, row, 9 + cells - 1)),
                ..Cell::default()
            };
            wb.sheets[0].set_cell(row, 9 + more, cell);
        }
    }
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "R9", "1");
    s
}

/// What `search_mode` 2 needs is a list of one kind, in order and without a gap.
#[test]
fn a_search_by_halves_in_another_list_keeps_the_results_of_the_file() {
    for list in [
        &["10", "30", "20"][..],
        &["Id", "10", "20", "30"],
        &["", "10", "20", "30"],
        &["10", "", "20", "30"],
        &["10", "x", "20", "30"],
        &["10", "TRUE", "20", "30"],
        &["10", "#N/A", "20", "30"],
        &["10", "20", "30", "Total"],
        &["10", "20", "30", "30"],
    ] {
        let mut s = searched(list);
        let kept = |s: &EditSession| {
            for cell in ["J1", "J2", "J3", "K3"] {
                assert_eq!(shown(s, cell), KEPT, "{list:?} {cell}");
            }
            assert!(s.recalc_report().unsupported_cells > 0, "{list:?}");
        };
        // Nothing that they read has changed, so the results of the file are still right.
        for edit in ["2", "3"] {
            kept(&s);
            let old = s.workbook().old_results();
            assert!(old.is_empty(), "{list:?}: {old:?}");
            put(&mut s, "R9", edit);
        }
        // One more value after a gap, and the message says which cells have old results.
        put(&mut s, "A8", "1");
        kept(&s);
        let old = s.workbook().old_results();
        for place in [(0, 0, 9), (0, 1, 9), (0, 2, 9), (0, 2, 10)] {
            assert!(old.contains_key(&place), "{list:?} {place:?}: {old:?}");
        }

        // One that is typed has no result to keep.
        put(&mut s, "M1", "=XMATCH(30,A:A,0,2)");
        assert_eq!(shown(&s, "M1"), "#UNKNOWN!", "{list:?}");
    }
    let s = searched(&["10", "20", "30", "40"]);
    assert_eq!(shown(&s, "J1"), "3");
    assert_eq!(s.recalc_report().unsupported_cells, 0);
}

/// One cell far down does not make a list of 300,000 out of a column.
fn far() -> EditSession {
    let mut s = EditSession::from_workbook(book());
    s.add_sheet("Far", false).unwrap();
    for (row, input) in [(0, "2"), (2, "10")] {
        s.set_cell_input(1, row, 0, input).unwrap();
    }
    for cell in ["A300000", "Z300000"] {
        put(&mut s, cell, "7");
    }
    s.set_cell_input(1, 299_999, 0, "3").unwrap();
    s
}

#[test]
fn a_cell_far_down_does_not_stop_whole_columns() {
    let mut s = far();
    for (cell, input, expected) in [
        ("N1", "=XLOOKUP(\"Date\",A:A,C:C)", "20"),
        ("N2", "=XLOOKUP(7,A:A,Z:Z)", "7"),
        ("N3", "=XLOOKUP(7,A:A,Z:Z,,0,-1)", "7"),
        ("N4", "=XLOOKUP(\"Kiwi\",A:A,C:C,\"none\")", "none"),
        ("N5", "=XMATCH(\"Date\",A:A)", "3"),
        ("N6", "=XMATCH(7,A:A,0,-1)", "300000"),
        ("N7", "=XMATCH(5,D:D,0,2)", "4"),
        ("N8", "=MATCH(\"Date\",A:A,0)", "3"),
        ("N9", "=MATCH(7,A:A,0)", "300000"),
        ("N10", "=VLOOKUP(\"Date\",A:C,3,FALSE)", "20"),
        ("N11", "=VLOOKUP(7,A:C,1,FALSE)", "7"),
        ("N12", "=INDEX(A:C,3,3)", "20"),
        ("N13", "=SUM(INDEX(A:C,0,3))", "60"),
        // The cell of C:C in the row of the formula is blank.
        ("N14", "=SINGLE(INDEX(A:C,0,3))", "0"),
        ("N15", "=SUMPRODUCT(D:D,G:G)", "21"),
        ("N16", "=SUMPRODUCT(A:A,Z:Z)", "49"),
        ("N17", "=SUM((D:D>1)*G:G)", "8"),
        ("N18", "=MAX((D:D<>\"\")*ROW(D1:D1048576))", "4"),
        ("N19", "=ROWS(INDEX(A:C,0,3))", "1048576"),
        ("N20", "=LOOKUP(5,D:D,E:E)", "d"),
        // What is looked for is blank: the first blank cell, or the last one.
        ("N21", "=XMATCH(J1,A:A)", "4"),
        ("N22", "=XMATCH(J1,A:A,0,-1)", "1048576"),
        ("N23", "=SUM(OFFSET(INDEX(A:C,0,3),0,-1))", "12"),
        // More cells than a list may have, and only four that are not blank.
        ("N24", "=SUMPRODUCT(A1:A300000,Z1:Z300000)", "49"),
        ("N25", "=SUM((D1:D5>1)*ROW(D1:D5))", "9"),
    ] {
        put(&mut s, cell, input);
        assert_eq!(shown(&s, cell), expected, "{input}");
    }
    assert_eq!(s.recalc_report().unsupported_cells, 0);

    // The numbers of the rows go on up to the last row of all, which has a value.
    put(&mut s, "Z1048576", "7");
    for (cell, input, expected) in [
        ("O1", "=MAX((D:D<>\"\")*ROW(D:D))", "4"),
        ("O2", "=SUM((D:D>1)*ROW(D:D))", "9"),
        ("O3", "=SUMPRODUCT((D:D>1)*ROW(D:D))", "9"),
        ("O4", "=XMATCH(7,Z:Z,0,-1)", "1048576"),
    ] {
        put(&mut s, cell, input);
        assert_eq!(shown(&s, cell), expected, "{input}");
    }
    assert_eq!(s.recalc_report().unsupported_cells, 0);
}

/// What an array formula of a file shows if a list may only have so many values.
fn limited(wb: &Workbook, formula: &str, max_range_elements: usize) -> String {
    let mut wb = wb.clone();
    let (row, col) = (8, 13);
    let cell = Cell {
        value: CellValue::text(KEPT),
        formula: Some(formula.into()),
        array_range: Some(MergedRange::clamped(row, col, row, col)),
        ..Cell::default()
    };
    wb.sheets[0].set_cell(row, col, cell);
    let limits = EvalLimits {
        max_range_elements,
        ..EvalLimits::default()
    };
    let report = recalculate_workbook(&mut wb, &limits).unwrap();
    let text = wb.sheets[0].formatted_cell_text(row, col, &wb);
    assert_eq!(report.unsupported_cells > 0, text == KEPT, "{formula}");
    text
}

#[test]
fn a_limit_counts_all_that_a_function_would_make() {
    let mut s = with_two();
    put(&mut s, "Z1048576", "7");
    let wb = s.workbook();
    for (formula, max, expected) in [
        // The numbers of the rows are kept as far as there is room.
        ("SUM((D:D>1)*ROW(D:D))", 100, "9"),
        ("MAX((D:D<>\"\")*ROW(D:D))", 7, "4"),
        // One of them is one value, wherever it is.
        ("INDEX(ROW(A:A),5000)", 7, "5000"),
        ("SUM(INDEX(ROW(A:A),{2;5000}))", 7, "5002"),
        // Eleven rows of three columns.
        ("SUM(FILTER(A:C,Two!A:A>0))", 40, "72"),
        ("SUM(FILTER(A:C,Two!A:A>0))", 30, KEPT),
        // The keys count as well as what is sorted.
        ("INDEX(SORTBY(SEQUENCE(40),SEQUENCE(40)),1)", 100, "1"),
        (
            "INDEX(SORTBY(SEQUENCE(40),SEQUENCE(40),1,SEQUENCE(40),1),1)",
            100,
            KEPT,
        ),
        // No more keys are worked out once there are too many, whatever is wrong with them.
        (
            "INDEX(SORTBY(SEQUENCE(60),SEQUENCE(60),1,SEQUENCE(60),1),1)",
            100,
            KEPT,
        ),
        (
            "INDEX(SORTBY(SEQUENCE(60),SEQUENCE(60),1,SEQUENCE(50),1),1)",
            100,
            KEPT,
        ),
        ("INDEX(SORTBY(SEQUENCE(60),SEQUENCE(60),5),1)", 100, KEPT),
        (
            "INDEX(SORTBY(SEQUENCE(40),SEQUENCE(40),5),1)",
            100,
            "#VALUE!",
        ),
    ] {
        assert_eq!(limited(wb, formula, max), expected, "{formula} with {max}");
    }
}

/// `ROW(A:A)` only keeps the numbers of the rows with data. The others are known as well.
#[test]
fn numbers_of_rows_and_columns_go_on_in_other_functions() {
    let mut s = with_two();
    s.set_cell_input(1, 0, 3, "12").unwrap();
    for (cell, input, expected) in [
        ("N1", "=FILTER(ROW(A:A),Two!A:A=12)", "11"),
        ("N2", "=FILTER(COLUMN(1:1),Two!1:1=12)", "4"),
        ("N3", "=SUM(TAKE(ROW(A:A),30))", "465"),
        ("N4", "=GROUPBY(Two!A:A,ROW(A:A),SUM,0,0,,Two!A:A=12)", "12"),
        ("N5", "=LOOKUP(12,Two!A:A,ROW(A:A))", "11"),
        ("N6", "=SUM(TOCOL(ROW(A1048570:A1048576)))", "7340011"),
        ("N7", "=SUM(VSTACK(ROW(A1048570:A1048576),1))", "7340012"),
        ("N8", "=SUM(BYCOL(B:C,LAMBDA(c,SUM(c))))", "72"),
        // There is no place for all of them.
        ("N9", "=ROW(A:A)", "#SPILL!"),
        // These would need each one of a million.
        ("N10", "=REDUCE(0,ROW(A:A),LAMBDA(a,x,a+1))", "#UNKNOWN!"),
        ("N11", "=SUM(SCAN(0,ROW(A:A),LAMBDA(a,x,1)))", "#UNKNOWN!"),
        ("N12", "=SUM(BYROW(ROW(A:A),LAMBDA(r,1)))", "#UNKNOWN!"),
        ("N13", "=MAX(SORTBY(ROW(A:A),Two!A:A))", "#UNKNOWN!"),
        ("N14", "=MAX(SORT(ROW(A:A)))", "#UNKNOWN!"),
    ] {
        put(&mut s, cell, input);
        assert_eq!(shown(&s, cell), expected, "{input}");
    }
    assert_eq!(shown(&s, "O4"), "11");
    let down = |s: &EditSession, col: &str, len: usize| -> Vec<String> {
        (1..=len)
            .map(|row| shown(s, &format!("{col}{row}")))
            .collect()
    };
    for (col, input, expected) in [
        ("P", "=TAKE(ROW(A:A),30)", (1..=30).collect::<Vec<u32>>()),
        (
            "Q",
            "=TAKE(ROW(A:A),-3)",
            vec![1_048_574, 1_048_575, 1_048_576],
        ),
        ("S", "=CHOOSEROWS(ROW(A:A),1,5000)", vec![1, 5000]),
        ("T", "=DROP(ROW(A:A),1048574)", vec![1_048_575, 1_048_576]),
        (
            "U",
            "=ROW(A1048570:A1048576)",
            (1_048_570..=1_048_576).collect(),
        ),
        ("V", "=TRANSPOSE(TAKE(COLUMN(1:1),,30))", (1..=30).collect()),
    ] {
        put(&mut s, &format!("{col}1"), input);
        let expected: Vec<String> = expected.iter().map(u32::to_string).collect();
        assert_eq!(down(&s, col, expected.len()), expected, "{input}");
    }
    put(&mut s, "W1", "=ROW(A:A)");
    assert_eq!(shown(&s, "W1"), "#LIMIT!");
    put(&mut s, "W1", "");

    // An array formula of a file, over more rows than there are values.
    let mut wb = s.workbook().clone();
    let cell = Cell {
        value: CellValue::text(KEPT),
        formula: Some("ROW(A:A)".into()),
        array_range: Some(MergedRange::clamped(0, 23, 39, 23)),
        ..Cell::default()
    };
    wb.sheets[0].set_cell(0, 23, cell);
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "R9", "1");
    let expected: Vec<String> = (1..=40).map(|row: u32| row.to_string()).collect();
    assert_eq!(down(&s, "X", 40), expected);

    // More rows than were kept because of one cell far down.
    let mut s = with_two();
    put(&mut s, "Z300000", "7");
    s.set_cell_input(1, 2499, 0, "12").unwrap();
    put(&mut s, "N1", "=FILTER(ROW(A:A),Two!A:A=12)");
    assert_eq!(down(&s, "N", 2), ["11", "2500"]);
    assert_eq!(s.recalc_report().unsupported_cells, 0);
}

#[test]
fn formulas_of_a_file_read_past_a_cell_far_down() {
    for (formula, expected) in [
        ("SUMIF(A:A,A:A,B:B)", "3"),
        ("INDEX(A:C,0,3)", "10"),
        ("SINGLE(INDEX(A:C,0,3))", "10"),
        ("SUM(INDEX(A:C,0,3))", "60"),
        ("SUMPRODUCT(Sheet1!D:D,Far!A:A)", "22"),
        ("XLOOKUP(10,Far!A:A,D:D)", "2"),
        ("MATCH(3,Far!A:A,0)", "300000"),
    ] {
        let mut wb = far().workbook().clone();
        let cell = Cell {
            value: CellValue::text(KEPT),
            formula: Some(formula.into()),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(1, 11, cell);
        let mut s = EditSession::from_workbook(wb);
        put(&mut s, "R9", "1");
        assert_eq!(shown(&s, "L2"), expected, "{formula}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
    }
}

/// Also those that are not kept. `INDEX` has its own test.
#[test]
fn a_lookup_finds_the_number_of_any_row_or_column() {
    let mut s = with_two();
    s.set_cell_input(1, 0, 11, "12").unwrap();
    for (cell, input, expected) in [
        ("N1", "=XLOOKUP(12,Two!A:A,ROW(A:A))", "11"),
        ("N2", "=XLOOKUP(12,Two!1:1,COLUMN(1:1))", "12"),
        ("N3", "=XLOOKUP(12,Two!A:A,ROW(A:A),,0,-1)", "11"),
        ("N4", "=XLOOKUP(99,Two!A:A,ROW(A:A),\"none\")", "none"),
        ("N5", "=XLOOKUP({10,12},Two!A:A,ROW(A:A))", "9"),
        ("N6", "=XLOOKUP({2,12},Two!1:1,COLUMN(1:1))", "1"),
        // All of the rows of the one column that is found.
        ("N7", "=SUM(TAKE(XLOOKUP(5,D4,ROW(A:A)),30))", "465"),
    ] {
        put(&mut s, cell, input);
        assert_eq!(shown(&s, cell), expected, "{input}");
    }
    assert_eq!(
        (shown(&s, "O5"), shown(&s, "O6")),
        ("11".into(), "12".into())
    );

    // One cell far down, so that only some of the numbers are kept.
    put(&mut s, "Z300000", "7");
    s.set_cell_input(1, 2499, 0, "12").unwrap();
    s.set_cell_input(1, 10, 0, "1").unwrap();
    for cell in ["N1", "N3", "O5"] {
        assert_eq!(shown(&s, cell), "2500", "{cell}");
    }
    assert_eq!(s.recalc_report().unsupported_cells, 0);
}

/// `INDEX` has the number of each row and column, and nothing after the last one.
#[test]
fn index_has_the_number_of_any_row_or_column() {
    let cases = [
        // These are before, around and after the last ones that are kept.
        ("=INDEX(ROW(A:A),1)", "1"),
        ("=INDEX(ROW(A:A),8)", "8"),
        ("=INDEX(ROW(A:A),9)", "9"),
        ("=INDEX(ROW(A:A),10)", "10"),
        ("=INDEX(ROW(A:A),11)", "11"),
        ("=INDEX(ROW(A:A),1001)", "1001"),
        ("=INDEX(ROW(A:A),1002)", "1002"),
        ("=INDEX(ROW(A:A),5000.9)", "5000"),
        ("=INDEX(ROW(A:A),5000,1)", "5000"),
        ("=INDEX(ROW(A:A),1048576)", "1048576"),
        ("=INDEX(ROW(A:A),1048577)", "#REF!"),
        ("=INDEX(ROW(A:A),5000,2)", "#REF!"),
        ("=INDEX(ROW(A:A),-1)", "#VALUE!"),
        ("=INDEX(COLUMN(1:1),5000)", "5000"),
        ("=INDEX(COLUMN(1:1),1,5000)", "5000"),
        ("=INDEX(COLUMN(1:1),16384)", "16384"),
        ("=INDEX(COLUMN(1:1),16385)", "#REF!"),
        ("=INDEX(COLUMN(1:1),2,5000)", "#REF!"),
        // They start with the number of the first row or column.
        ("=INDEX(ROW(A5:A1048576),1)", "5"),
        ("=INDEX(ROW(A5:A1048576),5000)", "5004"),
        ("=INDEX(ROW(A5:A1048576),1048572)", "1048576"),
        ("=INDEX(ROW(A5:A1048576),1048573)", "#REF!"),
        ("=INDEX(ROW(A3000:A9000),2001)", "5000"),
        ("=INDEX(ROW(A3000:A9000),6002)", "#REF!"),
        ("=INDEX(COLUMN(C1:XFD1),5000)", "5002"),
        ("=INDEX(COLUMN(C1:XFD1),16382)", "16384"),
        ("=INDEX(COLUMN(C1:XFD1),16383)", "#REF!"),
        // On its side, and one in the other.
        ("=INDEX(TRANSPOSE(ROW(A:A)),5000)", "5000"),
        ("=INDEX(TRANSPOSE(ROW(A:A)),1,1048576)", "1048576"),
        ("=INDEX(TRANSPOSE(ROW(A:A)),2,1)", "#REF!"),
        ("=INDEX(TRANSPOSE(COLUMN(C1:XFD1)),5000)", "5002"),
        ("=INDEX(INDEX(ROW(A:A),0),5000)", "5000"),
        ("=INDEX(INDEX(ROW(A5:A1048576),0,1),5000,1)", "5004"),
        ("=INDEX(INDEX(COLUMN(1:1),1,0),5000)", "5000"),
        ("=INDEX(ROW(A:A),INDEX(ROW(A:A),5000))", "5000"),
        ("=LET(v,ROW(A:A),INDEX(v,5000)-INDEX(v,4000))", "1000"),
        ("=LAMBDA(v,i,INDEX(v,i))(COLUMN(1:1),5000)", "5000"),
        // Several places.
        ("=SUM(INDEX(ROW(A:A),{2;5000}))", "5002"),
        ("=SUM(INDEX(ROW(A5:A1048576),{2,5000}))", "5010"),
        ("=SUM(INDEX(COLUMN(1:1),{2,5000}))", "5002"),
        ("=SUM(INDEX(TRANSPOSE(ROW(A:A)),1,{2,5000}))", "5002"),
        ("=MAX(INDEX(ROW(A:A),{2;1048577}))", "#REF!"),
        (
            "=IFERROR(INDEX(ROW(A:A),1048577),INDEX(ROW(A:A),5000))",
            "5000",
        ),
        // All of them are as many as before.
        ("=ROWS(INDEX(ROW(A:A),0))", "1048576"),
        ("=COLUMNS(INDEX(COLUMN(1:1),0))", "16384"),
        ("=SUM(TAKE(INDEX(ROW(A:A),0),30))", "465"),
        ("=SUM(TAKE(INDEX(ROW(A5:A1048576),0),-1))", "1048576"),
    ];
    let mut near = EditSession::from_workbook(book());
    put(&mut near, "B9", "1");
    // With one cell far down only the first 1,001 are kept.
    let mut far = far();
    for s in [&mut near, &mut far] {
        for (input, expected) in cases {
            put(s, "N1", input);
            assert_eq!(shown(s, "N1"), expected, "{input}");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{input}");
        }
        // These would need each one of a million, or are what was made of the numbers.
        for (input, expected) in [
            ("=SUM(INDEX(ROW(A:A),0))", "#UNKNOWN!"),
            ("=INDEX(MOD(ROW(A:A),999999),5000)", "#UNKNOWN!"),
            ("=INDEX(ROW(A:A)*1,5000)", "#UNKNOWN!"),
            ("=SUM(INDEX(-COLUMN(1:1),{2,15000}))", "#UNKNOWN!"),
            ("=INDEX(MOD(ROW(A:A),999999),2)", "2"),
        ] {
            put(s, "N1", input);
            assert_eq!(shown(s, "N1"), expected, "{input}");
        }
        put(s, "N1", "=INDEX(ROW(A:A),0)");
        assert_eq!(shown(s, "N1"), "#LIMIT!");
        put(s, "N1", "");
        // There is no place for all of them.
        put(s, "N2", "=INDEX(ROW(A:A),0)");
        assert_eq!(shown(s, "N2"), "#SPILL!");
        put(s, "N2", "");
    }
}

/// The workbook with a longer list, from 2 to 12, on another sheet.
fn with_two() -> EditSession {
    let mut s = EditSession::from_workbook(book());
    s.add_sheet("Two", false).unwrap();
    for (row, input) in ["2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12"]
        .into_iter()
        .enumerate()
    {
        s.set_cell_input(1, row as u32, 0, input).unwrap();
    }
    s
}

/// Columns of one size with data of different lengths, here and on another sheet.
#[test]
fn whole_columns_with_more_or_less_data_go_together() {
    let mut s = with_two();
    for (cell, input, expected) in [
        ("N1", "=SUMPRODUCT(D:D,Two!A:A)", "41"),
        ("N2", "=SUM(D:D*Two!A:A)", "41"),
        ("N3", "=SUMPRODUCT(--(D:D>0),Two!A:A)", "14"),
        ("N4", "=SUM((Two!A:A>3)*(D:D=\"\")*Two!A:A)", "63"),
        // The numbers of the rows go on where this sheet has no more data.
        ("N5", "=MAX((Two!A:A<>\"\")*ROW(A:A))", "11"),
        ("N6", "=SUMXMY2(D:D,Two!A:A)", "6"),
        ("N7", "=SUM(FILTER(D:D,Two!A:A=3))", "2"),
        ("N8", "=SUM(FILTER(Two!A:A,D:D=2))", "7"),
        ("N9", "=INDEX(SORTBY(Two!A:A,D:D,-1),1)", "5"),
        ("N10", "=INDEX(SORTBY(D:D,Two!A:A),4)", "5"),
        ("N11", "=ROUND(SLOPE(D:D,Two!A:A),1)", "1.2"),
        ("N12", "=INDEX(GROUPBY(D:D,Two!A:A,SUM,0,0),2,2)", "7"),
    ] {
        put(&mut s, cell, input);
        assert_eq!(shown(&s, cell), expected, "{input}");
    }
    assert_eq!(s.recalc_report().unsupported_cells, 0);
}

/// `INDEX` that says in numbers which row or column it means only reads that one.
#[test]
fn only_the_row_or_column_that_index_means_makes_a_circle() {
    // The formula of a file in one cell, and one that is typed in another.
    for (cell, formula, reader, input, expected) in [
        ("L2", "INDEX(A:C,0,3)", "A9", "=L2+1", ("10", "11")),
        ("L2", "INDEX(A:C,0,3)", "C9", "=L2+1", ("10", "11")),
        ("L2", "INDEX(goods,,3)", "A9", "=L2+1", ("10", "11")),
        ("L2", "INDEX(A:C,0,K1)", "A9", "=L2+1", ("10", "11")),
        ("L2", "INDEX(A:C,0,K1)", "C9", "=L2+1", ("10", "11")),
        ("L2", "SINGLE(INDEX(A:C,0,3))", "A9", "=L2+1", ("10", "11")),
        ("L2", "SINGLE(INDEX(A:C,0,3))", "C9", "=L2+1", ("10", "11")),
        ("B9", "INDEX(A:C,3)", "A9", "=B9+1", ("4", "5")),
        ("B9", "INDEX(A1:C5,K1,0)", "A4", "=B9+1", ("4", "5")),
        ("L2", "SUM(INDEX(A:C,0,3))", "A9", "=L2+1", ("60", "61")),
        ("L2", "INDEX(A:C,3,3)", "C9", "=L2+1", ("20", "21")),
        (
            "L2",
            "INDEX(A:C,3,9)",
            "C9",
            "=IFERROR(L2,1)",
            ("#REF!", "1"),
        ),
    ] {
        let mut wb = book();
        let place = at(cell);
        wb.sheets[0].set_cell(
            place.start_row,
            place.start_col,
            Cell {
                value: CellValue::text(KEPT),
                formula: Some(formula.into()),
                ..Cell::default()
            },
        );
        let mut s = EditSession::from_workbook(wb);
        put(&mut s, "K1", "3");
        put(&mut s, reader, input);
        let what = format!("{formula} in {cell}, {input} in {reader}");
        assert_eq!(s.recalc_report().circular_cells, 0, "{what}");
        let found = (shown(&s, cell), shown(&s, reader));
        assert_eq!((found.0.as_str(), found.1.as_str()), expected, "{what}");
        assert_eq!(s.recalc_report().unsupported_cells, 0, "{what}");
    }
}

/// Where one value is expected, a row of cells is the one in the column of the formula.
#[test]
fn a_row_on_the_way_to_one_value_is_the_cell_of_the_formula() {
    for (formula, first, second) in [
        ("LEN(INDEX(A:C,3))", "1", "2"),
        ("LEN(INDEX(goods,3))", "1", "2"),
        // The whole columns would have the formula itself in them.
        ("LEN(XLOOKUP(\"Date\",A1:A5,A1:C5))", "1", "2"),
    ] {
        for (col, expected) in [(1, first), (2, second)] {
            let mut wb = book();
            let cell = Cell {
                value: CellValue::text(KEPT),
                formula: Some(formula.into()),
                ..Cell::default()
            };
            wb.sheets[0].set_cell(8, col, cell);
            let mut s = EditSession::from_workbook(wb);
            put(&mut s, "R9", "1");
            let found = s.workbook().sheets[0].formatted_cell_text(8, col, s.workbook());
            assert_eq!(found, expected, "{formula} in column {col}");
            assert_eq!(s.recalc_report().unsupported_cells, 0, "{formula}");
            assert_eq!(s.recalc_report().circular_cells, 0, "{formula}");
        }
    }
    let mut s = EditSession::from_workbook(book());
    put(&mut s, "N20", "=LEN(INDEX(A:C,3))");
    assert_eq!(three(&s, "N20"), ["4", "1", "2"]);
}

/// `{=INDEX(A:C,3)}` of an older Excel, over a fixed block of cells.
#[test]
fn an_older_array_formula_shows_the_row_in_its_cells() {
    for (formula, expected) in [
        ("INDEX(A:C,3)", ["Date", "4", "21"]),
        ("XLOOKUP(\"Date\",A:A,A:C)", ["Date", "4", "21"]),
        ("LEN(INDEX(A:C,3))", ["4", "1", "2"]),
    ] {
        let mut wb = book();
        wb.sheets[0].set_cell(
            1,
            13,
            Cell {
                value: CellValue::text(KEPT),
                formula: Some(formula.into()),
                array_range: Some(MergedRange::clamped(1, 13, 1, 15)),
                ..Cell::default()
            },
        );
        let mut s = EditSession::from_workbook(wb);
        put(&mut s, "C3", "21");
        assert_eq!(three(&s, "N2"), expected, "{formula}");
    }
}
