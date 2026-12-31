// SPDX-License-Identifier: MPL-2.0
//! The windows for pivot tables, queries, conversations and named views, and the slicers and
//! timelines, in both languages.
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jadawel_core::edit::pivot_show_ways;
use jadawel_core::edit::queries::JoinKind;
use jadawel_core::model::{format_cell_ref, MergedRange};
use jadawel_core::table::TableCreateOptions;
use jadawel_core::{EditSession, StylePatch};
use jadawel_slint::{
    bind_editor_with_clipboard, CellThread, CustomViews, EditAction as A, JadawelEditor,
    MemoryClipboard, PivotStudio, Places, QueryStudio, Slicers,
};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, SharedString};

#[path = "support/platform.rs"]
mod test_platform;
use test_platform::init_platform;

const NOTE: i32 = 236;
const VALUES: i32 = 324;
const SLICERS: i32 = 325;
const QUERIES: i32 = 326;
const VIEWS: i32 = 327;
const FREEZE: i32 = 18;

fn window(session: EditSession, rtl: bool) -> JadawelEditor {
    init_platform(false);
    let w = JadawelEditor::new().unwrap();
    let clipboard = std::sync::Arc::new(MemoryClipboard::new());
    bind_editor_with_clipboard(&w, session, None, clipboard).unwrap();
    resize(&w, (1440., 900.));
    w.show().unwrap();
    w.set_ui_rtl(rtl);
    w.invoke_focus_grid();
    w
}

fn resize(w: &JadawelEditor, (width, height): (f32, f32)) {
    let size = LogicalSize::new(width, height);
    w.window().set_size(size.to_physical(1.));
    w.window().dispatch_event(WindowEvent::Resized { size });
}

/// Let what follows a change happen, such as scrolling to the focus.
fn settle() {
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(20));
}

fn key(w: &JadawelEditor, key: Key) {
    let text: SharedString = key.into();
    let window = w.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

/// Open a window with a command.
fn open(w: &JadawelEditor, command: i32, dialog: &str) {
    w.invoke_run_command(command);
    assert_eq!(w.get_dialog(), dialog, "{}", w.get_message());
}

fn close(w: &JadawelEditor) {
    key(w, Key::Escape);
    assert_eq!(w.get_dialog(), "");
}

fn element(w: &JadawelEditor, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(w, label)
        .filter(|e| e.accessible_role() != Some(AccessibleRole::Text))
        .find(|e| e.size().width > 0. && e.size().height > 0.)
        .unwrap_or_else(|| panic!("no element {label:?}"))
}

fn click(w: &JadawelEditor, label: &str) {
    settle();
    element(w, label).invoke_accessible_default_action();
    settle();
}

/// Go to a cell of the open sheet, wherever the selection is.
fn go(w: &JadawelEditor, row: u32, col: u32) {
    let name = format_cell_ref(row, col);
    let is_there = w.global::<Places>().invoke_go(name.as_str().into());
    assert!(is_there, "{name}: {}", w.get_message());
    assert_eq!(w.get_address(), name);
}

/// What a cell of the open sheet has.
fn cell(w: &JadawelEditor, row: u32, col: u32) -> String {
    go(w, row, col);
    w.get_draft().to_string()
}

fn fill(e: &mut EditSession, sheet: usize, rows: &[[&str; 3]]) {
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            e.set_cell_input(sheet, r as u32, c as u32, text).unwrap();
        }
    }
}

/// Two pivot tables of the same sales, of which the first is open.
fn report(rtl: bool) -> JadawelEditor {
    let mut e = EditSession::new_blank(rtl);
    let rows = [
        ["Region", "Sales", "Cost"],
        ["East", "30", "10"],
        ["West", "10", "2"],
        ["East", "60", "20"],
    ];
    fill(&mut e, 0, &rows);
    let range = MergedRange::clamped(0, 0, 3, 2);
    for command in ["rows=1 values=2:sum", "rows=1 values=3:sum"] {
        e.create_pivot(0, range, command, rtl).unwrap();
    }
    let w = window(e, rtl);
    assert!(w.invoke_action(A::SelectSheet, 1));
    assert_eq!(cell(&w, 2, 1), "90");
    w
}

#[test]
fn pivot_values_are_shown_in_another_way_and_calculated() {
    for rtl in [false, true] {
        let w = report(rtl);
        let form = w.global::<PivotStudio>();
        open(&w, VALUES, "pivot-values");
        assert_eq!(form.get_values().row_count(), 1);
        assert_eq!(form.get_ways().row_count(), pivot_show_ways().len());
        let list = if rtl {
            "إظهار القيم كـ · بلا حساب"
        } else {
            "Show values as · No Calculation"
        };
        click(
            &w,
            if rtl {
                "إعدادات الجدول: القيم"
            } else {
                "Parts of the setup: Values"
            },
        );
        let _ = element(&w, list);
        let mut ways = pivot_show_ways().into_iter();
        let way = ways.position(|way| way.english == "Difference From");
        assert!(form.invoke_run("way".into(), way.unwrap() as i32));
        assert!(form.get_needs_field() && form.get_needs_item());
        let items: Vec<_> = form.get_base_items().iter().collect();
        let expected = match rtl {
            true => ["(السابق)", "(التالي)", "East", "West"],
            false => ["(previous)", "(next)", "East", "West"],
        };
        assert_eq!(items, expected);
        assert_eq!(form.get_base_item(), 0);
        assert!(form.invoke_run("base-item".into(), 3));
        assert!(form.invoke_run("apply".into(), 0), "{}", form.get_status());
        close(&w);
        assert_eq!(cell(&w, 2, 1), "80");
        // The window shows what the table has.
        open(&w, VALUES, "pivot-values");
        assert_eq!(form.get_way(), way.unwrap() as i32);
        assert_eq!((form.get_base_field(), form.get_base_item()), (0, 3));
        assert!(form.invoke_run("way".into(), 0));
        assert!(!form.get_needs_field());

        form.set_formula_name("Margin".into());
        form.set_formula_text("=Sales-Cost".into());
        assert!(form.invoke_run("formula-save".into(), 0));
        assert_eq!(form.get_formulas().row_count(), 1);
        assert_eq!(form.get_values().row_count(), 2);
        assert!(!form.get_has_function());
        assert!(form.invoke_run("apply".into(), 0), "{}", form.get_status());
        close(&w);
        assert_eq!(cell(&w, 2, 1), "90");
        assert_eq!(cell(&w, 2, 2), "60");
        // All of it is one step.
        assert!(w.invoke_action(A::Undo, 0));
        assert_eq!(cell(&w, 2, 1), "80");
        assert!(w.invoke_action(A::Redo, 0));

        open(&w, VALUES, "pivot-values");
        assert!(form.invoke_run("formula".into(), 0));
        assert_eq!(form.get_formula_text(), "=Sales-Cost");
        form.set_formula_text("=Nobody*2".into());
        assert!(form.invoke_run("formula-save".into(), 0));
        assert!(!form.invoke_run("apply".into(), 0));
        assert!(form.get_failed() && !form.get_status().is_empty());
        assert!(form.invoke_run("formula-remove".into(), 0));
        assert_eq!(form.get_values().row_count(), 1);
        assert!(form.invoke_run("apply".into(), 0), "{}", form.get_status());
        close(&w);
        assert_eq!(cell(&w, 2, 2), "");
    }
}

#[test]
fn a_cell_without_a_pivot_table_says_why_the_window_stays_closed() {
    for rtl in [false, true] {
        let w = report(rtl);
        assert!(w.invoke_action(A::SelectSheet, 0));
        w.invoke_run_command(VALUES);
        assert_eq!(w.get_dialog(), "");
        let word = if rtl {
            "جدول محوري"
        } else {
            "PivotTable"
        };
        assert!(w.get_message().contains(word), "{}", w.get_message());
    }
}

#[test]
fn slicers_filter_the_tables_that_they_are_connected_to() {
    for rtl in [false, true] {
        let w = report(rtl);
        let pane = w.global::<Slicers>();
        w.invoke_run_command(SLICERS);
        assert!(pane.get_open());
        assert_eq!(pane.get_fields().row_count(), 3);
        assert!(pane.invoke_run(0, "add".into(), 0, false));
        let card = || pane.get_cards().row_data(0).unwrap();
        let id = card().id;
        assert_eq!(card().caption, "Region");
        assert_eq!(card().items.iter().filter(|item| item.on).count(), 2);
        assert_eq!(card().targets.row_count(), 2);
        let other = card().targets.iter().position(|target| !target.on);
        assert!(pane.invoke_run(id, "target".into(), other.unwrap() as i32, false));
        assert!(card().targets.iter().all(|target| target.on));
        // Only the first item.
        assert!(pane.invoke_run(id, "item".into(), 0, false));
        assert!(card().filtered);
        assert!(card().note.contains(if rtl { "1 من 2" } else { "1 of 2" }));
        let label = format!("{} · {}", card().caption, card().note);
        let _ = element(&w, &label);
        assert_eq!(cell(&w, 2, 0), "East");
        assert_eq!(cell(&w, 3, 1), "90");
        assert!(w.invoke_action(A::SelectSheet, 2));
        assert_eq!(cell(&w, 3, 1), "30");
        // One step for both tables. It goes back to the sheet where somebody chose the item.
        assert!(w.invoke_action(A::Undo, 0));
        assert_eq!(cell(&w, 3, 1), "10");
        assert!(w.invoke_action(A::SelectSheet, 2));
        assert_eq!(cell(&w, 3, 1), "2");
        assert!(w.invoke_action(A::SelectSheet, 1));
        assert!(!card().filtered);
        assert!(pane.invoke_run(id, "remove".into(), 0, false));
        assert_eq!(pane.get_cards().row_count(), 0);
    }
}

#[test]
fn a_conversation_is_answered_changed_and_resolved() {
    for rtl in [false, true] {
        let mut e = EditSession::new_blank(rtl);
        e.add_comment_post(0, 0, 0, "Lee", "Why?").unwrap();
        e.add_comment_post(0, 0, 0, "نور", "لأن").unwrap();
        e.set_comment(0, 1, 0, Some("A note")).unwrap();
        let w = window(e, rtl);
        let form = w.global::<CellThread>();
        open(&w, NOTE, "comment-thread");
        assert_eq!(form.get_posts().row_count(), 2);
        assert!(!form.get_resolved() && !form.get_author().is_empty());
        form.set_author("سارة".into());
        form.set_draft("Fine".into());
        assert!(form.invoke_run("send".into(), 0));
        assert_eq!((form.get_draft().as_str(), form.get_editing()), ("", -1));
        let post = form.get_posts().row_data(2).unwrap();
        assert!(post.about.contains("سارة") && post.text == "Fine");
        assert!(form.invoke_run("edit".into(), 2));
        assert_eq!((form.get_draft().as_str(), form.get_editing()), ("Fine", 2));
        form.set_draft("Very fine".into());
        assert!(form.invoke_run("send".into(), 0));
        let post = form.get_posts().row_data(2).unwrap();
        assert!(post.about.contains("سارة") && post.text == "Very fine");
        assert!(form.invoke_run("resolve".into(), 0));
        assert!(form.get_resolved());
        let _ = element(
            &w,
            if rtl {
                "إعادة الفتح"
            } else {
                "Reopen"
            },
        );
        assert!(form.invoke_run("delete".into(), 1));
        assert_eq!(form.get_posts().row_count(), 2);
        close(&w);
        assert!(w.invoke_action(A::Undo, 0));
        open(&w, NOTE, "comment-thread");
        assert_eq!(form.get_posts().row_count(), 3);
        assert!(form.get_resolved());
        close(&w);

        // A note becomes a conversation with its first reply.
        go(&w, 1, 0);
        open(&w, NOTE, "cell-note");
        element(&w, if rtl { "رد" } else { "Reply" }).invoke_accessible_default_action();
        assert_eq!(w.get_dialog(), "comment-thread");
        assert_eq!(form.get_posts().row_count(), 1);
        form.set_draft("Noted".into());
        assert!(form.invoke_run("send".into(), 0));
        assert_eq!(form.get_posts().row_count(), 2);
        close(&w);
        open(&w, NOTE, "comment-thread");
        assert!(form.invoke_run("remove".into(), 0));
        assert_eq!(form.get_posts().row_count(), 0);
        close(&w);
    }
}

#[test]
fn views_are_saved_shown_and_deleted() {
    for rtl in [false, true] {
        let w = window(EditSession::new_blank(rtl), rtl);
        let form = w.global::<CustomViews>();
        open(&w, VIEWS, "custom-views");
        assert_eq!(form.get_names().row_count(), 0);
        assert!(!form.invoke_run("save".into(), 0));
        assert!(form.get_failed() && !form.get_status().is_empty());
        form.set_name("Plain".into());
        assert!(form.invoke_run("save".into(), 0), "{}", form.get_status());
        assert!(!form.get_failed());
        close(&w);
        go(&w, 2, 1);
        w.invoke_run_command(FREEZE);
        assert!(w.get_frozen());
        open(&w, VIEWS, "custom-views");
        form.set_name("طباعة".into());
        form.set_print_settings(false);
        assert!(form.invoke_run("save".into(), 0), "{}", form.get_status());
        let names: Vec<_> = form.get_names().iter().collect();
        assert_eq!(names, ["Plain", "طباعة"]);
        assert_eq!(form.get_current(), 1);
        assert!(form.invoke_run("choose".into(), 0));
        assert!(form.get_print_settings());
        assert!(form.invoke_run("show".into(), 0));
        close(&w);
        assert!(!w.get_frozen());
        assert!(w.invoke_action(A::Undo, 0));
        assert!(w.get_frozen());
        open(&w, VIEWS, "custom-views");
        assert!(form.invoke_run("choose".into(), 1));
        assert!(!form.get_print_settings());
        assert!(form.invoke_run("remove".into(), 0));
        assert_eq!(form.get_names().row_count(), 1);
        close(&w);
    }
}

/// A workbook with the tables `Orders` and `People`.
fn shop(rtl: bool) -> JadawelEditor {
    let mut e = EditSession::new_blank(rtl);
    let orders = [
        ["Customer", "Year", "Sales"],
        ["Ada", "2025", "30"],
        ["Cyrus", "2026", "7"],
    ];
    fill(&mut e, 0, &orders);
    let people = [
        ["Name", "Year", "City"],
        ["Ada", "2025", "Cairo"],
        ["Dina", "2026", "Tunis"],
    ];
    let other = e.add_sheet("Lists", rtl).unwrap();
    fill(&mut e, other, &people);
    for (sheet, name) in [(0, "Orders"), (other, "People")] {
        let options = TableCreateOptions {
            name: Some(name.into()),
            header_row: true,
            ..Default::default()
        };
        e.create_table(sheet, 0, 0, 2, 2, options).unwrap();
    }
    window(e, rtl)
}

#[test]
fn a_query_joins_two_tables_and_its_script_can_be_changed() {
    for rtl in [false, true] {
        let w = shop(rtl);
        let form = w.global::<QueryStudio>();
        open(&w, QUERIES, "query-editor");
        assert_eq!(form.get_tables().row_count(), 2);
        assert_eq!(form.get_joins().row_count(), JoinKind::ALL.len());
        form.set_source("table:Orders".into());
        assert!(form.invoke_run("start".into(), 0), "{}", form.get_status());
        assert!(form.get_status().contains("Customer"));
        assert!(form.get_script().contains("Orders"));

        // Without the names of the columns nothing is added.
        form.set_table(1);
        let kind = JoinKind::ALL.iter().position(|k| *k == JoinKind::LeftOuter);
        form.set_join(kind.unwrap() as i32);
        let before = form.get_script();
        assert!(!form.invoke_run("merge".into(), 0));
        assert!(form.get_failed());
        assert_eq!(form.get_script(), before);
        let comma = if rtl { "،" } else { "," };
        form.set_left_keys(format!("Customer{comma} Year").into());
        form.set_right_keys(format!("Name{comma} Year").into());
        assert!(form.invoke_run("merge".into(), 0), "{}", form.get_status());
        assert!(form.get_script().contains("Table.NestedJoin"));
        assert!(form.get_script().contains("JoinKind.LeftOuter"));
        assert!(form.invoke_run("check".into(), 0));
        assert!(form.invoke_run("apply".into(), 0), "{}", form.get_status());
        close(&w);
        assert_eq!(w.get_sheets().row_count(), 3);
        let row = |r| [0, 1, 2, 3].map(|c| cell(&w, r, c));
        assert_eq!(row(0), ["Customer", "Year", "Sales", "City"]);
        assert_eq!(row(1), ["Ada", "2025", "30", "Cairo"]);
        assert_eq!(row(2), ["Cyrus", "2026", "7", ""]);

        // The query of the open sheet is chosen, and a mistake leaves its data.
        open(&w, QUERIES, "query-editor");
        assert_eq!(form.get_current(), 1);
        let script = form.get_script();
        for wrong in ["let", "let A = Web.Contents(\"https://example.org\") in A"] {
            form.set_script(wrong.into());
            assert!(!form.invoke_run("apply".into(), 0));
            assert!(form.get_failed() && !form.get_status().is_empty());
        }
        form.set_script(script.replace("LeftOuter", "Inner").into());
        assert!(form.invoke_run("apply".into(), 0), "{}", form.get_status());
        close(&w);
        assert_eq!(cell(&w, 1, 3), "Cairo");
        assert_eq!(cell(&w, 2, 0), "");
        assert!(w.invoke_action(A::Undo, 0));
        assert_eq!(cell(&w, 2, 0), "Cyrus");
    }
}

/// The value beside the row with this title.
fn beside(w: &JadawelEditor, title: &str) -> String {
    let row = (0..20).find(|row| cell(w, *row, 0) == title);
    cell(w, row.unwrap_or_else(|| panic!("no row {title:?}")), 1)
}

#[test]
fn the_fields_of_a_pivot_table_move_between_its_parts() {
    for rtl in [false, true] {
        let w = report(rtl);
        let form = w.global::<PivotStudio>();
        let run = |kind: &str, at: i32| form.invoke_run(kind.into(), at);
        let rows = || form.get_rows().iter().collect::<Vec<_>>();
        open(&w, VALUES, "pivot-values");
        assert_eq!(rows(), ["Region"]);
        assert_eq!((form.get_column(), form.get_filter()), (-1, -1));
        let list = if rtl {
            "الصفوف · Region"
        } else {
            "Rows · Region"
        };
        let _ = element(&w, list);

        assert!(run("layout-field", 2));
        assert!(run("row-add", 0));
        assert_eq!((rows(), form.get_row()), (names(["Region", "Cost"]), 1));
        assert!(run("row-up", 0));
        assert_eq!((rows(), form.get_row()), (names(["Cost", "Region"]), 0));
        assert!(!run("row-up", 0));
        assert!(form.get_failed() && !form.get_status().is_empty());
        assert!(run("row-down", 0));
        // A field makes either rows or columns.
        assert!(run("column-add", 0));
        assert_eq!(rows(), ["Region"]);
        assert_eq!(form.get_columns().iter().collect::<Vec<_>>(), ["Cost"]);
        assert!(run("column-remove", 0));
        assert_eq!(form.get_columns().row_count(), 0);

        click(
            &w,
            if rtl {
                "إضافة الحقل المختار إلى عوامل التصفية"
            } else {
                "Add the chosen field to Filters"
            },
        );
        assert_eq!(form.get_filters().row_count(), 1);
        let item = |text: &str| {
            let place = form.get_filter_items().iter().position(|i| i.text == text);
            place.unwrap() as i32
        };
        let kept = || form.get_filter_items().iter().filter(|i| i.on).count();
        assert_eq!(kept(), 3);
        assert!(run("filter-item", item("20")));
        assert!(run("filter-item", item("10")));
        // A report has to show something.
        assert!(!run("filter-item", item("2")));
        assert_eq!(kept(), 1);
        assert!(run("filter-all", 0));
        assert_eq!(kept(), 3);
        assert!(run("filter-item", item("20")));
        let filter = form.get_filters().row_data(0).unwrap();
        let count = if rtl { "العناصر: 2" } else { "items: 2" };
        assert!(
            filter.contains("Cost") && filter.contains(count),
            "{filter}"
        );
        assert!(run("apply", 0), "{}", form.get_status());
        close(&w);
        assert_eq!(beside(&w, "West"), "10");
        assert_eq!(beside(&w, "East"), "30");

        // The window shows what the table has, and leaving it changes nothing.
        open(&w, VALUES, "pivot-values");
        assert_eq!((form.get_filters().row_count(), kept()), (1, 2));
        assert!(run("filter-remove", 0));
        close(&w);
        assert_eq!(beside(&w, "East"), "30");
        assert!(w.invoke_action(A::Undo, 0));
        assert_eq!(cell(&w, 2, 1), "90");
    }
}

fn names(names: [&str; 2]) -> Vec<SharedString> {
    names.map(SharedString::from).to_vec()
}

#[test]
fn items_that_look_the_same_say_what_they_are() {
    for rtl in [false, true] {
        let mut e = EditSession::new_blank(rtl);
        let rows = [
            ["Region", "Sales", "Cost"],
            ["'45300", "30", "10"],
            ["West", "10", "2"],
            ["45300", "60", "20"],
        ];
        fill(&mut e, 0, &rows);
        let range = MergedRange::clamped(0, 0, 3, 2);
        e.create_pivot(0, range, "rows=1 values=2:sum", rtl)
            .unwrap();
        let w = window(e, rtl);
        assert!(w.invoke_action(A::SelectSheet, 1));
        assert_eq!(beside(&w, "West"), "10");
        let form = w.global::<PivotStudio>();
        open(&w, VALUES, "pivot-values");
        let mut ways = pivot_show_ways().into_iter();
        let way = ways.position(|way| way.english == "Difference From");
        assert!(form.invoke_run("way".into(), way.unwrap() as i32));
        let (number, text) = match rtl {
            true => ("رقم", "نص"),
            false => ("number", "text"),
        };
        // The number sold 60, and the text 30.
        for (kind, difference) in [(text, "-20"), (number, "-50"), (text, "-20")] {
            let name = format!("\u{2068}45300\u{2069} ({kind})");
            let place = form.get_base_items().iter().position(|own| own == name);
            let place = place.unwrap_or_else(|| panic!("no item {name:?}")) as i32;
            assert!(form.invoke_run("base-item".into(), place));
            assert!(form.invoke_run("apply".into(), 0), "{}", form.get_status());
            close(&w);
            assert_eq!(beside(&w, "West"), difference, "{kind}");
            open(&w, VALUES, "pivot-values");
            assert_eq!(form.get_base_item(), place);
        }
    }
}

#[test]
fn a_timeline_filters_by_months_and_quarters() {
    for rtl in [false, true] {
        let mut e = EditSession::new_blank(rtl);
        // The first days of January, February and March 2024.
        let rows = [
            ["Day", "Region", "Sales"],
            ["45292", "East", "30"],
            ["45323", "West", "10"],
            ["45352", "East", "60"],
        ];
        fill(&mut e, 0, &rows);
        let dates = StylePatch {
            num_fmt_code: Some(Some("yyyy-mm-dd".into())),
            ..StylePatch::default()
        };
        e.set_range_style(0, 1, 0, 3, 0, &dates).unwrap();
        let range = MergedRange::clamped(0, 0, 3, 2);
        e.create_pivot(0, range, "rows=2 values=3:sum", rtl)
            .unwrap();
        let w = window(e, rtl);
        assert!(w.invoke_action(A::SelectSheet, 1));
        assert_eq!(cell(&w, 2, 1), "90");
        let pane = w.global::<Slicers>();
        w.invoke_run_command(SLICERS);
        // Regions are not dates.
        assert!(!pane.invoke_run(0, "timeline".into(), 1, false));
        assert!(!pane.get_message().is_empty());
        assert!(pane.invoke_run(0, "timeline".into(), 0, false));
        assert!(pane.get_message().is_empty());
        let card = || pane.get_cards().row_data(0).unwrap();
        let periods = || -> Vec<_> { card().items.iter().map(|i| (i.text, i.on)).collect() };
        let is = |all: &[(&str, bool)]| {
            let all = all
                .iter()
                .map(|(text, on)| (SharedString::from(*text), *on));
            assert_eq!(periods(), all.collect::<Vec<_>>());
        };
        let (jan, feb, mar, quarter, all, tables) = match rtl {
            true => (
                "يناير 2024",
                "فبراير 2024",
                "مارس 2024",
                "الربع 1 · 2024",
                "كل الفترات",
                "الجداول: 1",
            ),
            false => (
                "Jan 2024",
                "Feb 2024",
                "Mar 2024",
                "Q1 2024",
                "All periods",
                "tables: 1",
            ),
        };
        let id = card().id;
        assert!(card().timeline && !card().filtered);
        assert_eq!((card().caption.as_str(), card().level), ("Day", 2));
        assert_eq!(card().note, format!("{all} · {tables}"));
        is(&[(jan, true), (feb, true), (mar, true)]);
        settle();
        let _ = element(&w, &format!("Day · {all} · {tables}"));

        assert!(pane.invoke_run(id, "item".into(), 1, false));
        is(&[(jan, false), (feb, true), (mar, false)]);
        assert_eq!(card().note, format!("{feb} · {tables}"));
        assert_eq!(beside(&w, "West"), "10");
        // With Ctrl or Shift, everything up to this one.
        assert!(pane.invoke_run(id, "item".into(), 2, true));
        is(&[(jan, false), (feb, true), (mar, true)]);
        let both = format!("\u{2068}{feb}\u{2069} – \u{2068}{mar}\u{2069} · {tables}");
        assert_eq!(card().note, both);
        assert_eq!(beside(&w, "East"), "60");

        click(
            &w,
            if rtl {
                "الفترات: أرباع"
            } else {
                "Periods: Quarters"
            },
        );
        assert_eq!(card().level, 1);
        is(&[(quarter, true)]);
        assert!(card().filtered);
        assert_eq!(beside(&w, "East"), "60");
        assert!(pane.invoke_run(id, "clear".into(), 0, false));
        assert!(!card().filtered);
        assert_eq!(beside(&w, "East"), "90");
        assert!(w.invoke_action(A::Undo, 0));
        assert_eq!(beside(&w, "East"), "60");
        click(
            &w,
            if rtl {
                "حذف المخطط الزمني"
            } else {
                "Delete timeline"
            },
        );
        assert_eq!(pane.get_cards().row_count(), 0);
    }
}

#[test]
fn people_are_mentioned_in_a_reply() {
    for rtl in [false, true] {
        let mut e = EditSession::new_blank(rtl);
        e.add_comment_post(0, 0, 0, "Lee", "Why?").unwrap();
        e.add_comment_post(0, 0, 0, "نور", "لأن").unwrap();
        let w = window(e, rtl);
        let form = w.global::<CellThread>();
        open(&w, NOTE, "comment-thread");
        assert_eq!(form.get_people().iter().collect::<Vec<_>>(), ["Lee", "نور"]);
        form.set_draft("Hi".into());
        let (mention, list, add) = match rtl {
            true => (
                "الإشارة إلى شخص في النص",
                "الإشارة إلى شخص · Lee",
                "إضافة الشخص المختار إلى النص",
            ),
            false => (
                "Mention a person in the text",
                "Mention a person · Lee",
                "Add the chosen person to the text",
            ),
        };
        click(&w, mention);
        let _ = element(&w, list);
        click(&w, add);
        assert_eq!(form.get_draft(), "Hi @Lee ");
        assert!(form.invoke_run("mention".into(), 1));
        assert_eq!(form.get_draft(), "Hi @Lee @نور ");
        assert!(!form.invoke_run("mention".into(), 2));
        form.set_draft("Hi @Lee @نور, look".into());
        assert!(form.invoke_run("send".into(), 0), "{}", form.get_status());
        let post = form.get_posts().row_data(2).unwrap();
        assert_eq!(post.text, "Hi @Lee @نور, look");
        assert!(form.invoke_run("edit".into(), 2));
        assert_eq!(form.get_draft(), post.text);
        assert!(form.invoke_run("stop".into(), 0));
        assert!(form.get_draft().is_empty());
        close(&w);
    }
}

/// A simple note has no place for who is meant. A conversation and a new reply have.
#[test]
fn a_simple_note_mentions_nobody() {
    for rtl in [false, true] {
        let mut e = EditSession::new_blank(rtl);
        e.add_comment_post(0, 0, 0, "Lee", "Why?").unwrap();
        e.set_comment(0, 1, 0, Some("A note")).unwrap();
        let w = window(e, rtl);
        let form = w.global::<CellThread>();
        let label = match rtl {
            true => "الإشارة إلى شخص في النص",
            false => "Mention a person in the text",
        };
        let can_mention = || element(&w, label).accessible_enabled();
        open(&w, NOTE, "comment-thread");
        assert_eq!(can_mention(), Some(true));
        assert!(form.invoke_run("edit".into(), 0));
        assert_eq!(can_mention(), Some(true));
        assert!(form.invoke_run("mention".into(), 0));
        assert_eq!(form.get_draft(), "Why? @Lee ");
        close(&w);

        go(&w, 1, 0);
        open(&w, NOTE, "cell-note");
        element(&w, if rtl { "رد" } else { "Reply" }).invoke_accessible_default_action();
        assert_eq!(w.get_dialog(), "comment-thread");
        assert_eq!(can_mention(), Some(true));
        settle();
        assert!(form.invoke_run("edit".into(), 0));
        assert_eq!(can_mention(), Some(false));
        assert!(!form.invoke_run("mention".into(), 0));
        assert_eq!(form.get_draft(), "A note");
        // The keyboard goes from the text to what there is instead.
        key(&w, Key::Tab);
        key(&w, Key::Return);
        assert_eq!((form.get_draft().as_str(), form.get_editing()), ("", -1));
        assert_eq!(can_mention(), Some(true));
        assert!(form.invoke_run("mention".into(), 0));
        assert!(form.invoke_run("send".into(), 0), "{}", form.get_status());
        // The first reply makes a conversation of it.
        assert!(form.invoke_run("edit".into(), 0));
        assert_eq!(can_mention(), Some(true));
        close(&w);
    }
}

#[test]
fn a_view_of_one_sheet_has_its_own_order() {
    for rtl in [false, true] {
        let mut e = EditSession::new_blank(rtl);
        let rows = [
            ["Name", "Points", "City"],
            ["Ada", "3", "Cairo"],
            ["Cyrus", "1", "Tunis"],
            ["Dina", "2", "Amman"],
        ];
        fill(&mut e, 0, &rows);
        let w = window(e, rtl);
        let form = w.global::<CustomViews>();
        let order = || [1, 2, 3].map(|row| cell(&w, row, 0));
        assert_eq!(cell(&w, 1, 1), "3");
        open(&w, VIEWS, "custom-views");
        click(
            &w,
            if rtl {
                "طرق عرض: هذه الورقة"
            } else {
                "Views of: This sheet"
            },
        );
        assert_eq!((form.get_scope(), form.get_names().row_count()), (1, 0));
        let sort = form.get_sorts().row_data(1).unwrap();
        let expected = match rtl {
            true => "تصاعدي بالعمود \u{2066}B\u{2069}",
            false => "By column B, smallest first",
        };
        assert_eq!(sort, expected);
        form.set_sort(1);
        form.set_name("Rank".into());
        assert!(form.invoke_run("save".into(), 0), "{}", form.get_status());
        assert_eq!(form.get_names().iter().collect::<Vec<_>>(), ["Rank"]);
        let about = if rtl {
            "فرز تصاعدي بالعمود"
        } else {
            "sorted by column B"
        };
        assert!(form.get_about().contains(about), "{}", form.get_about());
        close(&w);
        assert_eq!(order(), ["Ada", "Cyrus", "Dina"]);

        open(&w, VIEWS, "custom-views");
        assert_eq!((form.get_scope(), form.get_current()), (1, 0));
        assert!(form.invoke_run("show".into(), 0), "{}", form.get_status());
        close(&w);
        assert_eq!(order(), ["Cyrus", "Dina", "Ada"]);
        assert!(w.invoke_action(A::Undo, 0));
        assert_eq!(order(), ["Ada", "Cyrus", "Dina"]);

        // The views of the workbook are others.
        open(&w, VIEWS, "custom-views");
        assert!(form.invoke_run("scope".into(), 0));
        assert_eq!(form.get_names().row_count(), 0);
        assert!(form.invoke_run("scope".into(), 1));
        assert!(form.invoke_run("remove".into(), 0));
        assert_eq!(form.get_names().row_count(), 0);
        assert!(!form.get_failed() && !form.get_status().is_empty());
        close(&w);
    }
}

#[test]
fn a_query_is_grouped_and_unpivoted_without_writing_steps() {
    for rtl in [false, true] {
        let w = shop(rtl);
        let form = w.global::<QueryStudio>();
        let run = |kind: &str| form.invoke_run(kind.into(), 0);
        let row = |r| [0, 1, 2].map(|c| cell(&w, r, c));
        open(&w, QUERIES, "query-editor");
        form.set_source("table:Orders".into());
        assert!(run("start"), "{}", form.get_status());
        let before = form.get_script();
        // Without a column there is nothing to group.
        assert!(!run("group"));
        assert!(form.get_failed());
        assert_eq!(form.get_script(), before);
        form.set_group_keys("Customer".into());
        form.set_group_column("Sales".into());
        form.set_group_name("Total".into());
        assert!(run("group"), "{}", form.get_status());
        // The same groups get another column. The second function counts the rows.
        form.set_function(1);
        form.set_group_column("".into());
        form.set_group_name("Orders".into());
        assert!(run("group"), "{}", form.get_status());
        assert_eq!(form.get_script().matches("Table.Group(").count(), 1);
        assert!(run("apply"), "{}", form.get_status());
        close(&w);
        assert_eq!(row(0), ["Customer", "Total", "Orders"]);
        assert_eq!(row(1), ["Ada", "30", "1"]);
        assert_eq!(row(2), ["Cyrus", "7", "1"]);

        open(&w, QUERIES, "query-editor");
        assert!(form.invoke_run("choose".into(), 0));
        form.set_source("table:Orders".into());
        assert!(run("start"), "{}", form.get_status());
        form.set_unpivot_columns("Customer".into());
        form.set_unpivot_others(1);
        form.set_unpivot_name("What".into());
        form.set_unpivot_value("Amount".into());
        assert!(run("unpivot"), "{}", form.get_status());
        assert!(form.get_script().contains("Table.UnpivotOtherColumns("));
        assert!(run("apply"), "{}", form.get_status());
        close(&w);
        assert_eq!(row(0), ["Customer", "What", "Amount"]);
        assert_eq!(row(1), ["Ada", "Year", "2025"]);
        assert_eq!(row(2), ["Ada", "Sales", "30"]);
        assert_eq!(row(4), ["Cyrus", "Sales", "7"]);
    }
}

/// Nothing that writes the steps again takes away what somebody wrote beside them, until they
/// say so.
#[test]
fn remarks_in_the_steps_of_a_query_are_not_lost_without_a_question() {
    for rtl in [false, true] {
        let w = shop(rtl);
        let form = w.global::<QueryStudio>();
        open(&w, QUERIES, "query-editor");
        form.set_source("table:Orders".into());
        assert!(form.invoke_run("start".into(), 0), "{}", form.get_status());
        let script = SharedString::from(format!("// Mine\n{}", form.get_script()));
        form.set_script(script.clone());
        form.set_unpivot_columns("Year, Sales".into());
        form.set_unpivot_name("What".into());
        form.set_unpivot_value("Amount".into());
        let (keep, remove) = match rtl {
            true => ("إبقاؤها", "حذف الملاحظات"),
            false => ("Keep them", "Remove remarks"),
        };
        for command in ["start", "unpivot"] {
            assert!(!form.invoke_run(command.into(), 0));
            assert_eq!(form.get_asking(), command);
            click(&w, keep);
            assert_eq!(form.get_asking(), "");
            assert_eq!(form.get_script(), script);
        }
        // To try the steps writes nothing.
        assert!(form.invoke_run("check".into(), 0), "{}", form.get_status());
        assert!(!form.invoke_run("unpivot".into(), 0));
        click(&w, remove);
        assert_eq!(form.get_asking(), "");
        let new = form.get_script();
        assert!(
            !new.contains("Mine") && new.contains("Table.Unpivot("),
            "{new}"
        );
        close(&w);
    }
}

/// Left, top, right and bottom of something on the screen.
type Edges = [f32; 4];

fn edges(e: &ElementHandle) -> Edges {
    let (at, size) = (e.absolute_position(), e.size());
    [at.x, at.y, at.x + size.width, at.y + size.height]
}

fn is_inside(one: Edges, other: Edges) -> bool {
    one[0] >= other[0] - 0.6
        && one[1] >= other[1] - 0.6
        && one[2] <= other[2] + 0.6
        && one[3] <= other[3] + 0.6
}

/// The part of a window that moves, and the line with its buttons under that.
fn parts(w: &JadawelEditor, title: &str) -> [Edges; 2] {
    let mut all = ElementHandle::find_by_accessible_label(w, title);
    let frame = all.find(|e| e.accessible_role() == Some(AccessibleRole::Groupbox));
    let frame = edges(&frame.unwrap_or_else(|| panic!("no window {title:?}")));
    let [left, top, right, bottom] = frame;
    [
        [left, top + 41., right, bottom - 41.],
        [left, bottom - 41., right, bottom],
    ]
}

/// Whether something with this name can be seen, all of it, in this part of the screen.
fn is_seen(w: &JadawelEditor, label: &str, part: Edges) -> bool {
    ElementHandle::find_by_accessible_label(w, label)
        .filter(|e| e.accessible_role() != Some(AccessibleRole::Text))
        .any(|e| e.size().width > 0. && is_inside(edges(&e), part))
}

/// The smallest window of the program, and one that is smaller, as a screen with large text
/// makes it.
const SMALL: [(f32, f32); 2] = [(860., 540.), (640., 400.)];

#[test]
fn the_buttons_of_every_window_stay_in_sight_when_the_program_is_small() {
    for rtl in [false, true] {
        for dark in [false, true] {
            let w = report(rtl);
            w.set_dark_theme(dark);
            let mut e = EditSession::new_blank(rtl);
            e.add_comment_post(0, 0, 0, "Lee", "Why?").unwrap();
            let talk = window(e, rtl);
            talk.set_dark_theme(dark);
            let word = |english: &'static str, arabic: &'static str| {
                if rtl {
                    arabic
                } else {
                    english
                }
            };
            let shut = word("Close", "إغلاق");
            let cancel = word("Cancel", "إلغاء");
            for (w, command, dialog, title, buttons) in [
                (
                    &w,
                    VALUES,
                    "pivot-values",
                    word("PivotTable setup", "إعداد الجدول المحوري"),
                    vec![word("Apply", "تطبيق"), cancel],
                ),
                (
                    &w,
                    QUERIES,
                    "query-editor",
                    word("Query editor", "محرر الاستعلامات"),
                    vec![word("Load", "تحميل"), cancel],
                ),
                (
                    &w,
                    VIEWS,
                    "custom-views",
                    word("Custom views", "طرق العرض المخصصة"),
                    vec![shut],
                ),
                (
                    &talk,
                    NOTE,
                    "comment-thread",
                    word("Cell conversation", "محادثة الخلية"),
                    vec![shut],
                ),
            ] {
                for (width, height) in SMALL {
                    resize(w, (width, height));
                    open(w, command, dialog);
                    settle();
                    let [page, foot] = parts(w, title);
                    let all = [0., 0., width, height];
                    assert!(is_inside(page, all) && is_inside(foot, all), "{dialog}");
                    let head = [page[0], page[1] - 41., page[2], page[1]];
                    assert!(is_seen(w, shut, head), "{dialog} {width}");
                    for button in &buttons {
                        assert!(is_seen(w, button, foot), "{dialog} {width} {button}");
                    }
                    close(w);
                }
            }
        }
    }
}

#[test]
fn the_keyboard_reaches_what_a_small_window_does_not_show() {
    for rtl in [false, true] {
        let w = report(rtl);
        resize(&w, SMALL[1]);
        let form = w.global::<PivotStudio>();
        open(&w, VALUES, "pivot-values");
        settle();
        let (title, item, apply) = match rtl {
            true => ("إعداد الجدول المحوري", "العنصر الأساسي · (السابق)", "تطبيق"),
            false => ("PivotTable setup", "Base item · (previous)", "Apply"),
        };
        // The next tab is in the direction of the language.
        key(&w, if rtl { Key::LeftArrow } else { Key::RightArrow });
        let mut ways = pivot_show_ways().into_iter();
        let way = ways.position(|way| way.english == "Difference From");
        assert!(form.invoke_run("way".into(), way.unwrap() as i32));
        settle();
        let [page, foot] = parts(&w, title);
        assert!(!is_seen(&w, item, page));
        let reached = (0..20).any(|_| {
            key(&w, Key::Tab);
            settle();
            is_seen(&w, item, page)
        });
        assert!(reached, "{rtl}");
        // What moves is only the part between the title and the buttons.
        assert_eq!(parts(&w, title), [page, foot]);
        assert!(is_seen(&w, apply, foot));
        // And back to the start.
        let tabs = if rtl {
            "إعدادات الجدول"
        } else {
            "Parts of the setup"
        };
        let back = (0..20).any(|_| {
            key(&w, Key::Backtab);
            settle();
            is_seen(&w, tabs, page)
        });
        assert!(back, "{rtl}");
        close(&w);
    }
}
