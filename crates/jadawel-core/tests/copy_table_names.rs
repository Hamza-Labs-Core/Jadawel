// SPDX-License-Identifier: MPL-2.0
//! The names that tables get on the copy of a sheet, and the formulas that use them.
use jadawel_core::table::TableCreateOptions;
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

fn names(wb: &Workbook, sheet: usize) -> Vec<String> {
    let tables = wb.sheets[sheet].tables.iter();
    tables
        .map(|table| {
            assert_eq!(table.name, table.display_name);
            table.name.clone()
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
                    assert_eq!(names(wb, sheet), [name.clone()]);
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
            assert_eq!(names(s.workbook(), 0), [name.clone()]);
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
