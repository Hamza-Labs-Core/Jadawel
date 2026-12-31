// SPDX-License-Identifier: MPL-2.0
//! A closed set of deterministic operations on a staged, value-only table.
use super::{bad, formula::Formula, Import};
use crate::edit::{automation, MAX_EDIT_WORKBOOK_CELLS};
use crate::model::{Cell, CellValue as Value, Workbook, MAX_CELL_TEXT_CHARS, MAX_EXCEL_COLS};
use crate::Result;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Comparison {
    Equal,
    NotEqual,
    Less,
    Greater,
    Contains,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Aggregate {
    Sum,
    Count,
    Average,
    Min,
    Max,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DataType {
    Number,
    Text,
    Boolean,
}

/// Which rows of two tables a join keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JoinKind {
    Inner,
    LeftOuter,
    RightOuter,
    FullOuter,
    LeftAnti,
    RightAnti,
}

impl JoinKind {
    pub const ALL: [Self; 6] = [
        Self::LeftOuter,
        Self::RightOuter,
        Self::FullOuter,
        Self::Inner,
        Self::LeftAnti,
        Self::RightAnti,
    ];

    /// As Power Query names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Inner => "Inner",
            Self::LeftOuter => "LeftOuter",
            Self::RightOuter => "RightOuter",
            Self::FullOuter => "FullOuter",
            Self::LeftAnti => "LeftAnti",
            Self::RightAnti => "RightAnti",
        }
    }

    pub fn of(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// One new column of grouped rows. `column` is empty for a count of all rows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupValue {
    pub new: String,
    pub op: Aggregate,
    pub column: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Transform {
    FilterRows {
        column: String,
        op: Comparison,
        value: String,
    },
    SelectColumns {
        columns: Vec<String>,
    },
    RenameColumn {
        column: String,
        new: String,
    },
    SplitColumn {
        column: String,
        delimiter: String,
        new: String,
    },
    ChangeType {
        column: String,
        to: DataType,
    },
    SortRows {
        column: String,
        #[serde(default)]
        descending: bool,
    },
    GroupByAggregate {
        key: String,
        column: String,
        op: Aggregate,
        new: String,
    },
    RemoveDuplicates {
        columns: Vec<String>,
    },
    TrimClean {
        column: String,
    },
    RemoveColumns {
        columns: Vec<String>,
    },
    /// Keep the rows for which the formula is true.
    KeepRows {
        formula: String,
    },
    AddColumn {
        new: String,
        formula: String,
    },
    /// Change each value of a column. The formula calls it `_`.
    TransformColumn {
        column: String,
        formula: String,
    },
    GroupRows {
        keys: Vec<String>,
        values: Vec<GroupValue>,
    },
    RemoveSameRows {},
    FirstRows {
        count: u32,
    },
    SkipRows {
        count: u32,
    },
    /// Join with another table of the workbook: `table:Name` or `query:Sheet`. `columns` are
    /// those that come along, and `names` what they are called here.
    Merge {
        source: String,
        kind: JoinKind,
        left: Vec<String>,
        right: Vec<String>,
        columns: Vec<String>,
        names: Vec<String>,
    },
    /// Put the rows of other tables below. Columns with one name become one.
    Append {
        sources: Vec<String>,
    },
    /// Make a row of each value in some columns: `name` gets the heading of its column, and
    /// `value` the value. These are the columns, or the ones that stay as they are if `others`
    /// says so. Cells without a value make no row.
    Unpivot {
        columns: Vec<String>,
        #[serde(default)]
        others: bool,
        name: String,
        value: String,
    },
}

impl Transform {
    pub fn parse(json: &str) -> Result<Vec<Self>> {
        if json.len() > automation::MAX_BYTES {
            return Err(bad());
        }
        let steps: Vec<Self> = serde_json::from_str(json).map_err(|_| bad())?;
        check(&steps)?;
        Ok(steps)
    }
    pub fn serialize_steps(steps: &[Self]) -> Result<String> {
        check(steps)?;
        serde_json::to_string(steps).map_err(|_| bad())
    }
}
pub(super) fn check(steps: &[Transform]) -> Result<()> {
    if steps.len() > 64 {
        return Err(bad());
    }
    automation::encode(&steps)?;
    Ok(())
}

fn text(s: &str) -> Result<Value> {
    if s.encode_utf16().count() > MAX_CELL_TEXT_CHARS || s.contains('\0') {
        return Err(bad());
    }
    Ok(Value::text(s))
}

fn convert(value: &str, kind: &DataType) -> Result<Value> {
    match kind {
        DataType::Number => value
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(Value::Number)
            .ok_or_else(bad),
        DataType::Text => text(value),
        DataType::Boolean => match value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Ok(Value::Bool(true)),
            "false" | "0" => Ok(Value::Bool(false)),
            _ => Err(bad()),
        },
    }
}

// Keep the type in the key. A text identifier "1" differs from a numeric 1.
fn key(value: &Value) -> (u8, String) {
    match value {
        Value::Empty => (0, String::new()),
        Value::Number(n) => (1, n.to_string()),
        Value::Bool(b) => (2, b.to_string()),
        Value::Error(_) => (3, value.to_plain_string()),
        _ => (4, value.to_plain_string()),
    }
}
fn compare(left: &Value, right: &Value) -> Ordering {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a.total_cmp(b),
        (Value::Text(a), Value::Text(b)) => a.cmp(b),
        _ => key(left).cmp(&key(right)),
    }
}

// Deserializing straight into a map silently discards all but the last
// occurrence of a duplicate key. Treat that as an ambiguous header.
struct Record(BTreeMap<String, serde_json::Value>);
impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct Fields;
        impl<'de> serde::de::Visitor<'de> for Fields {
            type Value = Record;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an object with distinct column names")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut map: M,
            ) -> std::result::Result<Record, M::Error> {
                let mut fields = BTreeMap::new();
                while let Some((name, value)) = map.next_entry::<String, serde_json::Value>()? {
                    if fields.len() >= MAX_EXCEL_COLS as usize
                        || value.is_array()
                        || value.is_object()
                        || fields.insert(name, value).is_some()
                    {
                        return Err(serde::de::Error::custom("invalid query row"));
                    }
                }
                if fields.is_empty() {
                    return Err(serde::de::Error::custom("empty query row"));
                }
                Ok(Record(fields))
            }
        }
        deserializer.deserialize_map(Fields)
    }
}

pub(super) struct Data {
    headers: Vec<String>,
    rows: Vec<Vec<Value>>,
}

/// How much work the steps can still make, counted in cells.
struct Budget(usize);
impl Budget {
    fn take(&mut self, work: usize) -> Result<()> {
        self.0 = self.0.checked_sub(work).ok_or_else(bad)?;
        Ok(())
    }
}

/// Whether a sheet has room for this many columns. Asked before rows of this width are made.
fn fits(width: usize) -> Result<()> {
    (width > 0 && width <= MAX_EXCEL_COLS as usize)
        .then_some(())
        .ok_or_else(bad)
}

/// The values that the rows of each group share, and how many numbers it has for each new column
/// with what they make together.
type Groups = Vec<(Vec<Value>, Vec<(usize, f64)>)>;

/// Finds the other tables of joins.
type Sources<'a> = &'a dyn Fn(&str) -> Result<Data>;

impl Data {
    fn check(&self) -> Result<()> {
        let width = self.headers.len();
        if width == 0
            || width > MAX_EXCEL_COLS as usize
            || self.rows.len() + 1 > MAX_EDIT_WORKBOOK_CELLS / width
        {
            return Err(bad());
        }
        let mut names = BTreeSet::new();
        for h in &self.headers {
            if h.trim().is_empty()
                || h.chars().any(char::is_control)
                || !names.insert(h.trim().to_lowercase())
            {
                return Err(bad());
            }
        }
        Ok(())
    }
    fn index(&self, name: &str) -> Result<usize> {
        let wanted = name.trim().to_lowercase();
        self.headers
            .iter()
            .position(|s| s.trim().to_lowercase() == wanted)
            .ok_or_else(bad)
    }
    fn indices(&self, names: &[String]) -> Result<Vec<usize>> {
        if names.is_empty() || names.len() > self.headers.len() {
            return Err(bad());
        }
        let by_name: BTreeMap<_, _> = self
            .headers
            .iter()
            .enumerate()
            .map(|(i, n)| (n.trim().to_lowercase(), i))
            .collect();
        let mut seen = BTreeSet::new();
        names
            .iter()
            .map(|n| {
                let i = *by_name.get(&n.trim().to_lowercase()).ok_or_else(bad)?;
                seen.insert(i).then_some(i).ok_or_else(bad)
            })
            .collect()
    }
    fn apply(&mut self, step: &Transform, sources: Sources, budget: &mut Budget) -> Result<()> {
        use Transform::*;
        match step {
            TrimClean { column } => {
                let i = self.index(column)?;
                for row in &mut self.rows {
                    if let Value::Text(s) = &row[i] {
                        let clean: String = s.chars().filter(|ch| !ch.is_control()).collect();
                        row[i] = text(clean.trim())?;
                    }
                }
            }
            FilterRows { column, op, value } => {
                let i = self.index(column)?;
                let needle = text(value)?;
                let number = convert(value, &DataType::Number).ok();
                if matches!(op, Comparison::Greater | Comparison::Less)
                    && number.is_none()
                    && self
                        .rows
                        .iter()
                        .any(|row| matches!(row[i], Value::Number(_)))
                {
                    return Err(bad());
                }
                self.rows.retain(|row| {
                    let v = &row[i];
                    let target = if matches!(v, Value::Number(_)) {
                        number.as_ref().unwrap_or(&needle)
                    } else {
                        &needle
                    };
                    match op {
                        Comparison::Equal => {
                            v.to_plain_string() == *value || compare(v, target).is_eq()
                        }
                        Comparison::NotEqual => {
                            v.to_plain_string() != *value && !compare(v, target).is_eq()
                        }
                        Comparison::Less => !v.is_empty() && compare(v, target).is_lt(),
                        Comparison::Greater => !v.is_empty() && compare(v, target).is_gt(),
                        Comparison::Contains => v.to_plain_string().contains(value),
                    }
                });
            }
            SelectColumns { columns } => {
                let indices = self.indices(columns)?;
                self.keep_columns(&indices);
            }
            RenameColumn { column, new } => {
                let i = self.index(column)?;
                self.headers[i] = new.clone();
            }
            SplitColumn {
                column,
                delimiter,
                new,
            } => {
                let i = self.index(column)?;
                if delimiter.is_empty() {
                    return Err(bad());
                }
                self.headers.insert(i + 1, new.clone());
                self.check()?;
                for row in &mut self.rows {
                    let s = row[i].to_plain_string();
                    let (left, right) = s.split_once(delimiter).unwrap_or((&s, ""));
                    row[i] = text(left)?;
                    row.insert(i + 1, text(right)?);
                }
            }
            ChangeType { column, to } => {
                let i = self.index(column)?;
                for row in &mut self.rows {
                    if !row[i].is_empty() {
                        row[i] = convert(&row[i].to_plain_string(), to)?;
                    }
                }
            }
            SortRows { column, descending } => {
                let i = self.index(column)?;
                self.rows.sort_by(|a, b| {
                    let order = compare(&a[i], &b[i]);
                    if *descending {
                        order.reverse()
                    } else {
                        order
                    }
                });
            }
            RemoveDuplicates { columns } => {
                let indices = self.indices(columns)?;
                let mut seen = BTreeSet::new();
                self.rows.retain(|row| {
                    seen.insert(indices.iter().map(|&i| key(&row[i])).collect::<Vec<_>>())
                });
            }
            GroupByAggregate {
                key: group,
                column,
                op,
                new,
            } => {
                let (g, i) = (self.index(group)?, self.index(column)?);
                let mut groups = BTreeMap::new();
                for row in &self.rows {
                    let (_, n, total) =
                        groups
                            .entry(key(&row[g]))
                            .or_insert((row[g].clone(), 0usize, 0_f64));
                    if *op != Aggregate::Count {
                        let Value::Number(x) = row[i] else {
                            return Err(bad());
                        };
                        *total = match op {
                            Aggregate::Min if *n > 0 => total.min(x),
                            Aggregate::Max if *n > 0 => total.max(x),
                            _ => *total + x,
                        };
                        if !total.is_finite() {
                            return Err(bad());
                        }
                    }
                    *n += 1;
                }
                self.rows = groups
                    .into_values()
                    .map(|(value, n, total)| {
                        let result = match op {
                            Aggregate::Average => total / n as f64,
                            Aggregate::Count => n as f64,
                            _ => total,
                        };
                        vec![value, Value::Number(result)]
                    })
                    .collect();
                self.headers = vec![self.headers[g].clone(), new.clone()];
            }
            RemoveColumns { columns } => {
                let gone: BTreeSet<_> = self.indices(columns)?.into_iter().collect();
                let left = (0..self.headers.len()).filter(|i| !gone.contains(i));
                let left: Vec<usize> = left.collect();
                self.keep_columns(&left);
            }
            KeepRows { formula } => {
                let formula = self.formula(formula, budget)?;
                let mut left = Vec::with_capacity(self.rows.len());
                for row in std::mem::take(&mut self.rows) {
                    if formula.holds(&row)? {
                        left.push(row);
                    }
                }
                self.rows = left;
            }
            AddColumn { new, formula } => {
                let formula = self.formula(formula, budget)?;
                self.headers.push(new.clone());
                self.check()?;
                for row in &mut self.rows {
                    let own = formula.value(row, &Value::Empty);
                    row.push(own.unwrap_or_else(Value::Error));
                }
            }
            TransformColumn { column, formula } => {
                let i = self.index(column)?;
                let formula = self.formula(formula, budget)?;
                for row in &mut self.rows {
                    let own = formula.value(row, &row[i]);
                    row[i] = own.unwrap_or_else(Value::Error);
                }
            }
            GroupRows { keys, values } => self.group(keys, values, budget)?,
            RemoveSameRows {} => {
                let mut seen = BTreeSet::new();
                self.rows
                    .retain(|row| seen.insert(row.iter().map(key).collect::<Vec<_>>()));
            }
            FirstRows { count } => self.rows.truncate(*count as usize),
            SkipRows { count } => {
                let count = self.rows.len().min(*count as usize);
                self.rows.drain(..count);
            }
            Merge {
                source,
                kind,
                left,
                right,
                columns,
                names,
            } => {
                let other = sources(source)?;
                budget.take((other.rows.len() + 1) * other.headers.len())?;
                self.merge(&other, *kind, (left, right), (columns, names), budget)?;
            }
            Append { sources: names } => {
                if names.is_empty() {
                    return Err(bad());
                }
                for name in names {
                    let other = sources(name)?;
                    budget.take((other.rows.len() + 1) * other.headers.len())?;
                    self.append(other, budget)?;
                }
            }
            Unpivot {
                columns,
                others,
                name,
                value,
            } => self.unpivot(columns, *others, [name, value], budget)?,
        }
        self.check()
    }

    fn keep_columns(&mut self, indices: &[usize]) {
        self.headers = indices.iter().map(|&i| self.headers[i].clone()).collect();
        for row in &mut self.rows {
            *row = indices.iter().map(|&i| row[i].clone()).collect();
        }
    }

    fn formula(&self, text: &str, budget: &mut Budget) -> Result<Formula> {
        let formula = Formula::parse(text, &|name| self.index(name))?;
        budget.take((self.rows.len() + 1).saturating_mul(formula.nodes))?;
        Ok(formula)
    }

    /// Groups come in the order of their first rows.
    fn group(&mut self, keys: &[String], values: &[GroupValue], budget: &mut Budget) -> Result<()> {
        let keys = self.indices(keys)?;
        if values.len() > 64 {
            return Err(bad());
        }
        let width = keys.len() + values.len();
        fits(width)?;
        // Every row can be a group of its own, with a total for each value.
        budget.take(self.rows.len().saturating_mul(width))?;
        let columns: Result<Vec<Option<usize>>> = values
            .iter()
            .map(|own| match (own.column.is_empty(), &own.op) {
                (true, Aggregate::Count) => Ok(None),
                (true, _) => Err(bad()),
                (false, _) => self.index(&own.column).map(Some),
            })
            .collect();
        let columns = columns?;
        let mut places = HashMap::new();
        let mut groups = Groups::new();
        for row in &self.rows {
            let own: Vec<_> = keys.iter().map(|&i| key(&row[i])).collect();
            let at = *places.entry(own).or_insert_with(|| {
                let shown = keys.iter().map(|&i| row[i].clone()).collect();
                groups.push((shown, vec![(0, 0.); values.len()]));
                groups.len() - 1
            });
            for ((n, total), (own, column)) in
                groups[at].1.iter_mut().zip(values.iter().zip(&columns))
            {
                let v = column.map(|i| &row[i]);
                if v.is_some_and(Value::is_empty) {
                    continue;
                }
                if own.op != Aggregate::Count {
                    let Some(Value::Number(x)) = v else {
                        return Err(bad());
                    };
                    *total = match own.op {
                        Aggregate::Min if *n > 0 => total.min(*x),
                        Aggregate::Max if *n > 0 => total.max(*x),
                        _ => *total + x,
                    };
                    if !total.is_finite() {
                        return Err(bad());
                    }
                }
                *n += 1;
            }
        }
        let finished = |(own, (n, total)): (&GroupValue, (usize, f64))| match own.op {
            Aggregate::Count => Value::Number(n as f64),
            _ if n == 0 => Value::Empty,
            Aggregate::Average => Value::Number(total / n as f64),
            _ => Value::Number(total),
        };
        self.rows = groups
            .into_iter()
            .map(|(mut row, totals)| {
                row.extend(values.iter().zip(totals).map(finished));
                row
            })
            .collect();
        let mut headers: Vec<String> = keys.iter().map(|&i| self.headers[i].clone()).collect();
        headers.extend(values.iter().map(|own| own.new.clone()));
        self.headers = headers;
        Ok(())
    }

    fn merge(
        &mut self,
        other: &Self,
        kind: JoinKind,
        (left, right): (&[String], &[String]),
        (columns, names): (&[String], &[String]),
        budget: &mut Budget,
    ) -> Result<()> {
        let (left, right) = (self.indices(left)?, other.indices(right)?);
        if left.len() != right.len() || columns.len() != names.len() {
            return Err(bad());
        }
        let taken = match columns.is_empty() {
            true => Vec::new(),
            false => other.indices(columns)?,
        };
        let width = self.headers.len() + taken.len();
        fits(width)?;
        let own_key = |row: &[Value], keys: &[usize]| -> Vec<_> {
            keys.iter().map(|&i| key(&row[i])).collect()
        };
        let mut places: HashMap<Vec<(u8, String)>, Vec<usize>> = HashMap::new();
        for (at, row) in other.rows.iter().enumerate() {
            places.entry(own_key(row, &right)).or_default().push(at);
        }
        let most = MAX_EDIT_WORKBOOK_CELLS / width;
        let mut is_found = vec![false; other.rows.len()];
        let mut rows = Vec::new();
        // Asked before a row is made: the same keys on both sides can make very many.
        let mut makes = |count: &mut usize| -> Result<()> {
            *count += 1;
            if *count > most {
                return Err(bad());
            }
            budget.take(width)
        };
        let mut count = 0;
        let of = |at: usize| taken.iter().map(move |&i| other.rows[at][i].clone());
        let before = self.headers.len();
        for row in std::mem::take(&mut self.rows) {
            let found = places.get(&own_key(&row, &left));
            // The rows with one key are found together, so each of them is marked only once.
            // The same key on both sides would make very many steps, also without new rows.
            if let Some(all) = found.filter(|all| !is_found[all[0]]) {
                for at in all {
                    is_found[*at] = true;
                }
            }
            let shows_found = !matches!(kind, JoinKind::LeftAnti | JoinKind::RightAnti);
            match found {
                Some(all) if shows_found => {
                    // Without their columns, more matches make no more rows.
                    let matches = if taken.is_empty() { 1 } else { all.len() };
                    for at in &all[..matches] {
                        makes(&mut count)?;
                        let mut new = row.clone();
                        new.extend(of(*at));
                        rows.push(new);
                    }
                }
                None if matches!(
                    kind,
                    JoinKind::LeftOuter | JoinKind::FullOuter | JoinKind::LeftAnti
                ) =>
                {
                    makes(&mut count)?;
                    let mut new = row;
                    new.resize(width, Value::Empty);
                    rows.push(new);
                }
                _ => {}
            }
        }
        if matches!(
            kind,
            JoinKind::RightOuter | JoinKind::FullOuter | JoinKind::RightAnti
        ) {
            for at in (0..other.rows.len()).filter(|at| !is_found[*at]) {
                makes(&mut count)?;
                let mut new = vec![Value::Empty; before];
                new.extend(of(at));
                rows.push(new);
            }
        }
        self.rows = rows;
        self.headers.extend(names.iter().cloned());
        Ok(())
    }

    fn append(&mut self, other: Self, budget: &mut Budget) -> Result<()> {
        let mut known: HashMap<String, usize> = HashMap::new();
        for (at, name) in self.headers.iter().enumerate() {
            known.insert(name.trim().to_lowercase(), at);
        }
        let mut places = Vec::with_capacity(other.headers.len());
        for name in other.headers {
            let at = *known
                .entry(name.trim().to_lowercase())
                .or_insert(self.headers.len());
            if at == self.headers.len() {
                self.headers.push(name);
            }
            places.push(at);
        }
        let width = self.headers.len();
        fits(width)?;
        let count = self.rows.len() + other.rows.len();
        if count > MAX_EDIT_WORKBOOK_CELLS / width {
            return Err(bad());
        }
        budget.take(count * width)?;
        for row in &mut self.rows {
            row.resize(width, Value::Empty);
        }
        for row in other.rows {
            let mut new = vec![Value::Empty; width];
            for (at, v) in places.iter().zip(row) {
                new[*at] = v;
            }
            self.rows.push(new);
        }
        Ok(())
    }

    fn unpivot(
        &mut self,
        columns: &[String],
        others: bool,
        [name, value]: [&String; 2],
        budget: &mut Budget,
    ) -> Result<()> {
        // No columns at all are also a choice when the others are taken.
        let named = match others && columns.is_empty() {
            true => Vec::new(),
            false => self.indices(columns)?,
        };
        let known: BTreeSet<usize> = named.iter().copied().collect();
        let rest = (0..self.headers.len()).filter(|at| !known.contains(at));
        let rest: Vec<usize> = rest.collect();
        let (kept, taken) = if others { (named, rest) } else { (rest, named) };
        if taken.is_empty() {
            return Err(bad());
        }
        let width = kept.len() + 2;
        fits(width)?;
        let titles: Vec<Value> = taken
            .iter()
            .map(|&i| text(&self.headers[i]))
            .collect::<Result<_>>()?;
        let mut headers: Vec<String> = kept.iter().map(|&i| self.headers[i].clone()).collect();
        headers.extend([name.clone(), value.clone()]);
        let most = MAX_EDIT_WORKBOOK_CELLS / width;
        let mut rows = Vec::new();
        for row in std::mem::take(&mut self.rows) {
            for (&i, title) in taken.iter().zip(&titles) {
                if row[i].is_empty() {
                    continue;
                }
                if rows.len() >= most {
                    return Err(bad());
                }
                budget.take(width)?;
                let mut new: Vec<Value> = Vec::with_capacity(width);
                new.extend(kept.iter().map(|&i| row[i].clone()));
                new.extend([title.clone(), row[i].clone()]);
                rows.push(new);
            }
        }
        self.rows = rows;
        self.headers = headers;
        Ok(())
    }

    /// The staged rows of an import.
    pub fn of(import: &Import) -> Self {
        let row = |r| {
            (0..import.q.columns)
                .map(|c| {
                    let cell = import.sheet.get_cell(r, c);
                    cell.map(|v| v.value.clone()).unwrap_or_default()
                })
                .collect::<Vec<_>>()
        };
        Self {
            headers: row(0).into_iter().map(|v| v.to_plain_string()).collect(),
            rows: (1..=import.q.rows).map(row).collect(),
        }
    }
    fn install(self, import: &mut Import) -> Result<()> {
        self.check()?;
        import.q.columns = self.headers.len() as u32;
        import.q.rows = self.rows.len() as u32;
        import.headers.clear();
        import.sheet.cells.clear();
        for (col, header) in self.headers.into_iter().enumerate() {
            import
                .headers
                .insert(header.trim().to_lowercase(), col as u32);
            import.sheet.set_cell(
                0,
                col as u32,
                Cell {
                    value: text(&header)?,
                    ..Default::default()
                },
            );
        }
        for (row, values) in self.rows.into_iter().enumerate() {
            for (col, value) in values.into_iter().enumerate() {
                if !value.is_empty() {
                    import.sheet.set_cell(
                        row as u32 + 1,
                        col as u32,
                        Cell {
                            value,
                            ..Default::default()
                        },
                    );
                }
            }
        }
        import.sheet.max_col = import.q.columns - 1;
        import.sheet.max_row = import.q.rows;
        Ok(())
    }
}

impl Import {
    /// Apply once after staging all files. A failure discards the staging area.
    pub fn transform(self, steps: Vec<Transform>) -> Result<Self> {
        self.run(steps, &|_| Err(bad()))
    }

    /// The same with the other tables of the workbook, for joins.
    pub fn transform_in(self, book: &Workbook, steps: Vec<Transform>) -> Result<Self> {
        self.run(steps, &|name| {
            Ok(Data::of(&Self::from_workbook(book, name)?))
        })
    }

    fn run(mut self, steps: Vec<Transform>, sources: Sources) -> Result<Self> {
        check(&steps)?;
        if steps.is_empty() {
            return Ok(self);
        }
        if self.headers.is_empty() || !self.q.steps.is_empty() {
            return Err(bad());
        }
        let mut data = Data::of(&self);
        data.check()?;
        let mut budget = Budget(8_000_000);
        for step in &steps {
            budget.take((data.rows.len() + 1) * data.headers.len())?;
            data.apply(step, sources, &mut budget)?;
        }
        data.install(&mut self)?;
        let join = steps.iter().find_map(|step| match step {
            Transform::Merge { kind, .. } => Some(kind.name()),
            _ => None,
        });
        tracing::info!(
            query_steps = steps.len(),
            join_kind = join.unwrap_or("none"),
            rows = self.q.rows,
            columns = self.q.columns,
            "transformed staged data"
        );
        self.q.steps = steps;
        // An Excel text connection could refresh the untransformed file.
        self.q.page = 0;
        Ok(self)
    }

    pub(super) fn json(&mut self, bytes: &[u8]) -> Result<()> {
        use serde_json::Value as Json;
        if bytes.len() > 8 * 1024 * 1024
            || !self.headers.is_empty()
            || self.q.folder
            || !self.q.selector.is_empty()
        {
            return Err(bad());
        }
        let records: Vec<Record> = serde_json::from_slice(bytes).map_err(|_| bad())?;
        let headers: Vec<_> = records.first().ok_or_else(bad)?.0.keys().cloned().collect();
        if headers.is_empty() || records.len() + 1 > MAX_EDIT_WORKBOOK_CELLS / headers.len() {
            return Err(bad());
        }
        let mut rows = Vec::with_capacity(records.len());
        for Record(record) in records {
            if !record.keys().eq(headers.iter()) {
                return Err(bad());
            }
            let mut row = Vec::new();
            for value in record.into_values() {
                row.push(match value {
                    Json::Null => Value::Empty,
                    Json::Bool(b) => Value::Bool(b),
                    Json::Number(n) => {
                        Value::Number(n.as_f64().filter(|n| n.is_finite()).ok_or_else(bad)?)
                    }
                    Json::String(s) => text(&s)?,
                    _ => return Err(bad()),
                });
            }
            rows.push(row);
        }
        Data { headers, rows }.install(self)
    }
}
