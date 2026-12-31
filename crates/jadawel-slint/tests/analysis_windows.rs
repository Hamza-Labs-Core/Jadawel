// SPDX-License-Identifier: MPL-2.0
//! The windows for pivot values, queries, conversations and named views, and the slicers, in
//! both languages.
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jadawel_core::edit::pivot_show_ways;
use jadawel_core::edit::queries::JoinKind;
use jadawel_core::model::MergedRange;
use jadawel_core::table::TableCreateOptions;
use jadawel_core::EditSession;
use jadawel_slint::{
    bind_editor_with_clipboard, CellThread, CustomViews, EditAction as A, JadawelEditor,
    MemoryClipboard, PivotStudio, QueryStudio, Slicers,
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
    let size = LogicalSize::new(1440., 900.);
    w.window().set_size(size.to_physical(1.));
    w.window().dispatch_event(WindowEvent::Resized { size });
    w.show().unwrap();
    w.set_ui_rtl(rtl);
    w.invoke_focus_grid();
    w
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

/// What a cell of the open sheet has.
fn cell(w: &JadawelEditor, row: i32, col: i32) -> String {
    assert!(w.invoke_navigate(row, col, true));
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
    w.invoke_select_sheet(1);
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
            "إظهار القيم كـ"
        } else {
            "Show values as"
        };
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
        w.invoke_select_sheet(0);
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
        w.invoke_select_sheet(2);
        assert_eq!(cell(&w, 3, 1), "30");
        // One step for both tables.
        assert!(w.invoke_action(A::Undo, 0));
        assert_eq!(cell(&w, 3, 1), "2");
        w.invoke_select_sheet(1);
        assert_eq!(cell(&w, 3, 1), "10");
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
        assert!(w.invoke_navigate(1, 0, true));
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
        assert!(w.invoke_navigate(2, 1, true));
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
