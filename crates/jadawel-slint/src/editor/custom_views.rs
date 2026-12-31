// SPDX-License-Identifier: MPL-2.0
//! The window with the named views of the workbook, and with those of the open sheet.
use super::bench::{say, strings};
use super::*;
use crate::CustomViews;
use jadawel_core::edit::{SortLevel, SortOn};
use jadawel_core::{NamedSheetView, SheetSort};

const CHECK: (&str, &str) = (
    "The views did not change. Check the name and the protection of the workbook.",
    "لم تتغير طرق العرض. تحقق من الاسم وحماية المصنف.",
);

const SHEET_CHECK: (&str, &str) = (
    "The sheet did not change. Check the name, the protection of the sheet and its tables.",
    "لم تتغير الورقة. تحقق من الاسم وحماية الورقة وجداولها.",
);

fn is_sheet(form: &CustomViews) -> bool {
    form.get_scope() == 1
}

/// What a view of a sheet has, in a few words.
fn about(view: &NamedSheetView, ar: bool) -> String {
    if !view.is_understood() {
        return match ar {
            true => "فيها إعدادات يحتفظ بها جداول ولا يستطيع إظهارها.",
            false => "It has settings that Jadawel keeps but cannot show.",
        }
        .to_owned();
    }
    let mut parts = Vec::new();
    if let Some((column, descending)) = view.sorted_by().first() {
        let column = jadawel_core::model::col_index_to_name(*column);
        parts.push(match (ar, *descending) {
            (true, false) => format!("فرز تصاعدي بالعمود \u{2066}{column}\u{2069}"),
            (true, true) => format!("فرز تنازلي بالعمود \u{2066}{column}\u{2069}"),
            (false, false) => format!("sorted by column {column}, smallest first"),
            (false, true) => format!("sorted by column {column}, largest first"),
        });
    }
    let more = [
        (view.has_filter(), "a filter", "تصفية"),
        (
            view.has_hidden_lines(),
            "hidden rows or columns",
            "صفوف أو أعمدة مخفية",
        ),
    ];
    let more = more.into_iter().filter(|own| own.0);
    parts.extend(more.map(|own| (if ar { own.2 } else { own.1 }).to_owned()));
    match (parts.is_empty(), ar) {
        (true, true) => "كل الصفوف والأعمدة دون فرز أو تصفية.".to_owned(),
        (true, false) => "All rows and columns, not sorted and not filtered.".to_owned(),
        (false, true) => format!("فيها: {}.", parts.join("، ")),
        (false, false) => format!("It has: {}.", parts.join(", ")),
    }
}

fn show_sheet(form: &CustomViews, e: &Editor, at: Option<usize>, ar: bool) {
    let views = e.current().named_views();
    form.set_names(strings(views.iter().map(|view| view.name.as_str())));
    let own = at.and_then(|at| Some((at, views.get(at)?)));
    form.set_current(own.map_or(-1, |(at, _)| at as i32));
    form.set_name(own.map_or("", |(_, view)| view.name.as_str()).into());
    form.set_about(
        own.map_or_else(String::new, |(_, view)| about(view, ar))
            .into(),
    );
    let column = jadawel_core::model::col_index_to_name(e.active().1);
    form.set_sorts(strings(match ar {
        true => [
            "كما هي الآن".to_owned(),
            format!("تصاعدي بالعمود \u{2066}{column}\u{2069}"),
            format!("تنازلي بالعمود \u{2066}{column}\u{2069}"),
        ],
        false => [
            "As it is now".to_owned(),
            format!("By column {column}, smallest first"),
            format!("By column {column}, largest first"),
        ],
    }));
    form.set_sort(0);
}

/// Show the views, with this one chosen.
fn show(form: &CustomViews, e: &Editor, at: Option<usize>, ar: bool) {
    if is_sheet(form) {
        return show_sheet(form, e, at, ar);
    }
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

/// The order that a view of the sheet gets. `None` for the one that the sheet has.
fn sort(form: &CustomViews, e: &Editor) -> Result<Option<SheetSort>> {
    let descending = match form.get_sort() {
        1 => false,
        2 => true,
        _ => return Ok(None),
    };
    let bad = || invalid("Select a header and data rows.");
    let mut range = e.filter_range()?;
    let key = e.active().1;
    if range.start_row >= range.end_row || !(range.start_col..=range.end_col).contains(&key) {
        return Err(bad());
    }
    // The titles stay on top.
    range.start_row += 1;
    Ok(Some(SheetSort {
        range,
        case_sensitive: false,
        levels: vec![SortLevel {
            key,
            descending,
            on: SortOn::Values,
        }],
    }))
}

/// The same as `run` for the views of the open sheet.
fn run_sheet(form: &CustomViews, e: &mut Editor, kind: &str, at: usize) -> Result<Option<usize>> {
    let bad = || invalid("Invalid view");
    let current = usize::try_from(form.get_current()).ok();
    let sheet = e.sheet;
    match kind {
        "choose" => Ok(Some(at)),
        "show" => {
            e.session
                .apply_sheet_view(sheet, current.ok_or_else(bad)?)?;
            Ok(None)
        }
        "save" | "update" => {
            let name = match kind {
                "save" => form.get_name().to_string(),
                _ => {
                    let own = current.and_then(|at| e.current().named_views().get(at));
                    own.ok_or_else(bad)?.name.clone()
                }
            };
            let sort = sort(form, e)?;
            Ok(Some(e.session.save_sheet_view(sheet, &name, sort)?))
        }
        "remove" => {
            let at = current.ok_or_else(bad)?;
            e.session.delete_sheet_view(sheet, at)?;
            Ok(Some(at.saturating_sub(1)))
        }
        _ => Err(bad()),
    }
}

/// Do it, and say which view is chosen after that. `None` closes the window.
fn run(form: &CustomViews, e: &mut Editor, kind: &str, at: usize) -> Result<Option<usize>> {
    if kind == "scope" {
        form.set_scope(i32::from(at == 1));
        return Ok(Some(0));
    }
    if is_sheet(form) {
        return run_sheet(form, e, kind, at);
    }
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
            show(&form, &model.borrow(), Some(0), w.get_ui_rtl());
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
                if kind != "choose" && kind != "scope" {
                    e.show_done(&w);
                    e.remember_place(before);
                }
                if let Some(chosen) = chosen {
                    show(&form, &e, Some(chosen), ar);
                }
                let sheet = is_sheet(&form);
                let status = match (kind.as_str(), ar) {
                    ("save" | "update", true) => "حُفظت طريقة العرض.",
                    ("save" | "update", false) => "The view is saved.",
                    ("remove", true) if sheet => "حُذفت طريقة العرض. لم تتغير الورقة.",
                    ("remove", false) if sheet => "The view is deleted. The sheet did not change.",
                    ("remove", true) => "حُذفت طريقة العرض. لم تتغير الأوراق.",
                    ("remove", false) => "The view is deleted. The sheets did not change.",
                    _ => "",
                };
                form.set_status(status.into());
                true
            }
            Err(error) => {
                form.set_failed(true);
                let check = if is_sheet(&form) { SHEET_CHECK } else { CHECK };
                form.set_status(say(&error, ar, check).into());
                false
            }
        }
    });
}
