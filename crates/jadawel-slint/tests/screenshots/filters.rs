// SPDX-License-Identifier: MPL-2.0
//! The parts of the filter dialog, over a list of orders.
use std::path::Path;

use jadawel_core::model::Color;
use jadawel_core::{EditSession, StylePatch};
use jadawel_slint::{bind_editor, FilterForm, JadawelEditor};
use slint::platform::Key;
use slint::{ComponentHandle, LogicalSize, SharedString};

const FILTER: i32 = 34;

fn orders(rtl: bool) -> EditSession {
    let (titles, cities) = match rtl {
        true => (
            ["التاريخ", "المدينة", "المبلغ"],
            ["الرياض", "القاهرة", "عمّان"],
        ),
        false => (["Date", "City", "Amount"], ["Riyadh", "Cairo", "Amman"]),
    };
    let mut s = EditSession::new_blank(rtl);
    for (col, title) in (0..).zip(titles) {
        s.set_cell_input(0, 0, col, title).unwrap();
    }
    for row in 1..=16_u32 {
        // From November 2025 to December 2026.
        let day = 45_971 + row * 24;
        let city = cities[row as usize % 3];
        let amount = 350 + row * 317 % 2_400;
        for (col, text) in [day.to_string(), city.into(), amount.to_string()]
            .iter()
            .enumerate()
        {
            s.set_cell_input(0, row, col as u32, text).unwrap();
        }
    }
    let format = StylePatch {
        num_fmt_code: Some(Some("yyyy-mm-dd".into())),
        ..Default::default()
    };
    s.set_range_style(0, 1, 0, 16, 0, &format).unwrap();
    let colors = [
        (2, (254, 226, 226)),
        (5, (220, 252, 231)),
        (9, (254, 243, 199)),
    ];
    for (row, (r, g, b)) in colors {
        let fill = StylePatch {
            fill_color: Some(Some(Color::rgb(r, g, b))),
            ..Default::default()
        };
        s.set_range_style(0, row, 2, row + 1, 2, &fill).unwrap();
    }
    s
}

pub fn capture(folder: &Path) {
    for (name, rtl, dark) in [("en-light", false, false), ("ar-dark", true, true)] {
        let editor = JadawelEditor::new().unwrap();
        bind_editor(&editor, orders(rtl), None).unwrap();
        editor
            .window()
            .set_size(LogicalSize::new(super::WIDTH, super::HEIGHT));
        editor.show().unwrap();
        editor.set_ui_rtl(rtl);
        editor.set_dark_theme(dark);
        editor.invoke_focus_grid();
        let press = |key: Key| {
            let text = SharedString::from(key);
            let window = editor.window();
            window.dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
            window.dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
        };
        let shoot = |part: &str| {
            assert_eq!(editor.get_dialog(), "filter", "{}", editor.get_message());
            super::save(&editor, &folder.join(format!("filter-{name}-{part}.png")));
        };
        let form = editor.global::<FilterForm>();

        // Open the second year and its first month.
        editor.invoke_run_command(FILTER);
        let inside = if rtl { Key::LeftArrow } else { Key::RightArrow };
        press(Key::DownArrow);
        press(inside);
        press(inside);
        press(inside);
        shoot("dates");
        editor.invoke_dismiss();

        assert!(editor.invoke_navigate(0, 2, false));
        editor.invoke_run_command(FILTER);
        form.set_part(1);
        form.set_test_one(3);
        form.set_value_one("1000".into());
        form.set_join(1);
        form.set_test_two(4);
        form.set_value_two("2000".into());
        shoot("conditions");
        form.invoke_find_colors();
        form.set_part(4);
        shoot("color");
        editor.invoke_dismiss();
        editor.hide().unwrap();
    }
}
