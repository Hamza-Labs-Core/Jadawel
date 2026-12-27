// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    filter::FilterRule, model::MergedRange, parse_bytes, write_xlsx, EditSession, SecurityLimits,
    StylePatch,
};
use std::collections::BTreeSet;

#[test]
fn known_filter_columns_open_as_saved_and_can_be_changed() {
    for data in [
        include_bytes!("filters/greater-than.xlsx").as_slice(),
        include_bytes!("filters/contains.xlsx").as_slice(),
        include_bytes!("filters/top-ten.xlsx").as_slice(),
        include_bytes!("filters/colour.xlsx").as_slice(),
        include_bytes!("filters/date-group.xlsx").as_slice(),
    ] {
        let mut session =
            EditSession::open(data, Some("known.xlsx"), &SecurityLimits::default()).unwrap();
        let original = session.workbook().sheets[0].auto_filter.clone().unwrap();
        assert!(!original.is_preserved());
        assert!(session.workbook().sheets[0].is_row_hidden(1));
        assert!(!session.workbook().sheets[0].is_row_hidden(2));
        let column = |bytes: &[u8]| {
            let xml = worksheet(bytes);
            let start = xml.find("<autoFilter").unwrap();
            xml[start..xml.find("</autoFilter>").unwrap()].to_owned()
        };
        // Until somebody changes it, the filter is the one from Excel, word for word.
        assert_eq!(
            column(&write_xlsx(session.workbook()).unwrap()),
            column(data)
        );
        session
            .filter_values(0, original.range, 0, BTreeSet::from(["5".into()]))
            .unwrap();
        assert!(!session.workbook().sheets[0].is_row_hidden(1));
        assert!(session.workbook().sheets[0].is_row_hidden(2));
        assert!(session.undo());
        let sheet = &session.workbook().sheets[0];
        assert_eq!(sheet.auto_filter.as_ref(), Some(&original));
        assert!(sheet.is_row_hidden(1) && !sheet.is_row_hidden(2));
    }
}

#[test]
fn unsupported_filter_columns_keep_the_original_xml_and_row_visibility() {
    let data = include_bytes!("filters/icon.xlsx");
    let mut session =
        EditSession::open(data, Some("preserve.xlsx"), &SecurityLimits::default()).unwrap();
    let original = session.workbook().sheets[0].auto_filter.clone().unwrap();
    assert!(matches!(&original.columns[&0], FilterRule::Preserved(_)));
    assert!(session
        .filter_values(0, original.range, 0, BTreeSet::from(["5".into()]))
        .is_err());
    assert!(session.sort_rows(0, 1, 2, 0, false).is_err());
    assert!(!session.is_dirty());
    let bytes = write_xlsx(session.workbook()).unwrap();
    let book = parse_bytes(&bytes, Some("copy.xlsx"), &SecurityLimits::default()).unwrap();
    let sheet = &book.sheets[0];
    let FilterRule::Preserved(before) = &original.columns[&0] else {
        unreachable!()
    };
    let FilterRule::Preserved(after) = &sheet.auto_filter.as_ref().unwrap().columns[&0] else {
        panic!("rule changed")
    };
    assert_eq!(before.as_str(), after.as_str());
    assert!(sheet.is_row_hidden(1));
    assert!(!sheet.is_row_hidden(2));
    assert_eq!(sheet.get_cell(1, 0).unwrap().value.as_f64(), Some(5.));
    assert_eq!(book.dxfs.len(), 1);
    session.clear_filter(0).unwrap();
    assert!(!session.workbook().sheets[0].is_row_hidden(1));
    assert!(session.undo());
    assert!(session.workbook().sheets[0].is_row_hidden(1));
}

#[test]
fn filter_uses_display_text_and_round_trips_the_hidden_cells() {
    let mut s = EditSession::new_blank(true);
    for (i, v) in ["المبيعات", "1200", "1,200", "2000"]
        .into_iter()
        .enumerate()
    {
        s.set_cell_input(0, i as u32, 0, v).unwrap();
    }
    s.set_range_style(
        0,
        1,
        0,
        3,
        0,
        &StylePatch {
            num_fmt_code: Some(Some("#,##0".into())),
            ..Default::default()
        },
    )
    .unwrap();
    let range = MergedRange::clamped(0, 0, 3, 0);
    s.filter_values(0, range, 0, BTreeSet::from(["1,200".into()]))
        .unwrap();
    let out = write_xlsx(s.workbook()).unwrap();
    let mut reopened =
        EditSession::open(&out, Some("data.xlsx"), &SecurityLimits::default()).unwrap();
    let sheet = &reopened.workbook().sheets[0];
    assert!(!sheet.is_row_hidden(1));
    assert!(!sheet.is_row_hidden(2));
    assert!(sheet.is_row_hidden(3));
    assert_eq!(sheet.get_cell(3, 0).unwrap().value.as_f64(), Some(2000.));
    reopened.clear_filter(0).unwrap();
    assert!(!reopened.workbook().sheets[0].is_row_hidden(3));
}

#[test]
fn arabic_and_date_sort_move_whole_rows_with_formulas_and_formats() {
    let mut s = EditSession::new_blank(true);
    for (r, name, date) in [
        (1, "ياسمين", "45500"),
        (2, "أمل", "45600"),
        (3, "بدر", "45400"),
    ] {
        s.set_cell_input(0, r, 0, name).unwrap();
        s.set_cell_input(0, r, 1, date).unwrap();
        s.set_cell_input(0, r, 12, &format!("=B{}+$B$1", r + 1))
            .unwrap();
    }
    s.set_range_style(
        0,
        1,
        1,
        3,
        1,
        &StylePatch {
            num_fmt_code: Some(Some("[~hijri]yyyy-mm-dd".into())),
            ..Default::default()
        },
    )
    .unwrap();
    s.set_range_style(
        0,
        2,
        12,
        2,
        12,
        &StylePatch {
            bold: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    s.set_cell_input(0, 2, 13, "=B3+SUM(Sales[A'[B']])+SUM(Sales['#Data])")
        .unwrap();
    s.sort_rows(0, 1, 3, 0, false).unwrap();
    let wb = s.workbook();
    let sheet = &wb.sheets[0];
    assert_eq!(sheet.get_cell(1, 0).unwrap().value.to_plain_string(), "أمل");
    let moved = sheet.get_cell(1, 12).unwrap();
    assert_eq!(moved.formula.as_deref(), Some("B2+$B$1"));
    assert_eq!(
        sheet.get_cell(1, 13).unwrap().formula.as_deref(),
        Some("B2+SUM(Sales[A'[B']])+SUM(Sales['#Data])")
    );
    assert!(wb.style(moved.style_id).font.bold);
    s.sort_rows(0, 1, 3, 1, false).unwrap();
    assert_eq!(
        s.workbook().sheets[0]
            .get_cell(1, 0)
            .unwrap()
            .value
            .to_plain_string(),
        "بدر"
    );
    assert!(s.undo());
    assert_eq!(
        s.workbook().sheets[0]
            .get_cell(1, 0)
            .unwrap()
            .value
            .to_plain_string(),
        "أمل"
    );
}

#[test]
fn combined_filters_move_with_sorted_rows_and_keep_manual_hiding() {
    let mut seed = EditSession::new_blank(false);
    for (row, (name, units)) in [
        ("Item", "Units"),
        ("A", "3"),
        ("B", "1"),
        ("A", "2"),
        ("A", "4"),
    ]
    .into_iter()
    .enumerate()
    {
        seed.set_cell_input(0, row as u32, 1, name).unwrap();
        seed.set_cell_input(0, row as u32, 2, units).unwrap();
    }
    let mut book = seed.workbook().clone();
    book.sheets[0].rows.entry(4).or_default().hidden = true;
    let mut session = EditSession::from_workbook(book);
    let range = MergedRange::clamped(0, 1, 4, 2);
    session
        .filter_values(0, range, 1, BTreeSet::from(["A".into()]))
        .unwrap();
    session
        .filter_values(
            0,
            range,
            2,
            BTreeSet::from(["1".into(), "3".into(), "4".into()]),
        )
        .unwrap();
    session.sort_rows(0, 1, 4, 2, false).unwrap();
    let sheet = &session.workbook().sheets[0];
    assert_eq!(
        (1..=4).map(|r| sheet.is_row_hidden(r)).collect::<Vec<_>>(),
        [false, true, true, true]
    );
    session.clear_filter(0).unwrap();
    let sheet = &session.workbook().sheets[0];
    assert_eq!(
        (1..=4).map(|r| sheet.is_row_hidden(r)).collect::<Vec<_>>(),
        [false, false, false, true]
    );
}

#[test]
fn table_and_sheet_criteria_share_the_same_rules() {
    let raw = r#"<filterColumn colId="0"><filters><filter val="A&amp;B"/></filters></filterColumn><filterColumn colId="1"><top10 val="3"/></filterColumn>"#;
    let table = jadawel_core::TableAutoFilter {
        range: MergedRange::clamped(2, 3, 8, 4),
        raw_inner_xml: Some(raw.to_string()),
        raw_element_xml: Some(format!(
            "<x:autoFilter>{}</x:autoFilter>",
            raw.replace("filterColumn", "x:filterColumn")
        )),
        inherited_namespaces: vec![(
            "x".into(),
            "http://schemas.openxmlformats.org/spreadsheetml/2006/main".into(),
        )],
    };
    let criteria = table.criteria().unwrap();
    assert_eq!(criteria.range, table.range);
    assert_eq!(
        criteria.columns[&0],
        FilterRule::Values(BTreeSet::from(["A&B".into()]))
    );
    let FilterRule::Top(top) = &criteria.columns[&1] else {
        panic!("{criteria:?}");
    };
    assert_eq!((top.count, top.percent, top.smallest), (3., false, false));
    assert_eq!(table.raw_inner_xml.as_deref(), Some(raw));
}

fn worksheet(bytes: &[u8]) -> String {
    use std::io::{Cursor, Read};
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut xml = String::new();
    zip.by_name("xl/worksheets/sheet1.xml")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    xml
}
#[test]
fn inherited_filter_namespaces_sort_and_extensions_follow_structural_edits() {
    let data = include_bytes!("filters/prefixed.xlsx");
    let mut session =
        EditSession::open(data, Some("prefixed.xlsx"), &SecurityLimits::default()).unwrap();
    let export = |session: &EditSession, name: &str| {
        let bytes = write_xlsx(session.workbook()).unwrap();
        if let Some(dir) = std::env::var_os("JADAWEL_FILTER_SAMPLES") {
            std::fs::write(std::path::Path::new(&dir).join(name), &bytes).unwrap();
        }
        let xml = worksheet(&bytes);
        roxmltree::Document::parse(&xml).unwrap();
        xml
    };
    let source = worksheet(data);
    let saved = export(&session, "saved.xlsx");
    assert!(saved.contains(
        &source[source.find("<x:autoFilter").unwrap()..source.find("</worksheet>").unwrap()]
    ));
    assert!(saved.contains("mc:Ignorable="));
    assert!(!session.workbook().sheets[0]
        .auto_filter
        .as_ref()
        .unwrap()
        .is_preserved());
    session.insert_cols(0, 1, 1).unwrap();
    session.insert_rows(0, 0, 1).unwrap();
    let shifted = export(&session, "shifted.xlsx");
    assert!(shifted.contains(r#"<x:filterColumn colId="2">"#));
    assert!(shifted.contains(r#"<x:sortState ref="A3:D4"><x:sortCondition ref="C3:C4"/>"#));
    assert!(session.workbook().sheets[0].is_row_hidden(2));
    session.delete_rows(0, 0, 1).unwrap();
    session.delete_cols(0, 1, 1).unwrap();
    let back = export(&session, "restored.xlsx");
    assert!(back.contains(r#"<x:filterColumn colId="1">"#));
    assert!(back.contains(r#"<x:sortCondition ref="B2:B3"/>"#));
    session.clear_filter(0).unwrap();
    assert!(!session.workbook().sheets[0].is_row_hidden(1));
}

use jadawel_core::edit::{SortLevel, SortOn, SortOptions};
use jadawel_core::model::Color;
fn level(key: u32, on: SortOn) -> SortLevel {
    SortLevel {
        key,
        on,
        descending: false,
    }
}
fn value(s: &EditSession, r: u32, c: u32) -> String {
    s.workbook().sheets[0]
        .get_cell(r, c)
        .unwrap()
        .value
        .to_plain_string()
}
#[test]
fn custom_levels_and_state_follow_history() {
    let mut s = EditSession::new_blank(true);
    for (r, a, b) in [
        (0, "Group", "Name"),
        (1, "A", "الزيتون"),
        (2, "B", "علي"),
        (3, "A", "باب"),
    ] {
        s.set_cell_input(0, r, 0, a).unwrap();
        s.set_cell_input(0, r, 1, b).unwrap();
    }
    let options = SortOptions {
        headers: true,
        ignore_al: true,
        ..Default::default()
    };
    s.custom_sort(
        0,
        MergedRange::clamped(0, 0, 3, 1),
        options,
        &[
            level(0, SortOn::List(vec!["B".into(), "A".into()])),
            level(1, SortOn::Values),
        ],
    )
    .unwrap();
    assert_eq!(value(&s, 0, 1), "Name");
    assert_eq!(value(&s, 1, 1), "علي");
    assert_eq!(value(&s, 2, 1), "باب");
    let bytes = write_xlsx(s.workbook()).unwrap();
    let again = EditSession::open(&bytes, Some("sort.xlsx"), &SecurityLimits::default()).unwrap();
    let xml = worksheet(&write_xlsx(again.workbook()).unwrap());
    assert!(xml.contains("customList=\"B,A\""));
    assert_eq!(xml.matches("<sortCondition").count(), 2);
    assert!(s.undo());
    assert_eq!(value(&s, 1, 1), "الزيتون");
    assert!(!worksheet(&write_xlsx(s.workbook()).unwrap()).contains("sortState"));
    assert!(s.redo());
    assert_eq!(value(&s, 1, 1), "علي");
}
#[test]
fn sort_columns_by_display_color() {
    for font in [false, true] {
        let mut s = EditSession::new_blank(false);
        for (i, v) in ["left", "right"].iter().enumerate() {
            s.set_cell_input(0, 0, i as u32, v).unwrap();
        }
        let red = Color::rgb(255, 0, 0);
        let mut patch = StylePatch::default();
        if font {
            patch.text_color = Some(Some(red))
        } else {
            patch.fill_color = Some(Some(red))
        }
        s.set_range_style(0, 0, 1, 0, 1, &patch).unwrap();
        s.custom_sort(
            0,
            MergedRange::clamped(0, 0, 0, 1),
            SortOptions {
                horizontal: true,
                ..Default::default()
            },
            &[level(0, SortOn::Color { color: red, font })],
        )
        .unwrap();
        assert_eq!(value(&s, 0, 0), "right");
        let xml = worksheet(&write_xlsx(s.workbook()).unwrap());
        assert!(xml.contains("dxfId="));
        assert!(s.undo());
        assert_eq!(value(&s, 0, 0), "left");
        assert!(s.redo());
        assert_eq!(value(&s, 0, 0), "right");
    }
}

#[test]
fn attached_notes_links_and_outside_cells() {
    let mut s = EditSession::new_blank(false);
    for (r, v) in [(0, "z"), (1, "a")] {
        s.set_cell_input(0, r, 0, v).unwrap();
    }
    s.set_cell_input(0, 0, 1, "fixed").unwrap();
    let mut wb = s.workbook().clone();
    let sh = &mut wb.sheets[0];
    sh.comments.insert((0, 0), "note".into());
    sh.cells.get_mut(&(0, 0)).unwrap().hyperlink =
        Some(std::sync::Arc::new(jadawel_core::model::Hyperlink {
            target: "Sheet1!A1".into(),
            display: None,
            tooltip: None,
            is_external: false,
        }));
    let mut s = EditSession::from_workbook(wb);
    s.custom_sort(
        0,
        MergedRange::clamped(0, 0, 1, 0),
        Default::default(),
        &[level(0, SortOn::Values)],
    )
    .unwrap();
    let check = |s: &EditSession, r| {
        let sh = &s.workbook().sheets[0];
        assert_eq!(sh.comments[&(r, 0)].as_ref(), "note");
        assert!(sh.get_cell(r, 0).unwrap().hyperlink.is_some());
        assert_eq!(value(s, 0, 1), "fixed");
    };
    check(&s, 1);
    assert!(s.undo());
    check(&s, 0);
    assert!(s.redo());
    check(&s, 1);
}
