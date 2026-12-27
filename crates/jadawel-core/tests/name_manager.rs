// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{edit::Headings, model::MergedRange, EditSession};

#[test]
fn names_follow_scope_and_undo_together() {
    let mut s = EditSession::new_blank(false);
    s.add_sheet("Other", false).unwrap();
    s.set_name(None, None, "Rate", "=2", "net").unwrap();
    s.set_name(Some(1), None, "Rate", "3", "").unwrap();
    s.set_cell_input(0, 0, 0, "=rate+Other!Rate").unwrap();
    s.set_cell_input(1, 0, 0, "=Rate").unwrap();
    s.set_name(None, Some("Rate"), "سعر", "4", "new").unwrap();
    let check = |s: &EditSession, expr: &str, value: &str| {
        let cell = s.workbook().sheets[0].get_cell(0, 0).unwrap();
        assert_eq!(cell.formula.as_deref(), Some(expr));
        assert_eq!(cell.value.to_plain_string(), value);
        assert_eq!(
            s.workbook().sheets[1]
                .get_cell(0, 0)
                .unwrap()
                .formula
                .as_deref(),
            Some("Rate")
        );
    };
    check(&s, "سعر+Other!Rate", "7");
    assert!(s.undo());
    check(&s, "rate+Other!Rate", "5");
    assert!(s.redo());
    check(&s, "سعر+Other!Rate", "7");
    s.set_name(Some(1), Some("Rate"), "LocalRate", "3", "")
        .unwrap();
    check_local(&s);
    s.delete_name(None, "سعر").unwrap();
    assert_eq!(s.workbook().managed_names().len(), 1);
}
fn check_local(s: &EditSession) {
    assert_eq!(
        s.workbook().sheets[0]
            .get_cell(0, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("سعر+Other!LocalRate")
    );
}
#[test]
fn validation_and_errors() {
    let mut s = EditSession::new_blank(true);
    for bad in [
        "",
        "1abc",
        "A1",
        "R1C1",
        "two words",
        "a!",
        "R",
        &"ع".repeat(256),
    ] {
        assert!(s.set_name(None, None, bad, "2", "").is_err(), "{bad}");
    }
    for name in ["_x", "\\test", "سعر_اليوم", "Été"] {
        s.set_name(None, None, name, "2", "").unwrap();
    }
    assert!(s.set_name(None, None, "été", "2", "").is_err());
    s.set_name(None, None, "Bad", "=#REF!", "note").unwrap();
    s.set_name(None, None, "Unknown", "Missing", "").unwrap();
    assert_eq!(
        s.workbook()
            .managed_names()
            .iter()
            .filter(|n| n.error)
            .count(),
        2
    );
}
#[test]
fn four_edges_exclude_corners() {
    for rtl in [false, true] {
        let mut s = EditSession::new_blank(rtl);
        for (r, c, v) in [
            (0, 1, "Total cost"),
            (1, 0, "ربح!"),
            (2, 1, "A1"),
            (1, 2, "Right"),
            (1, 1, "5"),
        ] {
            s.set_cell_input(0, r, c, v).unwrap();
        }
        s.create_names(
            0,
            MergedRange {
                start_row: 0,
                start_col: 0,
                end_row: 2,
                end_col: 2,
            },
            Headings {
                top: true,
                bottom: true,
                left: true,
                right: true,
            },
        )
        .unwrap();
        for key in ["Total_cost", "ربح_", "_A1", "Right"] {
            assert!(s.workbook().defined_names[key].ends_with("!$B$2"));
        }
        assert!(s.undo());
        assert!(s.workbook().defined_names.is_empty());
    }
}

#[test]
fn fresh_workbook_round_trip() {
    let mut s = EditSession::new_blank(true);
    s.set_name(None, None, "نسبة", "=0.15", "أ & ب").unwrap();
    s.set_name(Some(0), None, "نسبة", "=0.2", "local").unwrap();
    let bytes = jadawel_core::write_xlsx(s.workbook()).unwrap();
    let reopened = EditSession::open(&bytes, Some("names.xlsx"), &Default::default()).unwrap();
    let names = reopened.workbook().managed_names();
    assert_eq!(names.len(), 2);
    assert_eq!(names[0].comment, "أ & ب");
    assert_eq!(names[1].comment, "local");
}

#[test]
fn one_side_tracks_the_physical_edge_and_duplicate_headings_are_atomic() {
    for rtl in [false, true] {
        let mut s = EditSession::new_blank(rtl);
        let col = if rtl { 2 } else { 0 };
        s.set_cell_input(0, 0, col, "Unit cost").unwrap();
        let area = MergedRange::clamped(0, 0, 1, 2);
        let edge = Headings {
            left: true,
            ..Default::default()
        };
        s.set_cell_input(0, 1, col, "Unit-cost").unwrap();
        assert!(s.create_names(0, area, edge).is_err());
        assert!(s.workbook().defined_names.is_empty());
        s.set_cell_input(0, 1, col, "Next").unwrap();
        s.create_names(0, area, edge).unwrap();
        assert!(s.workbook().defined_names["Unit_cost"].ends_with(if rtl {
            "!$A$1:$B$1"
        } else {
            "!$B$1:$C$1"
        }));
    }
}

#[test]
fn rename_respects_strings_functions_parameters_and_other_names() {
    let mut s = EditSession::new_blank(false);
    s.set_name(None, None, "Rate", "2", "").unwrap();
    for (i, f) in [
        r#"IF(Rate=2,"Rate","Other")"#,
        "LET(Rate,Rate+1,Rate)+Rate",
        "LAMBDA(Rate,Rate*2)(Rate)",
    ]
    .iter()
    .enumerate()
    {
        s.set_name(None, None, ["First", "Second", "Third"][i], f, "")
            .unwrap();
    }
    s.set_name(None, Some("Rate"), "Tax", "2", "").unwrap();
    let names = &s.workbook().defined_names;
    assert_eq!(names["First"], r#"IF(Tax=2,"Rate","Other")"#);
    assert_eq!(names["Second"], "LET(Rate,Tax+1,Rate)+Tax");
    assert_eq!(names["Third"], "LAMBDA(Rate,Rate*2)(Tax)");
}
