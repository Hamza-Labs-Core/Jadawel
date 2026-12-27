// SPDX-License-Identifier: MPL-2.0
//! References to whole columns and rows, and to sheets whose names look like cells.
mod package;

use jadawel_core::model::{ChartModel, ChartSeries};
use jadawel_core::{parse_bytes, write_xlsx, EditSession, Workbook};
use package::{Package, SALES};

/// Far away from what the formulas are about.
const AT: (u32, u32) = (200, 40);
const TITLES: &str = "_xlnm.Print_Titles";

/// A workbook with the sheets `Data` and `المبيعات`.
fn session() -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.rename_sheet(0, "Data").unwrap();
    s.add_sheet("المبيعات", true).unwrap();
    s
}

fn put(s: &mut EditSession, sheet: usize, (row, col): (u32, u32), text: &str) {
    s.set_cell_input(sheet, row, col, text).unwrap();
}

/// The only formula of a sheet, wherever it is now.
fn formula(s: &EditSession, sheet: usize) -> String {
    let cells = s.workbook().sheets[sheet].cells.values();
    let mut found = cells.filter_map(|cell| cell.formula.as_deref());
    let formula = found.next().expect("a formula").to_owned();
    assert!(found.next().is_none());
    formula
}

type Edit = fn(&mut EditSession);

/// What becomes of formulas on `Data` and on the other sheet, and that undo and redo work.
fn check(edit: Edit, cases: &[(&str, &str)]) {
    for (old, new) in cases {
        for sheet in 0..2 {
            // From another sheet, each reference needs a name.
            if sheet == 1 && !old.contains("Data!") {
                continue;
            }
            let mut s = session();
            put(&mut s, sheet, AT, &format!("={old}"));
            edit(&mut s);
            assert_eq!(formula(&s, sheet), *new, "{old}");
            assert!(s.undo());
            assert_eq!(formula(&s, sheet), *old, "undo");
            assert!(s.redo());
            assert_eq!(formula(&s, sheet), *new, "redo of {old}");
        }
    }
}

#[test]
fn whole_columns_follow_new_columns() {
    check(
        |s| {
            s.insert_cols(0, 0, 1).unwrap();
        },
        &[
            ("SUM(D:D)", "SUM(E:E)"),
            ("SUM($D:$F)", "SUM($E:$G)"),
            ("SUM(D:$B)", "SUM(E:$C)"),
            ("SUM(Data!D:D)*2", "SUM(Data!E:E)*2"),
            ("SUM('Data'!$D:$D,Data!B2)", "SUM('Data'!$E:$E,Data!C2)"),
            ("SUM(1:2)", "SUM(1:2)"),
            ("SUM(A:XFD)", "SUM(A:XFD)"),
            ("SUM(C1:XFD1)", "SUM(D1:XFD1)"),
            ("\"D:D\"&SUM(D:D)", "\"D:D\"&SUM(E:E)"),
            ("D+SUM(Table[D:D])", "D+SUM(Table[D:D])"),
            ("SUM('المبيعات'!D:D)", "SUM('المبيعات'!D:D)"),
            ("SUM([1]Data!D:D)", "SUM([1]Data!D:D)"),
        ],
    );
    // In the middle, and behind.
    check(
        |s| {
            s.insert_cols(0, 4, 2).unwrap();
        },
        &[
            ("SUM($D:$F)", "SUM($D:$H)"),
            ("SUM(Data!B:D)", "SUM(Data!B:D)"),
        ],
    );
}

#[test]
fn whole_columns_follow_deleted_columns() {
    check(
        |s| {
            s.delete_cols(0, 3, 1).unwrap();
        },
        &[
            ("SUM(D:D)", "SUM(#REF!)"),
            ("SUM(Data!$D:$D)", "SUM(#REF!)"),
            ("SUM($D:$F)", "SUM($D:$E)"),
            ("SUM(B:D)", "SUM(B:C)"),
            ("SUM(Data!F:F)", "SUM(Data!E:E)"),
            ("SUM(D:$B)", "SUM(C:$B)"),
            ("SUM(4:4)", "SUM(4:4)"),
            ("SUM(A:XFD)", "SUM(A:XFD)"),
        ],
    );
    check(
        |s| {
            s.delete_cols(0, 4, 4).unwrap();
        },
        &[("SUM(B:F)", "SUM(B:D)"), ("SUM(F:J)", "SUM(E:F)")],
    );
}

#[test]
fn whole_rows_follow_too() {
    check(
        |s| {
            s.insert_rows(0, 0, 1).unwrap();
        },
        &[
            ("SUM(4:4)", "SUM(5:5)"),
            ("SUM(Data!$1:$2)", "SUM(Data!$2:$3)"),
            ("SUM(D:D)", "SUM(D:D)"),
            ("SUM(1:1048576)", "SUM(1:1048576)"),
            ("SUM(A1:A1048576)", "SUM(A1:A1048576)"),
        ],
    );
    check(
        |s| {
            s.delete_rows(0, 1, 2).unwrap();
        },
        &[
            ("SUM(2:3)", "SUM(#REF!)"),
            ("SUM($1:$2)", "SUM($1:$1)"),
            ("SUM(Data!3:6)", "SUM(Data!2:4)"),
        ],
    );
}

#[test]
fn sheets_with_arabic_names_are_followed() {
    let mut s = session();
    put(
        &mut s,
        0,
        AT,
        "=SUM(المبيعات!D:D)+SUM('المبيعات'!$1:$2)+SUM(D:D)",
    );
    s.insert_cols(1, 0, 1).unwrap();
    s.insert_rows(1, 0, 1).unwrap();
    assert_eq!(
        formula(&s, 0),
        "SUM(المبيعات!E:E)+SUM('المبيعات'!$2:$3)+SUM(D:D)"
    );
}

/// The name and the print titles as they are saved, and the values of the chart.
fn elsewhere(wb: &Workbook) -> [String; 3] {
    let saved = Package::read(&write_xlsx(wb).unwrap());
    let book = saved.text("xl/workbook.xml");
    let name = |name: &str| {
        let (_, rest) = book.split_once(&format!("name=\"{name}\"")).expect(name);
        let (_, rest) = rest.split_once('>').unwrap();
        rest.split_once('<').unwrap().0.to_owned()
    };
    let chart = wb.sheets[0].charts.first();
    let values = chart.and_then(|chart| chart.series[0].values_formula.clone());
    [name("Total"), name(TITLES), values.unwrap_or_default()]
}

#[test]
fn names_print_titles_and_charts_follow() {
    let names = format!(
        r#"<definedNames><definedName name="{TITLES}" localSheetId="0">Sales!$A:$B,Sales!$1:$2</definedName><definedName name="Total">Sales!$D:$D</definedName></definedNames>"#
    );
    let package = Package::new().after("xl/workbook.xml", "</sheets>", &names);
    let mut wb = parse_bytes(&package.bytes(), Some("a.xlsx"), &Default::default()).unwrap();
    wb.sheets[0].charts.push(ChartModel {
        series: vec![ChartSeries {
            values_formula: Some("Sales!$D:$D".into()),
            ..Default::default()
        }],
        ..Default::default()
    });
    let mut s = EditSession::from_workbook(wb);
    let old = elsewhere(s.workbook());
    s.insert_cols(0, 0, 1).unwrap();
    s.insert_rows(0, 0, 1).unwrap();
    assert_eq!(
        elsewhere(s.workbook()),
        ["Sales!$E:$E", "Sales!$B:$C,Sales!$2:$3", "Sales!$E:$E"]
    );
    assert!(s.undo() && s.undo());
    assert_eq!(elsewhere(s.workbook()), old);
    s.delete_cols(0, 1, 3).unwrap();
    assert_eq!(
        elsewhere(s.workbook()),
        ["#REF!", "Sales!$A:$A,Sales!$1:$2", "#REF!"]
    );
}

#[test]
fn whole_columns_of_a_deleted_sheet_are_gone() {
    let mut s = session();
    put(&mut s, 1, AT, "=SUM(Data!D:D)+SUM(Data!1:1)");
    s.delete_sheet(0).unwrap();
    assert_eq!(formula(&s, 0), "SUM(#REF!)+SUM(#REF!)");

    // Names without a sheet mean the first one.
    let mut wb = session().workbook().clone();
    wb.defined_names.insert("A_".into(), "$D:$D".into());
    wb.defined_names.insert("B_".into(), "$1:$2".into());
    let mut s = EditSession::from_workbook(wb);
    s.delete_sheet(0).unwrap();
    let names: Vec<_> = s.workbook().defined_names.values().collect();
    assert_eq!(names, ["#REF!", "#REF!"]);
}

/// Names that Excel takes for a cell, or for a value, unless they are in quotes.
const LIKE_CELLS: [&str; 10] = [
    "Q1", "FY24", "xfd9", "R1C1", "RC", "r", "C", "R2", "C10", "TRUE",
];

#[test]
fn a_new_name_that_looks_like_a_cell_is_in_quotes() {
    for name in LIKE_CELLS {
        let mut s = session();
        put(&mut s, 0, (0, 0), "7");
        put(&mut s, 1, AT, "=Data!A1+SUM(Data!$A$1:$A$2)");
        s.rename_sheet(0, name).unwrap();
        assert_eq!(
            formula(&s, 1),
            format!("'{name}'!A1+SUM('{name}'!$A$1:$A$2)")
        );
        let wb = s.workbook();
        assert_eq!(wb.sheets[1].formatted_cell_text(AT.0, AT.1, wb), "14");
    }
    for name in [
        "Income",
        "Income_2025",
        "Query",
        "Total1",
        "Area51b",
        "Cost",
    ] {
        let mut s = session();
        put(&mut s, 1, AT, "=Data!A1");
        s.rename_sheet(0, name).unwrap();
        assert_eq!(formula(&s, 1), format!("{name}!A1"));
    }
}

#[test]
fn a_name_that_looks_like_a_cell_is_read_and_saved_either_way() {
    for name in LIKE_CELLS {
        for typed in [name.to_owned(), format!("'{name}'")] {
            let mut s = session();
            s.rename_sheet(0, name).unwrap();
            put(&mut s, 0, (0, 0), "7");
            put(&mut s, 1, AT, &format!("={typed}!A1&\"{name}!A1\""));
            let shown = format!("7{name}!A1");
            let wb = s.workbook();
            let text = wb.sheets[1].formatted_cell_text(AT.0, AT.1, wb);
            assert_eq!(text, shown, "{typed}");
            s.insert_cols(0, 0, 1).unwrap();
            assert_eq!(formula(&s, 1), format!("{typed}!B1&\"{name}!A1\""));

            let bytes = write_xlsx(s.workbook()).unwrap();
            let xml = Package::read(&bytes);
            let sheet = xml.text("xl/worksheets/sheet2.xml");
            let sheet = sheet.replace("&apos;", "'").replace("&quot;", "\"");
            let file = format!("<f>'{name}'!B1&amp;\"{name}!A1\"</f>");
            assert!(sheet.contains(&file), "{sheet}");
        }
    }
}

#[test]
fn names_and_charts_of_such_a_sheet_are_saved_in_quotes() {
    let mut s =
        EditSession::open(&Package::new().bytes(), Some("a.xlsx"), &Default::default()).unwrap();
    s.rename_sheet(0, "Q1").unwrap();
    let mut wb = s.workbook().clone();
    wb.defined_names.insert("Total".into(), "Q1!$A$1".into());
    let saved = Package::read(&write_xlsx(&wb).unwrap());
    let book = saved.text("xl/workbook.xml").replace("&apos;", "'");
    assert!(book.contains(">'Q1'!$A$1<"), "{book}");
    assert!(saved.parts.contains_key(SALES));
}

#[test]
fn only_references_in_the_shifted_band_follow_cells() {
    use jadawel_core::model::MergedRange;
    check(
        |s| {
            s.shift_cells(0, MergedRange::clamped(4, 1, 4, 1), true, false)
                .unwrap();
        },
        &[
            ("B5+$B$6+A5", "B6+$B$7+A5"),
            ("SUM(A5:C5,B4:B7)", "SUM(A5:C5,B4:B8)"),
            ("Data!B5+Data!C5", "Data!B6+Data!C5"),
            ("SUM(B:B)", "SUM(B:B)"),
        ],
    );
    check(
        |s| {
            s.shift_cells(0, MergedRange::clamped(4, 1, 5, 1), true, true)
                .unwrap();
        },
        &[
            ("B5+B7", "#REF!+B5"),
            ("SUM(B4:B8,A5:C5)", "SUM(B4:B6,A5:C5)"),
            ("SUM(B5:B6)", "SUM(#REF!)"),
        ],
    );
    check(
        |s| {
            s.shift_cells(0, MergedRange::clamped(4, 1, 4, 2), false, true)
                .unwrap();
        },
        &[
            ("Data!D5+Data!D4", "Data!B5+Data!D4"),
            ("C5+D5", "#REF!+B5"),
        ],
    );
}
