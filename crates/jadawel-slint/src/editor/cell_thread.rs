// SPDX-License-Identifier: MPL-2.0
//! The window for a comment and its replies. Never log what somebody wrote, or who.
use super::bench::say;
use super::*;
use crate::{CellThread, CommentRow};
use jadawel_core::{keep_mentions, CommentMention, CommentPerson};

const CHECK: (&str, &str) = (
    "The conversation did not change. Check the text, your name and the sheet protection.",
    "لم تتغير المحادثة. تحقق من النص واسمك وحماية الورقة.",
);

/// The text in the field as it was last, and who is mentioned in it.
#[derive(Default)]
struct Draft {
    text: String,
    mentions: Vec<CommentMention>,
}

impl Draft {
    /// Follow what somebody typed.
    fn follow(&mut self, text: &str) {
        self.mentions = keep_mentions(&self.text, &self.mentions, text);
        self.text = text.to_owned();
    }

    /// Put the sign and the name of a person behind the text.
    fn mention(&mut self, person: &CommentPerson) {
        if !self.text.is_empty() && !self.text.ends_with(char::is_whitespace) {
            self.text.push(' ');
        }
        let start = self.text.encode_utf16().count();
        self.mentions.push(CommentMention::new(person, start));
        self.text.push('@');
        self.text.push_str(&person.name);
        self.text.push(' ');
    }
}

/// The names of people. Those with one name have what their account is called, or a number.
fn people_names(people: &[CommentPerson]) -> Vec<String> {
    let mut before = std::collections::HashMap::new();
    let names = people.iter().map(|person| {
        let same = people.iter().filter(|other| other.name == person.name);
        let number = before.entry(person.name.as_str()).or_insert(0);
        *number += 1;
        match (same.count(), person.account.is_empty()) {
            (1, _) => person.name.clone(),
            (_, false) => format!(
                "\u{2068}{}\u{2069} · \u{2066}{}\u{2069}",
                person.name, person.account
            ),
            (_, true) => format!("\u{2068}{}\u{2069} ({number})", person.name),
        }
    });
    names.collect()
}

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
    form.set_plain(!thread.is_conversation);
    let people = e.session.workbook().comment_people();
    form.set_people(super::bench::strings(people_names(&people)));
    if form.get_person() >= people.len() as i32 {
        form.set_person(0);
    }
    thread.is_conversation && !thread.posts.is_empty()
}

fn change(
    form: &CellThread,
    e: &mut Editor,
    kind: &str,
    at: usize,
    mentions: &[CommentMention],
) -> Result<()> {
    let (row, col) = e.active();
    let sheet = e.sheet;
    let bad = || invalid("Invalid comment");
    match kind {
        "send" => {
            let text = form.get_draft();
            match usize::try_from(form.get_editing()) {
                Ok(post) => {
                    let cell = (row, col);
                    e.session
                        .edit_comment_post_with(sheet, cell, post, &text, mentions)?;
                }
                Err(_) => {
                    let author = form.get_author();
                    e.session
                        .add_comment_post_with(sheet, (row, col), &author, &text, mentions)?;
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
    let draft: Rc<RefCell<Draft>> = Rc::default();
    let (weak, model, own) = (win.as_weak(), editor.clone(), draft.clone());
    form.on_load(move || {
        let Some(w) = weak.upgrade() else {
            return false;
        };
        let form = w.global::<CellThread>();
        form.set_status("".into());
        form.set_failed(false);
        form.set_draft("".into());
        *own.borrow_mut() = Draft::default();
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
        let mut draft = draft.borrow_mut();
        draft.follow(&form.get_draft());
        if kind == "typed" {
            return true;
        }
        form.set_status("".into());
        form.set_failed(false);
        match kind.as_str() {
            // A simple note keeps its text alone.
            "mention" if form.get_plain() && form.get_editing() == 0 => return false,
            "mention" => {
                let people = model.borrow().session.workbook().comment_people();
                let Some(person) = usize::try_from(at).ok().and_then(|at| people.get(at)) else {
                    return false;
                };
                draft.mention(person);
                form.set_draft(draft.text.as_str().into());
                return true;
            }
            "edit" => {
                let e = model.borrow();
                let (row, col) = e.active();
                let thread = e.session.workbook().comment_thread(e.sheet, row, col);
                let Some(post) = thread.posts.into_iter().nth(at.max(0) as usize) else {
                    return false;
                };
                form.set_draft(post.text.as_str().into());
                *draft = Draft {
                    text: post.text,
                    mentions: post.mentions,
                };
                form.set_editing(at);
                return true;
            }
            "stop" => {
                form.set_draft("".into());
                *draft = Draft::default();
                form.set_editing(-1);
                return true;
            }
            _ => {}
        }
        let mut e = model.borrow_mut();
        let before = e.place();
        let at = at.max(0) as usize;
        let result = change(&form, &mut e, kind.as_str(), at, &draft.mentions);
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
            *draft = Draft::default();
        }
        show(&form, &e);
        e.show_done(&w);
        e.remember_place(before);
        true
    });
}
