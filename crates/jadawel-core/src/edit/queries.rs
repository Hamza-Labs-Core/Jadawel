// SPDX-License-Identifier: MPL-2.0
//! Staged value-only imports. Only the host can supply source bytes.
use super::*;
mod formula;
mod script;
mod transform;
pub(crate) use script::SCRIPTS;
pub use script::{QueryScript, MAX_SCRIPT};
pub use transform::{Aggregate, Comparison, DataType, GroupValue, JoinKind, Transform};
const STEPS: &str = "_JadawelStepsV1_";
use crate::model::parse_cell_ref;
use crate::parser::csv;

const SOURCE: &str = "_JadawelSource";
pub(crate) const RANGE: &str = "_JadawelData";
fn bad() -> JadawelError {
    JadawelError::MalformedContent("Invalid or incompatible query data".into())
}

/// Display metadata from Excel. Never evaluate provider commands or disclose
/// connection strings, which may contain credentials.
#[derive(Clone, Debug)]
pub struct Connection {
    pub source: String,
    pub destinations: Vec<(String, String, Option<u32>)>,
}

#[derive(Clone, Debug)]
pub struct Query {
    pub path: String,
    pub selector: String,
    pub folder: bool,
    pub steps: Vec<Transform>,
    pub rows: u32,
    pub columns: u32,
    pub(crate) page: u32,
    pub(crate) delimiter: char,
}

impl Sheet {
    pub fn query(&self) -> Option<Query> {
        // The two hidden names travel with the sheet through rename, move,
        // undo and the Excel writer. Only the range is an Excel reference.
        let raw = self
            .local_names
            .get(SOURCE)?
            .strip_prefix('"')?
            .strip_suffix('"')?
            .replace("\"\"", "\"");
        let mut parts = raw.splitn(5, '|');
        let (folder, has_steps) = match parts.next()? {
            "file" => (false, false),
            "folder" => (true, false),
            "transform" => (false, true),
            "transform-folder" => (true, true),
            _ => return None,
        };
        let page = parts.next()?.parse().ok()?;
        let delimiter = char::from_u32(parts.next()?.parse().ok()?)?;
        let selector = parts.next()?.to_owned();
        let path = parts.next()?.to_owned();
        if path.is_empty()
            || path.chars().any(char::is_control)
            || selector.chars().any(char::is_control)
        {
            return None;
        }
        let range = self
            .local_names
            .get(RANGE)?
            .rsplit_once('!')?
            .1
            .replace('$', "");
        let (rows, last) = parse_cell_ref(range.strip_prefix("A1:")?)?;
        let steps: Vec<Transform> = if has_steps {
            let steps: Vec<Transform> = automation::read(self, STEPS).ok()??;
            if steps.is_empty() {
                return None;
            }
            transform::check(&steps).ok()?;
            steps
        } else {
            Vec::new()
        };
        Some(Query {
            steps,
            path,
            selector,
            folder,
            rows,
            columns: last + 1,
            page,
            delimiter,
        })
    }
}

pub struct Import {
    q: Query,
    /// The script that somebody wrote for it.
    script: Option<String>,
    headers: BTreeMap<String, u32>,
    sheet: Sheet,
    bytes: u64,
}
impl Import {
    pub fn new(path: String, selector: String, folder: bool) -> Self {
        Self {
            q: Query {
                path,
                selector,
                folder,
                steps: Vec::new(),
                rows: 0,
                columns: 0,
                delimiter: ',',
                page: 0,
            },
            script: None,
            headers: BTreeMap::new(),
            sheet: Sheet::new("Data"),
            bytes: 0,
        }
    }
    /// Keep the text of a script with its names and remarks.
    pub fn with_script(mut self, text: String) -> Self {
        self.script = Some(text);
        self
    }

    /// The names of the columns.
    pub fn headings(&self) -> Vec<String> {
        let name = |c: u32| {
            let cell = self.sheet.get_cell(0, c);
            cell.map(|cell| cell.value.to_plain_string())
                .unwrap_or_default()
        };
        (0..self.q.columns).map(name).collect()
    }

    /// Whether its rows come from the files of a folder.
    pub fn is_folder(&self) -> bool {
        self.q.folder
    }

    /// The sheet or the table in a workbook file.
    pub fn selector(&self) -> &str {
        &self.q.selector
    }

    /// How many rows there are under the names.
    pub fn row_count(&self) -> u32 {
        self.q.rows
    }

    /// Count staged cells so a multi-source refresh can bound the whole batch.
    pub fn cell_count(&self) -> usize {
        self.sheet.cells.len()
    }

    pub fn append(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        let limits = SecurityLimits::default();
        self.bytes += bytes.len() as u64;
        if self.bytes > limits.max_package_bytes() || (!self.q.folder && !self.headers.is_empty()) {
            return Err(bad());
        }
        if !self.q.steps.is_empty() {
            return Err(bad());
        }
        if name.to_ascii_lowercase().ends_with(".json") {
            return self.json(bytes);
        }
        let book = parse_bytes(bytes, Some(name), &limits)?;
        if matches!(book.source_format, SourceFormat::Csv | SourceFormat::Tsv) && !self.q.folder {
            let (text, label) = csv::decode_text_auto(bytes);
            self.q.page = match label {
                "utf-16le" | "utf-16le-nobom" => 1200,
                "utf-16be" | "utf-16be-nobom" => 1201,
                "windows-1256" => 1256,
                "utf-8" | "utf-8-bom" => 65001,
                _ => 1252,
            };
            self.q.delimiter = if matches!(book.source_format, SourceFormat::Tsv) {
                '\t'
            } else {
                csv::detect_delimiter(&text)
            };
        }
        let sel = &self.q.selector;
        let (sheet, area) = book
            .sheets
            .iter()
            .filter(|s| s.is_visible())
            .find_map(|s| {
                if sel.is_empty() || s.name == *sel {
                    Some((s, MergedRange::clamped(0, 0, s.max_row, s.max_col)))
                } else {
                    s.tables
                        .iter()
                        .find(|t| t.header_row && t.name == *sel)
                        .map(|t| {
                            let mut a = t.range;
                            if t.total_row {
                                a.end_row = a.end_row.saturating_sub(1);
                            }
                            (s, a)
                        })
                }
            })
            .ok_or_else(bad)?;
        if self.q.selector.is_empty()
            && !self.q.folder
            && matches!(
                book.source_format,
                SourceFormat::Xlsx | SourceFormat::Ods | SourceFormat::Ots | SourceFormat::Fods
            )
        {
            self.q.selector = sheet.name.clone();
        }
        let res = self.stage(sheet, area);
        if res.is_ok() {
            tracing::info!(
                format = ?book.source_format,
                rows = self.q.rows,
                columns = self.q.columns,
                "staged query source"
            );
        }
        res
    }

    /// Read only the cached values of a visible workbook table.
    pub fn table(book: &Workbook, name: &str) -> Result<Self> {
        let (sheet, table) = book
            .sheets
            .iter()
            .filter(|s| s.is_visible())
            .find_map(|s| s.table_by_name(name).map(|t| (s, t)))
            .ok_or_else(bad)?;
        if !table.header_row {
            return Err(bad());
        }
        let mut area = table.range;
        if table.total_row {
            area.end_row = area.end_row.checked_sub(1).ok_or_else(bad)?;
        }
        let mut data = Self::new(format!("table:{name}"), String::new(), false);
        data.stage(sheet, area)?;
        Ok(data)
    }

    /// Read the cached values of `table:Name`, which can also be a named range, or of the
    /// query on a sheet: `query:Sheet`.
    pub fn from_workbook(book: &Workbook, source: &str) -> Result<Self> {
        let mut data = Self::new(source.to_owned(), String::new(), false);
        if let Some(name) = source.strip_prefix("query:") {
            let mut sheets = book.sheets.iter().filter(|s| s.is_visible());
            let sheet = sheets.find(|s| s.name == name).ok_or_else(bad)?;
            let own = sheet.query().ok_or_else(bad)?;
            data.stage(sheet, MergedRange::clamped(0, 0, own.rows, own.columns - 1))?;
            return Ok(data);
        }
        let name = source.strip_prefix("table:").ok_or_else(bad)?;
        if let Ok(table) = Self::table(book, name) {
            return Ok(table);
        }
        let mut names = book.defined_names.iter();
        let (own, target) = names
            .find(|(own, _)| own.eq_ignore_ascii_case(name))
            .ok_or_else(bad)?;
        if book.hidden_names.contains(&own.to_lowercase()) {
            return Err(bad());
        }
        let (sheet, area) = target
            .trim_start_matches('=')
            .rsplit_once('!')
            .ok_or_else(bad)?;
        let sheet = sheet
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .map_or_else(|| sheet.to_owned(), |inner| inner.replace("''", "'"));
        let (from, to) = area.split_once(':').ok_or_else(bad)?;
        let cell = |text: &str| parse_cell_ref(&text.replace('$', "")).ok_or_else(bad);
        let (from, to) = (cell(from)?, cell(to)?);
        let mut sheets = book.sheets.iter().filter(|s| s.is_visible());
        let sheet = sheets.find(|s| s.name == sheet).ok_or_else(bad)?;
        data.stage(sheet, MergedRange::clamped(from.0, from.1, to.0, to.1))?;
        Ok(data)
    }

    fn stage(&mut self, sheet: &Sheet, area: MergedRange) -> Result<()> {
        let limits = SecurityLimits::default();
        if sheet.truncated || sheet.is_unread || area.end_row < area.start_row {
            return Err(bad());
        }
        let width = area.end_col - area.start_col + 1;
        let height = area.end_row - area.start_row;
        let end = self.q.rows.checked_add(height).ok_or_else(bad)?;
        if end > limits.max_row_index
            || width > limits.max_col_index + 1
            || u64::from(width) * (u64::from(end) + 1) > MAX_EDIT_WORKBOOK_CELLS as u64
            || u64::from(width) * (u64::from(end) + 1) > limits.max_materialized_cells as u64
        {
            return Err(bad());
        }
        // For a folder the first file supplies the output order. Subsequent
        // files can use any permutation of the same case-insensitive names.
        let mut fields = BTreeMap::new();
        for c in 0..width {
            let key = sheet
                .get_cell(area.start_row, area.start_col + c)
                .ok_or_else(bad)?
                .value
                .to_plain_string()
                .trim()
                .to_lowercase();
            if key.is_empty() || fields.insert(key, c).is_some() {
                return Err(bad());
            }
        }
        let first = self.headers.is_empty();
        if first {
            self.headers = fields.clone();
            self.q.columns = width;
        }
        if !self.headers.keys().eq(fields.keys()) {
            return Err(bad());
        }
        for (key, col) in fields {
            let dest = self.headers[&key];
            for row in u32::from(!first)..=height {
                if let Some(cell) = sheet.get_cell(area.start_row + row, area.start_col + col) {
                    let value = match &cell.value {
                        CellValue::RichText(_) => CellValue::text(cell.value.to_plain_string()),
                        v => v.clone(),
                    };
                    self.sheet.set_cell(
                        self.q.rows + row,
                        dest,
                        Cell {
                            value,
                            ..Cell::default()
                        },
                    );
                }
            }
        }
        self.sheet.right_to_left |= sheet.right_to_left;
        self.q.rows = end;
        Ok(())
    }
    fn finish(mut self, name: &str) -> Result<Sheet> {
        let q = self.q;
        if q.columns == 0
            || q.selector.chars().any(char::is_control)
            || q.selector.contains('|')
            || q.path.is_empty()
            || q.path.chars().any(char::is_control)
        {
            return Err(bad());
        }
        let kind = match (q.folder, q.steps.is_empty()) {
            (true, true) => "folder",
            (false, true) => "file",
            (true, false) => "transform-folder",
            (false, false) => "transform",
        };
        if !q.steps.is_empty() {
            automation::store(&mut self.sheet, STEPS, &automation::encode(&q.steps)?);
        }
        let raw = format!(
            "{kind}|{}|{}|{}|{}",
            q.page, q.delimiter as u32, q.selector, q.path
        );
        if raw.encode_utf16().count() > 255 {
            return Err(bad());
        }
        let range = format!(
            "'{}'!$A$1:${}${}",
            name.replace('\'', "''"),
            crate::write::col_index_to_letters(q.columns - 1),
            q.rows + 1
        );
        self.sheet.name = name.into();
        self.sheet.query_script = self.script.map(Into::into);
        for (key, val) in [
            (SOURCE, format!("\"{}\"", raw.replace('"', "\"\""))),
            (RANGE, range),
        ] {
            self.sheet.local_names.insert(key.into(), val);
            self.sheet.hidden_names.insert(key.to_lowercase());
        }
        Ok(self.sheet)
    }
}

impl Workbook {
    /// What a query can read here: tables, named ranges and the results of other queries.
    pub fn query_sources(&self) -> Vec<String> {
        let sheets = || self.sheets.iter().filter(|s| s.is_visible());
        let tables = sheets().flat_map(|s| s.tables.iter().filter(|t| t.header_row));
        let mut all: Vec<_> = tables.map(|t| format!("table:{}", t.name)).collect();
        let is_range = |(name, target): &(&String, &String)| {
            let area = target.rsplit_once('!').map_or("", |(_, area)| area);
            !self.hidden_names.contains(&name.to_lowercase()) && area.contains(':')
        };
        let names = self.defined_names.iter().filter(is_range);
        let mut names: Vec<_> = names.map(|(name, _)| format!("table:{name}")).collect();
        names.sort();
        all.extend(names);
        let queries = sheets().filter(|s| s.query().is_some());
        all.extend(queries.map(|s| format!("query:{}", s.name)));
        all
    }
}

impl EditSession {
    pub fn import_data(&mut self, data: Import, rtl: bool) -> Result<usize> {
        if approx_workbook_bytes(&self.wb) > MAX_HISTORY_BYTES {
            return Err(bad());
        }
        let new = self.report_sheet(if rtl { "بيانات" } else { "Data" }, rtl)?;
        let mut sheet = data.finish(&new.name)?;
        sheet.right_to_left |= rtl;
        let index = self.wb.sheets.len();
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| wb.sheets.push(sheet))?;
        Ok(index)
    }
    pub fn refresh_data(&mut self, updates: Vec<(usize, Import)>) -> Result<()> {
        self.ensure_editable()?;
        if approx_workbook_bytes(&self.wb) > MAX_HISTORY_BYTES {
            return Err(bad());
        }
        if updates.is_empty() {
            return Err(bad());
        }
        let mut ready = Vec::new();
        for (index, data) in updates {
            let s = self.wb.sheets.get(index).ok_or_else(bad)?;
            let old = s.query().ok_or_else(bad)?;
            if old.path != data.q.path
                || old.folder != data.q.folder
                || old.selector != data.q.selector
                || old.steps != data.q.steps
                || old.columns != data.q.columns
                || !s.is_visible()
                || s.protected
            {
                return Err(bad());
            }
            let area = MergedRange::clamped(0, 0, old.rows.max(data.q.rows), old.columns - 1);
            self.check_content_edit(index, area)?;
            if !s.tables.is_empty()
                || !s.merged_cells.is_empty()
                || s.cells.scan().any(|(&(r, c), cell)| {
                    c < old.columns
                        && r <= area.end_row
                        && (cell.formula.is_some() || (r > old.rows && !cell.value.is_empty()))
                })
            {
                return Err(bad());
            }
            let fresh = data.finish(&s.name)?;
            if (0..old.columns).any(|c| {
                s.get_cell(0, c).map(|v| &v.value) != fresh.get_cell(0, c).map(|v| &v.value)
            }) {
                return Err(bad());
            }
            ready.push((index, old, fresh));
        }
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            for (index, old, fresh) in ready {
                let s = &mut wb.sheets[index];
                s.cells.retain(|&(r, c), cell| {
                    if r > old.rows || c >= old.columns {
                        return true;
                    }
                    cell.value = CellValue::Empty;
                    cell.style_id != 0
                });
                s.local_names.extend(fresh.local_names);
                s.hidden_names.extend(fresh.hidden_names);
                for ((r, c), mut cell) in fresh.cells {
                    if let Some(previous) = s.get_cell(r, c) {
                        cell.style_id = previous.style_id;
                    }
                    s.set_cell(r, c, cell);
                }
            }
        })?;
        Ok(())
    }
}

impl EditSession {
    /// Give the query on a sheet other steps, or load it from another place.
    pub fn change_query(&mut self, index: usize, data: Import) -> Result<()> {
        self.ensure_editable()?;
        if approx_workbook_bytes(&self.wb) > MAX_HISTORY_BYTES {
            return Err(bad());
        }
        let s = self.wb.sheets.get(index).ok_or_else(bad)?;
        let old = s.query().ok_or_else(bad)?;
        let width = old.columns.max(data.q.columns);
        let area = MergedRange::clamped(0, 0, old.rows.max(data.q.rows), width - 1);
        self.check_content_edit(index, area)?;
        let is_own = |r: u32, c: u32| r <= old.rows && c < old.columns;
        if !s.is_visible()
            || s.protected
            || !s.tables.is_empty()
            || !s.merged_cells.is_empty()
            || s.cells.scan().any(|(&(r, c), cell)| {
                area.contains(r, c)
                    && (cell.formula.is_some() || (!is_own(r, c) && !cell.value.is_empty()))
            })
        {
            return Err(bad());
        }
        let steps = data.q.steps.len();
        let fresh = data.finish(&s.name)?;
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            let s = &mut wb.sheets[index];
            s.cells.retain(|&(r, c), cell| {
                if r > old.rows || c >= old.columns {
                    return true;
                }
                cell.value = CellValue::Empty;
                cell.style_id != 0
            });
            s.local_names.retain(|name, _| !name.starts_with(STEPS));
            s.hidden_names
                .retain(|name| !name.starts_with(&STEPS.to_ascii_lowercase()));
            s.local_names.extend(fresh.local_names);
            s.hidden_names.extend(fresh.hidden_names);
            s.query_script = fresh.query_script;
            for ((r, c), mut cell) in fresh.cells {
                if let Some(previous) = s.get_cell(r, c) {
                    cell.style_id = previous.style_id;
                }
                s.set_cell(r, c, cell);
            }
        })?;
        tracing::debug!(query_steps = steps, "changed the steps of a query");
        Ok(())
    }
}

/// Reject UNC, device paths, mapped remote drives, alternate data streams
/// and reparse points before a user-confirmed local query is opened.
#[cfg(windows)]
pub fn local_drive(path: &std::path::Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return false;
    };
    if !path.is_absolute()
        || path
            .to_string_lossy()
            .get(2..)
            .is_none_or(|s| s.contains(':'))
    {
        return false;
    }
    let root = [u16::from(letter), 58, 92, 0];
    // SAFETY: root is a NUL-terminated drive root valid throughout this call.
    if !matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 5 | 6) {
        return false;
    }
    let mut part = std::path::PathBuf::new();
    for component in path.components() {
        part.push(component);
        if matches!(component, Component::Normal(_))
            && !part
                .symlink_metadata()
                .is_ok_and(|m| m.file_attributes() & 0x400 == 0)
        {
            return false;
        }
    }
    true
}
