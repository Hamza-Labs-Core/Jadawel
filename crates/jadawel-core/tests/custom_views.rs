// SPDX-License-Identifier: MPL-2.0
//! Named views of the workbook: what they keep, and what is left when a sheet goes.
mod package;

use std::collections::BTreeSet;

use jadawel_core::edit::{
    SortLevel, SortOn, SHEET_VIEW_KEPT_MESSAGE, SHEET_VIEW_TABLE_MESSAGE, VIEW_NAME_MESSAGE,
};
use jadawel_core::losses::{losses_on_save, ods_omissions, LossKind};
use jadawel_core::model::{Color, MergedRange};
use jadawel_core::table::TableCreateOptions;
use jadawel_core::{write_ods, write_xlsx, EditSession, SecurityLimits, SheetSort, StylePatch};
use package::{Package, ARABIC, MAIN, SALES};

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
    for path in file.parts.keys() {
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

/// Save as an open document, and open it again.
fn as_ods(e: &EditSession) -> EditSession {
    let ods = write_ods(e.workbook()).unwrap();
    EditSession::open(&ods, Some("a.ods"), &SecurityLimits::default()).unwrap()
}

fn loses_views(e: &EditSession) -> bool {
    ods_omissions(e.workbook()).contains(&LossKind::CustomViews)
}

#[test]
fn an_open_document_keeps_the_views() {
    let mut e = two_views();
    // The second time the document is what was opened.
    for _ in 0..2 {
        assert!(!loses_views(&e));
        e = as_ods(&e);
        assert_eq!(names(&e), ["Input", "طباعة"]);
        let own = e.apply_custom_view(0).unwrap();
        assert_eq!((own.sheet, own.zoom), (1, Some(125)));
        assert!(is_input(&e));
        let own = e.apply_custom_view(1).unwrap();
        assert_eq!((own.sheet, own.zoom), (0, Some(80)));
        assert!(!is_input(&e));
        assert!(e.workbook().sheets[1].page_settings().landscape);
    }
    // And back into a workbook.
    let mut e = open(&saved(&e, true).bytes());
    assert_eq!(names(&e), ["Input", "طباعة"]);
    e.apply_custom_view(0).unwrap();
    assert!(is_input(&e));
}

const RED: Color = Color {
    r: 220,
    g: 38,
    b: 38,
    a: 255,
};

/// Show only the rows of the first sheet that are red.
fn only_red(e: &mut EditSession) {
    let red = StylePatch {
        fill_color: Some(Some(RED)),
        ..Default::default()
    };
    e.set_range_style(0, 3, 0, 4, 0, &red).unwrap();
    e.filter_color(0, GRID, 0, RED, false).unwrap();
}

/// The number of a color is only right in one workbook, so the document says what it loses.
#[test]
fn a_color_filter_of_a_workbook_view_is_named_as_lost() {
    let mut e = open(&Package::new().bytes());
    only_red(&mut e);
    e.save_custom_view("Red", 0, 100, true, true).unwrap();
    assert!(loses_views(&e));
    e.delete_custom_view(0).unwrap();
    assert!(!loses_views(&e));
}

/// The numbers from 1 to 10 in A1:B10. The first row is the titles.
const GRID: MergedRange = MergedRange {
    start_row: 0,
    start_col: 0,
    end_row: 9,
    end_col: 1,
};

fn order(key: u32, descending: bool) -> Option<SheetSort> {
    Some(SheetSort {
        range: MergedRange {
            start_row: 1,
            ..GRID
        },
        case_sensitive: false,
        levels: vec![SortLevel {
            key,
            descending,
            on: SortOn::Values,
        }],
    })
}

/// The first sheet with the view `Small`, which has three rows, the largest first, and the view
/// `الكل` with all of them.
fn sheet_views() -> EditSession {
    let mut e = open(&Package::new().bytes());
    let values: BTreeSet<String> = ["2", "3", "4"].map(str::to_owned).into();
    e.filter_values(0, GRID, 0, values).unwrap();
    e.hide_cols(0, 5..=5).unwrap();
    assert_eq!(e.save_sheet_view(0, "Small", order(1, true)).unwrap(), 0);
    e.clear_filter(0).unwrap();
    e.show_cols(0, 5..=5).unwrap();
    assert_eq!(e.save_sheet_view(0, " الكل ", order(0, false)).unwrap(), 1);
    e
}

fn sheet_names(e: &EditSession, sheet: usize) -> Vec<&str> {
    let views = e.workbook().sheets[sheet].named_views().iter();
    views.map(|view| view.name.as_str()).collect()
}

/// What a column of the first sheet shows.
fn shown(e: &EditSession, column: u32) -> Vec<String> {
    let sheet = &e.workbook().sheets[0];
    let rows = (0..15).filter(|row| !sheet.is_row_hidden(*row));
    let cells = rows.filter_map(|row| sheet.get_cell(row, column));
    cells.map(|cell| cell.value.to_plain_string()).collect()
}

fn is_hidden(e: &EditSession, column: u32) -> bool {
    let columns = &e.workbook().sheets[0].columns;
    columns.get(&column).is_some_and(|spec| spec.hidden)
}

#[test]
fn a_sheet_view_has_its_own_order_filter_and_hidden_columns() {
    let all: Vec<String> = (1..=10).map(|n| n.to_string()).collect();
    for form in ["", "same", "new", "ods"] {
        let mut e = sheet_views();
        assert!(losses_on_save(e.workbook()).is_empty() && !loses_views(&e));
        e = match form {
            "" => e,
            "ods" => as_ods(&e),
            _ => open(&saved(&e, form == "new").bytes()),
        };
        assert_eq!(sheet_names(&e, 0), ["Small", "الكل"], "{form}");
        assert!(sheet_names(&e, 1).is_empty() && names(&e).is_empty());
        let views = e.workbook().sheets[0].named_views();
        assert!(views.iter().all(|view| view.is_understood()));
        assert!(views[0].has_filter() && views[0].has_hidden_lines());
        assert!(!views[1].has_filter() && !views[1].has_hidden_lines());
        assert_eq!(views[0].sorted_by(), [(1, true)]);
        assert_eq!(views[1].sorted_by(), [(0, false)]);

        e.hide_rows(1, 2..=2).unwrap();
        e.apply_sheet_view(0, 0).unwrap();
        assert_eq!(shown(&e, 0), ["1", "4", "3", "2"], "{form}");
        assert_eq!(shown(&e, 1), ["10", "40", "30", "20"], "{form}");
        assert!(is_hidden(&e, 5));
        assert_eq!(e.sheet_sort(0), order(1, true));
        // The other sheet stays as it is.
        assert!(e.workbook().sheets[1].is_row_hidden(2));
        // One step.
        assert!(e.undo());
        assert_eq!(shown(&e, 0), all, "{form}");
        assert!(!is_hidden(&e, 5));
        assert!(e.redo());
        e.apply_sheet_view(0, 1).unwrap();
        assert_eq!(shown(&e, 0), all, "{form}");
        assert!(!is_hidden(&e, 5) && !e.workbook().sheets[0].has_filter());
    }
}

fn views_of(file: &Package) -> &str {
    let mut parts = file.parts.keys();
    let part = parts.find(|path| path.starts_with("xl/namedSheetViews/namedSheetView"));
    file.text(part.unwrap())
}

/// Excel finds the filter of the sheet by its identity.
#[test]
fn the_file_says_which_filter_a_sheet_view_is_about() {
    for fresh in [false, true] {
        let mut e = sheet_views();
        e.apply_sheet_view(0, 0).unwrap();
        let file = saved(&e, fresh);
        let doc = roxmltree::Document::parse(views_of(&file)).unwrap();
        let find = |doc: &roxmltree::Document<'_>, tag: &str, name: &str| {
            let mut nodes = doc.descendants().filter(|n| n.tag_name().name() == tag);
            let node = nodes.next().unwrap();
            let mut names = node.attributes();
            let own = names.find(|own| own.name() == name);
            own.unwrap().value().to_owned()
        };
        let sheets = file.parts.keys();
        let mut sheets = sheets.filter(|path| {
            path.starts_with("xl/worksheets/sheet") && file.text(path).contains("<autoFilter")
        });
        let sheet = roxmltree::Document::parse(file.text(sheets.next().unwrap())).unwrap();
        assert_eq!(
            find(&doc, "nsvFilter", "filterId"),
            find(&sheet, "autoFilter", "uid")
        );
        assert_eq!(find(&doc, "nsvFilter", "ref"), "A1:B10");
    }
}

/// The filters of the sheets themselves, and not those of tables.
fn sheet_filters(file: &Package) -> Vec<&str> {
    let paths = file.parts.keys();
    let sheets = paths.filter(|path| path.starts_with("xl/worksheets/sheet"));
    let texts = sheets.map(|path| file.text(path));
    texts.filter(|text| text.contains("<autoFilter")).collect()
}

/// The attribute of the first element with this name.
fn said(xml: &str, tag: &str, name: &str) -> String {
    let doc = roxmltree::Document::parse(xml).unwrap();
    let mut nodes = doc.descendants();
    let node = nodes.find(|node| node.tag_name().name() == tag);
    let node = node.unwrap_or_else(|| panic!("no {tag}: {xml}"));
    let mut own = node.attributes().filter(|own| own.name() == name);
    own.next().unwrap().value().to_owned()
}

/// The filter has only column B, and column A sorts the rows.
#[test]
fn a_sheet_view_sorts_by_a_column_beside_its_filter() {
    let narrow = MergedRange {
        start_col: 1,
        ..GRID
    };
    for (form, is_filtered) in [
        ("same", true),
        ("same", false),
        ("new", true),
        ("new", false),
        ("ods", true),
        ("ods", false),
    ] {
        let mut e = open(&Package::new().bytes());
        let values: BTreeSet<String> = ["20", "30", "40"].map(str::to_owned).into();
        e.filter_values(0, narrow, 1, values).unwrap();
        e.save_sheet_view(0, "Beside", order(0, true)).unwrap();
        if !is_filtered {
            e.clear_filter(0).unwrap();
        }
        let mut e = match form {
            "ods" => as_ods(&e),
            _ => {
                let file = saved(&e, form == "new");
                let views = views_of(&file);
                let range = if is_filtered { "B1:B10" } else { "A1:B10" };
                let sheets = sheet_filters(&file);
                assert_eq!(sheets.len(), 1, "{form}");
                assert_eq!(said(sheets[0], "autoFilter", "ref"), range, "{form}");
                assert_eq!(said(views, "nsvFilter", "ref"), "A1:B10", "{views}");
                assert_eq!(said(views, "columnFilter", "colId"), "1", "{views}");
                assert_eq!(said(views, "sortRule", "colId"), "0", "{views}");
                // Excel would count from column B, so it does not get what has column A.
                let doc = roxmltree::Document::parse(views).unwrap();
                let mut nodes = doc.descendants();
                let own = nodes.find(|n| n.tag_name().name() == "nsvFilter").unwrap();
                let around = own.parent_element().unwrap().tag_name().name();
                assert_eq!(around == "namedSheetView", !is_filtered, "{views}");
                open(&file.bytes())
            }
        };
        // An open document has filters of its own.
        if form != "ods" {
            let sheet = &e.workbook().sheets[0];
            assert_eq!(sheet.has_filter(), is_filtered, "{form}");
        }
        let view = &e.workbook().sheets[0].named_views()[0];
        assert!(view.is_understood() && view.has_filter(), "{form}");
        assert_eq!(view.sorted_by(), [(0, true)], "{form}");
        e.apply_sheet_view(0, 0).unwrap();
        assert_eq!(shown(&e, 0), ["1", "4", "3", "2"], "{form}");
        assert_eq!(shown(&e, 1), ["10", "40", "30", "20"], "{form}");
        assert_eq!(e.sheet_sort(0), order(0, true));
        let filter = e.workbook().sheets[0].auto_filter.as_ref();
        assert_eq!(filter.map(|filter| filter.range), Some(narrow), "{form}");
    }
}

/// Excel leaves out what a view says about a filter that the sheet does not have. So the file
/// has one for a view that only sorts, and nobody sees it here.
#[test]
fn a_view_that_only_sorts_has_a_filter_in_the_file() {
    let mut first = open(&Package::new().bytes());
    first.save_sheet_view(0, "Order", order(1, true)).unwrap();
    for form in ["same", "new", "ods"] {
        let mut e = open(&saved(&first, form == "new").bytes());
        if form == "ods" {
            e = as_ods(&first);
        }
        // Again, with a change of the sheet that is not about the view.
        for text in ["", "7"] {
            let sheet = &e.workbook().sheets[0];
            assert!(!sheet.has_filter(), "{form}");
            let view = &sheet.named_views()[0];
            assert!(view.is_understood() && !view.has_filter(), "{form}");
            assert_eq!(view.sorted_by(), [(1, true)], "{form}");
            if !text.is_empty() {
                e.set_cell_input(0, 12, 0, text).unwrap();
            }
            let file = saved(&e, false);
            let (views, sheets) = (views_of(&file), sheet_filters(&file));
            assert_eq!(sheets.len(), 1, "{form}");
            let id = said(views, "nsvFilter", "filterId");
            assert!(id.len() == 38 && id.starts_with('{'), "{id}");
            assert_eq!(said(sheets[0], "autoFilter", "uid"), id);
            assert_eq!(said(sheets[0], "autoFilter", "ref"), "A1:B10");
            assert_eq!(said(views, "nsvFilter", "ref"), "A1:B10");
            assert_eq!(said(views, "nsvFilter", "tableId"), "0");
            assert_eq!(said(views, "sortRule", "colId"), "1");
            assert_eq!(said(views, "sortCondition", "ref"), "B2:B10");
            e = open(&file.bytes());
            assert!(losses_on_save(e.workbook()).is_empty(), "{form}");
        }
        e.apply_sheet_view(0, 0).unwrap();
        assert_eq!(e.sheet_sort(0), order(1, true));
        assert_eq!(shown(&e, 1)[..3], ["10", "100", "90"]);
    }
}

/// A filter, a table or no view at all: then the file needs no filter for the view any more.
#[test]
fn the_filter_for_a_view_goes_when_it_is_in_the_way() {
    let mut first = open(&Package::new().bytes());
    first.save_sheet_view(0, "Order", order(1, true)).unwrap();
    let file = saved(&first, false);

    let mut e = open(&file.bytes());
    let values: BTreeSet<String> = ["2".to_owned()].into();
    let own = MergedRange { end_row: 5, ..GRID };
    e.filter_values(0, own, 0, values).unwrap();
    let new = saved(&e, false);
    let sheets = sheet_filters(&new);
    assert_eq!(sheets.len(), 1);
    assert_eq!(said(sheets[0], "autoFilter", "ref"), "A1:B6");
    let id = said(sheets[0], "autoFilter", "uid");
    assert_eq!(said(views_of(&new), "nsvFilter", "filterId"), id);
    let e = open(&new.bytes());
    assert!(e.workbook().sheets[0].has_filter());
    assert_eq!(shown(&e, 0)[..2], ["1", "2"]);

    let mut e = open(&file.bytes());
    let options = TableCreateOptions {
        name: Some("Numbers".into()),
        header_row: true,
        ..Default::default()
    };
    e.create_table(0, 0, 0, 9, 1, options).unwrap();
    let new = saved(&e, false);
    assert!(sheet_filters(&new).is_empty());
    let mut e = open(&new.bytes());
    assert_eq!(sheet_names(&e, 0), ["Order"]);
    // Without the table, the view needs its filter again. The views and the cells are the same.
    let table = e.workbook().sheets[0].tables[0].id;
    e.table_to_range(0, table).unwrap();
    assert!(losses_on_save(e.workbook()).is_empty());
    let new = saved(&e, false);
    let sheets = sheet_filters(&new);
    assert_eq!(sheets.len(), 1);
    assert_eq!(said(sheets[0], "autoFilter", "ref"), "A1:B10");
    let id = said(sheets[0], "autoFilter", "uid");
    let expected = ["namedSheetView".to_owned(), id, "A1:B10".to_owned()];
    assert_eq!(view_filters(&new), [expected]);
    // Nobody sees that filter here, and the view still sorts.
    let mut e = open(&new.bytes());
    assert!(!e.workbook().sheets[0].has_filter());
    e.apply_sheet_view(0, 0).unwrap();
    assert_eq!(e.sheet_sort(0), order(1, true));

    let mut e = open(&file.bytes());
    e.delete_sheet_view(0, 0).unwrap();
    assert!(sheet_filters(&saved(&e, false)).is_empty());
}

const OLD_FILTER: &str = "{ABCDEFAB-4444-4444-8444-ABCDEFABCDEF}";

/// A file of Excel whose first sheet has a filter over A1:B10. The view `Order` sorts by column
/// B, `Small` filters by column A, and `Strokes` sorts in a way that Jadawel does not know.
fn filtered_by_excel() -> Package {
    let revision = "http://schemas.microsoft.com/office/spreadsheetml/2014/revision";
    let markup = "http://schemas.openxmlformats.org/markup-compatibility/2006";
    let filters = r#"<x:filters><x:filter val="2"/><x:filter val="3"/></x:filters>"#;
    let sort = |column: &str, at: u32| {
        format!(
            r#"<sortRule colId="{at}"><sortCondition descending="1" ref="{column}2:{column}10"/></sortRule>"#
        )
    };
    let bodies = [
        ("Order", format!("<sortRules>{}</sortRules>", sort("B", 1))),
        (
            "Small",
            format!(
                r#"<columnFilter colId="0"><filter colId="0">{filters}</filter></columnFilter>"#
            ),
        ),
        (
            "Strokes",
            format!(
                r#"<sortRules sortMethod="stroke">{}</sortRules>"#,
                sort("A", 0)
            ),
        ),
    ];
    let mut views = String::new();
    for (at, (name, body)) in bodies.iter().enumerate() {
        views += &format!(
            r#"<namedSheetView name="{name}" id="{{ABCDEFAB-111{at}-4111-8111-ABCDEFABCDEF}}"><nsvFilter filterId="{OLD_FILTER}" ref="A1:B10" tableId="0">{body}</nsvFilter></namedSheetView>"#
        );
    }
    let views = format!(
        r#"<namedSheetViews xmlns="http://schemas.microsoft.com/office/spreadsheetml/2019/namedsheetviews" xmlns:x="{MAIN}">{views}</namedSheetViews>"#
    );
    let names = format!(r#"xmlns:mc="{markup}" mc:Ignorable="xr" xmlns:xr="{revision}""#);
    let filter = format!(
        r#"<autoFilter ref="A1:B10" xr:uid="{OLD_FILTER}"><filterColumn colId="0"><filters><filter val="2"/></filters></filterColumn></autoFilter>"#
    );
    Package::new()
        .replace(SALES, "<worksheet ", &format!("<worksheet {names} "))
        .after(SALES, "</sheetData>", &filter)
        .part(
            "xl/namedSheetViews/namedSheetView1.xml",
            "application/vnd.ms-excel.namedsheetviews+xml",
            views,
        )
        .link(
            SALES,
            "rId20",
            "http://schemas.microsoft.com/office/2019/04/relationships/namedSheetView",
            "../namedSheetViews/namedSheetView1.xml",
        )
}

/// For each view what is around its filter, and the identity and the cells of that filter.
fn view_filters(file: &Package) -> Vec<[String; 3]> {
    let doc = roxmltree::Document::parse(views_of(file)).unwrap();
    let nodes = doc.descendants();
    let nodes = nodes.filter(|node| node.tag_name().name() == "nsvFilter");
    let own = nodes.map(|node| {
        let around = node.parent_element().unwrap().tag_name().name();
        let say = |name: &str| node.attribute(name).unwrap().to_owned();
        [around.to_owned(), say("filterId"), say("ref")]
    });
    own.collect()
}

/// The views named the filter that is gone. Now they name an empty one, which nobody sees here.
#[test]
fn views_of_excel_stay_right_when_the_filter_of_the_sheet_is_cleared() {
    for fresh in [false, true] {
        let mut e = open(&filtered_by_excel().bytes());
        assert!(e.workbook().sheets[0].has_filter());
        e.clear_filter(0).unwrap();
        for _ in 0..2 {
            let file = saved(&e, fresh);
            let sheets = sheet_filters(&file);
            assert_eq!(sheets.len(), 1);
            assert!(!sheets[0].contains("<filterColumn"), "{}", sheets[0]);
            assert_eq!(said(sheets[0], "autoFilter", "ref"), "A1:B10");
            let id = said(sheets[0], "autoFilter", "uid");
            let expected = ["namedSheetView".to_owned(), id, "A1:B10".to_owned()];
            assert_eq!(view_filters(&file), vec![expected; 3]);
            e = open(&file.bytes());
            assert!(!e.workbook().sheets[0].has_filter());
            assert_eq!(sheet_names(&e, 0), ["Order", "Small", "Strokes"]);
            let views = e.workbook().sheets[0].named_views();
            let known = views.iter().map(|view| view.is_understood());
            assert_eq!(known.collect::<Vec<_>>(), [true, true, false]);
            assert_eq!(views[0].sorted_by(), [(1, true)]);
            assert!(losses_on_save(e.workbook()).is_empty());
        }
        e.apply_sheet_view(0, 1).unwrap();
        assert_eq!(shown(&e, 0), ["1", "2", "3"]);
    }
}

/// Some files have views, but no filter that they are about. A change elsewhere does not touch
/// them.
#[test]
fn views_without_a_filter_in_the_file_stay_as_they_are() {
    let file = filtered_by_excel();
    let text = file.text(SALES);
    let (start, end) = (text.find("<autoFilter"), text.find("</autoFilter>"));
    let filter = text[start.unwrap()..end.unwrap()].to_owned() + "</autoFilter>";
    let file = file.replace(SALES, &filter, "");
    let mut e = open(&file.bytes());
    e.set_cell_input(0, 12, 0, "7").unwrap();
    let new = saved(&e, false);
    assert!(sheet_filters(&new).is_empty());
    assert_eq!(views_of(&new), views_of(&file));
}

/// Views that the new filter can say follow it. The others are not for Excel any more.
#[test]
fn views_of_excel_follow_another_filter_of_the_sheet() {
    let shorter = MergedRange { end_row: 5, ..GRID };
    let narrow = MergedRange {
        start_col: 1,
        ..GRID
    };
    let (inside, apart) = ("namedSheetView", "lines");
    for (range, name, around) in [
        (GRID, "A1:B10", [inside; 3]),
        (shorter, "A1:B6", [inside; 3]),
        (narrow, "B1:B10", [inside, apart, apart]),
    ] {
        for fresh in [false, true] {
            let mut e = open(&filtered_by_excel().bytes());
            e.clear_filter(0).unwrap();
            let values: BTreeSet<String> = ["20".to_owned()].into();
            e.filter_values(0, range, 1, values).unwrap();
            let file = saved(&e, fresh);
            let sheets = sheet_filters(&file);
            assert_eq!(sheets.len(), 1, "{name}");
            assert_eq!(said(sheets[0], "autoFilter", "ref"), name);
            let id = said(sheets[0], "autoFilter", "uid");
            let own = view_filters(&file);
            let found: Vec<&str> = own.iter().map(|own| own[0].as_str()).collect();
            assert_eq!(found, around, "{name}");
            for [around, filter, place] in &own {
                if around == inside {
                    assert_eq!((filter, place.as_str()), (&id, name));
                }
            }
            // Excel counts from the first column of the filter.
            let first = range.start_col;
            let order = said(views_of(&file), "sortRule", "colId");
            assert_eq!(order, (1 - first).to_string(), "{name}");

            let mut e = open(&file.bytes());
            assert!(e.workbook().sheets[0].has_filter());
            let views = e.workbook().sheets[0].named_views();
            let known = views.iter().map(|view| view.is_understood());
            assert_eq!(known.collect::<Vec<_>>(), [true, true, false]);
            assert_eq!(views[0].sorted_by(), [(1, true)], "{name}");
            // What Jadawel does not know is still there after another save.
            e.set_cell_input(0, 12, 0, "7").unwrap();
            let again = saved(&e, false);
            assert!(views_of(&again).contains(r#"sortMethod="stroke""#));
            assert_eq!(view_filters(&again), own, "{name}");
            e.apply_sheet_view(0, 1).unwrap();
            assert_eq!(shown(&e, 0)[..3], ["1", "2", "3"], "{name}");
            let filter = e.workbook().sheets[0].auto_filter.as_ref();
            assert_eq!(filter.map(|filter| filter.range), Some(GRID), "{name}");
        }
    }
}

/// Jadawel gives the filter that it makes for the views the same identity as that of a real one.
/// So the file cannot do without either of them, whatever the identity says.
#[test]
fn a_view_that_was_shown_stays_right_when_its_filter_is_cleared_or_changed() {
    let mut e = sheet_views();
    e.apply_sheet_view(0, 0).unwrap();
    let shown_file = saved(&e, false);
    let real = sheet_filters(&shown_file);
    assert_eq!(real.len(), 1);
    assert!(real[0].contains("<filterColumn"), "{}", real[0]);
    let old = said(real[0], "autoFilter", "uid");
    for is_cleared in [true, false] {
        let mut e = open(&shown_file.bytes());
        assert!(e.workbook().sheets[0].has_filter());
        e.clear_filter(0).unwrap();
        if !is_cleared {
            let values: BTreeSet<String> = ["7".to_owned()].into();
            e.filter_values(0, GRID, 0, values).unwrap();
        }
        // The second time from the file with the made filter to a real one, or back.
        for turn in 0..2 {
            let file = saved(&e, false);
            let sheets = sheet_filters(&file);
            assert_eq!(sheets.len(), 1, "{is_cleared} {turn}");
            assert_eq!(said(sheets[0], "autoFilter", "ref"), "A1:B10");
            let id = said(sheets[0], "autoFilter", "uid");
            assert_eq!(id, old, "{is_cleared} {turn}");
            let expected = ["namedSheetView".to_owned(), id, "A1:B10".to_owned()];
            assert_eq!(view_filters(&file), vec![expected; 2]);
            let is_real = is_cleared == (turn == 1);
            assert_eq!(sheets[0].contains("<filterColumn"), is_real);
            e = open(&file.bytes());
            assert_eq!(e.workbook().sheets[0].has_filter(), is_real);
            assert_eq!(sheet_names(&e, 0), ["Small", "الكل"]);
            if is_real {
                e.clear_filter(0).unwrap();
            } else {
                let values: BTreeSet<String> = ["5".to_owned()].into();
                e.filter_values(0, GRID, 0, values).unwrap();
            }
        }
    }
}

/// What the narrow filter could not say is for Excel again as soon as the filter of the sheet
/// has all of its columns, also if that filter is only there for the views.
#[test]
fn views_of_excel_come_back_with_the_columns_of_the_filter() {
    let narrow = MergedRange {
        start_col: 1,
        ..GRID
    };
    for (fresh, is_real) in [(false, true), (false, false), (true, true), (true, false)] {
        let mut e = open(&filtered_by_excel().bytes());
        e.clear_filter(0).unwrap();
        let values: BTreeSet<String> = ["20".to_owned()].into();
        e.filter_values(0, narrow, 1, values).unwrap();
        let file = saved(&e, fresh);
        let own = view_filters(&file);
        let around: Vec<&str> = own.iter().map(|own| own[0].as_str()).collect();
        assert_eq!(around, ["namedSheetView", "lines", "lines"]);

        let mut e = open(&file.bytes());
        e.clear_filter(0).unwrap();
        if is_real {
            let values: BTreeSet<String> = ["2".to_owned()].into();
            e.filter_values(0, GRID, 0, values).unwrap();
        }
        for _ in 0..2 {
            let file = saved(&e, fresh);
            let sheets = sheet_filters(&file);
            assert_eq!(sheets.len(), 1);
            assert_eq!(said(sheets[0], "autoFilter", "ref"), "A1:B10");
            let id = said(sheets[0], "autoFilter", "uid");
            let expected = ["namedSheetView".to_owned(), id, "A1:B10".to_owned()];
            assert_eq!(view_filters(&file), vec![expected; 3]);
            let doc = roxmltree::Document::parse(views_of(&file)).unwrap();
            let mut nodes = doc.descendants();
            let strokes = nodes.find(|node| node.attribute("name") == Some("Strokes"));
            let strokes = strokes.unwrap();
            // Nothing is left of the place where only Jadawel looks.
            let inner = strokes.children().filter(|node| node.is_element());
            let inner: Vec<_> = inner.map(|node| node.tag_name().name()).collect();
            assert_eq!(inner, ["nsvFilter"]);
            let mut nodes = strokes.descendants();
            let rules = nodes.find(|node| node.tag_name().name() == "sortRules");
            assert_eq!(rules.unwrap().attribute("sortMethod"), Some("stroke"));
            let rule = rules.unwrap().first_element_child().unwrap();
            assert_eq!(rule.attribute("colId"), Some("0"));
            e = open(&file.bytes());
            assert_eq!(e.workbook().sheets[0].has_filter(), is_real);
            let views = e.workbook().sheets[0].named_views();
            let known = views.iter().map(|view| view.is_understood());
            assert_eq!(known.collect::<Vec<_>>(), [true, true, false]);
        }
    }
}

#[test]
fn a_sheet_view_keeps_the_colors_that_its_filter_looks_for() {
    let mut e = open(&Package::new().bytes());
    only_red(&mut e);
    e.save_sheet_view(0, "Red", None).unwrap();
    e.clear_filter(0).unwrap();
    assert!(!loses_views(&e));
    for mut e in [open(&saved(&e, true).bytes()), as_ods(&e)] {
        assert_eq!(shown(&e, 0).len(), 10);
        e.apply_sheet_view(0, 0).unwrap();
        assert_eq!(shown(&e, 0), ["1", "4", "5"]);
    }
}

#[test]
fn a_sheet_view_follows_its_cells() {
    let mut e = open(&saved(&sheet_views(), false).bytes());
    e.insert_rows(0, 0, 2).unwrap();
    e.insert_cols(0, 0, 1).unwrap();
    // The largest number.
    e.delete_rows(0, 11, 1).unwrap();
    assert!(losses_on_save(e.workbook()).is_empty());
    let mut e = open(&saved(&e, false).bytes());
    let views = e.workbook().sheets[0].named_views();
    assert_eq!(views[0].sorted_by(), [(2, true)]);
    e.apply_sheet_view(0, 0).unwrap();
    assert_eq!(shown(&e, 1), ["1", "4", "3", "2"]);
    assert!(is_hidden(&e, 6) && !is_hidden(&e, 5));
}

#[test]
fn sheet_views_are_replaced_and_deleted_by_name() {
    let mut e = sheet_views();
    let revision = e.revision();
    for name in ["", "  ", "a\nb", &"x".repeat(101)] {
        let error = e.save_sheet_view(0, name, None).unwrap_err();
        assert!(error.to_string().contains(VIEW_NAME_MESSAGE), "{name:?}");
    }
    // A column that is not in the rows.
    assert!(e.save_sheet_view(0, "Bad", order(7, false)).is_err());
    assert!(e.apply_sheet_view(0, 2).is_err());
    assert!(e.apply_sheet_view(1, 0).is_err());
    assert!(e.delete_sheet_view(0, 2).is_err());
    assert_eq!(e.revision(), revision);
    assert_eq!(e.save_sheet_view(0, "SMALL", order(0, true)).unwrap(), 0);
    assert_eq!(sheet_names(&e, 0), ["SMALL", "الكل"]);
    // The same name on another sheet, and for the workbook, is another view.
    assert_eq!(e.save_sheet_view(1, "Small", None).unwrap(), 0);
    e.save_custom_view("Small", 0, 100, true, true).unwrap();
    e.delete_sheet_view(0, 0).unwrap();
    assert_eq!(sheet_names(&e, 0), ["الكل"]);
    assert_eq!(
        (sheet_names(&e, 1), names(&e)),
        (vec!["Small"], vec!["Small"])
    );
    assert!(e.undo());
    assert_eq!(sheet_names(&e, 0), ["SMALL", "الكل"]);
    // The part goes with the last view.
    let mut e = open(&saved(&e, false).bytes());
    for (sheet, count) in [(0, 2), (1, 1)] {
        for _ in 0..count {
            e.delete_sheet_view(sheet, 0).unwrap();
        }
    }
    let file = saved(&e, false);
    let is_view = |path: &&String| path.contains("namedSheetView");
    assert_eq!(file.parts.keys().find(is_view), None);
}

#[test]
fn a_sheet_view_does_not_filter_a_table() {
    let mut e = sheet_views();
    let options = TableCreateOptions {
        name: Some("Numbers".into()),
        header_row: true,
        ..Default::default()
    };
    e.create_table(0, 0, 0, 9, 1, options).unwrap();
    let error = e.apply_sheet_view(0, 0).unwrap_err();
    assert!(error.to_string().contains(SHEET_VIEW_TABLE_MESSAGE));
    assert_eq!(shown(&e, 0).len(), 10);
}

/// Jadawel does not know what Excel says about the filter of a table. It leaves the view alone.
#[test]
fn a_view_from_excel_stays_until_its_cells_move() {
    let part = "xl/namedSheetViews/namedSheetView1.xml";
    let excel = r#"<namedSheetView name="From Excel" id="{ABCDEFAB-1111-4111-8111-ABCDEFABCDEF}"><nsvFilter filterId="{ABCDEFAB-2222-4222-8222-ABCDEFABCDEF}" ref="A3:B6" tableId="7"><columnFilter colId="1" id="{ABCDEFAB-3333-4333-8333-ABCDEFABCDEF}"><filter colId="1"><x:filters><x:filter val="30"/></x:filters></filter></columnFilter></nsvFilter></namedSheetView>"#;
    let xml = format!(
        r#"<namedSheetViews xmlns="http://schemas.microsoft.com/office/spreadsheetml/2019/namedsheetviews" xmlns:x="{MAIN}">{excel}</namedSheetViews>"#
    );
    let package = Package::new()
        .part(part, "application/vnd.ms-excel.namedsheetviews+xml", &*xml)
        .link(
            SALES,
            "rId20",
            "http://schemas.microsoft.com/office/2019/04/relationships/namedSheetView",
            "../namedSheetViews/namedSheetView1.xml",
        );
    let mut e = open(&package.bytes());
    assert_eq!(sheet_names(&e, 0), ["From Excel"]);
    assert!(!e.workbook().sheets[0].named_views()[0].is_understood());
    let error = e.apply_sheet_view(0, 0).unwrap_err();
    assert!(error.to_string().contains(SHEET_VIEW_KEPT_MESSAGE));
    e.set_cell_input(0, 0, 0, "7").unwrap();
    e.insert_rows(0, 20, 1).unwrap();
    assert!(losses_on_save(e.workbook()).is_empty());
    assert!(views_of(&saved(&e, false)).contains(r#"tableId="7""#));
    // Another one beside it.
    e.save_sheet_view(0, "Mine", None).unwrap();
    for again in [open(&saved(&e, false).bytes()), as_ods(&e)] {
        assert_eq!(sheet_names(&again, 0), ["From Excel", "Mine"]);
        let file = saved(&again, true);
        let text = views_of(&file);
        assert!(
            text.contains(r#"tableId="7""#) && text.contains(r#"<x:filter val="30"/>"#),
            "{text}"
        );
    }
    e.insert_rows(0, 0, 1).unwrap();
    assert_eq!(sheet_names(&e, 0), ["Mine"]);
    let lost = losses_on_save(e.workbook());
    assert!(lost.iter().any(|loss| loss.kind == LossKind::CustomViews));
    assert!(loses_views(&e));
}

/// A host that shares a workbook leaves out those with views, which are for one person.
#[test]
fn a_workbook_says_whether_a_save_can_have_named_views() {
    let has = |file: &Package| open(&file.bytes()).workbook().has_named_views();
    assert!(!EditSession::new_blank(false).workbook().has_named_views());
    assert!(!has(&Package::new()));
    type ViewEdit = fn(&mut EditSession);
    let edits: [(&str, ViewEdit); 2] = [
        ("xl/namedSheetViews/namedSheetView1.xml", |e| {
            e.save_sheet_view(0, "Mine", None).unwrap();
        }),
        (BOOK, |e| {
            e.save_custom_view("Mine", 0, 100, true, true).unwrap();
        }),
    ];
    for (part, edit) in edits {
        let mut e = EditSession::new_blank(false);
        edit(&mut e);
        assert!(e.workbook().has_named_views(), "{part}");
        let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
        assert!(has(&file), "{part}");
        // One without a name cannot be read, but it stays in the file.
        let file = file.replace(part, r#"name="Mine""#, r#"name="""#);
        let e = open(&file.bytes());
        assert!(names(&e).is_empty() && e.workbook().sheets[0].named_views().is_empty());
        assert!(e.workbook().has_named_views(), "{part}");
    }
}
