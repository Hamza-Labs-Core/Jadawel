// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    parse_bytes, write_ods, write_xlsx, EditSession, SecurityLimits, SheetMode, Split, ViewChange,
};

#[test]
fn sheet_views_survive_both_formats_and_a_second_save() {
    let mut session = EditSession::new_blank(true);
    let split = Split {
        x: 240.,
        y: 120.,
        leading: (17, 8),
        trailing: true,
        bottom: true,
    };
    for change in [
        ViewChange::Gridlines,
        ViewChange::Headings,
        ViewChange::Zeros,
        ViewChange::Formulas,
        ViewChange::Split(split),
    ] {
        session.change_view(0, change).unwrap();
    }
    for mode in [
        SheetMode::PageBreakPreview,
        SheetMode::PageLayout,
        SheetMode::Normal,
    ] {
        session.change_view(0, ViewChange::Mode(mode)).unwrap();
        for name in ["sheet.xlsx", "sheet.ods"] {
            let mut book = session.workbook().clone();
            for _ in 0..2 {
                let bytes = if name.ends_with(".ods") {
                    write_ods(&book)
                } else {
                    write_xlsx(&book)
                }
                .unwrap();
                book = parse_bytes(&bytes, Some(name), &SecurityLimits::default()).unwrap();
                let sheet = &book.sheets[0];
                assert!(!sheet.show_gridlines);
                assert!(!sheet.show_headings());
                assert!(!sheet.show_zeros());
                assert!(sheet.show_formulas());
                assert_eq!(sheet.sheet_mode(), mode);
                assert_eq!(sheet.split(), split);
            }
        }
    }
}

#[test]
fn splitting_and_freezing_replace_each_other() {
    let mut session = EditSession::new_blank(false);
    session.set_freeze_panes(0, 1, 1).unwrap();
    session
        .change_view(
            0,
            ViewChange::Split(Split {
                x: 120.,
                ..Split::default()
            }),
        )
        .unwrap();
    assert_eq!(
        session.workbook().sheets[0].freeze_panes,
        Default::default()
    );
    session.set_freeze_panes(0, 0, 1).unwrap();
    assert_eq!(session.workbook().sheets[0].split(), Split::default());
}
