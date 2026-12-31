// SPDX-License-Identifier: MPL-2.0
//! The window with the script of a query. It reads the file that somebody names and the
//! tables of the workbook, never anything else.
use super::bench::strings;
use super::*;
use crate::QueryStudio;
use jadawel_core::edit::queries::{
    Aggregate, GroupValue, Import, JoinKind, QueryScript, Transform,
};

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
const STEP: (&str, &str) = (
    "Could not add the step. Check the names of the columns. The new ones must not be there yet.",
    "تعذرت إضافة الخطوة. تحقق من أسماء الأعمدة، ولا تكرر اسم عمود موجود.",
);

/// The functions of a group, in the order of the list.
const FUNCTIONS: [(Aggregate, &str, &str); 5] = [
    (Aggregate::Sum, "Sum", "المجموع"),
    (Aggregate::Count, "Count", "العدد"),
    (Aggregate::Average, "Average", "المتوسط"),
    (Aggregate::Min, "Min", "الأدنى"),
    (Aggregate::Max, "Max", "الأقصى"),
];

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
    // A folder that is gone is not a file now.
    let folder = Some(script.folder);
    super::queries::load(book, &script.path, &script.selector, folder)?
        .transform_in(book, script.steps.clone())
}

fn words(text: &str) -> Vec<String> {
    let words = text.split([',', '،']).map(str::trim);
    words
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Group the rows, or add a column to the groups that the last step made.
fn group(form: &QueryStudio, steps: &mut Vec<Transform>) -> Result<()> {
    let keys = words(&form.get_group_keys());
    let at = usize::try_from(form.get_function()).ok();
    let (op, english, _) = at.and_then(|at| FUNCTIONS.get(at)).ok_or_else(bad)?;
    let column = form.get_group_column().trim().to_owned();
    let is_count = *op == Aggregate::Count;
    if keys.is_empty() || (column.is_empty() && !is_count) {
        return Err(bad());
    }
    let name = form.get_group_name().trim().to_owned();
    let new = match (name.is_empty(), column.is_empty()) {
        (false, _) => name,
        (true, true) => (*english).to_owned(),
        (true, false) => format!("{english} {column}"),
    };
    let value = GroupValue {
        new,
        op: op.clone(),
        column,
    };
    match steps.last_mut() {
        Some(Transform::GroupRows { keys: own, values }) if *own == keys => values.push(value),
        _ => steps.push(Transform::GroupRows {
            keys,
            values: vec![value],
        }),
    }
    Ok(())
}

fn unpivot(form: &QueryStudio) -> Result<Transform> {
    let columns = words(&form.get_unpivot_columns());
    let name = form.get_unpivot_name().trim().to_owned();
    let value = form.get_unpivot_value().trim().to_owned();
    if columns.is_empty() || name.is_empty() || value.is_empty() {
        return Err(bad());
    }
    Ok(Transform::Unpivot {
        columns,
        others: form.get_unpivot_others() == 1,
        name,
        value,
    })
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
            let folder = data.is_folder();
            let columns = data.headings().join(if ar { "، " } else { ", " });
            form.set_selector(selector.as_str().into());
            let steps = Vec::new();
            let script = QueryScript {
                path,
                selector,
                folder,
                steps,
            };
            form.set_script(script.write().into());
            Ok(match ar {
                true => format!("الأعمدة: \u{2068}{columns}\u{2069}"),
                false => format!("Columns: \u{2068}{columns}\u{2069}"),
            })
        }
        "merge" | "append" | "group" | "unpivot" => {
            let mut script = QueryScript::parse(&text)?;
            let other = || {
                let at = usize::try_from(form.get_table()).ok();
                let source = at.and_then(|at| sources(form, e).into_iter().nth(at));
                source.ok_or_else(bad)
            };
            match kind {
                "merge" => {
                    let before = build(e, &script)?.headings();
                    let step = merge(form, e, other()?, &before)?;
                    script.steps.push(step);
                }
                "append" => {
                    let sources = vec![other()?];
                    script.steps.push(Transform::Append { sources });
                }
                "group" => group(form, &mut script.steps)?,
                _ => script.steps.push(unpivot(form)?),
            }
            let data = build(e, &script)?;
            form.set_script(script.write().into());
            Ok(size(&data, ar))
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
        let functions = FUNCTIONS.iter();
        form.set_functions(strings(functions.map(|own| if ar { own.2 } else { own.1 })));
        form.set_asking("".into());
        if form.get_unpivot_name().is_empty() {
            form.set_unpivot_name(if ar { "السمة" } else { "Attribute" }.into());
            form.set_unpivot_value(if ar { "القيمة" } else { "Value" }.into());
        }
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
        let writes = matches!(
            kind.as_str(),
            "start" | "merge" | "append" | "group" | "unpivot"
        );
        // Nothing takes the remarks of somebody away before they say so.
        if writes && at != 1 && QueryScript::has_remarks(&form.get_script()) {
            form.set_asking(kind);
            tracing::debug!("asked about the remarks of a query script");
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
                    "group" | "unpivot" => STEP,
                    _ => CHECK,
                };
                form.set_failed(true);
                form.set_status((if ar { arabic } else { english }).into());
                false
            }
        }
    });
}
