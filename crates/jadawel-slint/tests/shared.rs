//! Settings and help in the Jadawel window: how they open, that language, theme
//! and dark page are one choice for all Maktab apps, and that help asks in
//! Jadawel before it opens a web page.
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jadawel_core::EditSession;
use jadawel_slint::{
    bind_editor, reopen::Opening, shared, HelpWindow, JadawelEditor, KitText, MaktabHelp,
    MaktabSettings, SettingsWindow, UpdatePhase,
};
use maktab_kit::settings;
use maktab_kit::shared::{Choices, DarkPage, Language, Store, Theme};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, SharedString};

fn wait(ms: u64) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
}

fn choose(language: Language, theme: Theme) -> Choices {
    Choices {
        language: Some(language),
        theme: Some(theme),
        ..Choices::default()
    }
}

/// A window on a blank workbook that follows the settings of this thread.
fn window() -> JadawelEditor {
    let ui = JadawelEditor::new().unwrap();
    let rtl = settings::look().is_some_and(|look| look.rtl);
    bind_editor(&ui, EditSession::new_blank(rtl), None).unwrap();
    shared::install(&ui);
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.show().unwrap();
    ui.invoke_focus_grid();
    wait(1);
    ui
}

fn press(ui: &JadawelEditor, keys: &[SharedString]) {
    for text in keys.iter().cloned() {
        ui.window().dispatch_event(WindowEvent::KeyPressed { text });
    }
    for text in keys.iter().rev().cloned() {
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
    wait(1);
}

fn button(ui: &JadawelEditor, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(ui, label)
        .find(|e| e.accessible_role() == Some(AccessibleRole::Button) && e.size().width > 0.)
        .unwrap_or_else(|| panic!("a button {label:?}"))
}

fn click(ui: &JadawelEditor, label: &str) {
    let element = button(ui, label);
    let (p, s) = (element.absolute_position(), element.size());
    let position = LogicalPosition::new(p.x + s.width / 2., p.y + s.height / 2.);
    let button = PointerEventButton::Left;
    for event in [
        WindowEvent::PointerMoved { position },
        WindowEvent::PointerPressed { position, button },
        WindowEvent::PointerReleased { position, button },
    ] {
        ui.window().dispatch_event(event);
    }
    wait(1);
}

/// Open the command field, type `query` and run the first command.
fn run_command(ui: &JadawelEditor, query: &str) {
    ui.invoke_focus_grid();
    press(ui, &[Key::Control.into(), "k".into()]);
    for c in query.chars() {
        press(ui, &[c.into()]);
    }
    press(ui, &[Key::Return.into()]);
}

/// Whether the Settings or help window shows. Closes it for the next try.
fn shows<T: ComponentHandle + 'static>() -> bool {
    settings::window::<T>().is_some_and(|window| {
        let shown = window.window().is_visible();
        window.hide().unwrap();
        shown
    })
}

/// A folder of settings that goes with the test.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("jadawel-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn settings_and_help_open_from_buttons_keys_and_commands() {
    i_slint_backend_testing::init_no_event_loop();
    settings::start_in(None, choose(Language::English, Theme::Light));
    let ui = window();
    for (language, words) in [
        (Language::English, ["Settings", "Help"]),
        (Language::Arabic, ["الإعدادات", "المساعدة"]),
    ] {
        settings::change(choose(language, Theme::Dark));
        wait(1);
        assert_eq!(ui.global::<KitText>().get_settings(), words[0]);
        assert!(!shows::<SettingsWindow>() && !shows::<HelpWindow>());

        if jadawel_slint::ui_has_debug_info() {
            click(&ui, words[0]);
            assert!(shows::<SettingsWindow>(), "the gear, {language:?}");
            click(&ui, words[1]);
            assert!(shows::<HelpWindow>(), "the Help button, {language:?}");
            ui.invoke_focus_grid();
        }
        // The key of the comma types a letter on an Arabic keyboard.
        let comma = if language == Language::Arabic {
            "و"
        } else {
            ","
        };
        press(&ui, &[Key::Control.into(), comma.into()]);
        assert!(shows::<SettingsWindow>(), "Ctrl+,, {language:?}");
        press(&ui, &[Key::F1.into()]);
        assert!(shows::<HelpWindow>(), "F1, {language:?}");
        run_command(&ui, words[0]);
        assert!(shows::<SettingsWindow>(), "the command, {language:?}");
        run_command(&ui, words[1]);
        assert!(shows::<HelpWindow>(), "the Help command, {language:?}");
    }
    // With another key, F1 is not help. Alt+F1 still inserts a chart.
    for key in [Key::Control, Key::Shift, Key::Alt] {
        press(&ui, &[key.into(), Key::F1.into()]);
        assert!(!shows::<HelpWindow>());
    }
    assert_eq!(ui.get_dialog(), "chart");
}

#[test]
fn language_theme_and_page_are_one_choice_for_all_maktab_apps() {
    i_slint_backend_testing::init_no_event_loop();
    let folder = Folder::new("settings");
    let another_app = Store::at(&folder.0);
    settings::start_in(
        Some(Store::at(&folder.0)),
        choose(Language::English, Theme::Light),
    );
    let ui = window();
    let look = |ui: &JadawelEditor| {
        wait(1);
        (ui.get_ui_rtl(), ui.get_dark_theme())
    };
    assert_eq!(look(&ui), (false, false));

    // Another app changes them; the open window follows and a new one starts so.
    another_app
        .change(&Choices {
            dark_page: Some(DarkPage::Slate),
            ..choose(Language::Arabic, Theme::Dark)
        })
        .unwrap();
    settings::refresh();
    assert_eq!(look(&ui), (true, true));
    let new = Opening::default().window().unwrap();
    assert_eq!(look(&new), (true, true));
    assert!(new.get_sheet_rtl(), "a new workbook is in the language too");

    // The grid is drawn on the page that was chosen, and white when the user says so.
    let page = |color: [u8; 3]| {
        let image = ui.get_grid_image().to_rgba8_premultiplied().unwrap();
        let bytes = image.as_bytes().as_chunks::<4>().0;
        bytes.iter().filter(|pixel| pixel[..3] == color).count()
    };
    assert!(ui.get_page_dark());
    assert!(page([52, 61, 72]) > 100_000, "the page is Slate");
    ui.invoke_toggle_page();
    wait(1);
    assert!(!ui.get_page_dark() && page([255; 3]) > 100_000);
    let kept = another_app.read().unwrap();
    assert_eq!(kept.dark_pages, Some(false));
    assert_eq!(kept.dark_page, Some(DarkPage::Slate));
    ui.invoke_toggle_page();
    wait(1);
    assert!(
        page([52, 61, 72]) > 100_000,
        "the same dark page comes back"
    );
    assert_eq!(another_app.read().unwrap().dark_pages, Some(true));

    // The commands of Jadawel change it for the others too.
    run_command(&ui, "تبديل الوضع");
    run_command(&ui, "الإنجليزية");
    assert_eq!(look(&ui), (false, false));
    let kept = another_app.read().unwrap();
    assert_eq!(kept.language, Some(Language::English));
    assert_eq!(kept.theme, Some(Theme::Light));

    // `--rtl --dark` count for this run and are not kept. The next choice replaces them.
    shared::start(&Opening {
        rtl: Some(true),
        dark: true,
        ..Opening::default()
    });
    assert_eq!(look(&ui), (true, true));
    let kept = another_app.read().unwrap();
    assert_eq!(kept.language, Some(Language::English));
    assert_eq!(kept.theme, Some(Theme::Light));
    settings::change(choose(Language::English, Theme::Light));
    assert_eq!(look(&ui), (false, false));
}

#[test]
fn help_asks_in_jadawel_before_it_opens_the_website() {
    i_slint_backend_testing::init_no_event_loop();
    settings::start_in(None, choose(Language::English, Theme::Light));
    let ui = window();
    let opened = Rc::new(RefCell::new(Vec::new()));
    let list = Rc::clone(&opened);
    ui.on_open_online(move |address| list.borrow_mut().push(address.to_string()));

    let site = "https://jadawel.hamzalabs.dev";
    for (language, guide) in [
        (Language::English, "/guide/"),
        (Language::Arabic, "/ar/guide/"),
    ] {
        settings::change(choose(language, Theme::Light));
        wait(1);
        press(&ui, &[Key::F1.into()]);
        let help = settings::window::<HelpWindow>().expect("the help window");
        let ask = || {
            help.global::<MaktabHelp>().invoke_online();
            wait(1);
            assert_eq!(ui.get_dialog(), "online");
            let address = ui.get_online_address();
            assert!(address.starts_with(&format!("{site}{guide}")), "{address}");
            assert!(opened.borrow().is_empty(), "nothing opens unasked");
        };
        // Cancel has the focus: Return and Escape both leave the website closed.
        for key in [Key::Escape, Key::Return] {
            ask();
            press(&ui, &[key.into()]);
            assert_eq!(ui.get_dialog(), "");
            assert!(opened.borrow().is_empty());
        }
        ask();
        ui.invoke_confirm();
        assert_eq!(ui.get_dialog(), "");
        assert_eq!(opened.take().len(), 1, "only Open opens it");
        help.hide().unwrap();
    }

    // A question about the workbook comes first, then the one about the page.
    ui.invoke_open_dialog("discard".into(), "".into());
    ui.invoke_ask_online(site.into());
    wait(1);
    assert_eq!(ui.get_dialog(), "discard");
    press(&ui, &[Key::Escape.into()]);
    assert_eq!(ui.get_dialog(), "online");
    assert_eq!(ui.get_online_address(), site);
    press(&ui, &[Key::Escape.into()]);
    assert_eq!(ui.get_dialog(), "", "it is asked once");
    assert!(opened.borrow().is_empty());

    // It waits for the system's own window too.
    ui.set_choosing(true);
    ui.invoke_ask_online(site.into());
    wait(1);
    assert_eq!(ui.get_dialog(), "");
    ui.set_choosing(false);
    wait(1);
    assert_eq!(ui.get_dialog(), "online");
    press(&ui, &[Key::Escape.into()]);
    assert_eq!(ui.get_dialog(), "");
}

/// Every way the keys can go: the cells, the title bar, the command field and
/// the bar of an update.
#[test]
fn the_keys_of_settings_and_help_work_all_over_the_window() {
    i_slint_backend_testing::init_no_event_loop();
    settings::start_in(None, choose(Language::English, Theme::Light));
    let ui = window();
    ui.set_update_phase(UpdatePhase::Available);
    wait(1);
    let places: [(&str, &dyn Fn()); 4] = [
        ("cells", &|| ui.invoke_focus_grid()),
        ("title bar", &|| {
            ui.invoke_focus_grid();
            press(&ui, &[Key::F6.into()]);
            assert!(!ui.get_grid_has_focus());
        }),
        ("command field", &|| {
            ui.invoke_focus_grid();
            press(&ui, &[Key::Control.into(), "k".into()]);
        }),
        ("update bar", &|| {
            ui.invoke_enter_update_banner();
            wait(1);
            assert!(ui.get_update_banner_has_focus());
        }),
    ];
    for (place, go) in places {
        go();
        press(&ui, &[Key::F1.into()]);
        assert!(shows::<HelpWindow>(), "F1, {place}");
        go();
        press(&ui, &[Key::Control.into(), ",".into()]);
        assert!(shows::<SettingsWindow>(), "Ctrl+,, {place}");
    }
}

#[test]
fn the_online_question_keeps_what_is_being_typed() {
    i_slint_backend_testing::init_no_event_loop();
    settings::start_in(None, choose(Language::English, Theme::Light));
    let ui = window();
    ui.on_open_online(|_| {});
    for formula_bar in [false, true] {
        for open in [false, true] {
            ui.invoke_focus_grid();
            if formula_bar {
                ui.invoke_focus_formula();
            }
            wait(1);
            for c in ["a", "b"] {
                press(&ui, &[c.into()]);
            }
            ui.invoke_ask_online("https://jadawel.hamzalabs.dev/guide/start-here".into());
            wait(1);
            if open {
                ui.invoke_confirm();
            } else {
                press(&ui, &[Key::Escape.into()]);
            }
            assert_eq!(ui.get_inline_edit(), !formula_bar);
            assert_eq!(ui.get_formula_has_focus(), formula_bar);
            press(&ui, &["c".into()]);
            assert_eq!(ui.get_draft(), "abc", "{formula_bar} {open}");
            press(&ui, &[Key::Escape.into()]);
            assert_eq!(ui.get_draft(), "");
        }
    }
    // The formula bar without a text yet: what is typed next goes there too.
    ui.invoke_focus_formula();
    wait(1);
    ui.invoke_ask_online("https://jadawel.hamzalabs.dev/guide/start-here".into());
    wait(1);
    press(&ui, &[Key::Escape.into()]);
    assert!(ui.get_formula_has_focus());
}

/// The rules are the kit's, and tested there.
#[test]
fn the_arrows_home_and_end_follow_arabic_text_in_a_cell_and_the_formula_bar() {
    i_slint_backend_testing::init_no_event_loop();
    settings::start_in(None, choose(Language::Arabic, Theme::Light));
    let ui = window();
    let write = |text: &str| {
        for letter in text.chars() {
            press(&ui, &[letter.into()]);
        }
    };
    let by_word = if cfg!(target_os = "macos") {
        Key::Alt
    } else {
        Key::Control
    };
    write("بحر");
    assert!(ui.get_inline_edit());
    press(&ui, &[Key::Home.into()]);
    write("م");
    // Over one letter, to the left.
    press(&ui, &[Key::LeftArrow.into()]);
    write("و");
    assert_eq!(ui.get_draft(), "مبوحر");
    ui.invoke_focus_formula();
    press(&ui, &[Key::End.into()]);
    write(" نور");
    // By a word: to where it starts, and then over the word before it.
    press(&ui, &[by_word.into(), Key::RightArrow.into()]);
    write("و");
    press(&ui, &[by_word.into(), Key::RightArrow.into()]);
    press(&ui, &[by_word.into(), Key::RightArrow.into()]);
    press(&ui, &[Key::Shift.into(), Key::LeftArrow.into()]);
    write("ن");
    assert_eq!(ui.get_draft(), "نبوحر ونور");
}

#[test]
fn settings_and_help_leave_a_cell_edit_open() {
    i_slint_backend_testing::init_no_event_loop();
    let folder = Folder::new("edit");
    settings::start_in(
        Some(Store::at(&folder.0)),
        choose(Language::English, Theme::Light),
    );
    let ui = window();
    for (n, c) in ["a", "b"].into_iter().enumerate() {
        press(&ui, &[c.into()]);
        assert_eq!(ui.get_draft().len(), n + 1);
    }
    press(&ui, &[Key::F1.into()]);
    assert!(shows::<HelpWindow>());
    press(&ui, &["c".into()]);
    press(&ui, &[Key::Control.into(), ",".into()]);
    assert!(shows::<SettingsWindow>());
    press(&ui, &["d".into()]);
    // Another app changes everything at once.
    Store::at(&folder.0)
        .change(&Choices {
            dark_page: Some(DarkPage::WarmCharcoal),
            ..choose(Language::Arabic, Theme::Dark)
        })
        .unwrap();
    settings::refresh();
    wait(1);
    assert!(ui.get_ui_rtl() && ui.get_dark_theme());
    assert!(ui.get_inline_edit());
    press(&ui, &["e".into()]);
    assert_eq!(ui.get_draft(), "abcde");
    press(&ui, &[Key::Return.into()]);
    assert!(!ui.get_inline_edit() && ui.get_dirty());
}

/// The window as it looks at 2x. Settings has a height of its own.
fn draw<T: ComponentHandle>(ui: &T, size: Option<(f32, f32)>, file: &Path) {
    let window = ui.window();
    let size = match size {
        Some((width, height)) => LogicalSize::new(width, height),
        None => window.size().to_logical(window.scale_factor()),
    };
    let scale_factor = 2.;
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
    window.set_size(size.to_physical(scale_factor));
    window.dispatch_event(WindowEvent::Resized { size });
    wait(5);
    let shot = window.take_snapshot().unwrap();
    let size = tiny_skia::IntSize::from_wh(shot.width(), shot.height()).unwrap();
    tiny_skia::Pixmap::from_vec(shot.as_bytes().to_vec(), size)
        .unwrap()
        .save_png(file)
        .unwrap();
}

/// `{settings,help,help-online}-{ar,en}-{dark,light}-2x.png`.
#[test]
#[ignore = "writes PNG files; set JADAWEL_SHOTS"]
fn screenshots() {
    let Some(folder) = std::env::var_os("JADAWEL_SHOTS").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&folder).unwrap();
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    settings::start_in(None, choose(Language::English, Theme::Light));
    for (lang, language) in [("ar", Language::Arabic), ("en", Language::English)] {
        for (name, theme) in [("dark", Theme::Dark), ("light", Theme::Light)] {
            settings::change(choose(language, theme));
            let ui = window();
            let file = |what: &str| folder.join(format!("{what}-{lang}-{name}-2x.png"));
            ui.global::<MaktabSettings>().invoke_open();
            let window = settings::window::<SettingsWindow>().unwrap();
            wait(5);
            draw(&window, None, &file("settings"));
            window.hide().unwrap();
            ui.global::<MaktabHelp>()
                .invoke_open("settings-and-themes".into());
            let window = settings::window::<HelpWindow>().unwrap();
            draw(&window, Some((940., 640.)), &file("help"));
            window.global::<MaktabHelp>().invoke_online();
            window.hide().unwrap();
            assert_eq!(ui.get_dialog(), "online", "the question shows");
            draw(&ui, Some((1360., 840.)), &file("help-online"));
            ui.hide().unwrap();
        }
    }
}
