// SPDX-License-Identifier: MPL-2.0
//! The viewer marks the results that were out of date when the file was saved, as the editor does.
use jadawel_core::{write_xlsx, EditSession, MetricTextMeasurer, OldResult};
use jadawel_slint::ViewerState;

#[path = "../../jadawel-core/tests/package/mod.rs"]
mod package;
use package::{Package, SALES};

/// The sheets of the file. The first and the third one are hidden.
const SECRET: usize = 0;
const COSTS: usize = 1;
const DRAFT: usize = 2;
const YEAR: usize = 3;
const NOTES: usize = 4;

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("a.xlsx"), &Default::default()).unwrap()
}

fn view(s: &EditSession) -> ViewerState {
    let bytes = write_xlsx(s.workbook()).unwrap();
    ViewerState::from_bytes(&bytes, Some("a.xlsx")).unwrap()
}

/// The cells with a mark on the sheet that the viewer shows, row by row.
fn marked(st: &ViewerState) -> Vec<(u32, u32)> {
    let sheet = st.current_sheet();
    let list =
        (st.layout).build_display_list(&st.workbook, sheet, &st.viewport, &MetricTextMeasurer);
    let mut cells = list.old_cells;
    cells.sort_unstable();
    cells.dedup();
    cells
}

/// A file of another program with two results that fill several cells, which cannot be worked out
/// here, and with formulas on other sheets that read them.
fn book() -> EditSession {
    let mut s = EditSession::new_blank(false);
    for name in ["Costs", "Draft", "Year", "Notes"] {
        s.add_sheet(name, false).unwrap();
    }
    for (sheet, row, col, input) in [
        (SECRET, 8, 0, "1"),
        (SECRET, 0, 2, "=SEQUENCE(2,1,A9)"),
        (COSTS, 0, 1, "1"),
        (COSTS, 0, 5, "=SEQUENCE(3,1,B1)"),
        (COSTS, 0, 3, "=SUM(F1:F3)"),
        (COSTS, 4, 0, "=1+1"),
        (DRAFT, 4, 0, "=Costs!D1*2"),
        (YEAR, 1, 4, "=Sheet1!C2+1"),
        (YEAR, 6, 2, "=Costs!D1*12"),
        (YEAR, 7, 2, "=2+2"),
        (NOTES, 4, 0, "=3+3"),
    ] {
        s.set_cell_input(sheet, row, col, input).unwrap();
    }
    s.hide_sheet(SECRET).unwrap();
    s.hide_sheet(DRAFT).unwrap();
    let mut file = Package::read_all(&write_xlsx(s.workbook()).unwrap());
    let mut changed = 0;
    for (path, data) in &mut file.parts {
        if path.starts_with("xl/worksheets/") && path.ends_with(".xml") {
            let text = std::str::from_utf8(data).unwrap();
            changed += text.matches("_xlfn.SEQUENCE(").count();
            *data = text
                .replace("_xlfn.SEQUENCE(", "_xlfn.STOCKHISTORY(")
                .into_bytes();
        }
    }
    assert_eq!(changed, 2);
    open(&file.bytes())
}

#[test]
fn results_that_were_out_of_date_are_marked_on_each_sheet_of_the_viewer() {
    let mut s = book();
    let mut st = view(&s);
    for sheet in 0..3 {
        st.select_sheet(sheet);
        assert_eq!(marked(&st).len(), 0, "sheet {sheet} is as it was saved");
    }

    s.set_cell_input(COSTS, 0, 1, "5").unwrap();
    s.set_cell_input(SECRET, 8, 0, "5").unwrap();
    let mut st = view(&s);
    let names = |st: &ViewerState| -> Vec<String> {
        let sheets = st.workbook.sheets.iter();
        sheets.map(|sheet| sheet.name.to_string()).collect()
    };
    assert_eq!(names(&st), ["Costs", "Year", "Notes"]);
    // All cells of the result, and the one that reads them. It is the first sheet that is shown.
    let costs = [(0, 3), (0, 5), (1, 5), (2, 5)];
    assert_eq!(marked(&st), costs);
    st.select_sheet(1);
    assert_eq!(marked(&st), [(1, 4), (6, 2)]);
    st.select_sheet(2);
    assert_eq!(marked(&st).len(), 0, "nothing is old there");
    st.select_sheet(0);
    assert_eq!(marked(&st), costs);

    // The reasons are about the sheets that are left, and nothing of a hidden one is there.
    let old = st.workbook.old_results();
    let places: Vec<_> = old.keys().copied().collect();
    assert_eq!(places, [(0, 0, 3), (0, 0, 5), (1, 1, 4), (1, 6, 2)]);
    assert_eq!(old[&(0, 0, 3)], OldResult::Reads((0, 0, 5)));
    assert_eq!(old[&(1, 1, 4)], OldResult::Formula);
    assert_eq!(old[&(1, 6, 2)], OldResult::Reads((0, 0, 5)));
}

/// A name that is not known can be one of a hidden sheet, which the viewer does not tell.
#[test]
fn a_reason_in_the_viewer_names_no_hidden_sheet() {
    let (hidden, plain) = (None, Some("MissingName"));
    let cells = [
        ("Secret!MissingName", "Secret!MissingName", hidden),
        ("SECRET!MissingName", "SECRET!MissingName", hidden),
        (
            "'Bob''s Plan'!MissingName",
            "Bob's Plan!MissingName",
            hidden,
        ),
        (
            "'Sheet1:Secret'!MissingName",
            "Sheet1:Secret!MissingName",
            hidden,
        ),
        (
            "'My Costs'!MissingName",
            "My Costs!MissingName",
            Some("My Costs!MissingName"),
        ),
        (
            "'my costs'!MissingName",
            "my costs!MissingName",
            Some("my costs!MissingName"),
        ),
        ("MissingName", "MissingName", plain),
    ];
    let mut s = EditSession::new_blank(false);
    for name in ["Secret", "Bob's Plan", "My Costs"] {
        s.add_sheet(name, false).unwrap();
    }
    s.set_cell_input(0, 0, 0, "1").unwrap();
    for row in 0..cells.len() as u32 {
        let input = format!("=A1+{}", row + 11);
        s.set_cell_input(0, row, 1, &input).unwrap();
    }
    s.set_cell_input(0, 0, 2, "=B1*2").unwrap();
    s.hide_sheet(1).unwrap();
    s.hide_sheet(2).unwrap();
    let mut file = Package::read_all(&write_xlsx(s.workbook()).unwrap());
    for (row, (written, ..)) in cells.iter().enumerate() {
        let from = format!("<f>A1+{}</f>", row + 11);
        file = file.replace(SALES, &from, &format!("<f>A1+{written}</f>"));
    }
    let mut s = open(&file.bytes());
    assert_eq!(marked(&view(&s)).len(), 0);
    s.set_cell_input(0, 0, 0, "5").unwrap();

    // The editor has all sheets and says which name it is, also after the file is opened again.
    let again = open(&write_xlsx(s.workbook()).unwrap());
    let st = view(&s);
    assert_eq!(st.workbook.sheets.len(), 2);
    let old = st.workbook.old_results();
    for (row, (written, name, left)) in (0..).zip(cells) {
        let at = (0, row, 1);
        for s in [&s, &again] {
            let why = &s.workbook().old_results()[&at];
            assert_eq!(why, &OldResult::Name(name.into()), "{written}");
        }
        let wanted = left.map_or(OldResult::Formula, |name| OldResult::Name(name.into()));
        assert_eq!(old[&at], wanted, "{written}");
    }
    assert_eq!(old[&(0, 0, 2)], OldResult::Reads((0, 0, 1)));
    assert_eq!(old.len(), cells.len() + 1);
    // Each of them has its mark, whatever the reason is.
    let mut places: Vec<_> = (0..cells.len() as u32).map(|row| (row, 1)).collect();
    places.push((0, 2));
    places.sort_unstable();
    assert_eq!(marked(&st), places);
    assert!(s.undo());
    assert_eq!(marked(&view(&s)).len(), 0);
}

/// A new result has no mark, and neither do those that read it.
#[test]
fn a_new_result_has_no_mark_in_the_viewer() {
    let mut s = book();
    s.set_cell_input(COSTS, 0, 1, "5").unwrap();
    assert_eq!(marked(&view(&s)).len(), 4);
    s.set_cell_input(COSTS, 0, 5, "=SEQUENCE(3,1,B1)").unwrap();
    let mut st = view(&s);
    for sheet in 0..3 {
        st.select_sheet(sheet);
        assert_eq!(marked(&st).len(), 0, "{sheet}");
    }
}
