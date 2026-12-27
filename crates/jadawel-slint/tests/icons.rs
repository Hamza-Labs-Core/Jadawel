//! The toolbar, rail, pane, status-bar and dialog buttons of the editor and the
//! viewer are icons with tooltips: each is named by its tooltip text, in Arabic
//! and English, and the tooltip shows on hover (after the delay) and at once on
//! keyboard focus. Pointer events go to the window (never the system cursor),
//! with the testing backend's mock clock.
use std::sync::Arc;
use std::time::Duration;

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jadawel_core::model::{Sheet, SourceFormat, Workbook};
use jadawel_core::EditSession;
use jadawel_slint::{bind_editor, JadawelEditor, MemoryClipboard, TooltipState};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize};

mod viewer_host;
use viewer_host::{ViewerDriver, ViewerWindow};

fn wait(ms: u64) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
}

/// The one visible button named `label`.
fn button(component: &impl ComponentHandle, label: &str) -> ElementHandle {
    let found: Vec<_> = ElementHandle::find_by_accessible_label(component, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button) && e.size().width > 0.)
        .collect();
    assert!(!found.is_empty(), "no button named {label:?}");
    found.into_iter().next().unwrap()
}

/// Where the three answers about unsaved changes are. The title bar has a Save too.
fn answers(component: &impl ComponentHandle, words: [&str; 3]) -> [f32; 3] {
    let y = button(component, words[1]).absolute_position().y;
    words.map(|word| {
        ElementHandle::find_by_accessible_label(component, word)
            .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
            .map(|e| e.absolute_position())
            .find(|at| (at.y - y).abs() < 1.)
            .unwrap_or_else(|| panic!("no answer named {word:?}"))
            .x
    })
}

fn hover(component: &impl ComponentHandle, label: &str) {
    let e = button(component, label);
    let (at, size) = (e.absolute_position(), e.size());
    component
        .window()
        .dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.),
        });
}

fn leave(component: &impl ComponentHandle) {
    component
        .window()
        .dispatch_event(WindowEvent::PointerExited);
    wait(1);
}

fn tip<C: ComponentHandle>(component: &C) -> Option<String>
where
    for<'a> TooltipState<'a>: slint::Global<'a, C>,
{
    let state = component.global::<TooltipState>();
    state.get_visible().then(|| state.get_text().to_string())
}

fn init_platform() {
    thread_local! {
        static READY: std::cell::OnceCell<()> = const { std::cell::OnceCell::new() };
    }
    READY.with(|ready| *ready.get_or_init(i_slint_backend_testing::init_no_event_loop));
}

fn editor() -> JadawelEditor {
    init_platform();
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, EditSession::new_blank(true), None).unwrap();
    maktab_kit::settings::start_in(None, Default::default());
    jadawel_slint::shared::install(&w);
    w.window().set_size(LogicalSize::new(1360., 840.));
    w.show().unwrap();
    w.invoke_focus_grid();
    w
}

fn has_debug_info() -> bool {
    if !jadawel_slint::ui_has_debug_info() {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must build the tests with SLINT_EMIT_DEBUG_INFO=1"
        );
        return false;
    }
    true
}

#[test]
fn editor_buttons_are_named_by_their_tooltips_in_both_languages() {
    if !has_debug_info() {
        return;
    }
    let w = editor();
    let both: [(bool, &[&str]); 2] = [
        (
            true,
            &[
                "الأوراق",
                "تركيز",
                "تنسيق",
                "تصدير",
                "صيغة",
                "إدراج مخطط",
                "فرز وتصفية",
                "التحقق من صحة البيانات",
                "تنسيق الرقم",
                "تاريخ هجري",
                "ريال سعودي",
                "ملف",
                "حفظ",
                "المساعدة",
                "الإعدادات",
                "تراجع",
                "إعادة",
                "غامق",
                "مائل",
                "محاذاة إلى اليسار",
                "توسيط",
                "محاذاة إلى اليمين",
                "إدراج صف",
                "إدراج عمود",
                "دمج الخلايا",
                "اتجاه الورقة: من اليمين إلى اليسار",
                "البنية",
                "إعادة تسمية الورقة",
                "تكرار الورقة",
                "نقل الورقة إلى أعلى",
                "نقل الورقة إلى أسفل",
                "لون الورقة",
                "إخفاء الورقة",
                "حذف الورقة",
                "تصغير الخط",
                "تكبير الخط",
                "محاذاة تلقائية",
                "ورقة من اليسار إلى اليمين",
                "ورقة من اليمين إلى اليسار",
                "تنسيق الخلايا…",
                "تجميد الأجزاء",
                "تصغير العرض",
                "تكبير العرض",
                "إعادة التكبير إلى 100%",
                "بلا لون",
                "برتقالي",
            ],
        ),
        (
            false,
            &[
                "Sheets",
                "Focus grid",
                "Inspector",
                "Export",
                "Formula",
                "Insert chart",
                "Sort and filter",
                "Data validation",
                "Number format",
                "Hijri date",
                "Saudi riyal",
                "File",
                "Save",
                "Help",
                "Settings",
                "Undo",
                "Redo",
                "Bold",
                "Italic",
                "Align left",
                "Align center",
                "Align right",
                "Insert row",
                "Insert column",
                "Merge cells",
                "Sheet direction: right to left",
                "Structure",
                "Rename sheet",
                "Duplicate sheet",
                "Move sheet up",
                "Move sheet down",
                "Sheet color",
                "Hide sheet",
                "Delete sheet",
                "Smaller text",
                "Larger text",
                "Automatic alignment",
                "Sheet left to right",
                "Sheet right to left",
                "Format Cells…",
                "Freeze panes",
                "Zoom out",
                "Zoom in",
                "Reset zoom to 100%",
                "No color",
                "Orange",
            ],
        ),
    ];
    for (rtl, labels) in both {
        w.set_ui_rtl(rtl);
        for label in labels {
            button(&w, label);
        }
    }
    // The structure list: one icon per command.
    hover(&w, "Structure");
    let at = button(&w, "Structure");
    let (p, s) = (at.absolute_position(), at.size());
    for event in [
        WindowEvent::PointerPressed {
            position: LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.),
            button: slint::platform::PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position: LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.),
            button: slint::platform::PointerEventButton::Left,
        },
    ] {
        w.window().dispatch_event(event);
    }
    for label in [
        "Insert row",
        "Delete row",
        "Insert column",
        "Delete column",
        "Merge cells",
        "Unmerge",
        "Clear contents",
    ] {
        button(&w, label);
    }
    // A dialog: every button says what it does in words.
    w.invoke_open_dialog("discard".into(), "".into());
    wait(1);
    let x = answers(&w, ["Save", "Keep editing", "Discard changes"]);
    assert!(
        x[0] < x[1] && x[1] < x[2],
        "Keep editing is in the middle: {x:?}"
    );
}

#[test]
fn editor_tooltips_show_on_hover_after_the_delay_and_on_focus() {
    if !has_debug_info() {
        return;
    }
    let w = editor();
    w.set_ui_rtl(false);
    let delay = w.global::<TooltipState>().get_delay() as u64;

    hover(&w, "Bold");
    wait(delay / 2);
    assert_eq!(tip(&w), None, "no tooltip before the delay");
    wait(delay);
    assert_eq!(tip(&w).as_deref(), Some("Bold"));
    leave(&w);
    assert_eq!(tip(&w), None, "the tooltip leaves with the pointer");

    // A disabled button still explains itself.
    hover(&w, "Redo");
    wait(delay + 50);
    assert_eq!(tip(&w).as_deref(), Some("Redo"));
    leave(&w);

    // A colour swatch says which colour it is.
    hover(&w, "Orange");
    wait(delay + 50);
    assert_eq!(tip(&w).as_deref(), Some("Orange"));
    leave(&w);

    // An icon reached with the keyboard shows its tooltip at once.
    w.set_ui_rtl(true);
    w.invoke_open_find();
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Tab.into(),
    });
    wait(1);
    assert_eq!(tip(&w).as_deref(), Some("النتيجة السابقة"));
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    wait(1);
    assert_eq!(tip(&w), None);

    // The buttons of a dialog have their words on them and need no tooltip.
    w.invoke_open_dialog("discard".into(), "".into());
    wait(delay + 50);
    let x = answers(&w, ["حفظ", "متابعة التحرير", "تجاهل التغييرات"]);
    assert!(x[0] > x[1] && x[1] > x[2], "from right to left: {x:?}");
    assert_eq!(tip(&w), None);
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    w.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Escape.into(),
    });
    wait(1);
    assert_eq!(w.get_dialog(), "");
    assert_eq!(tip(&w), None);
}

#[test]
fn a_click_on_a_rail_icon_runs_its_command() {
    if !has_debug_info() {
        return;
    }
    let w = editor();
    w.set_ui_rtl(false);
    assert!(w.get_inspector_open());
    let e = button(&w, "Inspector");
    let (p, s) = (e.absolute_position(), e.size());
    let position = LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.);
    for event in [
        WindowEvent::PointerMoved { position },
        WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Left,
        },
    ] {
        w.window().dispatch_event(event);
    }
    assert!(!w.get_inspector_open());
}

fn viewer_tip(win: &ViewerWindow) -> Option<String> {
    let state = win.global::<viewer_host::TooltipState>();
    state.get_visible().then(|| state.get_text().to_string())
}

fn viewer() -> (ViewerDriver, ViewerWindow) {
    init_platform();
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    wb.sheets.push(Sheet::new("S"));
    let ctrl = ViewerDriver::with_clipboard(wb, Arc::new(MemoryClipboard::new()));
    let win = ViewerWindow::new().unwrap();
    win.window().set_size(LogicalSize::new(1100., 700.));
    ctrl.bind_window(&win);
    win.show().unwrap();
    (ctrl, win)
}

#[test]
fn viewer_buttons_are_icons_with_tooltips() {
    if !has_debug_info() {
        return;
    }
    let (_ctrl, win) = viewer();
    for (rtl, labels) in [
        (
            true,
            [
                "المطابقة السابقة",
                "المطابقة التالية",
                "نسخ التحديد بصيغة TSV",
                "تصغير",
                "إعادة ضبط التكبير",
                "تكبير",
                "المظهر الداكن",
                "واجهة من اليسار إلى اليمين",
                "حول",
            ],
        ),
        (
            false,
            [
                "Previous match",
                "Next match",
                "Copy the selection as TSV",
                "Zoom out",
                "Reset zoom",
                "Zoom in",
                "Dark theme",
                "Right-to-left interface",
                "About",
            ],
        ),
    ] {
        win.set_ui_rtl(rtl);
        for label in labels {
            button(&win, label);
        }
    }
    let delay = win.global::<viewer_host::TooltipState>().get_delay() as u64;
    hover(&win, "Zoom in");
    wait(delay + 50);
    assert_eq!(viewer_tip(&win).as_deref(), Some("Zoom in"));
    leave(&win);
    // The zoom button shows a value; its tooltip says what it does.
    hover(&win, "Reset zoom");
    wait(delay + 50);
    assert_eq!(viewer_tip(&win).as_deref(), Some("Reset zoom"));
    leave(&win);
    // Keyboard focus shows the tooltip at once.
    win.invoke_focus_about_button();
    wait(1);
    assert_eq!(viewer_tip(&win).as_deref(), Some("About"));
    // In Arabic, the theme button names the other theme in Arabic.
    win.set_ui_rtl(true);
    win.set_dark_theme(true);
    button(&win, "المظهر الفاتح");
}

#[test]
fn editor_inspector_captions_show_only_the_active_language() {
    if !has_debug_info() {
        return;
    }
    let w = editor();
    let ar = [
        "تنسيق الرقم",
        "الخط والنمط",
        "المحاذاة",
        "التعبئة",
        "لون النص",
        "الورقة",
    ];
    let en = [
        "Number format",
        "Font & style",
        "Alignment",
        "Fill",
        "Ink",
        "Sheet",
    ];
    let has_text = |label: &str| {
        ElementHandle::find_by_accessible_label(&w, label)
            .any(|e| e.accessible_role() == Some(AccessibleRole::Text) && e.size().width > 0.)
    };

    w.set_ui_rtl(true);
    for label in ar {
        assert!(has_text(label), "expected Arabic caption {label:?}");
    }
    for label in en {
        assert!(
            !has_text(label),
            "unexpected English caption {label:?} in Arabic UI"
        );
    }

    w.set_ui_rtl(false);
    for label in en {
        assert!(has_text(label), "expected English caption {label:?}");
    }
    for label in ar {
        assert!(
            !has_text(label),
            "unexpected Arabic caption {label:?} in English UI"
        );
    }
}

#[test]
fn custom_sort_controls_have_localized_names() {
    if !has_debug_info() {
        return;
    }
    let w = editor();
    for (rtl, label, check) in [
        (false, "Add", "Case-sensitive"),
        (true, "إضافة", "مراعاة حالة الأحرف"),
    ] {
        w.set_ui_rtl(rtl);
        w.invoke_show_custom_sort();
        assert!(ElementHandle::find_by_accessible_label(&w, label)
            .any(|e| e.accessible_role() == Some(AccessibleRole::Button) && e.size().width > 0.));
        assert!(ElementHandle::find_by_accessible_label(&w, check).any(|e| e.size().width > 0.));
        w.invoke_dismiss();
    }
}
