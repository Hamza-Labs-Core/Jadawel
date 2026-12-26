// SPDX-License-Identifier: MPL-2.0
//! The filter of a column in its dialog: what it lists, the keyboard, and both languages.
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jadawel_core::filter::FilterRule;
use jadawel_core::model::{Color, MergedRange};
use jadawel_core::{parse_bytes, EditSession, SecurityLimits, StylePatch, Workbook};
use jadawel_slint::{bind_editor, EditAction as A, FilterForm, JadawelEditor};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};

const FILTER: i32 = 34;
const REAPPLY: i32 = 121;
const COPY: i32 = 122;

/// Orders with their day, city and weight.
const ORDERS: [[&str; 3]; 5] = [
    ["Date", "City", "Tons"],
    // 3 and 20 November and 5 December 2026, and 10 November 2025.
    ["46329", "أحمد آباد", "500"],
    ["46346", "الرياض", "1500"],
    ["46361", "احمد اباد", "2500"],
    ["45971", "عمّان", "800"],
];

fn orders() -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (row, cells) in (0..).zip(ORDERS) {
        for (col, text) in (0..).zip(cells) {
            s.set_cell_input(0, row, col, text).unwrap();
        }
    }
    let format = StylePatch {
        num_fmt_code: Some(Some("yyyy-mm-dd".into())),
        ..Default::default()
    };
    s.set_range_style(0, 1, 0, 4, 0, &format).unwrap();
    s
}

fn window(session: EditSession, rtl: bool) -> JadawelEditor {
    thread_local!(static STARTED: () = i_slint_backend_testing::init_no_event_loop());
    STARTED.with(|()| ());
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, session, None).unwrap();
    w.window().set_size(LogicalSize::new(1440., 900.));
    w.show().unwrap();
    w.set_ui_rtl(rtl);
    w.invoke_focus_grid();
    w
}

/// The dialog for a column.
fn opened(rtl: bool, col: i32) -> JadawelEditor {
    let w = window(orders(), rtl);
    if col > 0 {
        assert!(w.invoke_navigate(0, col, false));
    }
    w.invoke_run_command(FILTER);
    assert_eq!(w.get_dialog(), "filter", "{}", w.get_message());
    w
}

fn press(w: &JadawelEditor, key: impl Into<SharedString>) {
    let text = key.into();
    let window = w.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

fn write(w: &JadawelEditor, text: &str) {
    for letter in text.chars() {
        press(w, SharedString::from(letter));
    }
}

fn find(w: &JadawelEditor, label: &str) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(w, label)
        // A caption can have the name of its field.
        .filter(|e| e.accessible_role() != Some(AccessibleRole::Text))
        .find(|e| e.size().width > 0. && e.size().height > 0.)
}

fn element(w: &JadawelEditor, label: &str) -> ElementHandle {
    find(w, label).unwrap_or_else(|| panic!("no element {label:?}"))
}

fn click(w: &JadawelEditor, label: &str) {
    let element = element(w, label);
    let (at, size) = (element.absolute_position(), element.size());
    let position = LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
    let button = PointerEventButton::Left;
    let window = w.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

/// The rows of the list: how far in they are, what they say, and their tick.
fn rows(w: &JadawelEditor) -> Vec<(i32, String, i32)> {
    let rows = w.global::<FilterForm>().get_rows();
    let rows = rows
        .iter()
        .map(|row| (row.level, row.text.into(), row.state));
    rows.collect()
}

fn saved(w: &JadawelEditor) -> Workbook {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("a.xlsx");
    w.set_parameter(path.to_string_lossy().as_ref().into());
    assert!(w.invoke_action(A::Export, 0), "{}", w.get_message());
    let bytes = std::fs::read(&path).unwrap();
    parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap()
}

/// The rows under the titles that are shown.
fn shown(w: &JadawelEditor) -> Vec<u32> {
    let book = saved(w);
    let rows = (1..5).filter(|row| !book.sheets[0].is_row_hidden(*row));
    rows.collect()
}

#[test]
fn the_keyboard_opens_years_and_months_and_chooses_them() {
    for rtl in [false, true] {
        let w = opened(rtl, 0);
        let november = ["November", "نوفمبر"][usize::from(rtl)];
        let december = ["December", "ديسمبر"][usize::from(rtl)];
        let row = |level: i32, text: &str, state: i32| (level, text.to_owned(), state);
        assert_eq!(rows(&w), [row(0, "2025", 1), row(0, "2026", 1)]);
        // The way in is to the left in Arabic.
        let (inside, outside) = match rtl {
            false => (Key::RightArrow, Key::LeftArrow),
            true => (Key::LeftArrow, Key::RightArrow),
        };
        press(&w, Key::DownArrow);
        press(&w, inside);
        let open = [
            row(0, "2025", 1),
            row(0, "2026", 1),
            row(1, november, 1),
            row(1, december, 1),
        ];
        assert_eq!(rows(&w), open);
        element(
            &w,
            if rtl {
                "2026 · موسّع"
            } else {
                "2026 · expanded"
            },
        );
        press(&w, inside);
        press(&w, " ");
        assert_eq!(rows(&w)[1..3], [row(0, "2026", 2), row(1, november, 0)]);
        let label = match rtl {
            false => "Values · November · not selected · collapsed",
            true => "القيم · نوفمبر · غير محدد · مطوي",
        };
        element(&w, label);
        press(&w, inside);
        element(
            &w,
            if rtl {
                "القيم · نوفمبر · غير محدد · موسّع"
            } else {
                "Values · November · not selected · expanded"
            },
        );
        assert_eq!(rows(&w).len(), 6);
        assert_eq!(rows(&w)[3], row(2, "2026-11-03", 0));
        press(&w, outside);
        press(&w, outside);
        assert_eq!(rows(&w).len(), 2);
        press(&w, Key::Return);
        assert_eq!(w.get_dialog(), "");
        assert_eq!(shown(&w), [3, 4]);

        // It opens as it was applied.
        w.invoke_run_command(FILTER);
        assert_eq!(rows(&w), [row(0, "2025", 1), row(0, "2026", 2)]);
    }
}

#[test]
fn a_search_ignores_marks_and_the_forms_of_alef() {
    for rtl in [false, true] {
        let w = opened(rtl, 1);
        let field = ["Search the values", "ابحث في القيم"][usize::from(rtl)];
        assert_eq!(rows(&w).len(), 4);
        click(&w, field);
        write(&w, "عمان");
        assert_eq!(rows(&w), [(0, "عمّان".to_owned(), 1)]);
        for _ in 0..4 {
            press(&w, Key::Backspace);
        }
        assert_eq!(rows(&w).len(), 4);
        write(&w, "إحمد");
        let found: Vec<String> = rows(&w).into_iter().map(|row| row.1).collect();
        assert_eq!(found, ["أحمد آباد", "احمد اباد"]);
        // Only what was found is shown then.
        press(&w, Key::Return);
        assert_eq!(shown(&w), [1, 3]);
    }
}

#[test]
fn a_search_finds_a_month_by_its_name() {
    let w = opened(false, 0);
    click(&w, "Search the values");
    write(&w, "december");
    let texts: Vec<String> = rows(&w).into_iter().map(|row| row.1).collect();
    assert_eq!(texts, ["2026", "December", "2026-12-05"]);
    for _ in 0..8 {
        press(&w, Key::Backspace);
    }
    // The other years and months are closed again.
    assert_eq!(rows(&w).len(), 2);
}

#[test]
fn a_condition_is_chosen_and_typed_with_the_keyboard() {
    for rtl in [false, true] {
        let w = opened(rtl, 2);
        let (part, test) = match rtl {
            false => ("Condition", "First condition: is"),
            true => ("شرط", "الشرط الأول: يساوي"),
        };
        click(&w, part);
        // Escape closes only the list of conditions.
        click(&w, test);
        press(&w, Key::Escape);
        assert_eq!(w.get_dialog(), "filter");
        click(&w, test);
        press(&w, Key::DownArrow);
        press(&w, Key::DownArrow);
        press(&w, Key::Return);
        write(&w, "1000");
        press(&w, Key::Return);
        assert_eq!(w.get_dialog(), "", "{}", w.get_message());
        assert_eq!(shown(&w), [2, 3]);

        w.invoke_run_command(FILTER);
        let form = w.global::<FilterForm>();
        assert_eq!((form.get_part(), form.get_test_one()), (1, 2));
        assert_eq!(form.get_value_one(), "1000");
        // Without a value it says so.
        form.set_value_one("".into());
        press(&w, Key::Return);
        assert_eq!(w.get_dialog(), "filter");
        assert_ne!(w.get_message(), "");
    }
}

#[test]
fn the_top_dates_and_colors_are_applied_and_applied_again() {
    let mut session = orders();
    let red = StylePatch {
        fill_color: Some(Some(Color::rgb(200, 0, 0))),
        ..Default::default()
    };
    session.set_range_style(0, 3, 2, 4, 2, &red).unwrap();
    let w = window(session, false);
    let form = w.global::<FilterForm>();
    let apply = |part: i32| {
        assert!(w.invoke_action(A::ApplyFilter, part), "{}", w.get_message());
        shown(&w)
    };
    let again = || {
        assert!(w.invoke_action(A::ClearFilter, 0));
        assert!(w.invoke_action(A::PrepareFilter, 0));
    };
    assert!(w.invoke_navigate(0, 2, false));
    assert!(w.invoke_action(A::PrepareFilter, 0));
    assert!(form.get_has_numbers() && !form.get_has_dates());
    form.set_count("1".into());
    assert_eq!(apply(2), [3]);
    again();
    form.set_count("1.5".into());
    assert!(!w.invoke_action(A::ApplyFilter, 2));
    form.set_top(4);
    assert_eq!(apply(2), [2, 3]);
    again();
    form.invoke_find_colors();
    assert_eq!(form.get_colors().row_count(), 1);
    assert_eq!(apply(4), [3, 4]);
    // The dialog shows what is applied.
    assert!(w.invoke_action(A::PrepareFilter, 0));
    assert_eq!((form.get_part(), form.get_colors().row_count()), (4, 1));
    w.invoke_run_command(REAPPLY);
    assert_eq!((w.get_message().as_str(), shown(&w)), ("", vec![3, 4]));

    assert!(w.invoke_action(A::ClearFilter, 0));
    assert!(w.invoke_navigate(0, -2, false));
    assert!(w.invoke_action(A::PrepareFilter, 0));
    assert!(form.get_has_dates());
    let periods: Vec<String> = form
        .get_periods()
        .iter()
        .map(|row| row.text.into())
        .collect();
    let november = periods
        .iter()
        .position(|name| name == "November of any year");
    form.set_period(november.unwrap() as i32);
    assert_eq!(apply(3), [1, 2, 4]);
}

#[test]
fn colors_are_looked_up_when_their_part_opens() {
    let mut session = orders();
    let red = StylePatch {
        fill_color: Some(Some(Color::rgb(200, 0, 0))),
        ..Default::default()
    };
    session.set_range_style(0, 3, 2, 3, 2, &red).unwrap();
    let w = window(session, false);
    assert!(w.invoke_navigate(0, 2, false));
    w.invoke_run_command(FILTER);
    let form = w.global::<FilterForm>();
    assert_eq!(form.get_colors().row_count(), 0);
    click(&w, "Color");
    assert_eq!((form.get_part(), form.get_colors().row_count()), (4, 1));
    press(&w, Key::Return);
    assert_eq!((w.get_dialog().as_str(), shown(&w)), ("", vec![3]));
}

#[test]
fn a_filter_is_not_replaced_by_a_color_that_nobody_chose() {
    let [red, blue] = [Color::rgb(200, 0, 0), Color::rgb(0, 0, 200)];
    let paint = |session: &mut EditSession, row, color| {
        let fill = StylePatch {
            fill_color: Some(Some(color)),
            ..Default::default()
        };
        session.set_range_style(0, row, 2, row, 2, &fill).unwrap();
    };
    let list = MergedRange::clamped(0, 0, 4, 2);
    let color = |w: &JadawelEditor| {
        let form = w.global::<FilterForm>();
        (form.get_colors().row_count(), form.get_color())
    };

    // No cell is red now, but the filter still looks for it.
    let mut session = orders();
    paint(&mut session, 3, red);
    session.filter_color(0, list, 2, red, false).unwrap();
    paint(&mut session, 3, blue);
    let w = window(session, false);
    assert!(w.invoke_navigate(0, 2, false));
    w.invoke_run_command(FILTER);
    assert_eq!(color(&w), (2, 1));
    click(&w, "Apply");
    let filter = saved(&w).sheets[0].auto_filter.clone().unwrap();
    let FilterRule::Color(rule) = &filter.columns[&2] else {
        panic!("{filter:?}");
    };
    assert_eq!(rule.color(&saved(&w)), Some(Some(red)));

    // A list of values stays until a color is chosen.
    for rtl in [false, true] {
        let mut session = orders();
        paint(&mut session, 3, red);
        let values = std::collections::BTreeSet::from(["500".to_owned()]);
        session.filter_values(0, list, 2, values).unwrap();
        let w = window(session, rtl);
        assert!(w.invoke_navigate(0, 2, false));
        w.invoke_run_command(FILTER);
        click(&w, ["Color", "اللون"][usize::from(rtl)]);
        assert_eq!(color(&w), (1, -1));
        press(&w, Key::Return);
        assert_eq!(
            w.get_message(),
            ["Choose a color.", "اختر لونًا."][usize::from(rtl)]
        );
        assert_eq!(w.get_dialog(), "filter");
        press(&w, Key::DownArrow);
        press(&w, Key::Return);
        assert_eq!((w.get_dialog().as_str(), shown(&w)), ("", vec![3]));
    }
}

#[test]
fn a_list_of_colors_that_is_not_whole_says_so() {
    for (rtl, text) in [
        (false, "Not all colors could be found in time."),
        (true, "لم يكفِ الوقت للعثور على كل الألوان."),
    ] {
        let w = opened(rtl, 2);
        click(&w, ["Color", "اللون"][usize::from(rtl)]);
        w.global::<FilterForm>().set_more_colors(true);
        let mut help = ElementHandle::find_by_element_id(&w, "FilterDialog::help");
        assert_eq!(help.next().unwrap().accessible_label().unwrap(), text);
        // The list is empty, and Apply does not claim more than that either.
        press(&w, Key::Return);
        assert_eq!(w.get_message(), text);
    }
}

#[test]
fn rows_are_copied_from_the_dialog() {
    for rtl in [false, true] {
        let mut session = orders();
        session.set_cell_input(0, 0, 4, "Tons").unwrap();
        session.set_cell_input(0, 1, 4, ">1000").unwrap();
        let w = window(session, rtl);
        w.invoke_run_command(COPY);
        let form = w.global::<FilterForm>();
        assert_eq!((w.get_dialog().as_str(), form.get_part()), ("filter", 5));
        assert_eq!(form.get_list(), "A1:C5");
        // The cells of the conditions have the focus.
        write(&w, "E1:E2");
        press(&w, Key::Tab);
        press(&w, Key::Return);
        assert_eq!(w.get_dialog(), "filter");
        assert_ne!(w.get_message(), "");
        write(&w, "G1");
        press(&w, Key::Return);
        assert_eq!(w.get_dialog(), "", "{}", w.get_message());
        let book = saved(&w);
        let text = |row, col| book.sheets[0].formatted_cell_text(row, col, &book);
        let tons = [0, 1, 2, 3].map(|row| text(row, 8));
        assert_eq!(tons, ["Tons", "1500", "2500", ""]);
    }
}

#[test]
fn every_part_has_names_in_both_languages() {
    let names: [[&[&str]; 6]; 2] = [
        [
            &[
                "Values · selected",
                "Search the values",
                "Select all",
                "Select none",
            ],
            &[
                "Condition · selected",
                "First condition: is",
                "Value of the first condition",
                "One condition · selected",
                "And",
                "Or",
            ],
            &[
                "Top · selected",
                "Top and average · Largest, by number",
                "Number or percent",
            ],
            &["Date · selected", "Date · Yesterday"],
            &["Color · selected", "Color"],
            &[
                "Copy rows · selected",
                "List with its titles",
                "Cells with the conditions",
                "Copy to the cell",
                "Copy repeated rows only once",
                "Copy",
            ],
        ],
        [
            &["القيم · محدد", "ابحث في القيم", "تحديد الكل", "إلغاء الكل"],
            &[
                "شرط · محدد",
                "الشرط الأول: يساوي",
                "قيمة الشرط الأول",
                "شرط واحد · محدد",
                "كلا الشرطين",
                "أحد الشرطين",
            ],
            &[
                "الأعلى · محدد",
                "الأعلى والمتوسط · أكبر القيم، بالعدد",
                "العدد أو النسبة",
            ],
            &["التاريخ · محدد", "التاريخ · أمس"],
            &["اللون · محدد", "اللون"],
            &[
                "نسخ الصفوف · محدد",
                "القائمة مع عناوينها",
                "خلايا الشروط",
                "النسخ إلى الخلية",
                "نسخ الصفوف المتكررة مرة واحدة",
                "نسخ",
            ],
        ],
    ];
    for rtl in [false, true] {
        let w = opened(rtl, 0);
        for (part, names) in (0..).zip(names[usize::from(rtl)]) {
            w.global::<FilterForm>().set_part(part);
            for name in names {
                element(&w, name);
            }
        }
    }
}

#[test]
fn the_help_of_every_part_has_room() {
    let messages = [
        jadawel_core::edit::FILTER_TIME_MESSAGE,
        "تستغرق هذه التصفية وقتًا طويلًا مع هذا العدد من الصفوف أو مع نصوص بهذا الطول. لم يتغير شيء.",
    ];
    for rtl in [false, true] {
        let w = opened(rtl, 0);
        let top = |label: &str| element(&w, label).absolute_position().y;
        let search = top(["Search the values", "ابحث في القيم"][usize::from(rtl)]);
        let buttons = top(["Apply", "تطبيق"][usize::from(rtl)]);
        // The list of values is 224 high and begins 38 under the search.
        let room = search + 38. + 224.;
        let mut heights = Vec::new();
        for part in 0..6 {
            w.global::<FilterForm>().set_part(part);
            for message in ["", messages[usize::from(rtl)]] {
                w.set_message(message.into());
                let help = ElementHandle::find_by_element_id(&w, "FilterDialog::help")
                    .next()
                    .expect("the help of the dialog");
                let text = help.accessible_label().unwrap();
                assert!(!text.is_empty() && (message.is_empty() || text == message));
                // It is as high as its text, so nothing of it is left out.
                let (from, height) = (help.absolute_position().y, help.size().height);
                assert!(from >= room && from + height <= buttons, "{text}");
                heights.push(height);
            }
        }
        // The help of the values needs two lines in English.
        if !rtl {
            let one = heights.iter().copied().fold(f32::MAX, f32::min);
            assert!(one > 0. && heights[0] > one * 1.5, "{heights:?}");
        }
    }
}

#[test]
fn tab_stays_in_the_dialog() {
    let w = opened(false, 0);
    for backwards in [false, true] {
        for _ in 0..40 {
            if backwards {
                press(&w, Key::Backtab);
            } else {
                press(&w, Key::Tab);
            }
        }
        // The keyboard is still in the dialog, which Escape closes.
        assert_eq!(w.get_dialog(), "filter");
    }
    press(&w, Key::Escape);
    assert_eq!(w.get_dialog(), "");
    assert!(!w.get_filter_active());
}
