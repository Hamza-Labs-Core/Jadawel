// SPDX-License-Identifier: MPL-2.0
//! Conditional formatting in the editor, on a sheet as people have it.
use std::io::{Cursor, Read, Write};

use jadawel_core::model::{Color, HorizontalAlign};
use jadawel_core::typing::Region;
use jadawel_core::{write_xlsx, EditSession, StylePatch};
use jadawel_slint::{
    bind_editor_with_clipboard, region::use_region, CellFormat, EditAction as A, JadawelEditor,
    MemoryClipboard, RuleForm,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};

const HEAD: [[&str; 7]; 2] = [
    [
        "Branch",
        "Last year",
        "This year",
        "Change",
        "Visitors",
        "Rating",
        "Status",
    ],
    [
        "الفرع",
        "العام الماضي",
        "هذا العام",
        "التغير",
        "الزوار",
        "التقييم",
        "الحالة",
    ],
];
const BRANCHES: [[&str; 9]; 2] = [
    [
        "Cairo",
        "Alexandria",
        "Amman",
        "Jeddah",
        "Riyadh",
        "Dubai",
        "Muscat",
        "Tunis",
        "Rabat",
    ],
    [
        "القاهرة",
        "الإسكندرية",
        "عمّان",
        "جدة",
        "الرياض",
        "دبي",
        "مسقط",
        "تونس",
        "الرباط",
    ],
];
const NUMBERS: [(i32, i32, i32, &str); 9] = [
    (48200, 53100, 1240, "4.6"),
    (31500, 30900, 860, "4.1"),
    (27400, 33800, 975, "4.8"),
    (39800, 40300, 1105, "4.3"),
    (52600, 58900, 1390, "4.5"),
    (61300, 55200, 1180, "3.7"),
    (18900, 21700, 540, "4.4"),
    (22100, 21900, 610, "3.9"),
    (25700, 29600, 720, "4.7"),
];
const STATUS: [[&str; 2]; 2] = [["On track", "Check"], ["يسير جيدًا", "يحتاج متابعة"]];

fn rules(status: [&str; 2]) -> String {
    let points = |kind: &str, values: &[&str]| -> String {
        let values = values.iter();
        values
            .map(|value| format!(r#"<cfvo type="{kind}" val="{value}"/>"#))
            .collect()
    };
    let text = |format: u32, priority: u32, text: &str| {
        format!(
            r#"<cfRule type="cellIs" dxfId="{format}" priority="{priority}" operator="equal"><formula>"{text}"</formula></cfRule>"#
        )
    };
    let blocks = [
        (
            "E3:E11",
            format!(
                r#"<cfRule type="iconSet" priority="1"><iconSet iconSet="3Arrows">{}</iconSet></cfRule>"#,
                points("num", &["-1", "0", "0.05"])
            ),
        ),
        (
            "F3:F11",
            r#"<cfRule type="dataBar" priority="2"><dataBar><cfvo type="num" val="0"/><cfvo type="max"/><color rgb="FF8DB4DE"/></dataBar></cfRule>"#.into(),
        ),
        (
            "G3:G11",
            r#"<cfRule type="colorScale" priority="3"><colorScale><cfvo type="min"/><cfvo type="max"/><color rgb="FFF7FBFF"/><color rgb="FF9CC4E4"/></colorScale></cfRule>"#.into(),
        ),
        ("H3:H11", text(0, 4, status[1]) + &text(1, 5, status[0])),
    ];
    let blocks = blocks.iter().map(|(area, rules)| {
        format!(r#"<conditionalFormatting sqref="{area}">{rules}</conditionalFormatting>"#)
    });
    blocks.collect()
}

const FORMATS: &str = r#"<dxfs count="2"><dxf><font><color rgb="FF8A4B08"/></font><fill><patternFill><bgColor rgb="FFFCE8CF"/></patternFill></fill></dxf><dxf><font><color rgb="FF1F5C8B"/></font></dxf></dxfs>"#;

fn sample(rtl: bool) -> EditSession {
    let mut s = EditSession::new_blank(rtl);
    let language = usize::from(rtl);
    let mut put = |row: usize, col: usize, text: &str| {
        s.set_cell_input(0, row as u32, col as u32, text).unwrap();
    };
    for (col, text) in HEAD[language].iter().enumerate() {
        put(1, 1 + col, text);
    }
    for (index, (last, this, visitors, rating)) in NUMBERS.iter().enumerate() {
        let row = 2 + index;
        put(row, 1, BRANCHES[language][index]);
        put(row, 2, &last.to_string());
        put(row, 3, &this.to_string());
        put(row, 4, &format!("=D{0}/C{0}-1", row + 1));
        put(row, 5, &visitors.to_string());
        put(row, 6, rating);
        put(row, 7, STATUS[language][usize::from(this < last)]);
    }
    let format = |code: &str| StylePatch {
        num_fmt_code: Some(Some(code.into())),
        ..Default::default()
    };
    s.set_range_style(0, 2, 2, 10, 3, &format("#,##0")).unwrap();
    s.set_range_style(0, 2, 4, 10, 4, &format("0.0%")).unwrap();
    s.set_range_style(0, 2, 5, 10, 5, &format("#,##0")).unwrap();
    s.set_range_style(0, 2, 6, 10, 6, &format("0.0")).unwrap();
    let head = StylePatch {
        bold: Some(true),
        fill_color: Some(Some(Color::rgb(222, 235, 246))),
        horizontal_align: Some(HorizontalAlign::Center),
        ..Default::default()
    };
    s.set_range_style(0, 1, 1, 1, 7, &head).unwrap();
    for col in 1..=7 {
        s.set_col_width(0, col, 98.).unwrap();
    }

    let mut old = zip::ZipArchive::new(Cursor::new(write_xlsx(s.workbook()).unwrap())).unwrap();
    let mut new = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..old.len() {
        let mut part = old.by_index(index).unwrap();
        let name = part.name().unwrap().into_owned();
        let mut data = Vec::new();
        part.read_to_end(&mut data).unwrap();
        let mut put = |at: &str, xml: &str| {
            let text = String::from_utf8(std::mem::take(&mut data)).unwrap();
            assert_eq!(text.matches(at).count(), 1, "{at} in {name}");
            data = text.replace(at, xml).into_bytes();
        };
        match &*name {
            "xl/worksheets/sheet1.xml" => {
                let rules = rules(STATUS[language]);
                put("</sheetData>", &format!("</sheetData>{rules}"));
            }
            "xl/styles.xml" => put("</styleSheet>", &format!("{FORMATS}</styleSheet>")),
            _ => {}
        }
        new.start_file(&*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        new.write_all(&data).unwrap();
    }
    let bytes = new.finish().unwrap().into_inner();
    EditSession::open(&bytes, Some("branches.xlsx"), &Default::default()).unwrap()
}

fn window(session: EditSession) -> JadawelEditor {
    let w = JadawelEditor::new().unwrap();
    let clipboard = std::sync::Arc::new(MemoryClipboard::new());
    bind_editor_with_clipboard(&w, session, None, clipboard).unwrap();
    w.window().set_size(LogicalSize::new(1440., 1000.));
    w.show().unwrap();
    w.set_ui_rtl(false);
    w.invoke_focus_grid();
    w
}

fn press(w: &JadawelEditor, key: impl Into<SharedString>) {
    let text = key.into();
    let window = w.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

fn go_to_change(w: &JadawelEditor, rtl: bool) {
    for _ in 0..2 {
        press(w, Key::DownArrow);
    }
    for _ in 0..4 {
        press(w, if rtl { Key::LeftArrow } else { Key::RightArrow });
    }
    assert_eq!(w.get_address(), "E3");
}

/// A screen reader says what the icon says, and that a rule colors a cell.
#[test]
fn the_active_cell_says_what_a_rule_shows() {
    i_slint_backend_testing::init_no_event_loop();
    let w = window(sample(false));
    assert!(!w.get_by_rule());
    go_to_change(&w, false);
    assert_eq!((w.get_rule_icon(), w.get_rule_icons()), (3, 3));
    let says = |note: &str| {
        let label = format!("{} {note} ", w.get_address());
        let mut found =
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w, &label);
        found.next().is_some()
    };
    assert!(says("Icon 3 of 3"));
    w.set_ui_rtl(true);
    assert!(says("أيقونة 3 من 3"));
    w.set_ui_rtl(false);
    press(&w, Key::DownArrow);
    assert_eq!((w.get_rule_icon(), w.get_rule_icons()), (1, 3));
    press(&w, Key::RightArrow);
    assert!(w.get_by_rule() && w.get_rule_icons() == 0);
    assert!(says(&format!("Data bar {}%", w.get_rule_bar_percent())));
    press(&w, Key::RightArrow);
    assert!(says("Formatted by a rule"));
}

fn write(w: &JadawelEditor, text: &str) {
    for c in text.chars() {
        press(w, SharedString::from(c));
    }
}

fn has(w: &JadawelEditor, label: &str) -> bool {
    i_slint_backend_testing::ElementHandle::find_by_accessible_label(w, label)
        .any(|e| e.size().width > 0. && e.size().height > 0.)
}

fn click(w: &JadawelEditor, label: &str) {
    let element = i_slint_backend_testing::ElementHandle::find_by_accessible_label(w, label)
        // A caption can have the name of its field.
        .filter(|e| e.accessible_role() != Some(i_slint_backend_testing::AccessibleRole::Text))
        .find(|e| e.size().width > 0. && e.size().height > 0.)
        .unwrap_or_else(|| panic!("no element {label:?}"));
    let (at, size) = (element.absolute_position(), element.size());
    let position = LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
    let button = PointerEventButton::Left;
    let window = w.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

fn run(w: &JadawelEditor, kind: &str, index: i32, value: &str) -> bool {
    let form = w.global::<RuleForm>();
    form.invoke_run(kind.into(), index, value.into())
}

fn listed(w: &JadawelEditor) -> Vec<(String, String)> {
    let rows = w.global::<RuleForm>().get_rows();
    let plain = |text: SharedString| text.replace(['\u{2068}', '\u{2069}'], "");
    rows.iter()
        .map(|row| (plain(row.text), plain(row.cells)))
        .collect()
}

fn row(text: &str, cells: &str) -> (String, String) {
    (text.into(), cells.into())
}

/// A sheet with 1 to 5 in A1:A5, which are selected.
fn numbers() -> JadawelEditor {
    thread_local! {
        // A test can have more than one window, but only one platform.
        static READY: std::cell::OnceCell<()> = const { std::cell::OnceCell::new() };
    }
    READY.with(|ready| *ready.get_or_init(i_slint_backend_testing::init_no_event_loop));
    let mut s = EditSession::new_blank(false);
    for n in 0..5 {
        s.set_cell_input(0, n, 0, &(n + 1).to_string()).unwrap();
    }
    let w = window(s);
    assert!(w.invoke_navigate(4, 0, true));
    w
}

#[test]
fn a_rule_is_added_changed_moved_and_deleted_in_the_pane() {
    let w = numbers();
    let form = w.global::<RuleForm>();
    click(&w, "Conditional formatting");
    assert!(form.get_open() && !form.get_editing());
    // A sheet without rules shows the kinds at once.
    click(&w, "Compare values");
    assert!(form.get_editing());
    assert_eq!(form.get_cells(), "A1:A5");

    click(&w, "Apply");
    assert!(form.get_editing(), "a rule without a value is refused");
    assert_eq!(form.get_message(), "Type a value for the rule.");
    click(&w, "Value or formula");
    assert!(w.global::<CellFormat>().get_typing());
    write(&w, "3");
    assert_eq!(form.get_message(), "");
    press(&w, Key::Return);
    assert!(!form.get_editing());
    assert_eq!(listed(&w), [row("Greater than 3", "A1:A5")]);
    press(&w, Key::Escape);
    assert!(w.invoke_navigate(-1, 0, false));
    assert_eq!(w.get_address(), "A4");
    assert!(w.get_by_rule(), "4 is above 3");
    assert!(w.invoke_navigate(-1, 0, false));
    assert!(!w.get_by_rule());

    // Another rule comes first, and can go below it.
    assert!(run(&w, "new", 4, "") && run(&w, "cells", 0, "A1:A3, C2"));
    click(&w, "Apply");
    let both = [
        row("Duplicate values", "A1:A3, C2"),
        row("Greater than 3", "A1:A5"),
    ];
    assert_eq!(listed(&w), both);
    click(&w, "Move rule down");
    assert_eq!(listed(&w), [both[1].clone(), both[0].clone()]);
    // The rule that moved is still the chosen one.
    click(&w, "Edit rule");
    assert!(form.get_editing());
    assert_eq!(form.get_title(), "Duplicate values");
    assert!(run(&w, "choice", 1, ""));
    click(&w, "Apply");
    assert_eq!(listed(&w)[1], row("Unique values", "A1:A3, C2"));

    assert!(w.invoke_action(A::Undo, 0));
    assert_eq!(listed(&w)[1].0, "Duplicate values");
    click(&w, "Delete rule");
    assert_eq!(listed(&w).len(), 1);
    click(&w, "Clear all rules in the sheet");
    assert!(listed(&w).is_empty());
    assert!(!run(&w, "clear-sheet", 0, ""));
    assert_eq!(form.get_message(), "There are no rules here to clear.");
    w.set_ui_rtl(true);
    assert!(!run(&w, "clear-sheet", 0, ""));
    assert_eq!(form.get_message(), "لا توجد هنا قواعد لمسحها.");
}

/// Where the first button with this name is.
fn left(w: &JadawelEditor, label: &str) -> f32 {
    i_slint_backend_testing::ElementHandle::find_by_accessible_label(w, label)
        .find(|e| e.size().width > 0. && e.size().height > 0.)
        .unwrap_or_else(|| panic!("no element {label:?}"))
        .absolute_position()
        .x
}

#[test]
fn the_buttons_over_the_rules_begin_where_the_language_does() {
    let over = [
        ["Edit rule", "Move rule up", "Move rule down", "Delete rule"],
        [
            "تعديل القاعدة",
            "نقل القاعدة إلى الأعلى",
            "نقل القاعدة إلى الأسفل",
            "حذف القاعدة",
        ],
    ];
    let under = [["Cancel", "Apply"], ["إلغاء", "تطبيق"]];
    for rtl in [false, true] {
        let w = numbers();
        // High enough to show the whole pane.
        let size = LogicalSize::new(1440., 1800.);
        w.window().set_size(size.to_physical(1.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        click(&w, "Conditional formatting");
        w.set_ui_rtl(rtl);
        assert!(run(&w, "new", 4, "") && run(&w, "cells", 0, "A1:A3"));
        let is_ordered = |names: &[&str]| {
            names.windows(2).all(|pair| match rtl {
                true => left(&w, pair[0]) > left(&w, pair[1]),
                false => left(&w, pair[0]) < left(&w, pair[1]),
            })
        };
        assert!(is_ordered(&under[usize::from(rtl)]));
        assert!(run(&w, "apply", 0, ""));
        assert!(is_ordered(&over[usize::from(rtl)]));
    }
}

#[test]
fn filled_cells_get_the_rules_too() {
    let w = numbers();
    w.invoke_open_rules();
    assert!(run(&w, "new", 0, "") && run(&w, "field", 0, "3") && run(&w, "apply", 0, ""));
    assert_eq!(listed(&w), [row("Greater than 3", "A1:A5")]);
    w.invoke_focus_grid();
    // From A1:A5 to A1:C5.
    assert!(w.invoke_navigate(0, 2, true));
    assert!(w.invoke_action(A::FillRight, 0));
    assert_eq!(listed(&w), [row("Greater than 3", "A1:C5")]);
    assert_eq!(w.get_message(), "");
    assert!(w.invoke_action(A::Undo, 0));
    assert_eq!(listed(&w), [row("Greater than 3", "A1:A5")]);
}

/// The formula would look at the cell above the one that it had.
#[test]
fn a_copied_rule_is_not_pasted_after_its_cells_have_moved() {
    let w = numbers();
    w.invoke_open_rules();
    assert!(run(&w, "new", 0, "") && run(&w, "field", 0, "=$F$1") && run(&w, "apply", 0, ""));
    assert_eq!(listed(&w), [row("Greater than =$F$1", "A1:A5")]);
    w.invoke_focus_grid();
    let go_to = |at: &str| {
        w.invoke_navigate(-20, -20, false);
        let cell = at.as_bytes();
        let (row, col) = (i32::from(cell[1] - b'1'), i32::from(cell[0] - b'A'));
        w.invoke_navigate(row, col, false);
        assert_eq!(w.get_address(), at);
    };
    let copy = || {
        let control: SharedString = Key::Control.into();
        let text = control.clone();
        w.window().dispatch_event(WindowEvent::KeyPressed { text });
        press(&w, "c");
        w.window()
            .dispatch_event(WindowEvent::KeyReleased { text: control });
    };
    go_to("A3");
    copy();
    go_to("A1");
    assert!(w.invoke_action(A::InsertRow, 0));
    assert_eq!(listed(&w), [row("Greater than =$F$2", "A2:A6")]);
    go_to("D5");
    assert!(!w.invoke_action(A::Paste, 0));
    assert!(w.get_message().contains("formatting rules no longer fit"));
    assert_eq!(listed(&w), [row("Greater than =$F$2", "A2:A6")]);
    // Copied again, it has the right cell.
    go_to("A3");
    copy();
    go_to("D5");
    assert!(w.invoke_action(A::Paste, 0));
    assert_eq!(listed(&w), [row("Greater than =$F$2", "A2:A6, D5")]);
}

#[test]
fn shortcut_opens_the_rule_gallery() {
    let w = numbers();
    for key in [Key::Control, Key::Shift] {
        w.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    }
    press(&w, "j");
    for key in [Key::Shift, Key::Control] {
        w.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    assert!(w.global::<RuleForm>().get_open());
}

#[test]
fn the_pane_works_with_the_keyboard_alone() {
    let w = numbers();
    let form = w.global::<RuleForm>();
    let control: SharedString = Key::Control.into();
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: control.clone(),
    });
    press(&w, "k");
    w.window()
        .dispatch_event(WindowEvent::KeyReleased { text: control });
    write(&w, "Conditional formatting");
    press(&w, Key::Return);
    assert!(form.get_open());
    // The first kind is next after the button.
    press(&w, Key::Tab);
    press(&w, Key::Return);
    assert!(form.get_editing());
    assert_eq!(form.get_title(), "Compare values");
    // The cells, the comparison, and the value.
    for _ in 0..3 {
        press(&w, Key::Tab);
    }
    write(&w, "=A2");
    press(&w, Key::Return);
    assert_eq!(listed(&w), [row("Greater than =A2", "A1:A5")]);
    // Past the buttons to the list.
    let label = "Rules · Greater than \u{2068}=A2\u{2069} · A1:A5";
    assert!(has(&w, label));
    // The selection checkbox is the first control after New rule.
    press(&w, Key::Tab);
    press(&w, " ");
    assert!(form.get_selection_only());
    for _ in 0..8 {
        press(&w, Key::Tab);
        press(&w, Key::Delete);
        if listed(&w).is_empty() {
            break;
        }
    }
    assert!(listed(&w).is_empty(), "Delete works in the list");
    // The list is gone, and the keyboard is still in the pane.
    press(&w, Key::Escape);
    assert!(!w.get_in_pane());
    press(&w, Key::DownArrow);
    assert!(form.get_open());
}

/// The pane can close or change its language while somebody types in a cell.
#[test]
fn closing_the_rules_keeps_what_is_typed() {
    let ways: [&dyn Fn(&JadawelEditor); 5] = [
        &|w| click(w, "Close rules"),
        &|w| click(w, "Conditional formatting"),
        &|w| w.invoke_toggle_inspector(),
        &|w| assert!(run(w, "cancel", 0, "")),
        &|w| assert!(run(w, "show", 0, "")),
    ];
    for (at, way) in ways.iter().enumerate() {
        let w = numbers();
        w.invoke_open_rules();
        w.invoke_focus_grid();
        write(&w, "77");
        way(&w);
        assert_eq!(w.get_draft(), "77", "way {at}");
        // The keyboard is still in the cell.
        write(&w, "8");
        assert_eq!(w.get_draft(), "778", "way {at}");
        assert!(w.invoke_action(A::Commit, 0));
        assert_eq!(w.get_draft(), "778", "way {at}");
    }
}

#[test]
fn the_keyboard_lives_on_after_apply() {
    let w = numbers();
    // Without a rule, the kinds are open.
    click(&w, "Conditional formatting");
    click(&w, "Compare values");
    w.invoke_focus_grid(); // as a click on a cell does
    click(&w, "Value or formula");
    press(&w, Key::Return); // refused: there is no value
    assert!(w.global::<RuleForm>().get_editing());
    write(&w, "3");
    press(&w, Key::Return);
    assert_eq!(listed(&w), [row("Greater than 3", "A1:A5")]);
    press(&w, Key::Escape);
    let before = w.get_address();
    press(&w, Key::UpArrow);
    assert_ne!(w.get_address(), before);
}

/// The keyboard goes from a field of the rule to the formula bar, or to the open cell.
#[test]
fn a_cell_takes_the_keyboard_back_from_a_rule() {
    for (in_bar, enters) in [(true, true), (true, false), (false, true), (false, false)] {
        let way = format!("formula bar: {in_bar}, Return: {enters}");
        let w = numbers();
        // One cell, so that Return goes to the one below.
        assert!(w.invoke_navigate(-1, 0, false));
        let (address, original) = (w.get_address(), w.get_draft());
        assert_eq!((address.as_str(), original.as_str()), ("A4", "4"));
        click(&w, "Conditional formatting");
        click(&w, "Compare values");
        w.invoke_focus_grid();
        if in_bar {
            click(&w, "Value or formula");
            w.invoke_focus_formula();
        } else {
            write(&w, "7");
            click(&w, "Value or formula");
            click(&w, "A4");
        }
        write(&w, "77");
        assert!(w.get_draft().contains("77"), "{way}: {}", w.get_draft());
        let typed = w.get_draft();
        press(&w, if enters { Key::Return } else { Key::Escape });
        if enters {
            assert_eq!(w.get_address(), "A5", "{way}");
            press(&w, Key::UpArrow);
            assert_eq!(w.get_draft(), typed, "{way}");
        } else {
            assert_eq!(
                (w.get_address(), w.get_draft()),
                (address, original),
                "{way}"
            );
        }
        // The next letter begins anew in a cell.
        assert!(w.get_grid_has_focus(), "{way}");
    }
}

#[test]
fn a_count_stays_as_it_is_typed() {
    use_region(Region {
        has_decimal_comma: Some(false),
        ..Default::default()
    });
    let w = numbers();
    w.invoke_open_rules();
    assert!(run(&w, "new", 5, ""));
    let field = || {
        w.global::<RuleForm>()
            .get_fields()
            .row_data(0)
            .unwrap()
            .value
    };
    for (typed, is_right) in [("1.5", false), ("1,5", false), ("1,000", true)] {
        assert!(run(&w, "field", 0, typed));
        // The language brings the form back in.
        assert!(run(&w, "show", 0, ""));
        assert_eq!(field(), typed);
        assert_eq!(run(&w, "apply", 0, ""), is_right, "{typed}");
        if !is_right {
            assert_eq!(field(), typed);
        }
    }
    assert!(listed(&w)[0].0.contains("1000"), "{:?}", listed(&w));
}

#[test]
fn pictures_of_rules_are_only_drawn_again_when_a_rule_changes() {
    let w = numbers();
    w.invoke_open_rules();
    for kind in [7, 8] {
        assert!(run(&w, "new", kind, "") && run(&w, "apply", 0, ""));
    }
    let picture = |at| {
        w.global::<RuleForm>()
            .get_rows()
            .row_data(at)
            .unwrap()
            .picture
    };
    let before = [picture(0), picture(1)];
    w.invoke_focus_grid();
    write(&w, "9");
    assert!(w.invoke_action(A::Commit, 0));
    assert_eq!([picture(0), picture(1)], before);
    // They go with their rules.
    let id = w.global::<RuleForm>().get_rows().row_data(0).unwrap().id;
    assert!(run(&w, "down", id, ""));
    assert_eq!([picture(1), picture(0)], before);
}

/// What a color scale, bars and icons can have.
#[test]
fn limits_and_colors_are_chosen_in_the_form() {
    let w = numbers();
    let form = w.global::<RuleForm>();
    click(&w, "Conditional formatting");
    click(&w, "Color scale");
    assert!(form.get_pictures());
    assert_eq!(form.get_choices().row_count(), 8);
    assert_eq!(form.get_points().row_count(), 3);
    assert!(run(&w, "limit-kind", 5, ""));
    assert_eq!(form.get_points().row_data(0).unwrap().kind_name, "Formula");
    // The lowest one becomes a number.
    assert!(run(&w, "limit-kind", 2, "") && run(&w, "limit", 0, "x"));
    assert!(!run(&w, "apply", 0, ""));
    assert_eq!(form.get_message(), "Type a number for the rule.");
    assert!(run(&w, "limit", 0, "2"));
    let color = |value: &str| {
        w.global::<CellFormat>()
            .invoke_apply("rule-2".into(), value.into())
    };
    assert!(!color("blue") && color("#1d4ed8"));
    assert_eq!(form.get_choice(), -1, "not one of the ready scales");
    let last = form.get_points().row_data(2).unwrap();
    assert_eq!(last.color, slint::Color::from_rgb_u8(0x1D, 0x4E, 0xD8));
    assert!(run(&w, "apply", 0, ""));

    // Another kind keeps the cells.
    assert!(run(&w, "new", 9, "") && run(&w, "cells", 0, "A2:A5"));
    assert!(run(&w, "new", 8, ""));
    assert_eq!(form.get_cells(), "A2:A5");
    assert!(form.get_has_bar());
    assert!(run(&w, "axis", 0, ""));
    assert_eq!(form.get_axis_name(), "Middle");
    assert!(w
        .global::<CellFormat>()
        .invoke_apply("rule-negative".into(), "#123456".into()));
    assert_eq!(
        form.get_negative_color(),
        slint::Color::from_rgb_u8(18, 52, 86)
    );
    assert_eq!(form.get_toggles().row_count(), 2);
    assert!(run(&w, "toggle", 1, "") && run(&w, "apply", 0, ""));

    assert!(run(&w, "new", 9, ""));
    assert_eq!(form.get_choices().row_count(), 20);
    let first = form.get_points().row_data(0).unwrap();
    assert_eq!((first.value.as_str(), first.or_equal), ("67", true));
    assert!(run(&w, "or-equal", 0, "") && run(&w, "limit", 0, "80"));
    assert!(run(&w, "apply", 0, ""));
    let names: Vec<String> = listed(&w).into_iter().map(|(text, _)| text).collect();
    assert_eq!(names, ["3 arrows", "Data bars", "Color scale"]);
    let id = form.get_rows().row_data(0).unwrap().id;
    assert!(run(&w, "edit", id, ""));
    let first = form.get_points().row_data(0).unwrap();
    assert_eq!((first.value.as_str(), first.or_equal), ("80", false));

    // A changed cell keeps the open form, a changed rule closes it.
    assert!(run(&w, "limit", 0, "85"));
    w.set_draft("9".into());
    assert!(w.invoke_action(A::Commit, 0));
    assert!(form.get_editing());
    assert_eq!(form.get_points().row_data(0).unwrap().value, "85");
    assert!(w.invoke_action(A::Undo, 0));
    assert!(form.get_editing());
    assert!(w.invoke_action(A::Undo, 0));
    assert!(!form.get_editing());
}

/// Every message of a rule has Arabic words.
#[test]
fn messages_of_rules_are_in_arabic_too() {
    let w = numbers();
    w.set_ui_rtl(true);
    w.invoke_open_rules();
    let form = w.global::<RuleForm>();
    let kinds = form.get_kinds();
    assert_eq!(kinds.row_count(), 11);
    for (kind, value) in [
        (0, ""),
        (0, "=Sheet2!A1"),
        (1, ""),
        (5, "0"),
        (0, "31/12/2025"),
        (10, "=SUM("),
    ] {
        assert!(run(&w, "new", kind, "") && run(&w, "field", 0, value));
        assert!(!run(&w, "apply", 0, ""), "{kind} {value}");
        let message = form.get_message();
        let is_arabic = message.chars().any(|c| ('\u{600}'..'\u{700}').contains(&c));
        assert!(is_arabic, "{message}");
        assert!(run(&w, "cancel", 0, ""));
    }
    assert!(run(&w, "new", 0, "") && run(&w, "cells", 0, "??"));
    assert!(!run(&w, "apply", 0, ""));
    assert!(form.get_message().contains("A1:B10"));
}

/// Pictures for the review, at twice the size.
#[test]
fn pictures_of_rules() {
    let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    for (name, rtl, dark) in [
        ("ar-dark", true, true),
        ("ar-light", true, false),
        ("en-dark", false, true),
        ("en-light", false, false),
    ] {
        let w = window(sample(rtl));
        w.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
        let size = LogicalSize::new(1440., 900.);
        w.window().set_size(size.to_physical(2.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        w.set_ui_rtl(rtl);
        w.set_dark_theme(dark);
        go_to_change(&w, rtl);
        let save = |what: &str| {
            let picture = w.window().take_snapshot().unwrap();
            let mut pixmap = tiny_skia::Pixmap::new(picture.width(), picture.height()).unwrap();
            pixmap.data_mut().copy_from_slice(picture.as_bytes());
            pixmap
                .save_png(dir.join(format!("{what}-{name}-2x.png")))
                .unwrap();
        };
        save("rules");
        w.invoke_open_rules();
        save("rules-list");
        for (kind, what) in [(0, "compare"), (7, "scale"), (8, "bar"), (9, "icons")] {
            assert!(run(&w, "new", kind, ""));
            if kind == 0 {
                assert!(run(&w, "field", 0, "0.1") && run(&w, "look", 2, ""));
            }
            save(&format!("rules-{what}"));
            assert!(run(&w, "cancel", 0, ""));
        }
        // Three more rows get the rules of the last one.
        w.invoke_focus_grid();
        assert!(w.invoke_navigate(8, -3, false) && w.invoke_navigate(3, 6, true));
        assert!(w.invoke_action(A::FillDown, 0));
        save("rules-filled");
    }
}

#[test]
fn selection_tracks_navigation_and_duplicate_keeps_the_look() {
    let w = numbers();
    w.invoke_open_rules();
    let form = w.global::<RuleForm>();
    assert!(run(&w, "new", 1, ""));
    assert!(run(&w, "field", 0, "عاجل"));
    click(&w, "Underline in the rule");
    click(&w, "Strikethrough in the rule");
    assert!(run(&w, "number", 6, ""));
    assert!(run(&w, "apply", 0, ""));
    assert!(run(&w, "new", 4, ""));
    assert!(run(&w, "cells", 0, "B5"));
    assert!(run(&w, "apply", 0, ""));
    click(&w, "Selection only");
    assert_eq!(listed(&w).len(), 1);
    assert!(listed(&w)[0].0.contains("عاجل"));
    click(&w, "Duplicate rule");
    assert_eq!(listed(&w).len(), 2);
    assert_eq!(listed(&w)[0], listed(&w)[1]);
    click(&w, "Edit rule");
    assert!(form.get_underline() && form.get_strike());
    assert!(form.get_number_name().contains("0.00%"));
    assert!(run(&w, "number", 0, ""));
    assert!(form.get_number_name().contains("Cell format"));
    assert!(run(&w, "cancel", 0, ""));
    assert!(w.invoke_action(A::Undo, 0));
    assert_eq!(listed(&w).len(), 1);
    assert!(w.invoke_action(A::Redo, 0));
    assert_eq!(listed(&w).len(), 2);
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(listed(&w), [row("Duplicate values", "B5")]);
    w.set_ui_rtl(true);
    assert!(run(&w, "show", 0, ""));
    assert!(has(&w, "قواعد التحديد فقط"));
    assert!(has(&w, "نسخ القاعدة"));
    click(&w, "قواعد التحديد فقط");
    assert_eq!(listed(&w).len(), 3);
}
