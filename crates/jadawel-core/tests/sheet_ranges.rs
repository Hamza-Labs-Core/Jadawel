// SPDX-License-Identifier: MPL-2.0
//! Formulas over several sheets, such as `SUM(Jan:Mar!B2)`, after changes to these sheets.
use jadawel_core::{write_xlsx, EditSession};

#[allow(dead_code)]
mod package;
use package::Package;

/// The sheets `Total`, `Jan`, `Feb`, `Mar 3` and `Apr`, with a formula on the first one.
fn session(formula: &str) -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.rename_sheet(0, "Total").unwrap();
    for (name, number) in [("Jan", "1"), ("Feb", "2"), ("Mar 3", "4"), ("Apr", "8")] {
        s.add_sheet(name, false).unwrap();
        let sheet = s.workbook().sheets.len() - 1;
        s.set_cell_input(sheet, 1, 1, number).unwrap();
    }
    s.set_cell_input(0, 0, 0, &format!("={formula}")).unwrap();
    s
}

fn formula(s: &EditSession) -> &str {
    let cell = s.workbook().sheets[0].get_cell(0, 0).unwrap();
    cell.formula.as_deref().unwrap()
}

fn place(s: &EditSession, name: &str) -> usize {
    let mut sheets = s.workbook().sheets.iter();
    sheets.position(|sheet| sheet.name == name).unwrap()
}

#[test]
fn a_new_name_is_followed_at_both_ends() {
    for (typed, old, new, wanted) in [
        ("SUM(Jan:Apr!B2)", "Jan", "January", "SUM(January:Apr!B2)"),
        ("SUM(Jan:Apr!B2)", "Apr", "April", "SUM(Jan:April!B2)"),
        ("SUM(Jan:Apr!B2:C9)", "Apr", "Q2", "SUM('Jan:Q2'!B2:C9)"),
        ("SUM(Jan:Apr!B2)", "Jan", "يناير", "SUM('يناير:Apr'!B2)"),
        ("SUM(Jan:Apr!B2)", "Jan", "It's", "SUM('It''s:Apr'!B2)"),
        ("SUM('Jan:Mar 3'!B2)", "Mar 3", "Mar", "SUM(Jan:Mar!B2)"),
        ("SUM('Jan:Mar 3'!B:B)", "Jan", "a b", "SUM('a b:Mar 3'!B:B)"),
        // A sheet between them, and one outside, have no name there.
        ("SUM(Jan:Apr!B2)", "Feb", "x", "SUM(Jan:Apr!B2)"),
        ("Jan!B2+SUM(Jan:Apr!B2)", "Jan", "x", "x!B2+SUM(x:Apr!B2)"),
        (
            "SUM(Jan:Apr!B2)&\"Jan:Apr!B2\"",
            "Jan",
            "x",
            "SUM(x:Apr!B2)&\"Jan:Apr!B2\"",
        ),
        ("SUM([1]Jan:Apr!B2)", "Jan", "x", "SUM([1]Jan:Apr!B2)"),
    ] {
        let mut s = session(typed);
        s.rename_sheet(place(&s, old), new).unwrap();
        assert_eq!(formula(&s), wanted);
        assert!(s.undo());
        assert_eq!(formula(&s), typed);
        assert!(s.redo());
        assert_eq!(formula(&s), wanted);
        let file = Package::read(&write_xlsx(s.workbook()).unwrap());
        let sheet = file.text("xl/worksheets/sheet1.xml");
        let sheet = sheet.replace("&apos;", "'").replace("&quot;", "\"");
        let in_file = wanted.replace('&', "&amp;");
        assert!(sheet.contains(&format!("<f>{in_file}</f>")), "{sheet}");
    }
}

#[test]
fn a_deleted_end_moves_to_the_next_sheet_inside() {
    for (typed, gone, wanted) in [
        ("SUM(Jan:Apr!B2)", &["Jan"][..], "SUM(Feb:Apr!B2)"),
        ("SUM(Jan:Apr!B2)", &["Apr"], "SUM('Jan:Mar 3'!B2)"),
        ("SUM(Jan:Apr!B2)", &["Feb"], "SUM(Jan:Apr!B2)"),
        ("SUM(Jan:Apr!B2)", &["Apr", "Mar 3"], "SUM(Jan:Feb!B2)"),
        // The last one that is left.
        ("SUM(Jan:Feb!B2)", &["Feb"], "SUM(Jan!B2)"),
        ("SUM(Jan:Feb!B2)", &["Jan"], "SUM(Feb!B2)"),
        ("SUM(Jan:Feb!B2)", &["Jan", "Feb"], "SUM(#REF!)"),
        // Written from the last one to the first one.
        ("SUM(Apr:Jan!B2)", &["Apr"], "SUM('Mar 3:Jan'!B2)"),
        ("SUM(Apr:Jan!B2)", &["Jan"], "SUM(Apr:Feb!B2)"),
        ("SUM(Feb:Apr!B2)", &["Jan"], "SUM(Feb:Apr!B2)"),
    ] {
        let mut s = session(typed);
        for name in gone {
            s.delete_sheet(place(&s, name)).unwrap();
        }
        assert_eq!(formula(&s), wanted, "{typed} without {gone:?}");
        for _ in gone {
            assert!(s.undo());
        }
        assert_eq!(formula(&s), typed);
    }
}

#[test]
fn with_one_sheet_left_there_is_a_result() {
    let mut s = session("SUM(Jan:Feb!B2)");
    s.delete_sheet(place(&s, "Feb")).unwrap();
    let wb = s.workbook();
    assert_eq!(wb.sheets[0].formatted_cell_text(0, 0, wb), "1");
}

#[test]
fn new_rows_and_columns_on_one_sheet_do_not_move_the_cells() {
    for typed in [
        "SUM(Jan:Apr!B2)",
        "SUM('Jan:Mar 3'!B2:B9)",
        "SUM(Jan:Apr!B:B)",
    ] {
        for name in ["Jan", "Feb", "Mar 3", "Apr"] {
            let mut s = session(typed);
            let sheet = place(&s, name);
            s.insert_rows(sheet, 0, 1).unwrap();
            s.insert_cols(sheet, 0, 1).unwrap();
            assert_eq!(formula(&s), typed, "{name}");
            s.delete_rows(sheet, 0, 5).unwrap();
            assert_eq!(formula(&s), typed, "{name}");
        }
    }
}

#[test]
fn a_name_for_cells_of_several_sheets_follows_too() {
    let mut s = session("SUM(1)");
    let mut wb = s.workbook().clone();
    let name = "Jan:Apr!$B$2".to_owned();
    wb.defined_names.insert("Quarter".into(), name);
    s = EditSession::from_workbook(wb);
    s.rename_sheet(place(&s, "Jan"), "January").unwrap();
    s.delete_sheet(place(&s, "Apr")).unwrap();
    let names = &s.workbook().defined_names;
    assert_eq!(names["Quarter"], "'January:Mar 3'!$B$2");
}
