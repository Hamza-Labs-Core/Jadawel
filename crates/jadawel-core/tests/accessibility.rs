// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    chart_edit::accessibility::Problem,
    model::{Color, MergedRange},
    EditSession, StylePatch,
};

#[test]
fn sheet_cell_and_table_repairs_are_independent_history_steps() {
    let mut session = EditSession::new_blank(false);
    session.set_cell_input(0, 0, 0, "المنتج").unwrap();
    session.set_cell_input(0, 0, 1, "Units").unwrap();
    session
        .create_table(0, 0, 0, 2, 1, Default::default())
        .unwrap();
    session.set_cell_input(0, 4, 3, "Total").unwrap();
    let grey = Some(Some(Color::rgb(140, 140, 140)));
    session
        .set_range_style(
            0,
            4,
            3,
            4,
            3,
            &StylePatch {
                text_color: grey,
                fill_color: grey,
                ..Default::default()
            },
        )
        .unwrap();
    // Imported tables may have a merge across the table boundary.
    let mut book = session.workbook().clone();
    book.sheets[0]
        .merged_cells
        .push(MergedRange::clamped(1, 1, 1, 2));
    let mut session = EditSession::from_workbook(book);
    for problem in [
        Problem::Name,
        Problem::Direction,
        Problem::Contrast,
        Problem::Merge,
    ] {
        let findings = session.workbook().accessibility_findings();
        let f = *findings.iter().find(|f| f.problem == problem).unwrap();
        session.fix_accessibility(f, "Sales").unwrap();
        assert!(!session.workbook().accessibility_findings().contains(&f));
        assert!(session.undo());
        assert_eq!(session.workbook().accessibility_findings(), findings);
        assert!(session.redo());
        assert!(!session.workbook().accessibility_findings().contains(&f));
    }
    let sheet = &session.workbook().sheets[0];
    assert_eq!(sheet.name, "Sales");
    assert!(sheet.right_to_left);
    assert!(sheet.merged_cells.is_empty());
}

#[test]
fn arabic_default_names_and_direction_are_separate_checks() {
    let mut session = EditSession::new_blank(true);
    session.rename_sheet(0, "ورقة١").unwrap();
    let issues = session.workbook().accessibility_findings();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].problem, Problem::Name);
    session.rename_sheet(0, "المبيعات").unwrap();
    assert!(session.workbook().accessibility_findings().is_empty());
    session.set_sheet_rtl(0, false).unwrap();
    assert_eq!(
        session.workbook().accessibility_findings()[0].problem,
        Problem::Direction
    );
}
