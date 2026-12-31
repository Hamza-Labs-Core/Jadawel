// SPDX-License-Identifier: MPL-2.0
//! Named views of the workbook: what they keep, and what is left when a sheet goes.
mod package;

use std::collections::BTreeSet;

use jadawel_core::edit::VIEW_NAME_MESSAGE;
use jadawel_core::losses::{losses_on_save, ods_omissions, LossKind};
use jadawel_core::model::MergedRange;
use jadawel_core::{write_ods, write_xlsx, EditSession, SecurityLimits};
use package::{Package, ARABIC, SALES};

const BOOK: &str = "xl/workbook.xml";

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("views.xlsx"), &SecurityLimits::default()).unwrap()
}

fn saved(e: &EditSession, fresh: bool) -> Package {
    let mut book = e.workbook().clone();
    if fresh {
        book.forget_source();
    }
    let file = Package::read_all(&write_xlsx(&book).unwrap());
    for (path, data) in &file.parts {
        if path.ends_with(".xml") || path.ends_with(".rels") {
            let text = std::str::from_utf8(data).unwrap();
            roxmltree::Document::parse(text).unwrap_or_else(|why| panic!("{path}: {why}"));
        }
    }
    file
}

fn names(e: &EditSession) -> Vec<&str> {
    let views = e.workbook().custom_views().iter();
    views.map(|view| view.name.as_str()).collect()
}

/// Three sheets with ten rows, and the views `Input`, which opens the second sheet, and
/// `طباعة`, which opens the first.
fn two_views() -> EditSession {
    let mut e = open(&Package::new().bytes());
    let third = e.add_sheet("Third", false).unwrap();
    e.set_cell_input(third, 0, 0, "3").unwrap();
    e.set_freeze_panes(1, 1, 1).unwrap();
    e.hide_rows(1, 3..=4).unwrap();
    e.hide_cols(1, 1..=1).unwrap();
    let filter = MergedRange::clamped(0, 0, 9, 1);
    let values: BTreeSet<String> = ["2".into(), "3".into()].into();
    e.filter_values(0, filter, 0, values).unwrap();
    assert_eq!(e.save_custom_view("Input", 1, 125, true, true).unwrap(), 0);

    e.set_freeze_panes(1, 0, 0).unwrap();
    e.show_rows(1, 3..=4).unwrap();
    e.show_cols(1, 1..=1).unwrap();
    e.clear_filter(0).unwrap();
    let mut page = e.workbook().sheets[1].page_settings();
    page.landscape = true;
    page.area = "A1:B5".into();
    e.set_page_settings(1, &page).unwrap();
    assert_eq!(e.save_custom_view(" طباعة ", 0, 80, true, true).unwrap(), 1);
    e
}

/// Whether the workbook looks as in `Input`.
fn is_input(e: &EditSession) -> bool {
    let sheets = &e.workbook().sheets;
    let freeze = sheets[1].freeze_panes;
    let found = [
        (freeze.frozen_rows, freeze.frozen_cols) == (1, 1),
        sheets[1].is_row_hidden(3) && sheets[1].is_row_hidden(4),
        sheets[1].columns.get(&1).is_some_and(|spec| spec.hidden),
        sheets[0].has_filter() && sheets[0].is_row_hidden(5),
        sheets[1].page_settings().area.is_empty(),
    ];
    assert!(found.iter().all(|own| *own == found[0]), "{found:?}");
    found[0]
}

#[test]
fn a_view_brings_back_how_the_workbook_looked() {
    let mut e = two_views();
    assert_eq!(names(&e), ["Input", "طباعة"]);
    assert!(!is_input(&e));
    for fresh in [None, Some(false), Some(true)] {
        if let Some(fresh) = fresh {
            assert!(losses_on_save(e.workbook()).is_empty());
            e = open(&saved(&e, fresh).bytes());
        }
        let own = e.apply_custom_view(0).unwrap();
        assert_eq!((own.sheet, own.zoom), (1, Some(125)), "{fresh:?}");
        assert!(is_input(&e), "{fresh:?}");
        // One step back.
        assert!(e.undo());
        assert!(!is_input(&e));
        assert!(e.redo());
        let own = e.apply_custom_view(1).unwrap();
        assert_eq!((own.sheet, own.zoom), (0, Some(80)), "{fresh:?}");
        assert!(!is_input(&e), "{fresh:?}");
        let page = e.workbook().sheets[1].page_settings();
        assert!(page.landscape);
        assert_eq!(page.area.replace('$', ""), "A1:B5");
    }
}

#[test]
fn a_view_without_print_settings_or_hidden_rows_leaves_them() {
    let mut e = open(&Package::new().bytes());
    e.save_custom_view("Plain", 0, 100, false, false).unwrap();
    let view = &e.workbook().custom_views()[0];
    assert!(!view.has_print_settings() && !view.has_hidden_lines());
    e.hide_rows(0, 2..=2).unwrap();
    let mut page = e.workbook().sheets[0].page_settings();
    page.landscape = true;
    e.set_page_settings(0, &page).unwrap();
    e.set_freeze_panes(0, 2, 0).unwrap();
    for _ in 0..2 {
        e.apply_custom_view(0).unwrap();
        let sheet = &e.workbook().sheets[0];
        assert_eq!(sheet.freeze_panes.frozen_rows, 0);
        assert!(sheet.is_row_hidden(2) && sheet.page_settings().landscape);
        e = open(&saved(&e, false).bytes());
        let view = &e.workbook().custom_views()[0];
        assert!(!view.has_print_settings() && !view.has_hidden_lines());
    }
}

#[test]
fn names_are_checked_and_one_name_is_one_view() {
    let mut e = two_views();
    let revision = e.revision();
    for name in ["", "  ", "a\nb", &"x".repeat(101)] {
        let error = e.save_custom_view(name, 0, 100, true, true).unwrap_err();
        assert!(error.to_string().contains(VIEW_NAME_MESSAGE), "{name:?}");
    }
    assert!(e.apply_custom_view(2).is_err());
    assert!(e.delete_custom_view(2).is_err());
    assert_eq!(e.revision(), revision);
    // The same name again is the same view with what is so now.
    assert_eq!(e.save_custom_view("INPUT", 2, 90, true, true).unwrap(), 0);
    assert_eq!(names(&e), ["INPUT", "طباعة"]);
    let own = e.apply_custom_view(0).unwrap();
    assert_eq!((own.sheet, own.zoom), (2, Some(90)));
    assert!(e.undo() && e.undo());
    assert_eq!(names(&e), ["Input", "طباعة"]);
    e.delete_custom_view(0).unwrap();
    assert_eq!(names(&e), ["طباعة"]);
    let file = saved(&e, false);
    assert!(!file.text(BOOK).contains("Input"));
    assert_eq!(file.text(SALES).matches("<customSheetView ").count(), 1);
    assert!(e.undo());
    assert_eq!(names(&e), ["Input", "طباعة"]);
}

/// A deleted sheet takes only its own part of each view along.
#[test]
fn views_stay_when_a_sheet_is_deleted() {
    for fresh in [false, true] {
        let mut e = open(&saved(&two_views(), fresh).bytes());
        // It is the sheet that `Input` opens.
        e.delete_sheet(1).unwrap();
        assert_eq!(names(&e), ["Input", "طباعة"]);
        assert!(losses_on_save(e.workbook())
            .iter()
            .all(|loss| loss.kind != LossKind::CustomViews));
        for fresh in [None, Some(false), Some(true)] {
            if let Some(fresh) = fresh {
                let file = saved(&e, fresh);
                check(&file, 2);
                e = open(&file.bytes());
                assert_eq!(names(&e), ["Input", "طباعة"]);
            }
            // The first one that is there opens instead.
            assert_eq!(e.apply_custom_view(0).unwrap().sheet, 0);
            assert!(e.workbook().sheets[0].has_filter());
            assert_eq!(e.apply_custom_view(1).unwrap().sheet, 0);
            assert!(!e.workbook().sheets[0].has_filter());
        }
        // A view can be made again without the sheet.
        e.save_custom_view("After", 1, 100, true, true).unwrap();
        let file = saved(&e, false);
        check(&file, 3);
        let again = open(&file.bytes());
        assert_eq!(names(&again), ["Input", "طباعة", "After"]);
    }
}

/// Undo brings the sheet and what the views know about it back.
#[test]
fn undo_of_a_deleted_sheet_brings_its_views_back() {
    let mut e = two_views();
    e.delete_sheet(1).unwrap();
    assert!(e.undo());
    assert_eq!(e.apply_custom_view(0).unwrap().sheet, 1);
    assert!(is_input(&e));
}

#[test]
fn a_hidden_first_sheet_is_not_what_a_view_opens() {
    let mut e = open(&Package::new().bytes());
    let third = e.add_sheet("Third", false).unwrap();
    e.hide_sheet(0).unwrap();
    e.save_custom_view("Last", third, 100, true, true).unwrap();
    e.delete_sheet(third).unwrap();
    assert_eq!(e.apply_custom_view(0).unwrap().sheet, 1);
}

/// Every view opens a sheet that is there, and every sheet only knows views that are there.
fn check(file: &Package, views: usize) {
    let book = roxmltree::Document::parse(file.text(BOOK)).unwrap();
    let all = |tag: &str, key: &str| -> Vec<String> {
        let nodes = book.descendants().filter(|n| n.tag_name().name() == tag);
        nodes
            .map(|n| n.attribute(key).unwrap().to_owned())
            .collect()
    };
    let sheets = all("sheet", "sheetId");
    let guids = all("customWorkbookView", "guid");
    assert_eq!(guids.len(), views);
    assert_eq!(guids.iter().collect::<BTreeSet<_>>().len(), views);
    for open in all("customWorkbookView", "activeSheetId") {
        assert!(sheets.contains(&open), "{open} in {sheets:?}");
    }
    for (path, _) in &file.parts {
        if !path.starts_with("xl/worksheets/sheet") {
            continue;
        }
        let doc = roxmltree::Document::parse(file.text(path)).unwrap();
        let own = doc.descendants();
        for view in own.filter(|n| n.tag_name().name() == "customSheetView") {
            let guid = view.attribute("guid").unwrap();
            assert!(guids.iter().any(|own| own == guid), "{guid}");
        }
    }
}

/// The hidden names of a view follow their cells and their sheet.
#[test]
fn views_follow_rows_and_a_new_name_of_the_sheet() {
    let mut e = open(&saved(&two_views(), false).bytes());
    e.insert_rows(1, 0, 2).unwrap();
    e.rename_sheet(1, "It's new").unwrap();
    for fresh in [false, true] {
        let file = saved(&e, fresh);
        check(&file, 2);
        let mut e = open(&file.bytes());
        assert_eq!(e.apply_custom_view(0).unwrap().sheet, 1);
        let sheet = &e.workbook().sheets[1];
        let hidden: Vec<u32> = (0..12).filter(|row| sheet.is_row_hidden(*row)).collect();
        assert_eq!(hidden, [5, 6]);
    }
}

/// What the app did not change is what another program wrote.
#[test]
fn views_of_a_file_stay_as_they_are_when_a_cell_changes() {
    let guid = "{AAAAAAAA-1111-4111-8111-111111111111}";
    let views = format!(
        r#"<customWorkbookViews><customWorkbookView name="Mine" guid="{guid}" maximized="1" windowWidth="100" windowHeight="100" activeSheetId="2"/></customWorkbookViews>"#
    );
    let own = format!(
        r#"<customSheetViews><customSheetView guid="{guid}" scale="70" showGridLines="0"><selection activeCell="B2" sqref="B2"/></customSheetView></customSheetViews>"#
    );
    let package =
        Package::new()
            .after(BOOK, "</sheets>", &views)
            .after(ARABIC, "</sheetData>", &own);
    let mut e = open(&package.bytes());
    e.set_cell_input(1, 0, 0, "9").unwrap();
    let file = saved(&e, false);
    assert!(file.text(BOOK).contains(&views));
    assert!(file.text(ARABIC).contains(&own));
    let view = e.apply_custom_view(0).unwrap();
    assert_eq!((view.sheet, view.zoom), (1, Some(70)));
    assert!(!e.workbook().sheets[1].show_gridlines);
}

#[test]
fn an_open_document_says_that_it_loses_views() {
    let mut e = two_views();
    assert!(ods_omissions(e.workbook()).contains(&LossKind::CustomViews));
    let ods = write_ods(e.workbook()).unwrap();
    let ods = EditSession::open(&ods, Some("a.ods"), &SecurityLimits::default()).unwrap();
    assert!(ods.workbook().custom_views().is_empty());
    e.delete_custom_view(0).unwrap();
    e.delete_custom_view(0).unwrap();
    assert!(!ods_omissions(e.workbook()).contains(&LossKind::CustomViews));
}
