// SPDX-License-Identifier: MPL-2.0
//! A closed set of deterministic operations on a staged, value-only table.
use super::{bad, Import};
use crate::edit::{automation, MAX_EDIT_WORKBOOK_CELLS};
use crate::model::{Cell, CellValue as Value, MAX_CELL_TEXT_CHARS, MAX_EXCEL_COLS};
use crate::Result;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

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

struct Data {
    headers: Vec<String>,
    rows: Vec<Vec<Value>>,
}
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
    fn apply(&mut self, step: &Transform) -> Result<()> {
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
                self.headers = indices.iter().map(|&i| self.headers[i].clone()).collect();
                for row in &mut self.rows {
                    *row = indices.iter().map(|&i| row[i].clone()).collect();
                }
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
        }
        self.check()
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
    pub fn transform(mut self, steps: Vec<Transform>) -> Result<Self> {
        check(&steps)?;
        if steps.is_empty() {
            return Ok(self);
        }
        if self.headers.is_empty() || !self.q.steps.is_empty() {
            return Err(bad());
        }
        let row = |r| {
            (0..self.q.columns)
                .map(|c| {
                    self.sheet
                        .get_cell(r, c)
                        .map(|v| v.value.clone())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
        };
        let mut data = Data {
            headers: row(0).into_iter().map(|v| v.to_plain_string()).collect(),
            rows: (1..=self.q.rows).map(row).collect(),
        };
        data.check()?;
        let mut budget = 8_000_000usize;
        for step in &steps {
            budget = budget
                .checked_sub((data.rows.len() + 1) * data.headers.len())
                .ok_or_else(bad)?;
            data.apply(step)?;
        }
        data.install(&mut self)?;
        tracing::info!(
            steps = steps.len(),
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
