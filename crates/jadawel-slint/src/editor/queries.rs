// SPDX-License-Identifier: MPL-2.0
//! The list uses only cached metadata. Reading starts at the confirmation callback.
use super::*;
use jadawel_core::edit::queries::Import;
use std::io::Read;

fn bad() -> JadawelError {
    invalid("Cannot load query source")
}

fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "csv" | "tsv" | "xlsx" | "ods"
            )
        })
}

fn load(path: &str, selector: &str, folder: Option<bool>) -> Result<Import> {
    let source = Path::new(path);
    if !source.is_absolute() || path.chars().any(char::is_control) {
        return Err(bad());
    }
    let folder = folder.unwrap_or_else(|| source.is_dir());
    let mut files = Vec::new();
    if folder {
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && supported(&entry.path())
                && !entry.file_name().to_string_lossy().starts_with("~$")
            {
                if files.len() >= 256 {
                    return Err(bad());
                }
                files.push(entry.path());
            }
        }
        files.sort();
    } else if supported(source) && source.is_file() {
        files.push(source.to_owned());
    }
    if files.is_empty() {
        return Err(bad());
    }
    let mut data = Import::new(path.into(), selector.into(), folder);
    let mut remaining = jadawel_core::SecurityLimits::default().max_package_bytes();
    for file in files {
        let mut bytes = Vec::new();
        std::fs::File::open(&file)?
            .take(remaining + 1)
            .read_to_end(&mut bytes)?;
        remaining = remaining.checked_sub(bytes.len() as u64).ok_or_else(bad)?;
        data.append(file.to_str().ok_or_else(bad)?, &bytes)?;
    }
    Ok(data)
}

type Status = BTreeMap<(String, String), bool>;

fn list(e: &Editor, states: &Status, rtl: bool) -> SharedString {
    let book = e.session.workbook();
    let mut lines = Vec::new();
    let mut paths = std::collections::BTreeSet::new();
    for s in &book.sheets {
        let Some(q) = s.query() else { continue };
        let state = match (
            states.get(&(q.path.clone(), q.selector.clone())).copied(),
            rtl,
        ) {
            (Some(false), true) => "فشل التحديث",
            (Some(false), false) => "Refresh failed",
            (Some(true), true) => "تم التحديث",
            (Some(true), false) => "Refreshed",
            (None, true) => "محفوظ",
            (None, false) => "Cached",
        };
        let unit = if rtl { "صفوف" } else { "rows" };
        let end = format_cell_ref(q.rows, q.columns - 1);
        let n = lines.len() + 1;
        let path = &q.path;
        let selector = &q.selector;
        let kind = match (q.folder, rtl) {
            (true, true) => "مجلد",
            (true, false) => "Folder",
            (false, true) => "ملف",
            (false, false) => "File",
        };
        lines.push(format!("{n}. {kind} \u{2068}{path}\u{2069} \u{2068}{selector}\u{2069} → \u{2068}{}\u{2069} \u{2066}A1:{end}\u{2069} · {} {unit} · {state}",s.name,q.rows));
        paths.insert(q.path);
    }
    let cached = if rtl {
        "للعرض فقط"
    } else {
        "View only"
    };
    for name in book.linked_files() {
        lines.push(format!("{cached} · \u{2068}{name}\u{2069}"));
    }
    for connection in book.connections.values() {
        let source = &connection.source;
        if paths.contains(source) {
            continue;
        }
        let unit = if rtl { "صفوف" } else { "rows" };
        let mut line = format!("{cached} · \u{2068}{source}\u{2069}");
        for (sheet, target, count) in &connection.destinations {
            line.push_str(&format!(
                " → \u{2068}{sheet}\u{2069} \u{2068}{target}\u{2069}"
            ));
            if let Some(n) = count {
                line.push_str(&format!(" · {n} {unit}"));
            }
        }
        lines.push(line);
    }
    if lines.is_empty() {
        return (if rtl {
            "لا توجد مصادر بيانات."
        } else {
            "No data sources."
        })
        .into();
    }
    lines.join("\n").into()
}
fn run(e: &mut Editor, status: &mut Status, rtl: bool, import: bool, text: &str) -> Result<()> {
    if import {
        let (path, selector) = text.split_once('|').unwrap_or((text, ""));
        let data = load(path.trim(), selector.trim(), None)?;
        let index = e.session.import_data(data, rtl)?;
        e.open_sheet(index);
        if let Some(q) = e.session.workbook().sheets[index].query() {
            status.insert((q.path, q.selector), true);
        }
    } else {
        let all = text.eq_ignore_ascii_case("all") || text == "الكل";
        let number = text
            .chars()
            .map(|c| match c {
                '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
                _ => c,
            })
            .collect::<String>()
            .parse::<usize>()
            .ok();
        let mut batch = Vec::new();
        let mut remaining = jadawel_core::edit::MAX_EDIT_WORKBOOK_CELLS;
        let mut keys = Vec::new();
        for (n, (index, q)) in e
            .session
            .workbook()
            .sheets
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i, s.query()?)))
            .enumerate()
        {
            if !all && number != Some(n + 1) {
                continue;
            }
            let key = (q.path.clone(), q.selector.clone());
            let data = load(&q.path, &q.selector, Some(q.folder)).inspect_err(|_| {
                status.insert(key.clone(), false);
            })?;
            remaining = remaining.checked_sub(data.cell_count()).ok_or_else(bad)?;
            batch.push((index, data));
            keys.push(key);
        }
        let result = e.session.refresh_data(batch);
        for k in keys {
            status.insert(k, result.is_ok());
        }
        result?;
    }
    Ok(())
}
pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let model = editor.clone();
    let status = Rc::new(RefCell::new(Status::new()));
    let states = status.clone();
    win.on_query_list(move |rtl| list(&model.borrow(), &states.borrow(), rtl));
    let model = editor.clone();
    let weak = win.as_weak();
    win.on_run_query(move |import, typed| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let rtl = w.get_ui_rtl();
        if w.get_read_only() {
            return false;
        }
        let result = run(&mut e, &mut status.borrow_mut(), rtl, import, typed.trim());
        if result.is_err() {
            let message = if rtl {
                "تعذر التحميل. تحقق من المسار والعناوين ورقم المصدر. لم تتغير البيانات."
            } else {
                "Could not load data. Check the path, headings and source number. No data changed."
            };
            e.told = Some(message.into());
        }
        e.finish(&w, result)
    });
}
