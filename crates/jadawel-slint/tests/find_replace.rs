//! The find card: its options, replacing one match or all, and the keyboard.
use i_slint_backend_testing::ElementHandle;
use jadawel_core::EditSession;
use jadawel_slint::{bind_editor, EditAction as A, FindBar, JadawelEditor};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};

fn session(sheets: &[&[&[&str]]]) -> EditSession {
    let mut session = EditSession::new_blank(false);
    for (index, rows) in sheets.iter().enumerate() {
        if index > 0 {
            session
                .add_sheet(&format!("Sheet{}", index + 1), false)
                .unwrap();
        }
        for (r, row) in rows.iter().enumerate() {
            for (c, text) in row.iter().enumerate() {
                session
                    .set_cell_input(index, r as u32, c as u32, text)
                    .unwrap();
            }
        }
    }
    session
}

fn editor(session: EditSession) -> JadawelEditor {
    i_slint_backend_testing::init_no_event_loop();
    window(session)
}

fn window(session: EditSession) -> JadawelEditor {
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, session, None).unwrap();
    w.window().set_size(LogicalSize::new(1440., 900.));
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

fn with(w: &JadawelEditor, held: Key, key: impl Into<SharedString>) {
    let window = w.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: held.into() });
    press(w, key);
    window.dispatch_event(WindowEvent::KeyReleased { text: held.into() });
}

fn write(w: &JadawelEditor, text: &str) {
    for c in text.chars() {
        press(w, SharedString::from(c));
    }
}

fn go(w: &JadawelEditor, row: i32, col: i32) {
    w.invoke_focus_grid();
    with(w, Key::Control, Key::Home);
    if (row, col) != (0, 0) {
        assert!(w.invoke_navigate(row, col, false));
    }
}

fn typed(w: &JadawelEditor, row: i32, col: i32) -> String {
    go(w, row, col);
    w.get_draft().to_string()
}

fn shown(w: &JadawelEditor, label: &str) -> bool {
    ElementHandle::find_by_accessible_label(w, label).any(|e| e.size().width > 0.)
}

/// Open the card with Ctrl+H, write both fields.
fn open(w: &JadawelEditor, find: &str, replace: &str) {
    with(w, Key::Control, "h");
    assert!(w.get_find_open());
    write(w, find);
    // Past the two arrows, the switch and the cross.
    for _ in 0..5 {
        press(w, Key::Tab);
    }
    write(w, replace);
    let bar = w.global::<FindBar>();
    assert_eq!(w.get_find_query(), find);
    assert_eq!(bar.get_with(), replace);
}

#[test]
fn replace_all_is_one_undo_step() {
    let w = editor(session(&[&[&["red car", "red"], &["blue", "Red bus"]]]));
    open(&w, "red", "green");
    let bar = w.global::<FindBar>();
    bar.invoke_replace(true);
    assert_eq!(bar.get_result(), "Replaced in 3 cells.");
    assert_eq!(typed(&w, 0, 0), "green car");
    assert_eq!(typed(&w, 0, 1), "green");
    assert_eq!(typed(&w, 1, 1), "green bus");
    assert!(w.invoke_action(A::Undo, 0));
    assert_eq!(typed(&w, 0, 0), "red car");
    assert_eq!(typed(&w, 1, 1), "Red bus");
    assert!(w.invoke_action(A::Redo, 0));
    assert_eq!(typed(&w, 0, 1), "green");
}

#[test]
fn enter_replaces_one_match_and_goes_to_the_next() {
    let w = editor(session(&[&[&["red"], &["red"], &["red"]]]));
    open(&w, "red", "green");
    assert_eq!(w.get_address(), "A1");
    press(&w, Key::Return);
    assert_eq!(w.get_address(), "A2");
    press(&w, Key::Return);
    assert_eq!(w.get_address(), "A3");
    press(&w, Key::Escape);
    assert!(!w.get_find_open());
    assert_eq!(typed(&w, 0, 0), "green");
    assert_eq!(typed(&w, 1, 0), "green");
    assert_eq!(typed(&w, 2, 0), "red");
    // Each one is its own step.
    assert!(w.invoke_action(A::Undo, 0));
    assert_eq!(typed(&w, 1, 0), "red");
    assert_eq!(typed(&w, 0, 0), "green");
}

#[test]
fn tab_goes_round_every_control_that_shows() {
    let w = editor(session(&[&[&["red"]]]));
    with(&w, Key::Control, "f");
    assert!(shown(&w, "Match case") && !shown(&w, "Replace all"));
    // The field, four buttons and five options.
    for _ in 0..10 {
        press(&w, Key::Tab);
        assert!(!w.get_grid_has_focus());
    }
    write(&w, "red");
    assert_eq!(w.get_find_query(), "red");
    with(&w, Key::Shift, Key::Backtab);
    press(&w, Key::Tab);
    write(&w, "x");
    assert_eq!(w.get_find_query(), "redx");
    press(&w, Key::Escape);

    with(&w, Key::Control, "h");
    assert!(shown(&w, "Replace all") && shown(&w, "Replace with"));
    // One that cannot be pressed is passed over by the text that is written after the round.
    write(&w, "red");
    for _ in 0..13 {
        press(&w, Key::Tab);
        assert!(!w.get_grid_has_focus());
    }
    write(&w, "!");
    assert_eq!(w.get_find_query(), "red!");
}

#[test]
fn the_options_change_what_is_found() {
    let w = editor(session(&[&[
        &["أحمد", "احمد"],
        &["Red", "red car"],
        &["=1+1", "2"],
    ]]));
    let bar = w.global::<FindBar>();
    let count = |query: &str| {
        w.set_find_query(query.into());
        w.invoke_find_changed(query.into());
        let status = w.get_find_status();
        status
            .rsplit('/')
            .next()
            .unwrap()
            .trim()
            .parse::<usize>()
            .unwrap_or(0)
    };
    with(&w, Key::Control, "f");
    assert_eq!(count("احمد"), 2);
    bar.set_exact(true);
    assert_eq!(count("احمد"), 1);
    bar.set_exact(false);
    assert_eq!(count("red"), 2);
    bar.set_match_case(true);
    assert_eq!(count("red"), 1);
    bar.set_match_case(false);
    bar.set_whole_cell(true);
    assert_eq!(count("red"), 1);
    bar.set_whole_cell(false);
    assert_eq!(count("2"), 2);
    bar.set_formulas(true);
    assert_eq!(count("2"), 1);
    assert_eq!(count("1+1"), 1);
}

#[test]
fn the_whole_workbook_is_searched_and_changed() {
    let w = editor(session(&[&[&["red"]], &[&["blue"]], &[&["", "red"]]]));
    let bar = w.global::<FindBar>();
    bar.set_workbook(true);
    open(&w, "red", "green");
    assert_eq!((w.get_active_sheet(), w.get_address().as_str()), (0, "A1"));
    press(&w, Key::F3);
    assert_eq!((w.get_active_sheet(), w.get_address().as_str()), (2, "B1"));
    press(&w, Key::F3);
    assert_eq!((w.get_active_sheet(), w.get_address().as_str()), (0, "A1"));
    with(&w, Key::Shift, Key::F3);
    assert_eq!(w.get_active_sheet(), 2);
    bar.invoke_replace(true);
    assert_eq!(bar.get_result(), "Replaced in 2 cells.");
    assert_eq!(typed(&w, 0, 1), "green");
    assert!(w.invoke_action(A::Undo, 0));
    assert_eq!(typed(&w, 0, 1), "red");
}

#[test]
fn a_result_that_cannot_change_is_said() {
    let w = editor(session(&[&[&["=1+1", "2"]]]));
    open(&w, "2", "3");
    let bar = w.global::<FindBar>();
    bar.invoke_replace(true);
    let result = bar.get_result();
    assert!(
        result.starts_with("Replaced in 1 cell. 1 cell is as it was"),
        "{result}"
    );
    assert_eq!(typed(&w, 0, 0), "=1+1");
    assert_eq!(typed(&w, 0, 1), "3");
}

/// Pictures for the review, at twice the size.
#[test]
fn pictures_of_the_card() {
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
        let rows: &[&[&str]] = if rtl {
            &[
                &["المدير", "الفرع"],
                &["أحمد", "الرياض"],
                &["سارة", "جدة"],
                &["احمد", "الدمام"],
            ]
        } else {
            &[
                &["Manager", "Branch"],
                &["Sarah", "Riyadh"],
                &["Ahmed", "Jeddah"],
                &["Sarah", "Dammam"],
            ]
        };
        let mut session = EditSession::new_blank(rtl);
        for (r, row) in rows.iter().enumerate() {
            for (c, text) in row.iter().enumerate() {
                session.set_cell_input(0, r as u32, c as u32, text).unwrap();
            }
        }
        let w = window(session);
        w.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
        let size = LogicalSize::new(1440., 900.);
        w.window().set_size(size.to_physical(2.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        w.set_ui_rtl(rtl);
        w.set_dark_theme(dark);
        let save = |state: &str| {
            let picture = w.window().take_snapshot().unwrap();
            let mut pixmap = tiny_skia::Pixmap::new(picture.width(), picture.height()).unwrap();
            pixmap.data_mut().copy_from_slice(picture.as_bytes());
            pixmap
                .save_png(dir.join(format!("replace-{state}-{name}-2x.png")))
                .unwrap();
        };
        with(&w, Key::Control, "f");
        write(&w, if rtl { "احمد" } else { "sarah" });
        save("find");
        press(&w, Key::Escape);
        w.invoke_open_replace();
        w.global::<FindBar>()
            .set_with(if rtl { "خالد" } else { "Layla" }.into());
        save("fields");
        w.global::<FindBar>().invoke_replace(true);
        save("done");
    }
}
