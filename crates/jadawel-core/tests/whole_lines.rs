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
        ("A1", "Id"),
        ("B1", "Name"),
        ("C1", "Price"),
        ("A2", "10"),
        ("B2", "a"),
        ("C2", "1"),
        ("A3", "20"),
        ("B3", "b"),
        ("C3", "2"),
        ("A4", "30"),
        ("B4", "c"),
        ("C4", "3"),
        ("A5", "40"),
        ("B5", "d"),
        ("C5", "4"),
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
        ("J8", "=XMATCH(30,A:A,0,2)", ["4", "", ""]),
        ("J9", "=XLOOKUP(\"3*\",A:A,B:C,,2,2)", ["#VALUE!", "", ""]),
    ] {
        put(&mut s, cell, input);
        assert_eq!(three(&s, cell), expected, "{input}");
    }
    assert_eq!(s.recalc_report().unsupported_cells, 0);
    put(&mut s, "B4", "new");
    assert_eq!(three(&s, "J1"), ["new", "3", ""]);
    // Two equal ones matter only to a search that ends there.
    put(&mut s, "A3", "10");
    assert_eq!(three(&s, "J1"), ["new", "3", ""]);
    // In a list that is not in order there is no result that is known.
    put(&mut s, "A3", "99");
    assert!(s.recalc_report().unsupported_cells > 0);
}

/// `{=INDEX(A:C,3)}` of an older Excel, over a fixed block of cells.
#[test]
fn an_older_array_formula_shows_the_row_in_its_cells() {
    for formula in ["INDEX(A:C,3)", "XLOOKUP(\"Date\",A:A,A:C)"] {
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
        assert_eq!(three(&s, "N2"), ["Date", "4", "21"], "{formula}");
    }
}
