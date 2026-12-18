//! A real event loop delivers resize and theme changes asynchronously.
use jadawel_core::EditSession;
use jadawel_slint::{bind_editor, JadawelEditor};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};

fn pump() {
    slint::quit_event_loop().unwrap();
    slint::run_event_loop().unwrap();
}

#[test]
fn editing_survives_resize_theme_and_panel_changes() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let w = JadawelEditor::new().unwrap();
    w.window().set_size(LogicalSize::new(1100., 700.));
    bind_editor(&w, EditSession::new_blank(true), None).unwrap();
    w.show().unwrap();
    w.invoke_focus_grid();
    pump();

    let key = |text: SharedString| {
        w.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    };
    key("1".into());
    key("2".into());
    w.set_dark_theme(true);
    w.invoke_toggle_inspector();
    w.window().set_size(LogicalSize::new(1200., 760.));
    pump();
    assert_eq!(w.get_grid_image().size().width, 928);
    assert_eq!(w.get_draft(), "12");
    key(Key::Tab.into());
    assert_eq!(w.get_address(), "B1");
    w.invoke_focus_formula();
    for c in ["=", "A", "1", "+", "3"] {
        key(c.into());
    }
    key(Key::Return.into());
    assert_eq!(w.get_address(), "B2");
    key(Key::UpArrow.into());
    assert_eq!(w.get_display_value(), "15");
    assert!(w.get_dirty());
    w.window().dispatch_event(WindowEvent::CloseRequested);
    assert_eq!(w.get_dialog(), "discard");
    key(Key::Escape.into());
    assert!(w.get_dialog().is_empty());
    assert!(w.get_dirty());
    w.hide().unwrap();
}
