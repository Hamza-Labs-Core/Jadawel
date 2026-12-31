// SPDX-License-Identifier: MPL-2.0
//! The window for a comment and its replies. Never log what somebody wrote, or who.
use super::bench::say;
use super::*;
use crate::{CellThread, CommentRow};

const CHECK: (&str, &str) = (
    "The conversation did not change. Check the text, your name and the sheet protection.",
    "لم تتغير المحادثة. تحقق من النص واسمك وحماية الورقة.",
);

/// `2026-12-31T10:05:00.00` for people.
fn moment(time: &str) -> String {
    let time: String = time.chars().take(16).collect();
    time.replace('T', " ")
}

fn show(form: &CellThread, e: &Editor) -> bool {
    let (row, col) = e.active();
    let thread = e.session.workbook().comment_thread(e.sheet, row, col);
    let posts = thread.posts.iter().map(|post| {
        let mut about = format!("\u{2068}{}\u{2069}", post.author);
        if !post.time.is_empty() {
            about.push_str(&format!(" · \u{2066}{}\u{2069}", moment(&post.time)));
        }
        CommentRow {
            about: about.into(),
            text: post.text.as_str().into(),
        }
    });
    let posts: Vec<CommentRow> = posts.collect();
    form.set_posts(ModelRc::from(Rc::new(VecModel::from(posts))));
    form.set_resolved(thread.is_resolved());
    thread.is_conversation && !thread.posts.is_empty()
}

fn change(form: &CellThread, e: &mut Editor, kind: &str, at: usize) -> Result<()> {
    let (row, col) = e.active();
    let sheet = e.sheet;
    let bad = || invalid("Invalid comment");
    match kind {
        "send" => {
            let text = form.get_draft();
            match usize::try_from(form.get_editing()) {
                Ok(post) => e.session.edit_comment_post(sheet, row, col, post, &text)?,
                Err(_) => {
                    let author = form.get_author();
                    e.session
                        .add_comment_post(sheet, row, col, &author, &text)?;
                }
            }
        }
        "delete" => e.session.delete_comment_post(sheet, row, col, at)?,
        "resolve" => e
            .session
            .resolve_comment(sheet, row, col, !form.get_resolved())?,
        "remove" => e.session.set_comment(sheet, row, col, None)?,
        _ => return Err(bad()),
    }
    Ok(())
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let form = win.global::<CellThread>();
    let (weak, model) = (win.as_weak(), editor.clone());
    form.on_load(move || {
        let Some(w) = weak.upgrade() else {
            return false;
        };
        let form = w.global::<CellThread>();
        form.set_status("".into());
        form.set_failed(false);
        form.set_draft("".into());
        form.set_editing(-1);
        if form.get_author().is_empty() {
            let name = match w.get_ui_rtl() {
                true => "مستخدم جداول",
                false => "Jadawel user",
            };
            form.set_author(name.into());
        }
        show(&form, &model.borrow())
    });
    let (weak, model) = (win.as_weak(), editor.clone());
    form.on_run(move |kind, at| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        if w.get_read_only() {
            return false;
        }
        let form = w.global::<CellThread>();
        form.set_status("".into());
        form.set_failed(false);
        match kind.as_str() {
            "edit" => {
                let Some(post) = form.get_posts().row_data(at.max(0) as usize) else {
                    return false;
                };
                form.set_draft(post.text);
                form.set_editing(at);
                return true;
            }
            "stop" => {
                form.set_draft("".into());
                form.set_editing(-1);
                return true;
            }
            _ => {}
        }
        let mut e = model.borrow_mut();
        let before = e.place();
        let result = change(&form, &mut e, kind.as_str(), at.max(0) as usize);
        if let Err(error) = &result {
            form.set_failed(true);
            form.set_status(say(error, w.get_ui_rtl(), CHECK).into());
            return false;
        }
        if kind != "resolve" {
            form.set_editing(-1);
        }
        if kind == "send" {
            form.set_draft("".into());
        }
        show(&form, &e);
        e.show_done(&w);
        e.remember_place(before);
        true
    });
}
