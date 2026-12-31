// SPDX-License-Identifier: MPL-2.0
//! Charts in the editor: select, move, resize, copy and delete them with the mouse and the
//! keyboard, and change them in the pane.
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jadawel_core::chart_edit::{ChartChange, ChartInfo};
use jadawel_core::chart_look::LegendPlace;
use jadawel_core::model::{ChartKind, MergedRange};
use jadawel_core::{write_xlsx, EditSession, SecurityLimits, StylePatch};
use jadawel_slint::{
    bind_editor_with_clipboard, CellFormat, ChartBox, ChartForm, EditAction as A, JadawelEditor,
    MemoryClipboard,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};

#[path = "support/platform.rs"]
mod test_platform;
use test_platform::init_platform;

const NEXT: i32 = 119;
const CHANGE: i32 = 120;

const HEAD: [[&str; 3]; 2] = [["Month", "Dates", "Olives"], ["الشهر", "التمور", "الزيتون"]];
const MONTHS: [[&str; 6]; 2] = [
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun"],
    ["يناير", "فبراير", "مارس", "أبريل", "مايو", "يونيو"],
];
const TONS: [[u32; 6]; 2] = [
    [1240, 1380, 1510, 1290, 1640, 1820],
    [860, 910, 1040, 1170, 1130, 1350],
];
const TITLE: [&str; 2] = ["Harvest in tons", "الحصاد بالطن"];
const PLACE: [f64; 4] = [330., 40., 460., 300.];

/// Two goods in six months, with a chart of them, as they come from a file.
fn harvest(rtl: bool) -> EditSession {
    let language = usize::from(rtl);
    let mut s = EditSession::new_blank(rtl);
    let mut put = |row: u32, col: u32, text: &str| {
        s.set_cell_input(0, row, col, text).unwrap();
    };
    for (col, text) in (0..).zip(HEAD[language]) {
        put(0, col, text);
    }
    for (row, month) in (0..).zip(MONTHS[language]) {
        put(row + 1, 0, month);
        for (col, tons) in (1..).zip(TONS) {
            put(row + 1, col, &tons[row as usize].to_string());
        }
    }
    let bold = StylePatch {
        bold: Some(true),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 0, 0, 2, &bold).unwrap();
    let cells = MergedRange::clamped(0, 0, 6, 2);
    s.insert_chart(0, cells, ChartKind::Column).unwrap();
    s.place_chart(0, 0, PLACE).unwrap();
    let title = ChartChange::Title(Some(TITLE[language].into()));
    s.change_chart(0, 0, &title).unwrap();
    let bytes = write_xlsx(s.workbook()).unwrap();
    EditSession::open(&bytes, Some("harvest.xlsx"), &SecurityLimits::default()).unwrap()
}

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

fn shown(rtl: bool) -> JadawelEditor {
    window(harvest(rtl), rtl)
}

/// The last key, with the others held.
fn press(w: &JadawelEditor, keys: &[SharedString]) {
    for text in keys.iter().cloned() {
        w.window().dispatch_event(WindowEvent::KeyPressed { text });
    }
    for text in keys.iter().rev().cloned() {
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
}

fn key(w: &JadawelEditor, key: Key) {
    press(w, &[key.into()]);
}

fn control(w: &JadawelEditor, letter: char) {
    press(w, &[Key::Control.into(), letter.into()]);
}

fn element(w: &JadawelEditor, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(w, label)
        // A caption can have the name of its field.
        .filter(|e| e.accessible_role() != Some(AccessibleRole::Text))
        .find(|e| e.size().width > 0. && e.size().height > 0.)
        .unwrap_or_else(|| panic!("no element {label:?}"))
}

struct Pointer<'a>(&'a JadawelEditor);

impl Pointer<'_> {
    /// `x` and `y` count from the corner of the grid.
    fn to(&self, x: f32, y: f32) -> LogicalPosition {
        let position = LogicalPosition::new(self.0.get_grid_x() + x, self.0.get_grid_y() + y);
        let window = self.0.window();
        window.dispatch_event(WindowEvent::PointerMoved { position });
        position
    }
    fn down(&self, x: f32, y: f32) {
        let position = self.to(x, y);
        let button = PointerEventButton::Left;
        let window = self.0.window();
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
    }
    fn up(&self, x: f32, y: f32) {
        let position = self.to(x, y);
        let button = PointerEventButton::Left;
        let window = self.0.window();
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
    }
    fn drag(&self, from: (f32, f32), by: (f32, f32)) {
        self.down(from.0, from.1);
        self.to(from.0 + by.0 / 2., from.1 + by.1 / 2.);
        self.up(from.0 + by.0, from.1 + by.1);
    }
}

/// Where the selected chart is on the screen: left, top, width and height.
fn outline(w: &JadawelEditor) -> [f32; 4] {
    let chart = w.global::<ChartBox>();
    assert!(chart.get_selected());
    [
        chart.get_at_x(),
        chart.get_at_y(),
        chart.get_width(),
        chart.get_height(),
    ]
}

fn assert_near(one: [f32; 4], other: [f32; 4]) {
    let is_near = one.iter().zip(other).all(|(a, b)| (a - b).abs() < 0.6);
    assert!(is_near, "{one:?} {other:?}");
}

fn act(w: &JadawelEditor, action: A) {
    assert!(w.invoke_action(action, 0), "{}", w.get_message());
}

/// The charts of the file that would be saved now.
fn stored(w: &JadawelEditor) -> Vec<ChartInfo> {
    thread_local!(static COUNT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
    let number = COUNT.with(|count| count.replace(count.get() + 1));
    let thread = format!("{:?}", std::thread::current().id());
    let thread: String = thread.chars().filter(char::is_ascii_digit).collect();
    let name = format!(
        "jadawel-chart-{}-{thread}-{number}.xlsx",
        std::process::id()
    );
    let path = std::env::temp_dir().join(name);
    w.set_parameter(path.to_string_lossy().as_ref().into());
    act(w, A::Export);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let book = EditSession::open(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let count = book.workbook().sheets[0].charts.len();
    (0..count).map(|i| book.chart_info(0, i).unwrap()).collect()
}

fn middle([x, y, w, h]: [f32; 4]) -> (f32, f32) {
    (x + w / 2., y + h / 2.)
}

fn pixels(w: &JadawelEditor) -> Vec<u8> {
    w.get_grid_image().to_rgba8().unwrap().as_bytes().to_vec()
}

#[test]
fn typing_previews_without_dirtying_or_splitting_undo() {
    for rtl in [false, true] {
        let w = shown(rtl);
        w.invoke_run_command(CHANGE);
        let form = w.global::<ChartForm>();
        let run = |action: &str, value: &str| form.invoke_run(action.into(), 0, value.into());
        assert!(run("type-title", TITLE[usize::from(rtl)]));
        let original = pixels(&w);
        assert!(run("type-title", "Q"));
        assert!(pixels(&w) != original);
        let title = if rtl {
            "الربع الأول"
        } else {
            "First quarter"
        };
        assert!(run("type-title", title));
        let preview = pixels(&w);
        assert!(preview != original);
        assert!(!w.get_dirty() && !w.get_can_undo());
        assert!(run("apply", ""));
        assert!(preview == pixels(&w));
        act(&w, A::Undo);
        assert!(!w.get_can_undo());
        act(&w, A::Redo);
        assert_eq!(stored(&w)[0].title.as_deref(), Some(title));
    }
}

#[test]
fn the_mouse_selects_moves_and_resizes_a_chart() {
    for rtl in [false, true] {
        let w = shown(rtl);
        w.invoke_run_command(NEXT);
        let first = outline(&w);
        assert!((first[2] - 460.).abs() < 1. && (first[3] - 300.).abs() < 1.);
        key(&w, Key::Escape);
        let chart = w.global::<ChartBox>();
        assert!(!chart.get_selected());

        let pointer = Pointer(&w);
        let (x, y) = middle(first);
        pointer.down(x, y);
        pointer.up(x, y);
        assert_near(outline(&w), first);
        let name = if rtl { "1 من 1" } else { "1 of 1" };
        assert!(chart.get_name().contains(name), "{}", chart.get_name());
        assert!(chart.get_name().contains(TITLE[usize::from(rtl)]));

        pointer.drag((x, y), (44., 60.));
        let [l, t, wide, high] = first;
        let second = [l + 44., t + 60., wide, high];
        assert_near(outline(&w), second);
        // This soon after a click it is still a drag, and not a double click.
        assert!(!w.global::<ChartForm>().get_open());
        // The right edge is the start of an Arabic sheet, and moves alone all the same.
        pointer.drag((l + 44. + wide - 1., t + 60. + high / 2.), (-30., 0.));
        assert_near(outline(&w), [l + 44., t + 60., wide - 30., high]);
        pointer.drag((l + 44. + 1., t + 60. + 1.), (20., 10.));
        let third = [l + 64., t + 70., wide - 50., high - 10.];
        assert_near(outline(&w), third);

        // Esc while the button is down leaves it where it was.
        let (x, y) = middle(third);
        pointer.down(x, y);
        let before_drag = pixels(&w);
        pointer.to(x + 50., y + 50.);
        assert!(pixels(&w) != before_drag);
        assert!(chart.get_name().contains(chart.get_note().as_str()));
        assert!(!chart.get_note().is_empty());
        key(&w, Key::Escape);
        pointer.up(x + 50., y + 50.);
        assert!(pixels(&w) == before_drag);
        assert_near(outline(&w), third);

        for _ in 0..3 {
            act(&w, A::Undo);
        }
        w.invoke_run_command(NEXT);
        assert_near(outline(&w), first);
        // A click on the cells leaves it.
        let beside = if rtl { l + wide + 40. } else { l - 40. };
        pointer.down(beside, t + high + 60.);
        pointer.up(beside, t + high + 60.);
        assert!(!chart.get_selected());
    }
}

#[test]
fn the_keyboard_moves_copies_and_deletes_a_chart() {
    for rtl in [false, true] {
        let w = shown(rtl);
        w.invoke_run_command(NEXT);
        let [l, t, wide, high] = outline(&w);
        let chart = w.global::<ChartBox>();
        // Three steps while the key is down are one change.
        for _ in 0..3 {
            let text = Key::RightArrow.into();
            w.window().dispatch_event(WindowEvent::KeyPressed { text });
        }
        assert!(!chart.get_note().is_empty());
        let text = Key::RightArrow.into();
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
        assert!(chart.get_note().is_empty());
        assert_near(outline(&w), [l + 30., t, wide, high]);
        press(&w, &[Key::Control.into(), Key::DownArrow.into()]);
        assert_near(outline(&w), [l + 30., t + 1., wide, high]);
        // The side at the end of the sheet goes with the arrow.
        press(&w, &[Key::Shift.into(), Key::RightArrow.into()]);
        let wider = match rtl {
            false => [l + 30., t + 1., wide + 10., high],
            true => [l + 40., t + 1., wide - 10., high],
        };
        assert_near(outline(&w), wider);
        for _ in 0..3 {
            act(&w, A::Undo);
        }
        assert_near(outline(&w), [l, t, wide, high]);

        // The letters are where they are on the keyboard of the language.
        let [copy, paste, again, cut] = match rtl {
            true => ['ؤ', 'ر', 'ي', 'ء'],
            false => ['c', 'v', 'd', 'x'],
        };
        control(&w, copy);
        control(&w, paste);
        assert_eq!(stored(&w).len(), 2);
        assert_eq!(stored(&w)[0], stored(&w)[1]);
        let new = outline(&w);
        assert!((new[1] - t - 20.).abs() < 1.);
        control(&w, again);
        assert_eq!(stored(&w).len(), 3);
        w.invoke_focus_grid();
        key(&w, Key::Tab);
        assert_near(outline(&w), [l, t, wide, high]);
        press(&w, &[Key::Shift.into(), Key::Backtab.into()]);
        let name = if rtl { "3 من 3" } else { "3 of 3" };
        assert!(chart.get_name().contains(name), "{}", chart.get_name());
        key(&w, Key::Delete);
        assert_eq!(stored(&w).len(), 2);
        assert!(!chart.get_selected());
        w.invoke_run_command(NEXT);
        control(&w, cut);
        assert_eq!(stored(&w).len(), 1);
        w.invoke_focus_grid();
        control(&w, paste);
        assert_eq!(stored(&w).len(), 2);
        assert!(chart.get_selected());
        // Copied cells are what is pasted next.
        key(&w, Key::Escape);
        press(&w, &[Key::Control.into(), Key::Home.into()]);
        control(&w, copy);
        assert!(w.invoke_navigate(20, 0, false));
        control(&w, paste);
        assert_eq!(stored(&w).len(), 2);
        assert_eq!(w.get_display_value(), HEAD[usize::from(rtl)][0]);
        for _ in 0..6 {
            act(&w, A::Undo);
        }
        assert_eq!(stored(&w).len(), 1);
    }
}

#[test]
fn the_pane_changes_the_chart() {
    let w = shown(false);
    w.invoke_run_command(NEXT);
    key(&w, Key::Return);
    let form = w.global::<ChartForm>();
    assert!(form.get_open() && w.get_in_pane());
    assert_eq!(form.get_title(), "Harvest in tons");
    assert_eq!(form.get_range(), "A1:C7");
    assert_eq!(form.get_rows().row_count(), 2);
    assert_eq!(form.get_rows().row_data(1).unwrap().text, "Olives");

    // Type a title. It is in the chart when the field is left.
    let field = element(&w, "Title");
    let (at, size) = (field.absolute_position(), field.size());
    let (x, y) = (at.x + size.width / 2., at.y + size.height / 2.);
    let pointer = Pointer(&w);
    pointer.down(x - w.get_grid_x(), y - w.get_grid_y());
    pointer.up(x - w.get_grid_x(), y - w.get_grid_y());
    control(&w, 'a');
    for letter in "Two goods".chars() {
        press(&w, &[letter.into()]);
    }
    // The window does not close over it.
    assert!(!w.get_dirty());
    w.window().dispatch_event(WindowEvent::CloseRequested);
    assert!(w.window().is_visible());
    assert_eq!(w.get_dialog(), "discard");
    key(&w, Key::Escape);
    assert_eq!(w.get_dialog(), "");
    assert_eq!(stored(&w)[0].title.as_deref(), Some("Two goods"));

    let run = |kind: &str, index: i32, text: &str| form.invoke_run(kind.into(), index, text.into());
    let set = |field: &str, index: i32, text: &str| {
        assert!(run(&format!("type-{field}"), index, text));
        run("apply", 0, "")
    };
    assert!(run("legend", 1, ""));
    assert!(run("labels", 0, ""));
    assert!(run("grid", 0, ""));
    assert!(run("from-right", 0, ""));
    assert!(set("across-title", 0, "Month"));
    assert!(set("up-title", 0, "Tons"));
    assert!(set("min", 0, "500"));
    assert!(set("max", 0, "٢٠٠٠"));
    assert!(set("step", 0, "250"));
    assert!(run("format", 1, ""));
    assert!(run("color", 0, "#C98B4B"));
    let chart = stored(&w).remove(0);
    let look = &chart.look;
    assert_eq!(look.legend, LegendPlace::Top);
    assert!(look.has_no_grid && look.from_right == Some(true));
    assert_eq!(look.across.title.as_deref(), Some("Month"));
    assert_eq!(look.up.title.as_deref(), Some("Tons"));
    assert_eq!(
        (look.min, look.max, look.step),
        (Some(500.), Some(2000.), Some(250.))
    );
    assert_eq!(look.format.as_deref(), Some("#,##0"));
    let color = chart.series[0].color;
    assert_eq!((color.r, color.g, color.b), (0xC9, 0x8B, 0x4B));

    // What cannot be is said in the pane, and the field shows what the chart has.
    let turns = form.get_turns();
    assert!(!set("min", 0, "many"));
    assert!(!form.get_message().is_empty());
    assert_ne!(form.get_turns(), turns);
    assert_eq!(form.get_min(), "500");
    assert!(run("type-min", 0, "many"));
    w.window().dispatch_event(WindowEvent::CloseRequested);
    assert!(w.window().is_visible());
    assert_eq!(w.get_dialog(), "");
    assert!(!form.get_message().is_empty());
    assert_eq!(form.get_min(), "500");
    assert!(!set("range", 0, "A1:A7"));
    assert_eq!(form.get_range(), "A1:C7");
    assert!(run("legend", 2, ""));
    assert!(form.get_message().is_empty());

    // The series.
    assert!(run("row", 1, ""));
    assert!(run("up", 0, ""));
    assert_eq!(
        (form.get_selected_index(), form.get_name().as_str()),
        (0, "=C1")
    );
    assert!(run("remove", 0, ""));
    assert_eq!(form.get_series_count(), 1);
    // Selected cells become a new one.
    assert!(w.invoke_navigate(-100, 2, false));
    assert!(w.invoke_navigate(6, 0, true));
    assert!(form.get_open());
    assert!(run("new", 0, ""));
    assert_eq!(
        (form.get_new_name(), form.get_new_values()),
        ("=C1".into(), "C2:C7".into())
    );
    assert!(run("add", 0, ""));
    assert!(!form.get_adding());
    let names: Vec<_> = stored(&w)[0]
        .series
        .iter()
        .map(|s| s.name.clone())
        .collect();
    assert_eq!(names, ["Dates", "Olives"]);
    assert!(run("rows", 1, ""));
    assert_eq!((form.get_side(), form.get_series_count()), (1, 6));

    assert!(run("kind", 3, ""));
    assert!(form.get_is_pie() && !form.get_has_axes());
    assert_eq!(stored(&w)[0].kind, ChartKind::Pie);
    act(&w, A::Undo);
    assert!(form.get_has_axes());
    assert!(run("close", 0, ""));
    assert!(!form.get_open());
}

#[test]
fn enter_adds_the_new_series() {
    for rtl in [false, true] {
        let w = shown(rtl);
        // High enough to show the whole pane.
        let size = LogicalSize::new(1440., 1800.);
        w.window().set_size(size.to_physical(1.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        w.invoke_run_command(CHANGE);
        let form = w.global::<ChartForm>();
        assert!(form.invoke_run("new".into(), 0, "".into()));
        let label = ["Values of the new series", "قيم السلسلة الجديدة"][usize::from(rtl)];
        let field = element(&w, label);
        let (at, size) = (field.absolute_position(), field.size());
        let x = at.x + size.width / 2. - w.get_grid_x();
        let y = at.y + size.height / 2. - w.get_grid_y();
        let pointer = Pointer(&w);
        pointer.down(x, y);
        pointer.up(x, y);
        control(&w, 'a');
        for letter in "B2:B7".chars() {
            press(&w, &[letter.into()]);
        }
        key(&w, Key::Return);
        assert!(!form.get_adding(), "{}", form.get_message());
        let chart = stored(&w).remove(0);
        assert_eq!(chart.series.len(), 3);
        assert_eq!(chart.series[2].values, "B2:B7");
    }
}

#[test]
fn the_buttons_over_the_series_begin_where_the_language_does() {
    let labels = [
        [
            "Add series",
            "Color",
            "Move series up",
            "Move series down",
            "Delete series",
        ],
        [
            "إضافة سلسلة",
            "اللون",
            "نقل السلسلة إلى أعلى",
            "نقل السلسلة إلى أسفل",
            "حذف السلسلة",
        ],
    ];
    for rtl in [false, true] {
        let w = shown(rtl);
        let size = LogicalSize::new(1440., 1800.);
        w.window().set_size(size.to_physical(1.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        w.invoke_run_command(CHANGE);
        let left = |label: &str| element(&w, label).absolute_position().x;
        let is_ordered = |names: &[&str]| {
            names.windows(2).all(|pair| match rtl {
                true => left(pair[0]) > left(pair[1]),
                false => left(pair[0]) < left(pair[1]),
            })
        };
        assert!(is_ordered(&labels[usize::from(rtl)]));
        let form = w.global::<ChartForm>();
        assert!(form.invoke_run("new".into(), 0, "".into()));
        assert!(is_ordered(
            [["Cancel", "Add"], ["إلغاء", "إضافة"]][usize::from(rtl)].as_slice()
        ));
    }
}

#[test]
fn a_reference_begins_at_the_left_and_a_name_where_it_reads_from() {
    let w = shown(true);
    let format = w.global::<CellFormat>();
    for text in ["=B1", "='المبيعات'!B1", "Tons", "1,000", "2026-12-31"] {
        assert!(!format.invoke_reads_right(text.into()), "{text}");
    }
    for text in ["طن", "2026 طن"] {
        assert!(format.invoke_reads_right(text.into()), "{text}");
    }
}

#[test]
fn a_selected_chart_lets_go_to_another_sheet() {
    let mut session = harvest(false);
    session.add_sheet("Other", false).unwrap();
    let w = window(session, false);
    assert!(w.invoke_action(A::SelectSheet, 0));
    w.invoke_run_command(NEXT);
    press(&w, &[Key::Control.into(), Key::PageDown.into()]);
    assert_eq!(w.get_active_sheet(), 1);
    // The keyboard is in the cells there.
    press(&w, &[Key::Control.into(), Key::PageUp.into()]);
    assert_eq!(w.get_active_sheet(), 0);
}

/// The name and the values of a new series count without its button.
#[test]
fn a_typed_series_is_asked_about_before_the_window_closes() {
    for (values, fits) in [
        (Some("B2:B7"), true),
        (Some("nowhere"), false),
        (None, true),
    ] {
        let w = shown(false);
        let size = LogicalSize::new(1440., 1800.);
        w.window().set_size(size.to_physical(1.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        w.invoke_run_command(CHANGE);
        let form = w.global::<ChartForm>();
        assert!(form.invoke_run("new".into(), 0, "".into()));
        if let Some(values) = values {
            let field = element(&w, "Values of the new series");
            let (at, size) = (field.absolute_position(), field.size());
            let x = at.x + size.width / 2. - w.get_grid_x();
            let y = at.y + size.height / 2. - w.get_grid_y();
            let pointer = Pointer(&w);
            pointer.down(x, y);
            pointer.up(x, y);
            control(&w, 'a');
            for letter in values.chars() {
                press(&w, &[letter.into()]);
            }
        }
        assert!(!w.get_dirty());
        w.window().dispatch_event(WindowEvent::CloseRequested);
        let asks = values.is_some() && fits;
        assert_eq!(w.get_unsaved_open(), asks, "{}", form.get_message());
        assert_eq!(w.window().is_visible(), values.is_some());
        assert_eq!(form.get_message().is_empty(), fits);
        let series = &stored(&w)[0].series;
        assert_eq!(series.len(), if asks { 3 } else { 2 });
        if asks {
            assert_eq!(series[2].values, "B2:B7");
        }
    }
}

#[test]
fn what_the_chart_has_already_does_not_hold_the_window() {
    let w = shown(false);
    w.invoke_run_command(CHANGE);
    let form = w.global::<ChartForm>();
    assert!(form.invoke_run("type-title".into(), 0, TITLE[0].into()));
    w.window().dispatch_event(WindowEvent::CloseRequested);
    assert_eq!(w.get_dialog(), "");
    assert!(!w.window().is_visible());
}

#[test]
fn keys_for_cells_do_nothing_while_a_chart_has_the_keyboard() {
    for rtl in [false, true] {
        let w = shown(rtl);
        let [copy, paste] = if rtl { ['ؤ', 'ر'] } else { ['c', 'v'] };
        press(&w, &[Key::Control.into(), Key::Home.into()]);
        control(&w, copy);
        assert!(w.invoke_navigate(2, 1, false));
        w.invoke_run_command(NEXT);
        let first = outline(&w);
        control(&w, paste);
        assert!(!w.get_message().is_empty());
        for key in ['7', '&', '-', '_', 'v', 'l'] {
            press(&w, &[Key::Control.into(), Key::Shift.into(), key.into()]);
        }
        for key in ['1', '5', '9', '0', 'b', 'i', 'u', 'r', 't'] {
            control(&w, key);
        }
        // The commands of the menus take the same way.
        w.invoke_action(A::Paste, 0);
        w.invoke_action(A::Paste, 1);
        assert!(!w.get_dirty() && !w.get_can_undo());
        assert_eq!(w.get_dialog(), "");
        assert_eq!(outline(&w), first);
        // Undo is about the whole workbook.
        key(&w, Key::DownArrow);
        assert_ne!(outline(&w), first);
        control(&w, if rtl { 'ئ' } else { 'z' });
        w.invoke_run_command(NEXT);
        assert_near(outline(&w), first);
    }
}

#[test]
fn everything_in_the_pane_has_a_name_in_both_languages() {
    let names = [
        [
            "Close pane",
            "Title",
            "Show values on the chart",
            "Data range",
            "Use the selected cells",
            "Names of the categories",
            "Add series",
            "Color",
            "Move series up",
            "Move series down",
            "Delete series",
            "Name of the series",
            "Values",
            "Show the horizontal axis",
            "Start from the right",
            "Title of the horizontal axis",
            "Show the vertical axis",
            "Show grid lines",
            "Title of the vertical axis",
            "Smallest value",
            "Largest value",
            "Step between values",
            "Format code",
        ],
        [
            "إغلاق اللوحة",
            "العنوان",
            "إظهار القيم على المخطط",
            "نطاق البيانات",
            "استخدام الخلايا المحددة",
            "أسماء الفئات",
            "إضافة سلسلة",
            "اللون",
            "نقل السلسلة إلى أعلى",
            "نقل السلسلة إلى أسفل",
            "حذف السلسلة",
            "اسم السلسلة",
            "القيم",
            "إظهار المحور الأفقي",
            "البدء من اليمين",
            "عنوان المحور الأفقي",
            "إظهار المحور العمودي",
            "إظهار خطوط الشبكة",
            "عنوان المحور العمودي",
            "أصغر قيمة",
            "أكبر قيمة",
            "الخطوة بين القيم",
            "رمز التنسيق",
        ],
    ];
    for rtl in [false, true] {
        let w = shown(rtl);
        // The search leaves out what is scrolled away, so the window has room for the whole pane.
        let size = LogicalSize::new(1440., 2400.);
        w.window().set_size(size.to_physical(1.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        // Without a selected chart, the command takes the first one.
        w.invoke_run_command(CHANGE);
        assert!(w.global::<ChartForm>().get_open());
        assert_eq!(w.global::<ChartForm>().get_from_right(), rtl);
        for name in names[usize::from(rtl)] {
            element(&w, name);
        }
        let chart = w.global::<ChartBox>().get_name();
        element(&w, &chart);
    }
}

#[test]
fn a_sheet_without_charts_says_so() {
    for (rtl, text) in [
        (false, "There are no charts on this sheet."),
        (true, "لا توجد مخططات في هذه الورقة."),
    ] {
        let w = window(EditSession::new_blank(rtl), rtl);
        for command in [NEXT, CHANGE] {
            w.set_message("".into());
            w.invoke_run_command(command);
            assert_eq!(w.get_message(), text);
        }
        assert!(!w.global::<ChartForm>().get_open());
    }
}

/// Pictures of the selected chart and the pane, when a folder is given.
#[test]
fn chart_samples() {
    let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    // The testing backend with the renderer of the app, which can draw.
    init_platform(true);
    for (name, rtl, dark) in [
        ("ar-dark", true, true),
        ("ar-light", true, false),
        ("en-dark", false, true),
        ("en-light", false, false),
    ] {
        let mut session = harvest(rtl);
        let words = [["Month", "Tons"], ["الشهر", "طن"]][usize::from(rtl)];
        let digits = rtl.then(|| "[$-2000401]#,##0".to_owned());
        for change in [
            ChartChange::AxisTitle(false, Some(words[0].into())),
            ChartChange::AxisTitle(true, Some(words[1].into())),
            ChartChange::Format(digits.or_else(|| Some("#,##0".into()))),
        ] {
            session.change_chart(0, 0, &change).unwrap();
        }
        let w = window(session, rtl);
        w.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
        let size = LogicalSize::new(1440., 900.);
        w.window().set_size(size.to_physical(2.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        w.set_dark_theme(dark);
        let save = |state: &str| {
            let picture = w.window().take_snapshot().unwrap();
            let mut pixmap = tiny_skia::Pixmap::new(picture.width(), picture.height()).unwrap();
            pixmap.data_mut().copy_from_slice(picture.as_bytes());
            pixmap
                .save_png(dir.join(format!("chart-{state}-{name}-2x.png")))
                .unwrap();
        };
        w.invoke_run_command(NEXT);
        save("selected");
        let text = Key::DownArrow.into();
        w.window().dispatch_event(WindowEvent::KeyPressed { text });
        save("moving");
        let text = Key::DownArrow.into();
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
        w.invoke_run_command(CHANGE);
        save("pane");
        let form = w.global::<ChartForm>();
        assert!(form.invoke_run("kind".into(), 1, "".into()));
        save("line");
        assert!(form.invoke_run("kind".into(), 3, "".into()));
        save("pie");
    }
}

#[test]
fn chart_analysis_and_more_types_in_both_languages() {
    for rtl in [false, true] {
        let w = shown(rtl);
        w.invoke_run_command(CHANGE);
        let form = w.global::<ChartForm>();
        let run = |key: &str, i| form.invoke_run(key.into(), i, "".into());
        assert!(run("kind", 4));
        assert!(run("trend", 1));
        assert!(run("equation", 0));
        assert!(run("r-squared", 0));
        assert!(run("errors", 2));
        assert!(run("data-table", 0));
        assert_eq!(form.get_trend(), 1);
        assert!(form.get_equation() && form.get_r_squared() && form.get_data_table());
        assert_eq!(form.get_errors(), 2);
        assert!(run("kind", 23));
        assert_eq!(form.get_kind(), 23);
        assert!(run("kind", 17));
        assert_eq!(form.get_kind(), 17);
    }
}

#[test]
fn modern_chart_commands_announce_and_edit_in_either_language() {
    for ar in [false, true] {
        let mut session = EditSession::new_blank(ar);
        for (r, (name, v)) in [("Item", "Units"), ("أ", "7"), ("ب", "3"), ("ج", "2")]
            .into_iter()
            .enumerate()
        {
            session.set_cell_input(0, r as u32, 0, name).unwrap();
            session.set_cell_input(0, r as u32, 1, v).unwrap();
        }
        let w = window(session, ar);
        assert!(w.invoke_navigate(3, 1, true));
        press(&w, &[Key::Alt.into(), Key::F1.into()]);
        assert_eq!(w.get_dialog(), "chart");
        let _ = element(&w, if ar { "السابق" } else { "Prev" });
        key(&w, Key::Escape);
        assert_eq!(w.get_dialog(), "");
        w.invoke_run_command(300);
        w.invoke_run_command(NEXT);
        let name = w.global::<ChartBox>().get_name();
        assert!(
            name.contains(if ar { "شلال" } else { "Waterfall" }),
            "{name}"
        );
        assert!(
            name.contains(if ar { "الرصيد" } else { "Balance" }),
            "{name}"
        );
        key(&w, Key::Return);
        let form = w.global::<ChartForm>();
        assert!(form.get_open());
        assert_eq!(form.get_totals().row_count(), 3);
        assert!(form.invoke_run("subtotal".into(), 2, "".into()));
        assert!(form.invoke_run("kind".into(), 1, "".into()));
        assert!(form.get_histogram());
        assert!(form.invoke_run("bins".into(), 1, "".into()));
        assert_eq!(form.get_binning(), 1);
        // Those of the same kind of file are first.
        assert_eq!(form.get_kinds().row_count(), 32);
        for i in 2..8 {
            assert!(form.invoke_run("kind".into(), i, "".into()));
            assert_eq!(form.get_kind(), i);
        }
        assert_eq!(form.get_map_colors().row_count(), 3);
        let color = |i, text: &str| form.invoke_run("map-color".into(), i, text.into());
        assert!(color(1, "#112233"));
        let middle = slint::Color::from_rgb_u8(0x11, 0x22, 0x33);
        assert_eq!(form.get_map_colors().row_data(1).unwrap(), middle);
        assert!(!color(1, "no color"));
        let map = form.get_kinds().row_data(7).unwrap();
        assert_eq!(
            map,
            if ar {
                "خريطة المناطق"
            } else {
                "Region map"
            }
        );
        // Every other kind too, and back.
        assert!(form.invoke_run("kind".into(), 8, "".into()));
        assert_eq!((form.get_kind(), form.get_kinds().row_count()), (0, 32));
        assert_eq!(form.get_map_colors().row_count(), 0);
        assert!(form.invoke_run("kind".into(), 31, "".into()));
        assert_eq!(form.get_kind(), 7);
    }
}

/// A chart with several series does not lose all but one of them before somebody says yes.
#[test]
fn a_chart_asks_before_a_new_type_takes_series_away() {
    for rtl in [false, true] {
        let w = shown(rtl);
        w.invoke_run_command(CHANGE);
        let form = w.global::<ChartForm>();
        let run = |key: &str, i| form.invoke_run(key.into(), i, "".into());
        let before = stored(&w);
        assert_eq!(before[0].series.len(), 2);
        let word = if rtl { "شلال" } else { "Waterfall" };
        let kinds = form.get_kinds();
        let waterfall = kinds.iter().position(|kind| kind.contains(word));
        let waterfall = waterfall.unwrap() as i32;
        let answer = |label: &str| {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(20));
            let question = form.get_question();
            assert!(
                question.contains(word) && question.contains('1'),
                "{question}"
            );
            let card = ElementHandle::find_by_accessible_label(&w, &question)
                .find(|e| e.accessible_role() == Some(AccessibleRole::Groupbox))
                .unwrap();
            let (at, size) = (card.absolute_position(), card.size());
            ElementHandle::find_by_accessible_label(&w, label)
                .filter(|e| e.accessible_role() != Some(AccessibleRole::Text))
                .find(|e| {
                    let place = e.absolute_position();
                    (at.x..at.x + size.width).contains(&place.x)
                        && (at.y..at.y + size.height).contains(&place.y)
                })
                .unwrap()
                .invoke_accessible_default_action();
        };
        let [no, yes] = match rtl {
            true => ["إلغاء", "تغيير النوع"],
            false => ["Cancel", "Change type"],
        };

        assert!(run("kind", waterfall));
        assert_eq!(form.get_kind(), 0);
        answer(no);
        assert_eq!(form.get_question(), "");
        assert!(stored(&w) == before);

        // To do something else is a no too.
        assert!(run("kind", waterfall));
        assert!(run("kind", 1));
        assert_eq!((form.get_question().as_str(), form.get_kind()), ("", 1));
        assert!(run("kind-yes", 0));
        assert_eq!(form.get_kind(), 1);
        act(&w, A::Undo);

        assert!(run("kind", waterfall));
        answer(yes);
        assert_eq!(form.get_question(), "");
        let after = stored(&w);
        assert_eq!(after[0].kind, ChartKind::Waterfall);
        assert_eq!(after[0].series.len(), 1);
        act(&w, A::Undo);
        assert!(stored(&w) == before);
    }
}
