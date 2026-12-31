// SPDX-License-Identifier: MPL-2.0
//! The window with the script of a query. It reads the file that somebody names and the
//! tables of the workbook, never anything else.
use super::bench::strings;
use super::*;
use crate::QueryStudio;
use jadawel_core::edit::queries::{Import, JoinKind, QueryScript, Transform};

const CHECK: (&str, &str) = (
    "The script did not work. Check the source, the names of the columns and each step. No data changed.",
    "لم ينجح تنفيذ الخطوات. تحقق من المصدر وأسماء الأعمدة وكل خطوة. لم تتغير البيانات.",
);
const SOURCE: (&str, &str) = (
    "Could not read the source. Write the full path of a file, or table: and the name of a table.",
    "تعذرت قراءة المصدر. اكتب المسار الكامل للملف، أو اكتب table: ثم اسم الجدول.",
);
const JOIN: (&str, &str) = (
    "Could not add the step. Check the other table and the names of the matching columns.",
    "تعذرت إضافة الخطوة. تحقق من الجدول الآخر وأسماء أعمدة المطابقة.",
);

fn bad() -> JadawelError {
    invalid("Invalid query script")
}

/// The sheets that show a query.
fn sheets(e: &Editor) -> Vec<usize> {
    let sheets = e.session.workbook().sheets.iter().enumerate();
    let own = sheets.filter(|(_, sheet)| sheet.query().is_some());
    own.map(|(index, _)| index).collect()
}

/// The sheet of the query that is chosen. The first row is for a new one.
fn chosen(form: &QueryStudio, e: &Editor) -> Option<usize> {
    let at = usize::try_from(form.get_current()).ok()?.checked_sub(1)?;
    sheets(e).get(at).copied()
}

/// What the chosen query can be joined with. A query does not read itself.
fn sources(form: &QueryStudio, e: &Editor) -> Vec<String> {
    let book = e.session.workbook();
    let own = chosen(form, e).map(|index| format!("query:{}", book.sheets[index].name));
    let all = book.query_sources().into_iter();
    all.filter(|source| Some(source) != own.as_ref()).collect()
}

fn show(form: &QueryStudio, e: &Editor, at: usize, ar: bool) {
    let book = e.session.workbook();
    let own = sheets(e);
    let at = if at > own.len() { 0 } else { at };
    let new = if ar {
        "استعلام جديد"
    } else {
        "New query"
    };
    let names = own.iter().map(|index| book.sheets[*index].name.as_str());
    form.set_queries(strings(std::iter::once(new).chain(names)));
    form.set_current(at as i32);
    let index = at.checked_sub(1).and_then(|at| own.get(at));
    let query = index.and_then(|index| Some((*index, book.sheets[*index].query()?)));
    match query {
        Some((index, query)) => {
            let script = book.sheets[index].script();
            let script = script.unwrap_or_else(|| QueryScript::of(&query));
            form.set_script(script.into());
            form.set_source(query.path.into());
            form.set_selector(query.selector.into());
        }
        None => {
            form.set_script("".into());
            form.set_source("".into());
            form.set_selector("".into());
        }
    }
    let tables = sources(form, e).into_iter().map(|source| {
        let (kind, name) = source.split_once(':').unwrap_or(("", source.as_str()));
        let kind = match (kind, ar) {
            ("query", true) => "استعلام",
            ("query", false) => "Query",
            (_, true) => "جدول",
            (_, false) => "Table",
        };
        format!("{kind} · \u{2068}{name}\u{2069}")
    });
    form.set_tables(strings(tables));
    form.set_table(0);
}

/// Read the source of a script and do its steps.
fn build(e: &Editor, script: &QueryScript) -> Result<Import> {
    let book = e.session.workbook();
    super::queries::load(book, &script.path, &script.selector, None)?
        .transform_in(book, script.steps.clone())
}

fn words(text: &str) -> Vec<String> {
    let words = text.split([',', '،']).map(str::trim);
    words
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The step that joins the chosen table with rows that have these columns.
fn merge(form: &QueryStudio, e: &Editor, source: String, own: &[String]) -> Result<Transform> {
    let is = |a: &str, b: &str| a.trim().to_lowercase() == b.trim().to_lowercase();
    let other = Import::from_workbook(e.session.workbook(), &source)?.headings();
    let left = words(&form.get_left_keys());
    let mut right = words(&form.get_right_keys());
    if right.is_empty() {
        right.clone_from(&left);
    }
    if left.is_empty() || left.len() != right.len() {
        return Err(bad());
    }
    let mut columns = words(&form.get_columns());
    if columns.is_empty() {
        let extra = other.iter();
        let extra = extra.filter(|name| !right.iter().any(|key| is(key, name)));
        columns = extra.cloned().collect();
    }
    let mut taken = own.to_vec();
    for column in &columns {
        let mut name = column.clone();
        let mut number = 2;
        while taken.iter().any(|own| is(own, &name)) {
            name = format!("{column} ({number})");
            number += 1;
        }
        taken.push(name);
    }
    let kind = usize::try_from(form.get_join()).ok();
    let kind = kind.and_then(|at| JoinKind::ALL.get(at)).ok_or_else(bad)?;
    Ok(Transform::Merge {
        source,
        kind: *kind,
        left,
        right,
        columns,
        names: taken.split_off(own.len()),
    })
}

/// Do it, and say what there is to say.
fn run(form: &QueryStudio, e: &mut Editor, kind: &str, ar: bool) -> Result<String> {
    let text = form.get_script().to_string();
    match kind {
        "start" => {
            let path = form.get_source().trim().to_owned();
            let selector = form.get_selector().trim().to_owned();
            let data = super::queries::load(e.session.workbook(), &path, &selector, None)?;
            let selector = data.selector().to_owned();
            let columns = data.headings().join(if ar { "، " } else { ", " });
            form.set_selector(selector.as_str().into());
            let steps = Vec::new();
            let script = QueryScript {
                path,
                selector,
                steps,
            };
            form.set_script(script.write().into());
            Ok(match ar {
                true => format!("الأعمدة: \u{2068}{columns}\u{2069}"),
                false => format!("Columns: \u{2068}{columns}\u{2069}"),
            })
        }
        "merge" | "append" => {
            let mut script = QueryScript::parse(&text)?;
            let was_plain = script.write().trim() == text.trim();
            let at = usize::try_from(form.get_table()).ok();
            let source = at.and_then(|at| sources(form, e).into_iter().nth(at));
            let source = source.ok_or_else(bad)?;
            script.steps.push(if kind == "merge" {
                let before = build(e, &script)?.headings();
                merge(form, e, source, &before)?
            } else {
                let sources = vec![source];
                Transform::Append { sources }
            });
            let data = build(e, &script)?;
            form.set_script(script.write().into());
            Ok(match (was_plain, ar) {
                (true, _) => size(&data, ar),
                (false, true) => format!("{} أُعيدت كتابة الخطوات دون ملاحظاتك.", size(&data, ar)),
                (false, false) => format!(
                    "{} The steps were written anew, without your remarks.",
                    size(&data, ar)
                ),
            })
        }
        "check" => Ok(size(&build(e, &QueryScript::parse(&text)?)?, ar)),
        "apply" => {
            let script = QueryScript::parse(&text)?;
            let data = build(e, &script)?.with_script(text);
            match chosen(form, e) {
                Some(index) => {
                    e.session.change_query(index, data)?;
                    if index != e.sheet {
                        e.open_sheet(index);
                    }
                }
                None => {
                    let index = e.session.import_data(data, ar)?;
                    e.open_sheet(index);
                }
            }
            Ok(String::new())
        }
        _ => Err(bad()),
    }
}

fn size(data: &Import, ar: bool) -> String {
    let (rows, columns) = (data.row_count(), data.headings().len());
    match ar {
        true => format!("الناتج: الصفوف {rows}، الأعمدة {columns}."),
        false => format!("Result: {rows} rows, {columns} columns."),
    }
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let form = win.global::<QueryStudio>();
    let (weak, model) = (win.as_weak(), editor.clone());
    form.on_load(move || {
        let Some(w) = weak.upgrade() else { return };
        let form = w.global::<QueryStudio>();
        let ar = w.get_ui_rtl();
        form.set_status("".into());
        form.set_failed(false);
        let joins = JoinKind::ALL.into_iter().map(|kind| match (kind, ar) {
            (JoinKind::LeftOuter, true) => "كل صفوف هذا الجدول",
            (JoinKind::LeftOuter, false) => "All rows of this one",
            (JoinKind::RightOuter, true) => "كل صفوف الجدول الآخر",
            (JoinKind::RightOuter, false) => "All rows of the other",
            (JoinKind::FullOuter, true) => "كل صفوف الجدولين",
            (JoinKind::FullOuter, false) => "All rows of both",
            (JoinKind::Inner, true) => "الصفوف المتطابقة فقط",
            (JoinKind::Inner, false) => "Only matching rows",
            (JoinKind::LeftAnti, true) => "صفوف هذا الجدول بلا مطابق",
            (JoinKind::LeftAnti, false) => "Rows here with no match",
            (JoinKind::RightAnti, true) => "صفوف الآخر بلا مطابق",
            (JoinKind::RightAnti, false) => "Rows there with no match",
        });
        form.set_joins(strings(joins));
        let e = model.borrow();
        let own = sheets(&e).iter().position(|index| *index == e.sheet);
        show(&form, &e, own.map_or(0, |at| at + 1), ar);
    });
    let (weak, model) = (win.as_weak(), editor.clone());
    form.on_run(move |kind, at| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let form = w.global::<QueryStudio>();
        let ar = w.get_ui_rtl();
        form.set_status("".into());
        form.set_failed(false);
        let mut e = model.borrow_mut();
        if kind == "choose" {
            show(&form, &e, at.max(0) as usize, ar);
            return true;
        }
        if w.get_read_only() && kind != "check" {
            return false;
        }
        let before = e.place();
        let result = run(&form, &mut e, kind.as_str(), ar);
        tracing::info!(ok = result.is_ok(), "query script command");
        match result {
            Ok(status) => {
                if kind == "apply" {
                    e.show_done(&w);
                    e.remember_place(before);
                }
                form.set_status(status.into());
                true
            }
            Err(_) => {
                let (english, arabic) = match kind.as_str() {
                    "start" => SOURCE,
                    "merge" | "append" => JOIN,
                    _ => CHECK,
                };
                form.set_failed(true);
                form.set_status((if ar { arabic } else { english }).into());
                false
            }
        }
    });
}
