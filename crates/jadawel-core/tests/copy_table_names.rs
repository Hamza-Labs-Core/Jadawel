// SPDX-License-Identifier: MPL-2.0
//! The names that tables get on the copy of a sheet, and the formulas that use them.
use jadawel_core::formula::shown_formula;
use jadawel_core::table::TableCreateOptions;
use jadawel_core::table_xml::{rewrite_structured_refs_in_formula, StructuredRefRewrite};
use jadawel_core::{parse_bytes, write_xlsx, CellValue, EditSession, SecurityLimits, Workbook};

/// Tables with these names beside each other, in A1:A3, C1:C3 and so on. Under each is its sum,
/// and row 6 of the second sheet has the same sums.
fn book(names: &[&str]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    let other = s.add_sheet("Other", false).unwrap();
    for (index, name) in names.iter().enumerate() {
        let col = index as u32 * 2;
        let first = index * 10 + 1;
        let cells = ["Amount".into(), first.to_string(), (first + 1).to_string()];
        for (row, text) in cells.iter().enumerate() {
            s.set_cell_input(0, row as u32, col, text).unwrap();
        }
        let options = TableCreateOptions {
            name: Some((*name).into()),
            ..TableCreateOptions::default()
        };
        s.create_table(0, 0, col, 2, col, options).unwrap();
        for sheet in [0, other] {
            let formula = format!("=SUM({name}[Amount])");
            s.set_cell_input(sheet, 5, col, &formula).unwrap();
        }
    }
    s
}

fn names(wb: &Workbook, sheet: usize) -> Vec<&str> {
    let tables = wb.sheets[sheet].tables.iter();
    tables
        .map(|table| {
            assert_eq!(table.name, table.display_name);
            table.name.as_str()
        })
        .collect()
}

fn sum(wb: &Workbook, sheet: usize, col: u32) -> (String, CellValue) {
    let cell = wb.sheets[sheet].get_cell(5, col).unwrap();
    (
        cell.formula.as_deref().unwrap().to_owned(),
        cell.value.clone(),
    )
}

fn reopened(wb: &Workbook) -> Workbook {
    let bytes = write_xlsx(wb).unwrap();
    parse_bytes(&bytes, Some("book.xlsx"), &SecurityLimits::default()).unwrap()
}

#[test]
fn a_sheet_with_a_long_table_name_is_copied() {
    for letter in ["x", "ن"] {
        for count in [253, 254, 255] {
            let name = letter.repeat(count);
            let mut s = book(&[&name]);
            let kept = letter.repeat(count.min(254));
            let (first, second) = (format!("{kept}2"), format!("{kept}3"));
            assert_eq!(s.copy_sheet(0, None).unwrap(), 2);
            assert_eq!(s.copy_sheet(0, None).unwrap(), 3);

            let check = |wb: &Workbook| {
                for (sheet, name) in [(0, &name), (2, &first), (3, &second)] {
                    assert_eq!(names(wb, sheet), [name.as_str()]);
                    let wanted = format!("SUM({name}[Amount])");
                    assert_eq!(sum(wb, sheet, 0), (wanted, CellValue::Number(3.)));
                }
                // Another sheet still means the original.
                assert_eq!(sum(wb, 1, 0).0, format!("SUM({name}[Amount])"));
                let mut ids = [0, 2, 3].map(|sheet| wb.sheets[sheet].tables[0].id);
                ids.sort_unstable();
                assert!(ids[0] < ids[1] && ids[1] < ids[2]);
            };
            check(s.workbook());
            check(&reopened(s.workbook()));
            assert!(s.undo() && s.undo());
            assert_eq!(s.workbook().sheets.len(), 2);
            assert_eq!(names(s.workbook(), 0), [name.as_str()]);
            assert!(s.redo() && s.redo());
            check(s.workbook());

            // Each copy counts its own cells.
            s.set_cell_input(2, 1, 0, "5").unwrap();
            let values = [0, 1, 2, 3].map(|sheet| sum(s.workbook(), sheet, 0).1);
            assert_eq!(values, [3., 3., 7., 3.].map(CellValue::Number));
        }
    }
}

/// Without their last letter, the two names are the same.
#[test]
fn long_names_that_differ_at_the_end_stay_apart() {
    let long = "x".repeat(254);
    let (a, b) = (format!("{long}a"), format!("{long}b"));
    let mut s = book(&[&a, &b]);
    let copy = s.duplicate_sheet(0).unwrap();
    let wb = s.workbook();
    let wanted = [format!("{long}2"), format!("{long}3")];
    assert_eq!(names(wb, copy), wanted);
    for (col, name, value) in [(0, &wanted[0], 3.), (2, &wanted[1], 23.)] {
        let formula = format!("SUM({name}[Amount])");
        assert_eq!(sum(wb, copy, col), (formula, CellValue::Number(value)));
    }
}

/// The new name of the first table is the old one of the second.
#[test]
fn formulas_of_an_imported_sheet_follow_one_table_only() {
    let source = book(&["Sales", "Sales2"]);
    let mut s = EditSession::new_blank(false);
    let at = s.import_sheet(source.workbook(), 0).unwrap();
    let wb = s.workbook();
    let names = names(wb, at);
    for (col, name, value) in [(0, &names[0], 3.), (2, &names[1], 23.)] {
        let formula = format!("SUM({name}[Amount])");
        assert_eq!(sum(wb, at, col), (formula, CellValue::Number(value)));
    }
}

/// `Sales3` is the next free name for a table, if only the tables count.
#[test]
fn a_table_does_not_take_a_name_that_formulas_use() {
    let on_sheet = |sheet: &str| format!("'{sheet}'!$C$2");
    for is_import in [true, false] {
        // The name, and its value before and after C2 gets another number.
        for (is_local, is_cell, before, after) in [
            (true, false, Some(42.), Some(42.)),
            (true, true, Some(11.), Some(21.)),
            (false, true, Some(11.), Some(21.)),
            // This one stays in its workbook.
            (false, false, Some(42.), Some(42.)),
        ] {
            let stays = is_import && !is_local && !is_cell;
            let (before, after) = if stays { (None, None) } else { (before, after) };
            let case = format!("{is_import} {is_local} {is_cell}");
            let mut source = book(&["Sales2", "Sales"]);
            let formula = match is_cell {
                true => on_sheet(&source.workbook().sheets[0].name),
                false => "42".into(),
            };
            let scope = is_local.then_some(0);
            source
                .set_name(scope, None, "Sales3", &formula, "")
                .unwrap();
            for (col, formula) in [(0, "=SUM(Sales2)"), (2, "=SUM(Sales)"), (4, "=Sales3")] {
                source.set_cell_input(0, 6, col, formula).unwrap();
            }

            let check = |wb: &Workbook, sheet: usize, sales: f64, own: Option<f64>| {
                assert_eq!(names(wb, sheet), ["Sales22", "Sales4"], "{case}");
                for (col, wanted, value) in [
                    (0, "SUM(Sales22)", Some(3.)),
                    (2, "SUM(Sales4)", Some(sales)),
                    (4, "Sales3", own),
                ] {
                    let cell = wb.sheets[sheet].get_cell(6, col).unwrap();
                    // A file has `Sales4[]` for the whole table.
                    let formula = cell.formula.as_deref().unwrap().replace("[]", "");
                    assert_eq!(formula, wanted, "{case}");
                    // A formula with an unknown name can keep the result that it had.
                    if let Some(value) = value {
                        assert_eq!(cell.value, CellValue::Number(value), "{case}");
                    }
                }
            };
            let (mut s, at) = if is_import {
                let mut s = EditSession::new_blank(false);
                let at = s.import_sheet(source.workbook(), 0).unwrap();
                (s, at)
            } else {
                let at = source.copy_sheet(0, None).unwrap();
                (source, at)
            };
            check(s.workbook(), at, 23., before);
            let file = reopened(s.workbook());
            check(&file, at, 23., before);
            // The values above can come from the file. These do not.
            let mut file = EditSession::from_workbook(file);
            file.set_cell_input(at, 1, 2, "21").unwrap();
            check(file.workbook(), at, 33., after);

            assert!(s.undo());
            assert_eq!(s.workbook().sheets.len(), at, "{case}");
            assert!(s.redo());
            check(s.workbook(), at, 23., before);
            s.set_cell_input(at, 1, 2, "21").unwrap();
            check(s.workbook(), at, 33., after);
        }
    }
}

/// What `Sales` means to a formula is up to the workbook that it was written in.
#[test]
fn an_imported_formula_keeps_the_meaning_of_a_name() {
    for is_name in [false, true] {
        let mut source = book(&["Sales"]).workbook().clone();
        if is_name {
            // A file can have both. The name goes first.
            let cell = format!("'{}'!$A$3", source.sheets[0].name);
            source.defined_names.insert("Sales".into(), cell);
        }
        let mut source = EditSession::from_workbook(source);
        source.set_cell_input(0, 6, 0, "=SUM(Sales)").unwrap();
        let mut s = EditSession::new_blank(false);
        s.set_name(None, None, "Sales", "7", "").unwrap();
        let at = s.import_sheet(source.workbook(), 0).unwrap();
        // So that it is calculated here.
        s.set_cell_input(at, 2, 0, "20").unwrap();
        let wb = s.workbook();
        assert_eq!(names(wb, at), ["Sales2"]);
        let whole = ("SUM(Sales2[Amount])".to_owned(), CellValue::Number(21.));
        assert_eq!(sum(wb, at, 0), whole);
        let cell = wb.sheets[at].get_cell(6, 0).unwrap();
        let (formula, value) = match is_name {
            true => ("SUM(Sales)", 20.),
            false => ("SUM(Sales2)", 21.),
        };
        assert_eq!(cell.formula.as_deref(), Some(formula));
        assert_eq!(cell.value, CellValue::Number(value));
    }
}

/// The table becomes `Sales3`, which these formulas give to values of their own.
#[test]
fn a_formula_with_names_of_its_own_still_means_the_table() {
    // The formula, the one on the new sheet, and what it gives without the sum of the table and
    // for each time that the sum is in it.
    let formulas = [
        (
            "LET(Sales3,42,SUM(Sales))",
            "LET(Sales3,42,SUM(Sales3[]))",
            (0., 1.),
        ),
        (
            "LET(Sales3,42,x,SUM(Sales),x+Sales3)",
            "LET(Sales3,42,x,SUM(Sales3[]),x+Sales3)",
            (42., 1.),
        ),
        // A value does not know its own name yet.
        (
            "LET(Sales3,SUM(Sales),Sales3*2)",
            "LET(Sales3,SUM(Sales3),Sales3*2)",
            (0., 2.),
        ),
        (
            "LET(Sales,SUM(Sales),Sales+1)",
            "LET(Sales,SUM(Sales3),Sales+1)",
            (1., 1.),
        ),
        (
            "LAMBDA(Sales3,SUM(Sales)+Sales3)(42)",
            "LAMBDA(Sales3,SUM(Sales3[])+Sales3)(42)",
            (42., 1.),
        ),
        (
            "LET(Sales3,1,SUM(LAMBDA(Sales,Sales+Sales3)(2),SUM(Sales)))",
            "LET(Sales3,1,SUM(LAMBDA(Sales,Sales+Sales3)(2),SUM(Sales3[])))",
            (3., 1.),
        ),
        (
            "LET(Sales3,1,Sales3)+SUM(Sales)+SUM(Sales[Amount])",
            "LET(Sales3,1,Sales3)+SUM(Sales3)+SUM(Sales3[Amount])",
            (1., 2.),
        ),
        // In parentheses it is a name, too.
        (
            "LET((Sales3),42,SUM(Sales))",
            "LET((Sales3),42,SUM(Sales3[]))",
            (0., 1.),
        ),
        (
            "LET( ( (Sales3) ) ,1,y,SUM(Sales),y+Sales3)",
            "LET( ( (Sales3) ) ,1,y,SUM(Sales3[]),y+Sales3)",
            (1., 1.),
        ),
        (
            "LAMBDA((Sales3),SUM(Sales)+Sales3)(42)",
            "LAMBDA((Sales3),SUM(Sales3[])+Sales3)(42)",
            (42., 1.),
        ),
        (
            "LAMBDA(([Sales3]),SUM(Sales))()",
            "LAMBDA(([Sales3]),SUM(Sales3[]))()",
            (0., 1.),
        ),
        // With a column it is always the table, also after a space.
        (
            "LET(Sales,42,SUM(Sales [Amount]))",
            "LET(Sales,42,SUM(Sales3[Amount]))",
            (0., 1.),
        ),
        (
            "LET(Sales3,42,SUM(Sales [Amount])+Sales3)",
            "LET(Sales3,42,SUM(Sales3[Amount])+Sales3)",
            (42., 1.),
        ),
        (
            "LAMBDA(Sales,SUM(Sales [Amount])+Sales)(2)",
            "LAMBDA(Sales,SUM(Sales3[Amount])+Sales)(2)",
            (2., 1.),
        ),
        (
            "LET((Sales),1,SUM(Sales  [[#Data],[Amount]])+(Sales))",
            "LET((Sales),1,SUM(Sales3[[#Data],[Amount]])+(Sales))",
            (1., 1.),
        ),
        ("SUM(Sales [Amount])", "SUM(Sales3[Amount])", (0., 1.)),
        // A call is one of the function, also where a value has its name.
        (
            "LET((SUM),42,SUM(Sales)+SUM)",
            "LET((SUM),42,SUM(Sales3)+SUM)",
            (42., 1.),
        ),
        (
            "LET (SUM,42,SUM (Sales)+SUM)",
            "LET (SUM,42,SUM (Sales3)+SUM)",
            (42., 1.),
        ),
        (
            "LAMBDA((SUM),SUM(Sales)+SUM)(42)",
            "LAMBDA((SUM),SUM(Sales3)+SUM)(42)",
            (42., 1.),
        ),
        (
            "LET(XOR,42,Sales3,1,SUM(Sales)+XOR+XOR (Sales3,1))",
            "LET(XOR,42,Sales3,1,SUM(Sales3[])+XOR+XOR (Sales3,1))",
            (42., 1.),
        ),
        // No table at all.
        ("LET(Sales,42,Sales+1)", "LET(Sales,42,Sales+1)", (43., 0.)),
    ];
    let mut source = book(&["Sales"]);
    source.set_name(Some(1), None, "Sales2", "7", "").unwrap();
    for (row, (formula, _, _)) in formulas.iter().enumerate() {
        let formula = format!("={formula}");
        source.set_cell_input(0, row as u32, 4, &formula).unwrap();
    }
    let value = |wb: &Workbook, sheet: usize, row: usize, col: u32| {
        let cell = wb.sheets[sheet].get_cell(row as u32, col).unwrap();
        cell.value.clone()
    };
    let check = |wb: &Workbook, sheet: usize, name: &str, sum: f64| {
        assert_eq!(names(wb, sheet), [name]);
        for (row, (old, new, (plain, times))) in formulas.iter().enumerate() {
            let wanted = CellValue::Number(plain + times * sum);
            assert_eq!(value(wb, sheet, row, 4), wanted, "{old}");
            let cell = wb.sheets[sheet].get_cell(row as u32, 4).unwrap();
            let formula = shown_formula(cell.formula.as_deref().unwrap());
            // A file has the brackets after each whole table.
            let plain = |text: &str| text.replace("[]", "");
            let wanted = if name == "Sales" { old } else { new };
            assert_eq!(plain(&formula), plain(wanted));
            if wanted.contains("[]") {
                assert_eq!(formula, *wanted);
            }
        }
    };
    check(source.workbook(), 0, "Sales", 3.);

    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "42").unwrap();
    let here = [
        "=LET(Sales3,A1,Sales3+1)",
        "=LET((Sales3),A1,Sales3+1)",
        "=LAMBDA((Sales3),Sales3+1)(A1)",
    ];
    for (col, formula) in (1..).zip(here) {
        s.set_cell_input(0, 0, col, formula).unwrap();
    }
    let all_here = |wb: &Workbook, wanted: f64| {
        let values = [1, 2, 3].map(|col| value(wb, 0, 0, col));
        assert_eq!(values, [wanted; 3].map(CellValue::Number));
    };
    let at = s.import_sheet(source.workbook(), 0).unwrap();
    check(s.workbook(), at, "Sales3", 3.);
    assert!(s.undo());
    assert_eq!(s.workbook().sheets.len(), at);
    assert!(s.redo());
    check(s.workbook(), at, "Sales3", 3.);

    let file = EditSession::from_workbook(reopened(s.workbook()));
    for mut s in [s, file] {
        check(s.workbook(), at, "Sales3", 3.);
        // Not only what the file says.
        s.recalculate_in_place_with_date(None).unwrap();
        check(s.workbook(), at, "Sales3", 3.);
        all_here(s.workbook(), 43.);
        s.set_cell_input(at, 1, 0, "5").unwrap();
        check(s.workbook(), at, "Sales3", 7.);
        let mut again = EditSession::from_workbook(reopened(s.workbook()));
        again.recalculate_in_place_with_date(None).unwrap();
        check(again.workbook(), at, "Sales3", 7.);
        again.set_cell_input(at, 1, 0, "1").unwrap();
        check(again.workbook(), at, "Sales3", 3.);
        assert!(s.undo());
        check(s.workbook(), at, "Sales3", 3.);
        assert!(s.redo());
        check(s.workbook(), at, "Sales3", 7.);
        // The formulas that were here before do not know the new table.
        s.set_cell_input(0, 0, 0, "1").unwrap();
        all_here(s.workbook(), 2.);
    }
    // The source did not change.
    check(source.workbook(), 0, "Sales", 3.);

    // A copy in the same workbook gets `Sales3`, too.
    let copy = source.copy_sheet(0, None).unwrap();
    source.set_cell_input(copy, 1, 0, "5").unwrap();
    for wb in [source.workbook(), &reopened(source.workbook())] {
        check(wb, copy, "Sales3", 7.);
        check(wb, 0, "Sales", 3.);
    }
}

#[test]
fn a_table_of_a_file_without_a_right_name_is_copied() {
    for wrong in ["not a name", "R1C1", ""] {
        let mut wb = book(&["Sales"]).workbook().clone();
        let table = &mut wb.sheets[0].tables[0];
        table.name = wrong.into();
        table.display_name = wrong.into();
        let mut s = EditSession::from_workbook(wb);
        let copy = s.copy_sheet(0, None).unwrap();
        assert_eq!(names(s.workbook(), copy), ["Table2"]);
    }
}

#[test]
fn spaces_before_a_column_change_nothing_else() {
    let rename = |formula: &str| {
        let action = StructuredRefRewrite::RenameTable {
            old_table: "Sales",
            new_table: "New",
        };
        rewrite_structured_refs_in_formula(formula, &action)
    };
    for (formula, wanted) in [
        ("Sales [a]:Sales\n[b]", "New[a]:New[b]"),
        ("LET((New),1,Sales)+Sales", "LET((New),1,New[])+New"),
        // Two references with what they share, the second one in another workbook.
        ("Sales [1]Sheet1!A1", "New [1]Sheet1!A1"),
    ] {
        assert_eq!(rename(formula), wanted);
    }
    for same in ["Other [a]+[a]", "\"Sales [a]\"", "LET(Sales,1,Sales )"] {
        assert_eq!(rename(same), same);
    }
}
