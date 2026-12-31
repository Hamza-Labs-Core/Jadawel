// SPDX-License-Identifier: MPL-2.0
//! The window with the named views of the workbook.
use super::bench::{say, strings};
use super::*;
use crate::CustomViews;

const CHECK: (&str, &str) = (
    "The views did not change. Check the name and the protection of the workbook.",
    "لم تتغير طرق العرض. تحقق من الاسم وحماية المصنف.",
);

/// Show the views, with this one chosen.
fn show(form: &CustomViews, e: &Editor, at: Option<usize>) {
    let views = e.session.workbook().custom_views();
    form.set_names(strings(views.iter().map(|view| view.name.as_str())));
    let own = at.and_then(|at| Some((at, views.get(at)?)));
    form.set_current(own.map_or(-1, |(at, _)| at as i32));
    match own {
        Some((_, view)) => {
            form.set_name(view.name.as_str().into());
            form.set_print_settings(view.has_print_settings());
            form.set_hidden_lines(view.has_hidden_lines());
        }
        None => {
            form.set_name("".into());
            form.set_print_settings(true);
            form.set_hidden_lines(true);
        }
    }
}

/// Do it, and say which view is chosen after that. `None` closes the window.
fn run(form: &CustomViews, e: &mut Editor, kind: &str, at: usize) -> Result<Option<usize>> {
    let bad = || invalid("Invalid view");
    let current = usize::try_from(form.get_current()).ok();
    match kind {
        "choose" => Ok(Some(at)),
        "show" => {
            let view = e.session.apply_custom_view(current.ok_or_else(bad)?)?;
            e.open_sheet(view.sheet);
            e.apply_opening_view();
            if let Some(percent) = view.zoom {
                e.viewport.zoom = (f32::from(percent) / 100.).clamp(0.5, 2.);
            }
            Ok(None)
        }
        "save" | "update" => {
            let name = match kind {
                "save" => form.get_name().to_string(),
                _ => {
                    let views = e.session.workbook().custom_views();
                    let own = current.and_then(|at| views.get(at));
                    own.ok_or_else(bad)?.name.clone()
                }
            };
            let zoom = (e.viewport.zoom * 100.).round() as u16;
            let (print, lines) = (form.get_print_settings(), form.get_hidden_lines());
            let sheet = e.sheet;
            let saved = e
                .session
                .save_custom_view(&name, sheet, zoom, print, lines)?;
            Ok(Some(saved))
        }
        "remove" => {
            let at = current.ok_or_else(bad)?;
            e.session.delete_custom_view(at)?;
            Ok(Some(at.saturating_sub(1)))
        }
        _ => Err(bad()),
    }
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let form = win.global::<CustomViews>();
    let (weak, model) = (win.as_weak(), editor.clone());
    form.on_load(move || {
        if let Some(w) = weak.upgrade() {
            let form = w.global::<CustomViews>();
            form.set_status("".into());
            form.set_failed(false);
            show(&form, &model.borrow(), Some(0));
        }
    });
    let (weak, model) = (win.as_weak(), editor.clone());
    form.on_run(move |kind, at| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let ar = w.get_ui_rtl();
        let form = w.global::<CustomViews>();
        form.set_status("".into());
        form.set_failed(false);
        let mut e = model.borrow_mut();
        let before = e.place();
        match run(&form, &mut e, kind.as_str(), at.max(0) as usize) {
            Ok(chosen) => {
                if kind != "choose" {
                    e.show_done(&w);
                    e.remember_place(before);
                }
                if let Some(chosen) = chosen {
                    show(&form, &e, Some(chosen));
                }
                let status = match (kind.as_str(), ar) {
                    ("save" | "update", true) => "حُفظت طريقة العرض.",
                    ("save" | "update", false) => "The view is saved.",
                    ("remove", true) => "حُذفت طريقة العرض. لم تتغير الأوراق.",
                    ("remove", false) => "The view is deleted. The sheets did not change.",
                    _ => "",
                };
                form.set_status(status.into());
                true
            }
            Err(error) => {
                form.set_failed(true);
                form.set_status(say(&error, ar, CHECK).into());
                false
            }
        }
    });
}
