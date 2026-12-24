// SPDX-License-Identifier: MPL-2.0
//! `HLOOKUP`, `LOOKUP`, `INDIRECT`, `OFFSET`, `ADDRESS` and what a formula can say about a
//! cell or a sheet. Each one has the result of Excel, or keeps the one of the file.
//!
//! The results come from what Microsoft writes about the functions:
//! - `LOOKUP`: <https://support.microsoft.com/en-us/office/lookup-function-446d94af-663b-451d-8251-369d5e3864cb>
//! - `HLOOKUP`: <https://support.microsoft.com/en-us/office/hlookup-function-a3034eec-b719-4ba3-bb65-e1ad662ed95f>
//! - `VLOOKUP`: <https://support.microsoft.com/en-us/office/vlookup-function-0bbc8083-26fe-4963-8ab8-93a18ad188a1>
//! - `MATCH`: <https://support.microsoft.com/en-us/office/match-function-e8dffd45-c762-47d6-bf89-533f4a37673a>
//! - `INDIRECT`: <https://support.microsoft.com/en-us/office/indirect-function-474b3a3a-8a26-4f44-b491-92b6306fa261>
//! - `OFFSET`: <https://support.microsoft.com/en-us/office/offset-function-c8de19ae-dd79-4b9b-a14e-b4d906d11b66>
//! - `ADDRESS`: <https://support.microsoft.com/en-us/office/address-function-d0c26c0d-3991-446b-8de4-ab46431d4f89>
//! - `ISERR`, `ISEVEN`, `ISREF` and the like: <https://support.microsoft.com/en-us/office/is-functions-0f2d7971-6019-40a0-a171-f2d869135665>
//! - `ISFORMULA`: <https://support.microsoft.com/en-us/office/isformula-function-e4d1355f-7121-4ef2-801e-3839bfd6b1e5>
//! - `FORMULATEXT`: <https://support.microsoft.com/en-us/office/formulatext-function-0a786771-54fd-4ae2-96ee-09cda35439c8>
//! - `ERROR.TYPE`: <https://support.microsoft.com/en-us/office/error-type-function-10958677-7c8d-44f7-ae77-b9a9ee6eefaa>
//! - `TYPE`: <https://support.microsoft.com/en-us/office/type-function-45b4e688-4bc3-48b3-a105-ffa892995899>
//! - `N`: <https://support.microsoft.com/en-us/office/n-function-a624cad1-3635-4208-b54a-29733d1278c9>
//! - `CELL`: <https://support.microsoft.com/en-us/office/cell-function-51bd39a5-f338-4dbe-a33f-955d67c2b2cf>
//! - `SHEET`: <https://support.microsoft.com/en-us/office/sheet-function-44718b6f-8b87-47a1-a9d6-b701c06cff24>
//! - `SHEETS`: <https://support.microsoft.com/en-us/office/sheets-function-770515eb-e1e8-45ce-8066-b557e5e4b80b>
use jadawel_core::model::{Cell, CellValue, Sheet, Workbook};
use jadawel_core::{parse_bytes, write_xlsx, EditSession, SecurityLimits};

mod cells;
use cells::*;

/// The file's own result, which stays.
const KEPT: &str = "from the file";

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
        ("A4", "Kiwi"),
        ("B4", "5"),
        ("C4", "30"),
        ("D1", "1"),
        ("D2", "3"),
        ("D3", "6"),
        ("D4", "9"),
        ("E1", "low"),
        ("E2", "mid"),
        ("E3", "high"),
        ("E4", "top"),
        // Text that says where to look.
        ("F1", "B3"),
        // The first apostrophe only says that this is a text.
        ("F2", "''My Sheet'!A1"),
        ("F3", "=NA()"),
        ("F4", "=1/0"),
        ("F5", "TRUE"),
        ("F6", "=B2+B3"),
        ("F7", "=A1&\"\""),
        ("G1", "ورقة1"),
        ("G2", "3"),
    ]);
    let mut wb = s.workbook().clone();
    wb.sheets[0].name = "Data".into();
    for (name, value) in [("My Sheet", 7.), ("ورقة1", 8.), ("Q1", 9.)] {
        let mut sheet = Sheet::new(name);
        let value = CellValue::Number(value);
        sheet.set_cell(
            0,
            0,
            Cell {
                value,
                ..Cell::default()
            },
        );
        wb.sheets.push(sheet);
    }
    for (name, def) in [
        ("prices", "Data!$C$2:$C$4"),
        ("sales", "OFFSET(Data!$B$1,1,0,COUNTA(Data!$A:$A)-1,1)"),
        ("tax", "15%"),
        ("again", "prices"),
    ] {
        wb.defined_names.insert(name.into(), def.into());
    }
    wb
}

/// What a formula of a file shows after something else was typed.
fn result(formula: &str) -> String {
    let mut wb = book();
    wb.sheets[0].set_cell(
        1,
        11,
        Cell {
            value: CellValue::text(KEPT),
            formula: Some(formula.into()),
            ..Cell::default()
        },
    );
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "R9", "1");
    let kept = shown(&s, "L2") == KEPT;
    let report = s.recalc_report();
    assert_eq!(kept, report.unsupported_cells == 1, "{formula}");
    assert_eq!(report.circular_cells, 0, "{formula}");
    shown(&s, "L2")
}

fn check(table: &[(&str, &str)]) {
    let mut wrong = Vec::new();
    for (formula, expected) in table {
        let found = result(formula);
        if found != *expected {
            wrong.push(format!("{formula}: {found}, not {expected}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn values_are_looked_up_in_every_direction() {
    check(&[
        ("HLOOKUP(\"Price\",A1:C4,3,FALSE)", "20"),
        ("HLOOKUP(\"pr*\",A1:C4,2,FALSE)", "10"),
        ("HLOOKUP(\"Tax\",A1:C4,2,FALSE)", "#N/A"),
        ("HLOOKUP(\"Price\",A1:C4,5,FALSE)", "#REF!"),
        ("HLOOKUP(\"Price\",A1:C4,0,FALSE)", "#VALUE!"),
        ("HLOOKUP(5,{1,4,6;\"a\",\"b\",\"c\"},2)", "b"),
        ("HLOOKUP(\"Price\",1:1,1,FALSE)", "Price"),
        ("LOOKUP(4,D1:D4,E1:E4)", "mid"),
        ("LOOKUP(9,D1:D4,E1:E4)", "top"),
        ("LOOKUP(100,D1:D4,E1:E4)", "top"),
        ("LOOKUP(0,D1:D4,E1:E4)", "#N/A"),
        ("LOOKUP(4,D:D,E:E)", "mid"),
        ("LOOKUP(4,D1:E4)", "mid"),
        // More columns than rows: the first row and the last one.
        ("LOOKUP(5,{1,4,6;\"a\",\"b\",\"c\"})", "b"),
        ("LOOKUP(\"C\",{\"a\",\"b\",\"c\",\"d\";1,2,3,4})", "3"),
        // The last cell that fits, as many people write it.
        ("LOOKUP(2,1/(A1:A9<>\"\"),B1:B9)", "5"),
        ("LOOKUP(2,1/(A:A<>\"\"),A:A)", "Kiwi"),
        ("LOOKUP(2,1/(A1:A9=\"Fig\"),C1:C9)", "10"),
        ("LOOKUP(9.9E+307,B:B)", "5"),
        // A list that is not in order, or one of another length.
        ("LOOKUP(4,{5;1;7},{1;2;3})", KEPT),
        ("LOOKUP(4,D1:D4,E1:E3)", KEPT),
        ("XMATCH(\"Date\",A1:A4)", "3"),
        ("IFERROR(LOOKUP(0,D1:D4,E1:E4),\"none\")", "none"),
    ]);
}

/// Texts are compared as sorting puts them in order, and a list that goes back after the
/// value itself is not sorted.
#[test]
fn a_list_is_in_the_order_of_sorting() {
    check(&[
        ("LOOKUP(3,{1,3,2},{10,20,30})", KEPT),
        ("VLOOKUP(3,{1,10;3,20;2,30},2)", KEPT),
        ("MATCH(3,{1,3,2})", KEPT),
        ("MATCH(3,{5,3,4},-1)", KEPT),
        ("MATCH(3,{1,3,3,4})", "3"),
        ("MATCH(9,{1,3,2})", "3"),
        ("LOOKUP(9E+307,{1,3,2},{10,20,30})", "30"),
        // The first two have the same letters but for the hamza.
        (
            "LOOKUP(\"إبراهيم\",{\"إبراهيم\";\"أحمد\";\"باسم\"},{1;2;3})",
            "1",
        ),
        (
            "VLOOKUP(\"إبراهيم\",{\"إبراهيم\",1;\"أحمد\",2;\"باسم\",3},2)",
            "1",
        ),
        ("MATCH(\"إبراهيم\",{\"إبراهيم\";\"أحمد\";\"باسم\"})", "1"),
        ("MATCH(\"باسم\",{\"إبراهيم\";\"أحمد\";\"باسم\"})", "3"),
        (
            "LOOKUP(\"إبراهيم\",{\"أحمد\";\"إيمان\";\"باسم\"},{1;2;3})",
            "#N/A",
        ),
        (
            "VLOOKUP(\"إبراهيم\",{\"أحمد\",1;\"إيمان\",2;\"باسم\",3},2)",
            "#N/A",
        ),
        ("MATCH(\"إبراهيم\",{\"أحمد\";\"إيمان\";\"باسم\"})", "#N/A"),
        ("LOOKUP(\"Frank\",{\"Adam\";\"Éric\";\"Zoe\"},{1;2;3})", "2"),
        (
            "VLOOKUP(\"Frank\",{\"Adam\",1;\"Éric\",2;\"Zoe\",3},2)",
            "2",
        ),
        ("MATCH(\"Frank\",{\"Adam\";\"Éric\";\"Zoe\"})", "2"),
        ("MATCH(\"Frank\",{\"Zoe\";\"Éric\";\"Adam\"},-1)", "1"),
        ("XMATCH(\"Frank\",{\"Adam\";\"Éric\";\"Zoe\"},-1)", "2"),
        ("XMATCH(\"Frank\",{\"Adam\";\"Éric\";\"Zoe\"},1)", "3"),
        // Excel sorts it as `alzahra`, and Jadawel before all names that start with `Ali`.
        ("MATCH(\"Ali\",{\"Adam\";\"Al-Zahra\";\"Omar\"})", KEPT),
        ("MATCH(\"Omar\",{\"Adam\";\"Al-Zahra\";\"Omar\"})", "3"),
        // Excel has digits before spaces and symbols, and no order for the rest of these.
        ("LOOKUP(\"Q11\",{\"Q10\";\"Q1 b\"},{1;2})", KEPT),
        ("MATCH(\"Q1#\",{\"Q1!\";\"Q2\"})", KEPT),
        ("LOOKUP(\"Zoe\",{\"Adam\";\"أحمد\"},{1;2})", KEPT),
        ("XMATCH(\"Zoe\",{\"Adam\";\"أحمد\"},-1)", KEPT),
        ("MATCH(\"Q11\",{\"Q10\";\"Q12\"})", "1"),
        ("MATCH(\"Q1\",{\"Q\";\"Q1 b\"})", "1"),
        ("MATCH(\"New York\",{\"New\";\"Newark\"})", "1"),
        ("MATCH(\"علي\",{\"أحمد\";\"عَلَم\";\"عمر\"})", "2"),
    ]);
}

/// What sorting gives is found again.
#[test]
fn a_sorted_list_is_looked_through() {
    for names in [["باسم", "أحمد", "إبراهيم"], ["Zoe", "Éric", "adam"]] {
        let mut s = session(&[("A1", names[0]), ("A2", names[1]), ("A3", names[2])]);
        put(&mut s, "C1", "=SORT(A1:A3)");
        for row in 1..=3 {
            put(&mut s, &format!("E{row}"), &format!("=MATCH(C{row},C1:C3)"));
            assert_eq!(shown(&s, &format!("E{row}")), row.to_string());
        }
    }
}

/// `IF` does not need the place that it does not use.
#[test]
fn a_place_is_only_needed_where_it_is_used() {
    check(&[
        ("IF(Z9=\"\",\"empty\",INDIRECT(\"'\"&Z9&\"'!A1\"))", "empty"),
        (
            "IF(Z9=\"\",\"empty\",INDIRECT(\"[Book2.xlsx]Data!A1\"))",
            "empty",
        ),
        (
            "IF(Z9<>\"\",\"empty\",INDIRECT(\"[Book2.xlsx]Data!A1\"))",
            KEPT,
        ),
        // The branch points at the formula itself, which is in L2.
        ("IF(Z9=\"\",\"empty\",INDIRECT(\"L2\"))", KEPT),
        ("IF(Z9=\"\",\"\",INDIRECT(\"L\"&ROW()-Z9))", KEPT),
        ("LET(x,INDIRECT(\"L2\"),IF(Z9=\"\",\"empty\",x))", KEPT),
        ("SUM(CHOOSE(1,B2,OFFSET(L1,1,0)))", KEPT),
        ("IFERROR(INDIRECT(\"[Book2.xlsx]Data!A1\"),0)", KEPT),
        ("ISREF(INDIRECT(\"[Book2.xlsx]Data!A1\"))", KEPT),
        ("ROWS(INDIRECT(\"[Book2.xlsx]Data!A1\"))", KEPT),
        ("SUM(B2,INDIRECT(\"[Book2.xlsx]Data!A1\"))", KEPT),
        ("SUMIF(INDIRECT(\"Q1!A1:A3\"),\">0\")", KEPT),
        ("INDIRECT(\"'\"&Z9&\"'!A1\")", "#REF!"),
        ("INDIRECT(\"'\"&Z9&\"'!R1C1\",FALSE)", "#REF!"),
    ]);
    let mut s = EditSession::from_workbook(book());
    put(
        &mut s,
        "L1",
        "=IF(Z9=\"\",\"\",INDIRECT(\"'\"&Z9&\"'!A1\"))",
    );
    assert_eq!(shown(&s, "L1"), "");
    put(&mut s, "Z9", "My Sheet");
    assert_eq!(shown(&s, "L1"), "7");
    put(&mut s, "Z9", "");
    assert_eq!(shown(&s, "L1"), "");
    assert_eq!(s.recalc_report().unsupported_cells, 0);
}

/// What Excel says about cells that a formula next to them fills is not described.
#[test]
fn filled_cells_are_not_guessed_at() {
    let mut s = session(&[("A1", "x"), ("C1", "=SEQUENCE(3)&\"\""), ("C9", "typed")]);
    for (cell, formula, expected) in [
        ("E1", "=ISFORMULA(C1)", "TRUE"),
        ("E2", "=ISFORMULA(C2)", "#UNKNOWN!"),
        ("E3", "=FORMULATEXT(C3)", "#UNKNOWN!"),
        ("E4", "=ISFORMULA(INDIRECT(\"C2\"))", "#UNKNOWN!"),
        ("E5", "=ISFORMULA(C9)", "FALSE"),
        ("E6", "=ISFORMULA(A2)", "FALSE"),
        ("E7", "=CELL(\"type\",C2)", "#UNKNOWN!"),
        ("E8", "=CELL(\"type\",C9)", "l"),
    ] {
        put(&mut s, cell, formula);
        assert_eq!(shown(&s, cell), expected, "{formula}");
    }
}

#[test]
fn a_text_says_which_cells() {
    check(&[
        ("INDIRECT(\"B3\")", "4"),
        ("INDIRECT(F1)", "4"),
        ("INDIRECT(F2)", "7"),
        ("INDIRECT(\"b\"&G2)", "4"),
        ("INDIRECT(\"$B$3\",TRUE)", "4"),
        ("SUM(INDIRECT(\"B2:B4\"))", "12"),
        ("SUM(INDIRECT(\"B\"&2&\":B\"&G2))", "7"),
        ("SUM(INDIRECT(\"B:B\"))", "12"),
        ("SUM(INDIRECT(\"6:6\"))", "7"),
        (
            "SUMIF(INDIRECT(\"A2:A4\"),\"Fig\",INDIRECT(\"C2:C4\"))",
            "10",
        ),
        ("VLOOKUP(\"Date\",INDIRECT(\"A1:C4\"),3,FALSE)", "20"),
        // Names of sheets, in Arabic too.
        ("INDIRECT(\"ورقة1!A1\")", "8"),
        ("INDIRECT(\"'ورقة1'!A1\")", "8"),
        ("INDIRECT(\"'\"&G1&\"'!A1\")", "8"),
        ("INDIRECT(G1&\"!R1C1\",FALSE)", "8"),
        ("INDIRECT(ADDRESS(1,1,,,G1))", "8"),
        ("INDIRECT(\"'My Sheet'!A1\")", "7"),
        ("INDIRECT(\"'Q1'!A1\")", "9"),
        ("INDIRECT(\"'Gone'!A1\")", "#REF!"),
        ("ISREF(INDIRECT(\"'Gone'!A1\"))", "FALSE"),
        ("ISREF(INDIRECT(\"'My Sheet'!A1\"))", "TRUE"),
        ("IFERROR(INDIRECT(\"'Gone'!A1\"),\"none\")", "none"),
        // Excel reads another workbook if it is open there.
        ("INDIRECT(\"[Book2.xlsx]Data!A1\")", KEPT),
        ("INDIRECT(\"'[Book 2.xlsx]Data'!A1\")", KEPT),
        ("INDIRECT(\"[Book2.xlsx]Data!R1C1\",FALSE)", KEPT),
        // Names.
        ("SUM(INDIRECT(\"prices\"))", "60"),
        ("SUM(INDIRECT(\"again\"))", "60"),
        ("SUM(INDIRECT(\"prices\",FALSE))", "60"),
        ("INDIRECT(\"tax\")", "#REF!"),
        ("INDIRECT(\"sales\")", "#REF!"),
        ("INDIRECT(\"nobody\")", "#REF!"),
        // Rows and columns by their numbers. The formula is in L2.
        ("INDIRECT(\"R3C2\",FALSE)", "4"),
        ("INDIRECT(\"r[1]c[-10]\",FALSE)", "4"),
        ("INDIRECT(\"RC2\",0)", "3"),
        ("INDIRECT(\"R3C2\",)", "4"),
        ("SUM(INDIRECT(\"R2C2:R4C2\",FALSE))", "12"),
        ("SUM(INDIRECT(\"C2\",FALSE))", "12"),
        ("INDIRECT(\"A1\",FALSE)", "#REF!"),
        ("INDIRECT(\"R0C1\",FALSE)", "#REF!"),
        // No reference at all.
        ("INDIRECT(\"\")", "#REF!"),
        ("INDIRECT(5)", "#REF!"),
        ("INDIRECT(\"B2+B3\")", "#REF!"),
        ("INDIRECT(F3)", "#N/A"),
        // Which way Excel reads these is not described.
        ("INDIRECT(\" B3 \")", KEPT),
        ("INDIRECT(\"Q1!A1\")", KEPT),
        ("INDIRECT(\"Q1!R1C1\",FALSE)", KEPT),
        ("INDIRECT(\"2024!A1\")", KEPT),
        ("INDIRECT(\"2024!R1C1\",FALSE)", KEPT),
        ("SUM(INDIRECT(\"B2,B3\"))", KEPT),
        ("SUM(INDIRECT(F1:F2))", KEPT),
        // Asking where the cells are.
        ("ROW(INDIRECT(\"B3\"))", "3"),
        ("ROWS(INDIRECT(\"1:\"&G2))", "3"),
        ("SUMPRODUCT(ROW(INDIRECT(\"1:4\")))", "10"),
        ("LET(x,\"B\",SUM(INDIRECT(x&\"2:\"&x&\"4\")))", "12"),
    ]);
}

#[test]
fn cells_are_moved_to() {
    check(&[
        ("OFFSET(A1,2,1)", "4"),
        ("OFFSET(C4,-2,-1)", "3"),
        ("OFFSET(A1,2.9,1.2)", "4"),
        ("SUM(OFFSET(B1,1,0,3))", "12"),
        ("SUM(OFFSET(B1,1,0,3,2))", "72"),
        ("SUM(OFFSET(B2:B3,1,0))", "9"),
        ("SUM(OFFSET(B2:C3,0,0,,1))", "7"),
        // Up and to the left.
        ("SUM(OFFSET(C4,0,0,-2,-2))", "59"),
        ("AVERAGE(OFFSET(C1,COUNT(C:C),0,-2,1))", "25"),
        ("OFFSET(A1,-1,0)", "#REF!"),
        ("OFFSET(A1,0,0,0)", "#REF!"),
        ("OFFSET(A:A,1,0)", "#REF!"),
        ("OFFSET(F1,\"x\",0)", "#VALUE!"),
        ("OFFSET('My Sheet'!A1,0,0)", "7"),
        ("OFFSET(INDIRECT(\"A1\"),2,1)", "4"),
        ("SUM(OFFSET(INDEX(B1:B4,2),0,0,2))", "7"),
        ("OFFSET(prices,1,0,1,1)", "20"),
        // It is not known where that goes.
        ("OFFSET(A3,-0.5,0)", KEPT),
        // A name that grows with its list.
        ("SUM(sales)", "12"),
        ("COUNT(sales)", "3"),
        ("INDEX(sales,2)", "4"),
        ("SUMPRODUCT(sales,prices)", "260"),
        ("MATCH(4,sales,0)", "2"),
    ]);
}

#[test]
fn addresses_are_written_as_in_excel() {
    check(&[
        ("ADDRESS(2,3)", "$C$2"),
        ("ADDRESS(2,3,2)", "C$2"),
        ("ADDRESS(2,3,3)", "$C2"),
        ("ADDRESS(2,3,4)", "C2"),
        ("ADDRESS(2,3,2,FALSE)", "R2C[3]"),
        ("ADDRESS(2,3,,,\"Data\")", "Data!$C$2"),
        (
            "ADDRESS(2,3,1,FALSE,\"[Book1]Sheet1\")",
            "'[Book1]Sheet1'!R2C3",
        ),
        ("ADDRESS(2,3,1,FALSE,\"EXCEL SHEET\")", "'EXCEL SHEET'!R2C3"),
        ("ADDRESS(2,3,1,TRUE,\"Q1\")", "'Q1'!$C$2"),
        ("ADDRESS(1048576,16384,4)", "XFD1048576"),
        ("ADDRESS(0,1)", "#VALUE!"),
        ("ADDRESS(1,16385)", "#VALUE!"),
        ("ADDRESS(1,1,5)", "#VALUE!"),
    ]);
}

#[test]
fn values_and_cells_are_described() {
    check(&[
        ("NA()", "#N/A"),
        ("ISERR(F4)", "TRUE"),
        ("ISERR(F3)", "FALSE"),
        ("ISERR(B2)", "FALSE"),
        ("ISLOGICAL(F5)", "TRUE"),
        ("ISLOGICAL(\"TRUE\")", "FALSE"),
        ("ISNONTEXT(A1)", "FALSE"),
        ("ISNONTEXT(Z9)", "TRUE"),
        ("ISEVEN(B3)", "TRUE"),
        ("ISEVEN(-1)", "FALSE"),
        ("ISODD(5.9)", "TRUE"),
        ("ISEVEN(Z9)", "TRUE"),
        ("ISODD(A1)", "#VALUE!"),
        ("ISEVEN(TRUE)", "#VALUE!"),
        ("ISFORMULA(F6)", "TRUE"),
        ("ISFORMULA(B2)", "FALSE"),
        ("ISREF(B2)", "TRUE"),
        ("ISREF(prices)", "TRUE"),
        ("ISREF(\"B2\")", "FALSE"),
        ("ISREF(B2+1)", "FALSE"),
        ("ERROR.TYPE(F3)", "7"),
        ("ERROR.TYPE(F4)", "2"),
        ("ERROR.TYPE(#REF!)", "4"),
        ("ERROR.TYPE(B2)", "#N/A"),
        ("N(B2)", "3"),
        ("N(F5)", "1"),
        ("N(A1)", "0"),
        ("N(F3)", "#N/A"),
        ("TYPE(B2)", "1"),
        ("TYPE(A1)", "2"),
        ("TYPE(F5)", "4"),
        ("TYPE(F4)", "16"),
        ("TYPE({1,2})", "64"),
        ("SHEET()", "1"),
        ("SHEET(\"My Sheet\")", "2"),
        ("SHEET('My Sheet'!A1)", "2"),
        ("SHEET(\"Gone\")", "#N/A"),
        ("SHEETS()", "4"),
        ("AREAS(A1:C4)", "1"),
        ("FORMULATEXT(F6)", "=B2+B3"),
        ("FORMULATEXT(B2)", "#N/A"),
        ("HYPERLINK(\"https://example.com\",\"Open\")", "Open"),
        ("HYPERLINK(\"https://example.com\")", "https://example.com"),
        ("CELL(\"row\",C3)", "3"),
        ("CELL(\"col\",C3)", "3"),
        ("CELL(\"address\",C3)", "$C$3"),
        ("CELL(\"contents\",C3)", "20"),
        ("CELL(\"type\",A1)", "l"),
        ("CELL(\"type\",B2)", "v"),
        ("CELL(\"type\",Z9)", "b"),
        ("CELL(\"type\",F6)", "v"),
        // Only a text that was typed is described.
        ("CELL(\"type\",F7)", KEPT),
        // They depend on the computer, the file or the window.
        ("CELL(\"filename\",A1)", KEPT),
        ("CELL(\"address\",'My Sheet'!A1)", KEPT),
        ("CELL(\"row\")", KEPT),
        ("INFO(\"osversion\")", KEPT),
    ]);
}

/// Formulas that ask where cells are can be in one of them.
#[test]
fn a_place_is_no_circle() {
    let mut s = session(&[
        ("A1", "=SUMPRODUCT(ROW(INDIRECT(\"1:10\")))"),
        ("A2", "=FORMULATEXT(A2)"),
        ("A3", "=ISFORMULA(A3)"),
        ("A4", "=CELL(\"row\",A4)"),
        ("A5", "=ROW(OFFSET(A5,1,0))"),
        ("A6", "=OFFSET(A6,1,0)+1"),
        ("A7", "5"),
    ]);
    put(&mut s, "Z1", "1");
    let found: Vec<String> = (1..=6).map(|row| shown(&s, &format!("A{row}"))).collect();
    assert_eq!(found, ["55", "=FORMULATEXT(A2)", "TRUE", "4", "6", "6"]);
    assert_eq!(s.recalc_report().circular_cells, 0);
}

#[test]
fn a_formula_waits_for_the_cells_that_it_means() {
    let mut s = session(&[("A1", "1"), ("H1", "A9"), ("B1", "=INDIRECT(H1)*10")]);
    // A chain to the cell, which is worked out in no special order.
    for row in 2..=9 {
        put(&mut s, &format!("A{row}"), &format!("=A{}+1", row - 1));
    }
    put(&mut s, "C1", "=SUM(OFFSET(A1,0,0,COUNT(A:A)))+B1");
    put(&mut s, "D1", "=INDIRECT(\"C1\")+1");
    for first in 1..=20 {
        put(&mut s, "A1", &first.to_string());
        let last = first + 8;
        let sum: i32 = (first..=last).sum();
        assert_eq!(shown(&s, "B1"), (last * 10).to_string());
        assert_eq!(shown(&s, "C1"), (sum + last * 10).to_string());
        assert_eq!(shown(&s, "D1"), (sum + last * 10 + 1).to_string());
    }
    // Somewhere else now.
    put(&mut s, "H1", "A2");
    assert_eq!(shown(&s, "B1"), "210");
    put(&mut s, "H1", "nowhere");
    assert_eq!(shown(&s, "B1"), "#REF!");
    assert_eq!(shown(&s, "D1"), "#REF!");
    put(&mut s, "H1", "A1");
    assert_eq!(shown(&s, "B1"), "200");
    assert_eq!(s.recalc_report().circular_cells, 0);
    assert_eq!(s.recalc_report().unsupported_cells, 0);
}

/// One formula says where the next one has to look.
#[test]
fn places_lead_to_places() {
    let mut s = session(&[("A1", "B1"), ("B1", "C1"), ("C1", "D1"), ("D1", "7")]);
    put(&mut s, "F3", "=INDIRECT(\"F2\")+1");
    put(&mut s, "F2", "=INDIRECT(\"F1\")+1");
    put(&mut s, "F1", "=INDIRECT(INDIRECT(INDIRECT(A1)))");
    assert_eq!(
        [shown(&s, "F1"), shown(&s, "F2"), shown(&s, "F3")],
        ["7", "8", "9"]
    );
    put(&mut s, "D1", "17");
    assert_eq!(shown(&s, "F3"), "19");
    put(&mut s, "A1", "D1");
    assert_eq!(shown(&s, "F3"), "#REF!");
}

#[test]
fn a_real_circle_is_still_one() {
    let mut s = session(&[("A1", "=INDIRECT(\"B1\")"), ("B1", "=A1+1"), ("C1", "3")]);
    assert_eq!(shown(&s, "A1"), "#CIRC!");
    assert_eq!(shown(&s, "B1"), "#CIRC!");
    // Its own cell.
    put(&mut s, "D1", "=SUM(OFFSET(D1,0,-1,1,2))");
    assert_eq!(shown(&s, "D1"), "#CIRC!");
    // And out of it again.
    put(&mut s, "A1", "=INDIRECT(\"C1\")");
    assert_eq!(shown(&s, "B1"), "4");
    put(&mut s, "D1", "=SUM(OFFSET(D1,0,-1,1,1))");
    assert_eq!(shown(&s, "D1"), "3");
    assert_eq!(s.recalc_report().circular_cells, 0);
    // Only one of two ways goes round.
    put(&mut s, "F1", "G1");
    put(&mut s, "G1", "=INDIRECT(F1)");
    assert_eq!(shown(&s, "G1"), "#CIRC!");
    put(&mut s, "F1", "C1");
    assert_eq!(shown(&s, "G1"), "3");
}

/// A place that a result of several cells fills, or grows into.
#[test]
fn results_that_fill_cells_are_read_too() {
    let mut s = session(&[("A1", "3"), ("C1", "=SEQUENCE(A1)")]);
    put(&mut s, "E1", "=SUM(OFFSET(C1,0,0,COUNT(C:C)))");
    put(&mut s, "E2", "=SUM(INDIRECT(\"C1#\"))");
    put(&mut s, "G1", "=OFFSET(C1,0,0,COUNT(C:C))");
    assert_eq!([shown(&s, "E1"), shown(&s, "E2")], ["6", "6"]);
    assert_eq!([shown(&s, "G1"), shown(&s, "G3")], ["1", "3"]);
    for (rows, sum) in [(5, "15"), (2, "3"), (9, "45")] {
        put(&mut s, "A1", &rows.to_string());
        assert_eq!([shown(&s, "E1"), shown(&s, "E2")], [sum, sum]);
        assert_eq!(shown(&s, &format!("G{rows}")), rows.to_string());
        assert_eq!(shown(&s, &format!("G{}", rows + 1)), "");
    }
    assert_eq!(s.recalc_report().unsupported_cells, 0);
}

/// Names of sheets and the count of them go with the sheets.
#[test]
fn sheets_are_followed() {
    let mut s = EditSession::from_workbook(book());
    put(&mut s, "L1", "=INDIRECT(\"'My Sheet'!A1\")");
    put(&mut s, "L2", "=SHEETS()");
    s.rename_sheet(1, "Other").unwrap();
    assert_eq!(shown(&s, "L1"), "#REF!");
    assert_eq!(shown(&s, "L2"), "4");
    s.undo();
    assert_eq!(shown(&s, "L1"), "7");
}

/// Many of them, each with its own cells, on a long list.
#[test]
fn a_long_list_is_worked_out() {
    let mut wb = Workbook::new("Long", jadawel_core::model::SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Data");
    for row in 0..3_000u32 {
        let number = Cell {
            value: CellValue::Number(f64::from(row)),
            ..Cell::default()
        };
        sheet.set_cell(row, 0, number);
        for (col, formula) in [
            (1, format!("A{}*2", row + 1)),
            (2, format!("INDIRECT(\"B\"&{})", 3_000 - row)),
            (3, "SUM(OFFSET(C1,0,0,2))".to_string()),
        ] {
            sheet.set_cell(
                row,
                col,
                Cell {
                    formula: Some(formula.into()),
                    ..Cell::default()
                },
            );
        }
    }
    wb.sheets.push(sheet);
    let mut s = EditSession::from_workbook(wb);
    s.set_eval_limits(jadawel_core::EvalLimits {
        max_duration: std::time::Duration::from_secs(120),
        ..Default::default()
    });
    put(&mut s, "A3000", "5000");
    assert!(!s.recalc_report().timed_out);
    assert_eq!(shown(&s, "C1"), "10000");
    assert_eq!(shown(&s, "D3000"), "15996");
}

/// Too little time: nothing may come from a cell that was not worked out yet.
#[test]
fn what_is_not_finished_is_not_shown() {
    let mut s = session(&[("A1", "1"), ("B1", "=INDIRECT(\"C1\")"), ("C1", "=A1*2")]);
    for max_steps in 0..60 {
        s.set_eval_limits(jadawel_core::EvalLimits {
            max_steps,
            ..Default::default()
        });
        put(&mut s, "A1", &(max_steps + 10).to_string());
        let now = ((max_steps + 10) * 2).to_string();
        let report = s.recalc_report().clone();
        if !report.timed_out {
            assert_eq!([shown(&s, "B1"), shown(&s, "C1")], [now.clone(), now]);
        } else if report.evaluated_coords.contains(&(0, 0, 1)) {
            assert_eq!(shown(&s, "B1"), now);
        }
    }
}

#[test]
fn a_saved_file_keeps_them() {
    let mut s = EditSession::from_workbook(book());
    let formulas = [
        "=HLOOKUP(\"Price\",A1:C4,3,FALSE)",
        "=SUM(INDIRECT(\"B2:B4\"))",
        "=OFFSET(B1,1,0,3)",
        "=FORMULATEXT(F6)",
        "=SHEETS()",
        "=LOOKUP(2,1/(A1:A9<>\"\"),B1:B9)",
    ];
    let cells = ["L1", "L2", "N1", "L4", "L5", "L6"];
    for (cell, formula) in cells.iter().zip(formulas) {
        put(&mut s, cell, formula);
    }
    let before: Vec<String> = cells.iter().map(|cell| shown(&s, cell)).collect();
    assert_eq!(before, ["20", "12", "3", "=B2+B3", "4", "5"]);
    let bytes = write_xlsx(s.workbook()).unwrap();
    let back = parse_bytes(&bytes, Some("again.xlsx"), &SecurityLimits::default()).unwrap();
    let mut s = EditSession::from_workbook(back);
    let after: Vec<String> = cells.iter().map(|cell| shown(&s, cell)).collect();
    assert_eq!(after, before);
    put(&mut s, "B4", "6");
    assert_eq!([shown(&s, "L2"), shown(&s, "N3")], ["13", "6"]);
    for (cell, typed) in cells.iter().zip(formulas) {
        let text = s.workbook().shown_formula(&formula(&s, cell)).into_owned();
        assert_eq!(format!("={text}"), typed);
    }
}
