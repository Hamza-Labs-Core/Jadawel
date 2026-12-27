// SPDX-License-Identifier: MPL-2.0
//! The dialog edits a copy until Apply. Section switches never touch the workbook.
use super::*;
use crate::PageForm;
use jadawel_core::page_setup::{area_text, PageSettings};
use maktab_kit::files::{self, Answer, Ask};

fn sections(markup: &str) -> [String; 3] {
    let mut out: [String; 3] = Default::default();
    let mut side = 1;
    let mut chars = markup.chars();
    while let Some(c) = chars.next() {
        if c == '&' {
            match chars.next() {
                Some('L') => side = 0,
                Some('C') => side = 1,
                Some('R') => side = 2,
                Some(code) => {
                    out[side].push('&');
                    out[side].push(code);
                    if code == '"' {
                        for ch in chars.by_ref() {
                            out[side].push(ch);
                            if ch == '"' {
                                break;
                            }
                        }
                    }
                }
                None => out[side].push('&'),
            }
        } else {
            out[side].push(c);
        }
    }
    out
}

fn display(f: &PageForm, p: &PageSettings, index: usize) {
    f.set_variant(index as i32);
    let [l, c, r] = sections(&p.texts[index * 2]);
    f.set_hl(l.into());
    f.set_hc(c.into());
    f.set_hr(r.into());
    let [l, c, r] = sections(&p.texts[index * 2 + 1]);
    f.set_fl(l.into());
    f.set_fc(c.into());
    f.set_fr(r.into());
}

fn capture(f: &PageForm, p: &mut PageSettings) {
    let start = f.get_variant() as usize * 2;
    for (old, parts) in p.texts[start..].iter_mut().zip([
        [f.get_hl(), f.get_hc(), f.get_hr()],
        [f.get_fl(), f.get_fc(), f.get_fr()],
    ]) {
        let values = parts.map(|s| s.to_string());
        if sections(old) != values {
            *old = ["&L", "&C", "&R"]
                .into_iter()
                .zip(values)
                .filter(|(_, v)| !v.is_empty())
                .map(|(k, v)| format!("{k}{v}"))
                .collect();
        }
    }
}

// Numeric inputs and A1 references accept the digits on either keyboard.
fn decimal(text: &str) -> String {
    text.trim()
        .chars()
        .map(|c| match c {
            '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
            '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8),
            '،' => ',',
            _ => c,
        })
        .collect()
}

fn read(f: &PageForm, p: &mut PageSettings) -> Option<()> {
    capture(f, p);
    p.paper_code = f.get_paper() as u32;
    p.landscape = f.get_landscape();
    p.fit = if f.get_fit() {
        Some((
            decimal(&f.get_wide()).parse().ok()?,
            decimal(&f.get_tall()).parse().ok()?,
        ))
    } else {
        p.scale = decimal(&f.get_percent()).parse().ok()?;
        None
    };
    for (m, v) in p.margins.iter_mut().zip([
        f.get_top(),
        f.get_right(),
        f.get_bottom(),
        f.get_left(),
        f.get_header(),
        f.get_footer(),
    ]) {
        *m = decimal(&v).replace(['٫', ','], ".").parse().ok()?;
    }
    p.centered = f.get_centered();
    p.centered_down = f.get_vertical();
    p.gridlines = f.get_gridlines();
    p.headings = f.get_headings();
    p.across_first = f.get_across();
    p.different_even = f.get_even();
    p.different_first = f.get_first();
    p.eastern = f.get_eastern();
    if p.area != f.get_area().as_str() {
        p.area = decimal(&f.get_area());
    }
    p.rows = decimal(&f.get_rows());
    p.columns = f.get_columns().to_string();
    Some(())
}

fn toggle(ids: &mut Vec<u32>, id: u32, on: bool) {
    match (ids.binary_search(&id), on) {
        (Ok(at), false) => {
            ids.remove(at);
        }
        (Err(at), true) if id > 0 => ids.insert(at, id),
        _ => {}
    }
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let form = win.global::<PageForm>();
    let draft = Rc::new(RefCell::new(editor.borrow().current().page_settings()));
    let model = editor.clone();
    let weak = win.as_weak();
    let data = draft.clone();
    form.on_open(move || {
        let Some(w) = weak.upgrade() else { return };
        let e = model.borrow();
        let f = w.global::<PageForm>();
        let p = e.current().page_settings();
        f.set_error("".into());
        f.set_paper(p.paper_code as i32);
        f.set_landscape(p.landscape);
        f.set_fit(p.fit.is_some());
        let (wide, tall) = p.fit.unwrap_or((1, 1));
        f.set_wide(wide.to_string().into());
        f.set_tall(tall.to_string().into());
        f.set_percent(p.scale.to_string().into());
        let [t, r, b, l, h, foot] = p.margins.map(|m| m.to_string().into());
        f.set_top(t);
        f.set_right(r);
        f.set_bottom(b);
        f.set_left(l);
        f.set_header(h);
        f.set_footer(foot);
        f.set_centered(p.centered);
        f.set_vertical(p.centered_down);
        f.set_gridlines(p.gridlines);
        f.set_headings(p.headings);
        f.set_across(p.across_first);
        f.set_first(p.different_first);
        f.set_even(p.different_even);
        f.set_eastern(p.eastern);
        f.set_area(p.area.as_str().into());
        f.set_rows(p.rows.as_str().into());
        f.set_columns(p.columns.as_str().into());
        f.set_selection(area_text(&e.printed_areas()).into());
        let (row, col) = e.active();
        f.set_row((row + 1) as i32);
        f.set_column(jadawel_core::model::col_index_to_name(col).into());
        f.set_horizontal_break(p.row_breaks.contains(&row));
        f.set_vertical_break(p.col_breaks.contains(&col));
        display(&f, &p, 0);
        *data.borrow_mut() = p;
    });
    let weak = win.as_weak();
    let data = draft.clone();
    form.on_switch_variant(move |i| {
        let Some(w) = weak.upgrade() else { return };
        if !(0..3).contains(&i) {
            return;
        }
        let f = w.global::<PageForm>();
        let mut p = data.borrow_mut();
        capture(&f, &mut p);
        display(&f, &p, i as usize);
    });
    let weak = win.as_weak();
    let data = draft.clone();
    form.on_picture(move |slot| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return;
        };
        if !(0..6).contains(&slot) {
            return;
        }
        let ar = w.get_ui_rtl();
        let title = if ar {
            "إدراج صورة"
        } else {
            "Insert picture"
        };
        let ask = Ask {
            title: title.into(),
            kinds: vec![("PNG".into(), vec!["png".into()])],
            folder: None,
            many: false,
        };
        let weak = w.as_weak();
        let data = data.clone();
        files::open(w.window(), ask, move |answer| {
            let Some(w) = weak.upgrade().filter(|w| w.get_dialog() == "page") else {
                return;
            };
            let f = w.global::<PageForm>();
            let path = match answer {
                Answer::Cancelled => return,
                Answer::Files(paths) => paths.into_iter().next(),
                Answer::Unavailable => None,
            };
            let mut p = data.borrow_mut();
            let variant = f.get_variant() as usize;
            let loaded = path.and_then(|path| {
                use std::io::Read;
                let mut bytes = Vec::new();
                std::fs::File::open(path)
                    .ok()?
                    .take(4 * 1024 * 1024 + 1)
                    .read_to_end(&mut bytes)
                    .ok()?;
                p.set_png(variant, slot as usize, bytes)
            });
            if loaded.is_none() {
                f.set_error(
                    if ar {
                        "اختر صورة PNG لا تتجاوز ٤ ميغابايت."
                    } else {
                        "Choose a PNG of up to 4 MiB."
                    }
                    .into(),
                );
                return;
            }
            capture(&f, &mut p);
            let text = &mut p.texts[variant * 2 + slot as usize / 3];
            let side = slot as usize % 3;
            if !sections(text)[side].replace("&&", "").contains("&G") {
                text.push_str(["&L&G", "&C&G", "&R&G"][side]);
            }
            display(&f, &p, variant);
            f.set_error(
                if ar {
                    "أُدرجت الصورة."
                } else {
                    "Picture inserted."
                }
                .into(),
            );
        });
    });
    let weak = win.as_weak();
    let model = editor.clone();
    form.on_apply(move || {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let f = w.global::<PageForm>();
        if w.get_dialog() != "page" || w.get_read_only() {
            return false;
        }
        let mut p = draft.borrow_mut();
        let mut e = model.borrow_mut();
        let (row, col) = e.active();
        toggle(&mut p.row_breaks, row, f.get_horizontal_break());
        toggle(&mut p.col_breaks, col, f.get_vertical_break());
        let index = e.sheet;
        if read(&f, &mut p).is_none() || e.session.set_page_settings(index, &p).is_err() {
            f.set_error(
                if w.get_ui_rtl() {
                    "تحقق من الهوامش والمقياس والنطاقات وطول النص (٢٥٥ حرفًا)."
                } else {
                    "Check margins, scale, ranges and the 255-character header/footer limit."
                }
                .into(),
            );
            return false;
        }
        e.finish(&w, Ok(()));
        w.set_notice(
            if w.get_ui_rtl() {
                "تم تطبيق إعداد الصفحة."
            } else {
                "Page setup applied."
            }
            .into(),
        );
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arabic_ranges() {
        assert_eq!(decimal(" A١:B٢،C۳ "), "A1:B2,C3");
    }

    #[test]
    fn section_codes_respect_escapes_and_fonts() {
        assert_eq!(
            sections(r#"middle&L&&R&R&"A&L,Bold"&G"#),
            ["&&R", "middle", r#"&"A&L,Bold"&G"#]
        );
    }
}
