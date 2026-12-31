// SPDX-License-Identifier: MPL-2.0
//! What a pivot table is made of, for people who change it in a window.
use super::{EditSession, MergedRange, Result};
use crate::model::PivotSummary;
use crate::pivot_calc::{renumbered, CalculatedField};
use crate::pivot_show::{exact, key, packed, packed_item, unpacked, BaseItem, ShowAs};
use crate::{CellValue, JadawelError};
use std::collections::BTreeSet;

/// Said when another pivot table with the same data shows a field that would go.
pub const CALCULATED_USED_MESSAGE: &str =
    "Another PivotTable with the same data shows this calculated field.";

/// How many items of a field a list offers.
const MAX_ITEMS: usize = 10_000;

/// A name for commands, and what people call it in English and in Arabic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PivotWay {
    pub name: &'static str,
    pub english: &'static str,
    pub arabic: &'static str,
    /// Whether it goes along the items of a field.
    pub needs_field: bool,
    /// Whether it compares with one item of that field.
    pub needs_item: bool,
}

/// The functions that can summarize a field.
pub fn pivot_functions() -> Vec<PivotWay> {
    let all = [
        ("sum", "Sum", "المجموع"),
        ("count", "Count", "العدد"),
        ("average", "Average", "المتوسط"),
        ("max", "Max", "الأقصى"),
        ("min", "Min", "الأدنى"),
        ("product", "Product", "حاصل الضرب"),
        ("numbers", "Count Numbers", "عدد الأرقام"),
        ("stdDev", "StdDev", "الانحراف المعياري للعينة"),
        ("stdDevp", "StdDevp", "الانحراف المعياري"),
        ("var", "Var", "تباين العينة"),
        ("varp", "Varp", "التباين"),
    ];
    let way = |(name, english, arabic)| PivotWay {
        name,
        english,
        arabic,
        needs_field: false,
        needs_item: false,
    };
    all.into_iter().map(way).collect()
}

/// The ways to show the values, in the order of Excel's menu.
pub fn pivot_show_ways() -> Vec<PivotWay> {
    let normal = PivotWay {
        name: "normal",
        english: "No Calculation",
        arabic: "بلا حساب",
        needs_field: false,
        needs_item: false,
    };
    let all = [
        ShowAs::PercentOfTotal,
        ShowAs::PercentOfCol,
        ShowAs::PercentOfRow,
        ShowAs::Percent,
        ShowAs::PercentOfParentRow,
        ShowAs::PercentOfParentCol,
        ShowAs::PercentOfParent,
        ShowAs::Difference,
        ShowAs::PercentDiff,
        ShowAs::RunTotal,
        ShowAs::PercentOfRunningTotal,
        ShowAs::RankAscending,
        ShowAs::RankDescending,
        ShowAs::Index,
    ];
    let way = |mode: ShowAs| PivotWay {
        name: mode.name(),
        english: mode.title(false),
        arabic: mode.title(true),
        needs_field: mode.needs_field(),
        needs_item: mode.needs_item(),
    };
    let rest = all.into_iter().map(way);
    std::iter::once(normal).chain(rest).collect()
}

/// What an item of a field is. The number `45300` and the text `45300` are two items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PivotItemKind {
    Number,
    Text,
    Logical,
    Error,
    Blank,
}

impl PivotItemKind {
    const ALL: [Self; 5] = [
        Self::Number,
        Self::Text,
        Self::Logical,
        Self::Error,
        Self::Blank,
    ];

    /// The kind that a key has.
    fn of(kind: u8) -> Self {
        let known = Self::ALL.get(usize::from(kind));
        known.copied().unwrap_or(Self::Text)
    }
}

/// An item of a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PivotItem {
    /// As the cells of the source show it.
    pub name: String,
    /// `None` if nobody knows it, such as for a name that somebody typed.
    pub kind: Option<PivotItemKind>,
}

impl PivotItem {
    fn of(v: &CellValue) -> Self {
        let (kind, _, name) = key(v);
        Self {
            name,
            kind: Some(PivotItemKind::of(kind)),
        }
    }
}

impl From<&str> for PivotItem {
    fn from(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            kind: None,
        }
    }
}

/// The item that values are compared with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PivotBase {
    Previous,
    Next,
    Item(PivotItem),
}

/// One kind of values in a report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PivotMeasureSetup {
    /// The place in the columns of the source, and behind them in the calculated fields.
    pub field: usize,
    /// One of `pivot_functions`. Calculated fields always have the sum.
    pub function: String,
    /// One of `pivot_show_ways`.
    pub show_as: String,
    pub base_field: Option<usize>,
    pub base_item: Option<PivotBase>,
    /// The heading in the report. It is only for reading.
    pub name: String,
}

/// Everything that a pivot table is made of. Fields count from zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PivotSetup {
    /// The sheet with the source, and the area there with the headings.
    pub source: usize,
    pub range: MergedRange,
    pub fields: Vec<String>,
    pub rows: Vec<usize>,
    pub columns: Vec<usize>,
    /// The items that are left. An empty list has all of them.
    pub filters: Vec<(usize, Vec<String>)>,
    pub measures: Vec<PivotMeasureSetup>,
    pub calculated: Vec<CalculatedField>,
}

impl PivotSetup {
    /// The words of the command for it.
    pub fn command(&self) -> String {
        let list = |fields: &[usize]| {
            let numbers: Vec<String> = fields.iter().map(|at| (at + 1).to_string()).collect();
            numbers.join(",")
        };
        let mut words = vec![match self.rows.is_empty() {
            true => "rows=-".to_owned(),
            false => format!("rows={}", list(&self.rows)),
        }];
        if !self.columns.is_empty() {
            words.push(format!("columns={}", list(&self.columns)));
        }
        let ways = pivot_show_ways();
        let values = self.measures.iter().map(|measure| {
            let mut out = format!("{}:{}", measure.field + 1, measure.function);
            let way = ways.iter().find(|way| way.name == measure.show_as);
            let Some(way) = way.filter(|way| way.name != "normal") else {
                return out;
            };
            out.push_str(&format!(":{}", way.name));
            let Some(base) = measure.base_field.filter(|_| way.needs_field) else {
                return out;
            };
            out.push_str(&format!(":{}", base + 1));
            match measure.base_item.as_ref().filter(|_| way.needs_item) {
                None => {}
                Some(PivotBase::Previous) => out.push_str(":(previous)"),
                Some(PivotBase::Next) => out.push_str(":(next)"),
                Some(PivotBase::Item(item)) => {
                    out.push(':');
                    out.push_str(&match item.kind {
                        Some(kind) => exact(kind as u8, &item.name),
                        None => packed(&item.name),
                    });
                }
            }
            out
        });
        let values: Vec<String> = values.collect();
        words.push(format!("values={}", values.join(",")));
        for (field, items) in &self.filters {
            let items: Vec<String> = items.iter().map(|item| packed_item(item)).collect();
            let items = match items.is_empty() {
                true => "*".to_owned(),
                false => items.join("|"),
            };
            words.push(format!("filter={}:{items}", field + 1));
        }
        for own in &self.calculated {
            words.push(format!(
                "calc={}:{}",
                packed(&own.name),
                packed(&own.formula)
            ));
        }
        words.join(" ")
    }

    fn of(pivot: &PivotSummary, source: usize, fields: Vec<String>) -> Self {
        let number = |c: &u32| pivot.number_of(*c) as usize;
        let measures = pivot.measures.iter().map(|measure| {
            let show = measure.show.as_ref();
            PivotMeasureSetup {
                field: number(&measure.field),
                function: match measure.op.as_str() {
                    "countNums" => "numbers".to_owned(),
                    op => op.to_owned(),
                },
                show_as: show.map_or("normal", |show| show.mode.name()).to_owned(),
                base_field: show.and_then(|show| show.field).map(|c| number(&c)),
                base_item: show
                    .and_then(|show| show.item.as_ref())
                    .map(|item| match item {
                        BaseItem::Previous => PivotBase::Previous,
                        BaseItem::Next => PivotBase::Next,
                        BaseItem::Typed(v) => PivotBase::Item(PivotItem::of(v)),
                        BaseItem::Exact(kind, name) => PivotBase::Item(PivotItem {
                            name: name.clone(),
                            kind: Some(PivotItemKind::of(*kind)),
                        }),
                        BaseItem::Named(name) => PivotBase::Item(name.as_str().into()),
                    }),
                name: measure.name.clone(),
            }
        });
        Self {
            source,
            range: pivot.range,
            fields,
            rows: pivot.rows.iter().map(number).collect(),
            columns: pivot.columns.iter().map(number).collect(),
            filters: pivot
                .filters
                .iter()
                .map(|(c, items)| (number(c), items.clone()))
                .collect(),
            measures: measures.collect(),
            calculated: pivot.calculated.clone(),
        }
    }
}

impl EditSession {
    fn headings(&self, source: usize, range: MergedRange) -> Vec<String> {
        let sheet = self.workbook().sheets.get(source);
        let name = |c: u32| {
            let cell = sheet.and_then(|sheet| sheet.get_cell(range.start_row, c));
            cell.map(|cell| cell.value.to_plain_string())
                .unwrap_or_default()
        };
        (range.start_col..=range.end_col).map(name).collect()
    }

    /// What the pivot table at a cell is made of. `None` if there is none, or none that can be
    /// changed.
    pub fn pivot_setup(&self, index: usize, row: u32, col: u32) -> Option<PivotSetup> {
        let (source, range, _) = self.pivot_layout(index, row, col)?;
        let (_, key) = self.pivot_place(index, row, col)?;
        let pivot = self.workbook().sheets[index].summaries.get(&key)?;
        Some(PivotSetup::of(pivot, source, self.headings(source, range)))
    }

    /// The items of a field, in the order of a report. Two kinds of values that look the same
    /// are two items.
    pub fn pivot_field_items(&self, setup: &PivotSetup, field: usize) -> Vec<PivotItem> {
        let Some(sheet) = self.workbook().sheets.get(setup.source) else {
            return Vec::new();
        };
        let column = u32::try_from(field).ok();
        let column = column.and_then(|field| setup.range.start_col.checked_add(field));
        let Some(column) = column.filter(|c| *c <= setup.range.end_col) else {
            return Vec::new();
        };
        let rows = setup.range.start_row + 1..=setup.range.end_row;
        let keys: BTreeSet<_> = rows
            .map(|r| match sheet.get_cell(r, column) {
                Some(cell) => key(&cell.value),
                None => key(&CellValue::Empty),
            })
            .collect();
        let item = |(kind, _, name)| PivotItem {
            name,
            kind: Some(PivotItemKind::of(kind)),
        };
        keys.into_iter().take(MAX_ITEMS).map(item).collect()
    }

    /// Give the pivot table at a cell another setup. Returns its sheet.
    pub fn set_pivot_setup(
        &mut self,
        index: usize,
        (row, col): (u32, u32),
        setup: &PivotSetup,
        rtl: bool,
    ) -> Result<usize> {
        let command = format!("edit {}", setup.command());
        self.create_pivot(
            index,
            MergedRange::clamped(row, col, row, col),
            &command,
            rtl,
        )
    }

    /// Change one report, and the calculated fields of all that have the same numbers in the
    /// file with it.
    pub(in crate::edit) fn pivot_with_mates(
        &mut self,
        index: usize,
        area: MergedRange,
        command: &str,
        rtl: bool,
    ) -> Result<usize> {
        let place = self.pivot_place(index, area.start_row, area.start_col);
        let Some((_, key)) = place.filter(|_| command.starts_with("edit ")) else {
            return self.pivot_summary(index, area, command, rtl);
        };
        let own = &self.wb.sheets[index].summaries[&key];
        let mut mates = Vec::new();
        for (at, sheet) in self.wb.sheets.iter().enumerate() {
            for (other, pivot) in &sheet.summaries {
                let is_mate = match (&own.origin, &pivot.origin) {
                    (Some(a), Some(b)) => a.cache.eq_ignore_ascii_case(&b.cache),
                    (None, None) => own.slicers.iter().any(|id| pivot.slicers.contains(id)),
                    _ => false,
                };
                if is_mate && (at, *other) != (index, key) {
                    mates.push((at, *other));
                }
            }
        }
        if mates.is_empty() {
            return self.pivot_summary(index, area, command, rtl);
        }
        let old = own.calculated.clone();
        // They get the calculated fields too, so nothing happens if one of them cannot.
        if calculated_in(command).as_ref() != Some(&old) {
            self.check_pivot_sheets(mates.iter().map(|(at, _)| *at))?;
        }
        self.as_one_step(|edit| {
            let done = edit.pivot_summary(index, area, command, rtl)?;
            let new = edit.wb.sheets[index].summaries.get(&key);
            let new = new.map(|own| own.calculated.clone()).unwrap_or_default();
            if new == old {
                return Ok(done);
            }
            for (at, key) in mates {
                let mut pivot = edit.wb.sheets[at].summaries[&key].clone();
                for measure in &mut pivot.measures {
                    measure.field = renumbered(measure.field, &pivot.calculated, &new);
                }
                if pivot.measures.iter().any(|m| m.field == u32::MAX) {
                    return Err(JadawelError::MalformedContent(
                        CALCULATED_USED_MESSAGE.into(),
                    ));
                }
                pivot.calculated = new.clone();
                let command = format!("edit {}", pivot.command());
                let a = pivot.output;
                let cell = MergedRange::clamped(a.start_row, a.start_col, a.start_row, a.start_col);
                edit.pivot_summary(at, cell, &command, pivot.is_arabic())?;
            }
            tracing::debug!(
                calc_fields = new.len(),
                "gave pivot tables the same calculated fields"
            );
            Ok(done)
        })
    }
}

/// The calculated fields that a command asks for. `None` if it does not say them right.
pub(super) fn calculated_in(command: &str) -> Option<Vec<CalculatedField>> {
    let words = command.split_whitespace();
    let words = words.filter_map(|word| word.strip_prefix("calc="));
    words
        .map(|own| {
            let (name, formula) = own.split_once(':')?;
            Some(CalculatedField {
                name: unpacked(name)?,
                formula: unpacked(formula)?,
            })
        })
        .collect()
}

impl PivotSummary {
    /// Whether its headings are in Arabic.
    pub(crate) fn is_arabic(&self) -> bool {
        let first = self.measures.first().and_then(|m| m.name.chars().next());
        first.is_some_and(|c| ('\u{600}'..='\u{6ff}').contains(&c))
    }
}
