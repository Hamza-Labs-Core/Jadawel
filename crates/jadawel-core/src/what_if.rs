// SPDX-License-Identifier: MPL-2.0
//! A table owns one fixed array. Its single TABLE formula lives at the
//! top-left result, so moves, undo and partial-edit checks work as for arrays.
use crate::model::{
    format_cell_ref, parse_cell_ref, parse_range_ref, Cell, CellValue, MergedRange, Sheet,
};
use roxmltree::Node;
use std::collections::BTreeMap;

pub type Address = (u32, u32);
pub(crate) fn a1((r, c): Address) -> String {
    format_cell_ref(r, c)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DataTable {
    pub body: MergedRange,
    pub across: Option<Address>,
    pub down: Option<Address>,
}

impl DataTable {
    pub fn valid(self) -> bool {
        let b = self.body;
        b.start_row > 0
            && b.start_col > 0
            && b.start_row <= b.end_row
            && b.start_col <= b.end_col
            && b.end_row < crate::model::MAX_EXCEL_ROWS
            && b.end_col < crate::model::MAX_EXCEL_COLS
            && u64::from(b.end_row - b.start_row + 1) * u64::from(b.end_col - b.start_col + 1)
                <= 4096
            && self.across != self.down
            && [self.across, self.down]
                .into_iter()
                .flatten()
                .all(|(r, c)| !b.contains(r, c))
    }

    pub fn read(node: Node<'_, '_>, at: Address) -> Option<Self> {
        let yes = |key: &str| matches!(node.attribute(key), Some("1" | "true"));
        if yes("del1") || yes("del2") {
            return None;
        }
        let body = parse_range_ref(node.attribute("ref")?)?;
        let first = parse_cell_ref(node.attribute("r1")?)?;
        let (across, down) = if yes("dt2D") {
            (Some(first), Some(parse_cell_ref(node.attribute("r2")?)?))
        } else if yes("dtr") {
            (Some(first), None)
        } else {
            (None, Some(first))
        };
        let t = Self { body, across, down };
        (body.is_anchor(at.0, at.1) && t.valid()).then_some(t)
    }

    pub fn attach(self, cell: &mut Cell) {
        cell.formula = Some(
            format!(
                "TABLE({},{})",
                self.across.map(a1).unwrap_or_default(),
                self.down.map(a1).unwrap_or_default()
            )
            .into(),
        );
        cell.array_range = Some(self.body);
    }

    pub fn of(cell: &Cell) -> Option<Self> {
        let body = cell.fixed_array()?;
        let (r, c) = cell
            .formula
            .as_deref()?
            .strip_prefix("TABLE(")?
            .strip_suffix(')')?
            .split_once(',')?;
        let read = |s: &str| {
            if s.is_empty() {
                Some(None)
            } else {
                parse_cell_ref(s).map(Some)
            }
        };
        let t = Self {
            body,
            across: read(r)?,
            down: read(c)?,
        };
        t.valid().then_some(t)
    }

    pub fn xml(self) -> String {
        let b = self.body;
        let start = a1((b.start_row, b.start_col));
        let end = a1((b.end_row, b.end_col));
        let first = a1(self.across.or(self.down).expect("one or two inputs"));
        let second = self
            .across
            .and(self.down)
            .map(|p| format!(" r2=\"{}\"", a1(p)))
            .unwrap_or_default();
        format!(
            r#"<f t="dataTable" ref="{start}:{end}" dt2D="{}" dtr="{}" r1="{first}"{second}/>"#,
            u8::from(!second.is_empty()),
            u8::from(self.across.is_some())
        )
    }

    pub fn positions(self) -> impl Iterator<Item = Address> {
        let b = self.body;
        (b.start_row..=b.end_row).flat_map(move |r| (b.start_col..=b.end_col).map(move |c| (r, c)))
    }

    /// The two-variable case shares a corner formula. For a single input,
    /// each column (or row) has its own formula.
    pub fn source(self, (r, c): Address) -> Address {
        (
            if self.down.is_some() {
                self.body.start_row - 1
            } else {
                r
            },
            if self.across.is_some() {
                self.body.start_col - 1
            } else {
                c
            },
        )
    }

    pub fn substitutions(self, (r, c): Address) -> impl Iterator<Item = (Address, Address)> {
        [
            self.down.map(|p| (p, (r, self.body.start_col - 1))),
            self.across.map(|p| (p, (self.body.start_row - 1, c))),
        ]
        .into_iter()
        .flatten()
    }

    fn operation(self, at: Address) -> String {
        let mut f = format!("of:=MULTIPLE.OPERATIONS([.{}]", a1(self.source(at)));
        for (input, value) in self.substitutions(at) {
            f.push_str(&format!(";[.{}];[.{}]", a1(input), a1(value)));
        }
        f.push(')');
        f
    }
}

/// Calc stores an OpenFormula multiple operation at *each* result.
pub(crate) fn operations(sheet: &Sheet) -> BTreeMap<Address, String> {
    let mut out = BTreeMap::new();
    let mut left = crate::edit::MAX_EDIT_WORKBOOK_CELLS;
    for table in sheet.cells.values().filter_map(DataTable::of) {
        for at in table.positions() {
            if left == 0 {
                return out;
            }
            left -= 1;
            out.insert(at, table.operation(at));
        }
    }
    out
}

fn operation(at: Address, formula: &str) -> Option<DataTable> {
    let s = formula.strip_prefix("ORG.OPENOFFICE.").unwrap_or(formula);
    let args = s.strip_prefix("MULTIPLE.OPERATIONS(")?.strip_suffix(')')?;
    let mut p = args.split(',').map(parse_cell_ref);
    let (r, c) = p.next()??;
    let mut down = None;
    let mut across = None;
    let mut top = None;
    let mut left = None;
    while let Some(input) = p.next() {
        let (y, x) = p.next()??;
        if y == at.0 && x < at.1 && down.is_none() {
            down = Some(input?);
            left = Some(x);
        } else if x == at.1 && y < at.0 && across.is_none() {
            across = Some(input?);
            top = Some(y);
        } else {
            return None;
        }
    }
    // A rectangular operation puts the formula immediately before the
    // results on the axis without a list, or in the shared corner.
    let body = MergedRange {
        start_row: top.unwrap_or(r) + 1,
        start_col: left.unwrap_or(c) + 1,
        end_row: at.0,
        end_col: at.1,
    };
    let table = DataTable { body, across, down };
    (table.valid() && table.source(at) == (r, c)).then_some(table)
}

pub(crate) fn read_operations(sheet: &mut Sheet) {
    let mut groups = BTreeMap::new();
    for (&at, cell) in &sheet.cells {
        let Some(t) = cell.formula.as_deref().and_then(|f| operation(at, f)) else {
            continue;
        };
        let key = (t.body.start_row, t.body.start_col, t.across, t.down);
        let (group, count) = groups.entry(key).or_insert((t, 0usize));
        group.body.end_row = group.body.end_row.max(at.0);
        group.body.end_col = group.body.end_col.max(at.1);
        *count += 1;
    }
    for (t, count) in groups.into_values() {
        if t.valid() && t.positions().count() == count {
            for at in t.positions() {
                if let Some(cell) = sheet.cells.get_mut(&at) {
                    cell.formula = None;
                    if t.body.is_anchor(at.0, at.1) {
                        t.attach(cell);
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scenario {
    pub name: String,
    pub comment: String,
    /// Stored as literal Excel input strings, never evaluated as formulas.
    pub inputs: Vec<(Address, String)>,
}

impl Scenario {
    pub(crate) fn read(node: Node<'_, '_>) -> Option<Self> {
        // A partially read scenario could silently apply a different set of inputs.
        // Leave unsupported definitions in the original XML for the preserving writer.
        let name = node.attribute("name")?;
        let mut inputs = Vec::new();
        for input in node.children().filter(|n| n.has_tag_name("inputCells")) {
            let at = parse_cell_ref(input.attribute("r")?)?;
            if inputs.len() == 32
                || matches!(input.attribute("deleted"), Some("1" | "true"))
                || inputs.iter().any(|(p, _)| *p == at)
            {
                return None;
            }
            inputs.push((at, input.attribute("val")?.to_owned()));
        }
        if name.trim().is_empty()
            || inputs.is_empty()
            || node
                .attribute("count")
                .is_some_and(|n| n.parse().ok() != Some(inputs.len()))
        {
            return None;
        }
        Some(Self {
            name: name.to_owned(),
            comment: node.attribute("comment").unwrap_or_default().to_owned(),
            inputs,
        })
    }

    pub(crate) fn apply(&self, sheet: &mut Sheet) {
        for &(at, ref text) in &self.inputs {
            let value = match text.as_str() {
                "" => CellValue::Empty,
                "TRUE" => CellValue::Bool(true),
                "FALSE" => CellValue::Bool(false),
                s => match s.parse::<f64>() {
                    Ok(n) if n.is_finite() => CellValue::Number(n),
                    _ => CellValue::text(s),
                },
            };
            set_value(sheet, at, value);
        }
    }
}

pub(crate) fn set_value(sheet: &mut Sheet, (r, c): Address, value: CellValue) {
    let mut cell = sheet.get_cell(r, c).cloned().unwrap_or_else(|| Cell {
        style_id: sheet.empty_style(r, c).unwrap_or(0),
        ..Default::default()
    });
    cell.value = value;
    sheet.set_cell(r, c, cell);
}

impl Sheet {
    pub(crate) fn shift_scenarios(&mut self, at: u32, count: u32, rows: bool, delete: bool) {
        self.scenarios.retain_mut(|s| {
            for ((r, c), _) in &mut s.inputs {
                let x = if rows { r } else { c };
                if *x >= at {
                    if delete && *x - at < count {
                        return false;
                    }
                    *x = if delete {
                        *x - count
                    } else {
                        x.saturating_add(count)
                    };
                    if *x
                        >= if rows {
                            crate::model::MAX_EXCEL_ROWS
                        } else {
                            crate::model::MAX_EXCEL_COLS
                        }
                    {
                        return false;
                    }
                }
            }
            true
        });
    }
}
