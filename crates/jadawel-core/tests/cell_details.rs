// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{write_ods, write_xlsx, EditSession, SecurityLimits, Workbook};

fn reopen(edit: &EditSession, ods: bool) -> EditSession {
    let bytes = if ods {
        write_ods(edit.workbook())
    } else {
        write_xlsx(edit.workbook())
    }
    .unwrap();
    EditSession::open(
        &bytes,
        Some(if ods { "test.ods" } else { "test.xlsx" }),
        &SecurityLimits::default(),
    )
    .unwrap()
}

#[test]
fn bilingual_details_round_trip_and_undo() {
    for ods in [false, true] {
        let mut edit = EditSession::new_blank(true);
        edit.add_sheet("ورقة ١", true).unwrap();
        let target = "'ورقة ١'!B3";
        edit.set_hyperlink(0, 0, 0, Some(target), "انتقل هنا")
            .unwrap();
        assert!(edit.undo());
        assert!(edit.workbook().sheets[0].get_cell(0, 0).is_none());
        assert!(edit.redo());
        edit.set_hyperlink(0, 1, 0, Some("https://example.org/a?x=1&y=2"), "")
            .unwrap();
        edit.set_comment(0, 3, 2, Some("مرحبا\nأ & ب")).unwrap();
        assert!(edit.undo());
        assert_eq!(edit.workbook().cell_comment(0, 3, 2), None);
        assert!(edit.redo());
        let mut edit = reopen(&edit, ods);
        assert_eq!(
            edit.workbook().comment_body(0, 3, 2).as_deref(),
            Some("مرحبا\nأ & ب")
        );
        let cell = edit.workbook().sheets[0].get_cell(0, 0).unwrap();
        assert_eq!(cell.value.to_plain_string(), "انتقل هنا");
        assert_eq!(cell.hyperlink.as_ref().unwrap().target.as_ref(), target);
        edit.set_comment(0, 3, 2, Some("نص جديد")).unwrap();
        edit.set_hyperlink(0, 0, 0, Some("mailto:info@example.org"), "بريد")
            .unwrap();
        let mut edit = reopen(&edit, ods);
        assert_eq!(
            edit.workbook().comment_body(0, 3, 2).as_deref(),
            Some("نص جديد")
        );
        assert_eq!(
            edit.workbook().sheets[0]
                .get_cell(0, 0)
                .unwrap()
                .hyperlink
                .as_ref()
                .unwrap()
                .target
                .as_ref(),
            "mailto:info@example.org"
        );
        edit.set_hyperlink(0, 0, 0, None, "").unwrap();
        edit.set_comment(0, 3, 2, None).unwrap();
        let edit = reopen(&edit, ods);
        assert!(edit.workbook().cell_comment(0, 3, 2).is_none());
        let cell = edit.workbook().sheets[0].get_cell(0, 0).unwrap();
        assert!(cell.hyperlink.is_none());
        assert_eq!(cell.value.to_plain_string(), "بريد");
        assert_eq!(
            edit.workbook().sheets[0]
                .get_cell(1, 0)
                .unwrap()
                .hyperlink
                .as_ref()
                .unwrap()
                .target
                .as_ref(),
            "https://example.org/a?x=1&y=2"
        );
    }
}

#[test]
fn unsafe_links_do_not_create_history() {
    let mut edit = EditSession::new_blank(false);
    for target in [
        "javascript:alert(1)",
        "file:///C:/tmp",
        "cmd.exe",
        "https://example.org@evil.test",
        "mailto:a@b%0d%0acc:c",
        "Missing!B1",
    ] {
        assert!(!Workbook::safe_external_link(target));
        assert!(edit.set_hyperlink(0, 0, 0, Some(target), "").is_err());
    }
    assert!(!edit.can_undo());
}

#[test]
fn insert_first_note_in_opened_xlsx() {
    let mut edit = reopen(&EditSession::new_blank(false), false);
    edit.set_comment(0, 2, 1, Some("first")).unwrap();
    let mut edit = reopen(&edit, false);
    assert_eq!(
        edit.workbook().comment_body(0, 2, 1).as_deref(),
        Some("first")
    );
    edit.set_comment(0, 1, 0, Some("second")).unwrap();
    let edit = reopen(&edit, false);
    assert_eq!(
        edit.workbook().comment_body(0, 1, 0).as_deref(),
        Some("second")
    );
    assert_eq!(
        edit.workbook().comment_body(0, 2, 1).as_deref(),
        Some("first")
    );
}

#[test]
fn range_undo_restores_links_and_keeps_notes() {
    use jadawel_core::model::MergedRange;

    let mut edit = EditSession::new_blank(false);
    let url = "https://example.org";
    edit.set_hyperlink(0, 0, 0, Some(url), "Site").unwrap();
    edit.set_comment(0, 0, 0, Some("Review")).unwrap();
    edit.set_cell_input(0, 2, 2, "42").unwrap();
    let areas = [
        MergedRange::clamped(0, 0, 0, 0),
        MergedRange::clamped(2, 2, 2, 2),
    ];
    edit.clear_areas(0, &areas).unwrap();
    assert!(edit.undo());
    let sheet = &edit.workbook().sheets[0];
    let cell = sheet.get_cell(0, 0).unwrap();
    assert_eq!(cell.hyperlink.as_ref().unwrap().target.as_ref(), url);
    assert_eq!(cell.value.to_plain_string(), "Site");
    assert_eq!(sheet.get_cell(2, 2).unwrap().value.to_plain_string(), "42");
    assert_eq!(
        edit.workbook().comment_body(0, 0, 0).as_deref(),
        Some("Review")
    );
    assert!(edit.redo());
    assert!(edit.workbook().sheets[0]
        .get_cell(2, 2)
        .is_none_or(|c| c.value.is_empty()));
    assert_eq!(
        edit.workbook().comment_body(0, 0, 0).as_deref(),
        Some("Review")
    );
}
