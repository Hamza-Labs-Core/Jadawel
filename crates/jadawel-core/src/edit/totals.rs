// SPDX-License-Identifier: MPL-2.0
//! A table says for each column what its total is. Excel refuses a file where that and
//! the cell in the total row do not agree.
use super::*;

#[derive(Clone, PartialEq)]
enum Content {
    Value(CellValue),
    Formula(Arc<str>),
}

/// What the total rows hold, by table and column.
pub(super) struct Totals(HashMap<(u32, u32), Content>);

fn content(sheet: &Sheet, at: (u32, u32)) -> Content {
    match sheet.cells.get(&at) {
        None => Content::Value(CellValue::Empty),
        Some(cell) => match &cell.formula {
            Some(formula) => Content::Formula(formula.clone()),
            None => Content::Value(cell.value.clone()),
        },
    }
}

/// The columns of a total row, with the position of their cell.
fn columns(table: &Table) -> impl Iterator<Item = (usize, (u32, u32))> {
    let row = table.range.end_row;
    let total = table.is_total_row(row);
    let count = if total { table.columns.len() } else { 0 };
    (0..count).zip((table.range.start_col..).map(move |col| (row, col)))
}

impl Totals {
    pub fn of(wb: &Workbook) -> Self {
        let mut known = HashMap::new();
        for sheet in &wb.sheets {
            for table in &sheet.tables {
                for (i, at) in columns(table) {
                    known.insert((table.id, table.columns[i].id), content(sheet, at));
                }
            }
        }
        Self(known)
    }

    /// Say for every total that changed since then what it is now.
    pub fn follow(&self, wb: &mut Workbook) {
        let mut changed = Vec::new();
        for (s, sheet) in wb.sheets.iter().enumerate() {
            for (t, table) in sheet.tables.iter().enumerate() {
                for (i, at) in columns(table) {
                    let now = content(sheet, at);
                    if self.0.get(&(table.id, table.columns[i].id)) != Some(&now) {
                        changed.push((s, t, i, at, now));
                    }
                }
            }
        }
        if changed.is_empty() {
            return;
        }
        let tables = wb.sheets.iter().flat_map(|s| &s.tables);
        let names: HashSet<String> = tables
            .flat_map(|t| [t.name.to_lowercase(), t.display_name.to_lowercase()])
            .collect();
        for (s, t, i, at, now) in changed {
            let sheet = &mut wb.sheets[s];
            // A number, a date or TRUE can only be there as a formula.
            let formula = match &now {
                Content::Formula(formula) => Some(formula.clone()),
                Content::Value(value) => constant(value).map(Arc::from),
            };
            if let (Some(formula), Some(cell)) = (&formula, sheet.cells.get_mut(&at)) {
                cell.formula = Some(formula.clone());
            }
            let table = &mut sheet.tables[t];
            let name = &crate::table::column_text(&table.columns[i].name);
            let (label, function, formula) = match (formula, now) {
                (Some(f), _) => match subtotal(&f, table, name) {
                    Some(function) => (None, Some(function.to_owned()), None),
                    None => {
                        let f = crate::table_xml::encode_table_references(&f, |name| {
                            names.contains(&name.to_lowercase())
                        });
                        (None, Some("custom".to_owned()), Some(f))
                    }
                },
                (None, Content::Value(value)) => {
                    let text = value.to_plain_string();
                    // Text without a label is fine too.
                    let plain = !text.is_empty()
                        && text.chars().count() <= 255
                        && !text.chars().any(char::is_control);
                    let label = plain.then(|| crate::xml_text::to_attribute(&text).into_owned());
                    (label, None, None)
                }
                (None, Content::Formula(_)) => (None, None, None),
            };
            let column = &mut table.columns[i];
            let old = (
                &column.totals_row_label,
                &column.totals_row_function,
                &column.totals_row_formula,
            );
            if old != (&label, &function, &formula) {
                column.totals_row_label = label;
                column.totals_row_function = function;
                column.totals_row_formula = formula;
                table.dirty = true;
            }
        }
    }
}

/// A value that is not text, as a formula has it.
fn constant(value: &CellValue) -> Option<String> {
    match value {
        CellValue::Number(n) if n.is_finite() => {
            let plain = format!("{n}");
            Some(if plain.len() <= 24 {
                plain
            } else {
                let short = format!("{n:E}");
                if short.contains("E-") {
                    short
                } else {
                    short.replace('E', "E+")
                }
            })
        }
        CellValue::Bool(b) => Some(b.to_string().to_uppercase()),
        CellValue::Error(e) => Some(crate::write::saved_error(*e).to_owned()),
        _ => None,
    }
}

/// The name for a formula such as `SUBTOTAL(109,[Price])` over its own column.
fn subtotal(formula: &str, table: &Table, column: &str) -> Option<&'static str> {
    let open = formula.trim().strip_suffix(')')?;
    let (function, arguments) = open.split_once('(')?;
    if !function.trim().eq_ignore_ascii_case("SUBTOTAL") {
        return None;
    }
    let (kind, reference) = arguments.split_once(',')?;
    let (of, item) = reference.trim().strip_suffix(']')?.split_once('[')?;
    let own = [&table.display_name, &table.name];
    if !(of.is_empty() || own.iter().any(|name| name.eq_ignore_ascii_case(of)))
        || item.starts_with(['[', '#', '@'])
        || crate::table_xml::unescape_sref_item(item).to_lowercase() != column.to_lowercase()
    {
        return None;
    }
    Some(match kind.trim() {
        "101" => "average",
        "102" => "countNums",
        "103" => "count",
        "104" => "max",
        "105" => "min",
        "107" => "stdDev",
        "109" => "sum",
        "110" => "var",
        _ => return None,
    })
}
