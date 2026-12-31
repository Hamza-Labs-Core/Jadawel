// SPDX-License-Identifier: MPL-2.0
//! The steps of a query as a script in the language of Power Query, and back. Only a closed
//! list of functions is known. Where the data comes from is a name that the script says, and
//! only the host can read it.
use super::formula::{self, field, quoted, Reader};
use super::transform::{Aggregate, Comparison, DataType, GroupValue, JoinKind, Transform};
use super::{bad, Query};
use crate::Result;
use std::collections::BTreeMap;

/// The longest script.
pub const MAX_SCRIPT: usize = 24 * 1024;

/// How many tables can be written inside each other, such as `Table.Skip(Table.Skip(…))`.
const MAX_NESTING: usize = 32;

/// A script that was read.
#[derive(Clone, Debug, PartialEq)]
pub struct QueryScript {
    /// The file, the folder or the `table:` that the first step names.
    pub path: String,
    /// The sheet or the table in a workbook file.
    pub selector: String,
    /// Whether the path is a folder, whose files come one below the other.
    pub folder: bool,
    pub steps: Vec<Transform>,
}

/// What a name in a script stands for.
#[derive(Clone)]
enum Known {
    Source {
        path: String,
        selector: String,
        folder: bool,
    },
    /// The table after this many functions.
    Step(usize),
}

impl QueryScript {
    pub fn parse(text: &str) -> Result<Self> {
        if text.len() > MAX_SCRIPT || text.contains('\0') {
            return Err(bad());
        }
        let mut script = Parser {
            reader: Reader::new(text),
            known: BTreeMap::new(),
            base: None,
            steps: Vec::new(),
            count: 0,
            nested: None,
            depth: 0,
        };
        script.whole()?;
        let (path, selector, folder) = script.base.ok_or_else(bad)?;
        super::transform::check(&script.steps)?;
        tracing::debug!(query_steps = script.steps.len(), "read a query script");
        Ok(Self {
            path,
            selector,
            folder,
            steps: script.steps,
        })
    }

    /// Whether a script has remarks, which are gone when its steps are written again.
    pub fn has_remarks(text: &str) -> bool {
        let mut is_text = false;
        let mut before = ' ';
        for c in text.chars() {
            if c == '"' {
                is_text = !is_text;
            } else if !is_text && before == '/' && matches!(c, '/' | '*') {
                return true;
            }
            before = if is_text { ' ' } else { c };
        }
        false
    }

    /// The script of these steps, one line for each.
    pub fn write(&self) -> String {
        write(&self.path, &self.selector, self.folder, &self.steps)
    }

    pub fn of(query: &Query) -> String {
        write(&query.path, &query.selector, query.folder, &query.steps)
    }
}

struct Parser<'a> {
    reader: Reader<'a>,
    known: BTreeMap<String, Known>,
    /// Where the rows come from first.
    base: Option<(String, String, bool)>,
    steps: Vec<Transform>,
    /// How many functions the rows went through.
    count: usize,
    /// The name of the column that a join made, until its columns are taken out.
    nested: Option<String>,
    /// How many tables are being read now, each inside the one before it.
    depth: usize,
}

impl Parser<'_> {
    fn whole(&mut self) -> Result<()> {
        if !self.reader.takes_word("let")? {
            // One table without steps.
            let own = self.table()?;
            return self.finish(own);
        }
        loop {
            let name = self.reader.step_name()?;
            self.reader.needs("=")?;
            let own = self.table()?;
            if self.known.insert(name, own).is_some() {
                return Err(bad());
            }
            if !self.reader.takes(",")? {
                break;
            }
        }
        if !self.reader.takes_word("in")? {
            return Err(bad());
        }
        let name = self.reader.step_name()?;
        let own = self.known.get(&name).cloned().ok_or_else(bad)?;
        self.finish(own)
    }

    fn finish(&mut self, own: Known) -> Result<()> {
        self.rows(own)?;
        self.reader.is_at_end()?.then_some(()).ok_or_else(bad)
    }

    /// The rows as they are now. Older ones are gone.
    fn rows(&mut self, own: Known) -> Result<()> {
        match own {
            Known::Step(at) if at == self.count && self.base.is_some() => Ok(()),
            Known::Source {
                path,
                selector,
                folder,
            } if self.base.is_none() => {
                self.base = Some((path, selector, folder));
                Ok(())
            }
            _ => Err(bad()),
        }
    }

    /// A table: a source, a name, or a function of another table. Asks how deep it is before it
    /// reads on, so that no script can use up the stack.
    fn table(&mut self) -> Result<Known> {
        if self.depth >= MAX_NESTING {
            return Err(bad());
        }
        self.depth += 1;
        let own = self.one_table();
        self.depth -= 1;
        own
    }

    fn one_table(&mut self) -> Result<Known> {
        self.reader.space()?;
        if self.reader.rest().starts_with("#\"") {
            let name = self.reader.step_name()?;
            return Ok(self.named(name));
        }
        let start = self.reader.at;
        let name = self.reader.name()?;
        if name.starts_with("Table.") {
            self.function(name)?;
            self.count += 1;
            return Ok(Known::Step(self.count));
        }
        self.reader.at = start;
        if matches!(name, "Excel.CurrentWorkbook" | "Excel.Workbook")
            || matches!(name, "Csv.Document" | "Json.Document" | "Folder.Files")
        {
            return self.source();
        }
        let name = self.reader.step_name()?;
        Ok(self.named(name))
    }

    fn named(&self, name: String) -> Known {
        match self.known.get(&name) {
            Some(own) => own.clone(),
            // Other queries have the names of their sheets.
            None => Known::Source {
                path: format!("query:{name}"),
                selector: String::new(),
                folder: false,
            },
        }
    }

    fn source(&mut self) -> Result<Known> {
        let name = self.reader.name()?.to_owned();
        self.reader.needs("(")?;
        if name == "Excel.CurrentWorkbook" {
            self.reader.needs(")")?;
            let table = self.entry("Name")?;
            let own = self.reader.takes("[")?;
            let is_whole = own && self.reader.takes_word("Content")? && self.reader.takes("]")?;
            return match is_whole {
                true => Ok(Known::Source {
                    path: format!("table:{table}"),
                    selector: String::new(),
                    folder: false,
                }),
                false => Err(bad()),
            };
        }
        let path = match name.as_str() {
            "Folder.Files" => self.reader.text()?,
            _ => {
                if !self.reader.takes_word("File.Contents")? {
                    return Err(bad());
                }
                self.reader.needs("(")?;
                let path = self.reader.text()?;
                self.reader.needs(")")?;
                path
            }
        };
        self.options()?;
        self.reader.needs(")")?;
        let mut selector = String::new();
        if name == "Excel.Workbook" {
            selector = self.entry("Item")?;
            let own = self.reader.takes("[")?;
            let is_whole = own && self.reader.takes_word("Data")? && self.reader.takes("]")?;
            if !is_whole {
                return Err(bad());
            }
        }
        Ok(Known::Source {
            path,
            selector,
            folder: name == "Folder.Files",
        })
    }

    /// Settings of a source that change nothing here, such as `[Delimiter=","]` or `null`.
    fn options(&mut self) -> Result<()> {
        while self.reader.takes(",")? {
            if self.reader.takes_word("null")? || self.reader.takes_word("true")? {
                continue;
            }
            self.reader.needs("[")?;
            loop {
                if self.reader.name()?.is_empty() {
                    return Err(bad());
                }
                self.reader.needs("=")?;
                self.reader.space()?;
                if self.reader.rest().starts_with('"') {
                    self.reader.text()?;
                } else if self.reader.number()?.is_none() && self.reader.name()?.is_empty() {
                    return Err(bad());
                }
                if !self.reader.takes(",")? {
                    break;
                }
            }
            self.reader.needs("]")?;
        }
        Ok(())
    }

    /// `{[Name="Sales"]}` and what else it says about the entry.
    fn entry(&mut self, key: &str) -> Result<String> {
        self.reader.needs("{")?;
        self.reader.needs("[")?;
        let mut found = None;
        loop {
            let name = self.reader.name()?;
            self.reader.needs("=")?;
            let own = self.reader.text()?;
            if name == key {
                found = Some(own);
            }
            if !self.reader.takes(",")? {
                break;
            }
        }
        self.reader.needs("]")?;
        self.reader.needs("}")?;
        found.ok_or_else(bad)
    }

    /// The names in `{"a", "b"}`, or in one text.
    fn names(&mut self) -> Result<Vec<String>> {
        self.reader.space()?;
        if self.reader.rest().starts_with('"') {
            return Ok(vec![self.reader.text()?]);
        }
        self.list(|own| own.reader.text())
    }

    fn list<T>(&mut self, mut one: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        self.reader.needs("{")?;
        let mut all = Vec::new();
        while !self.reader.takes("}")? {
            if !all.is_empty() {
                self.reader.needs(",")?;
            }
            all.push(one(self)?);
        }
        Ok(all)
    }

    /// One or more of `{"a", …}`, which can be in a list or not.
    fn pairs<T>(&mut self, mut one: impl FnMut(&mut Self, String) -> Result<T>) -> Result<Vec<T>> {
        let mut ahead = self.reader.clone();
        ahead.needs("{")?;
        ahead.space()?;
        let is_list = ahead.rest().starts_with(['{', '}']);
        let mut pair = |own: &mut Self| -> Result<T> {
            own.reader.needs("{")?;
            let name = own.reader.text()?;
            own.reader.needs(",")?;
            let found = one(own, name)?;
            own.reader.needs("}")?;
            Ok(found)
        };
        match is_list {
            true => self.list(pair),
            false => Ok(vec![pair(self)?]),
        }
    }

    fn data_type(&mut self) -> Result<Option<DataType>> {
        self.reader.takes_word("type")?;
        Ok(Some(match self.reader.name()? {
            "number" | "Int64.Type" | "Number.Type" | "Currency.Type" => DataType::Number,
            "text" | "Text.Type" => DataType::Text,
            "logical" | "Logical.Type" => DataType::Boolean,
            "any" | "Any.Type" => return Ok(None),
            _ => return Err(bad()),
        }))
    }

    /// What a step does with a row: `each …`, or a function of one value.
    fn each(&mut self) -> Result<String> {
        if self.reader.takes_word("each")? {
            return formula::skip(&mut self.reader);
        }
        let name = self.reader.name()?;
        match formula::is_simple_function(name) {
            true => Ok(format!("{name}(_)")),
            false => Err(bad()),
        }
    }

    fn count(&mut self) -> Result<u32> {
        let count = self.reader.number()?.ok_or_else(bad)?;
        let is_count = count.fract() == 0. && count <= f64::from(crate::model::MAX_EXCEL_ROWS);
        is_count.then_some(count as u32).ok_or_else(bad)
    }

    fn other_table(&mut self) -> Result<String> {
        match self.table()? {
            Known::Source { path, selector, .. } if selector.is_empty() => {
                let is_here = path.starts_with("table:") || path.starts_with("query:");
                is_here.then_some(path).ok_or_else(bad)
            }
            _ => Err(bad()),
        }
    }

    fn aggregate(&mut self) -> Result<(Aggregate, String)> {
        if !self.reader.takes_word("each")? {
            return Err(bad());
        }
        let op = match self.reader.name()? {
            "Table.RowCount" => {
                self.reader.needs("(")?;
                self.reader.takes_word("_")?.then_some(()).ok_or_else(bad)?;
                self.reader.needs(")")?;
                return Ok((Aggregate::Count, String::new()));
            }
            "List.Sum" => Aggregate::Sum,
            "List.Average" => Aggregate::Average,
            "List.Min" => Aggregate::Min,
            "List.Max" => Aggregate::Max,
            "List.Count" => Aggregate::Count,
            _ => return Err(bad()),
        };
        self.reader.needs("(")?;
        self.reader.needs("[")?;
        let column = self.reader.column()?;
        self.reader.needs(")")?;
        Ok((op, column))
    }

    fn function(&mut self, name: &str) -> Result<()> {
        self.reader.needs("(")?;
        if name == "Table.Combine" {
            let mut others = Vec::new();
            let mut is_first = true;
            self.list(|own| {
                if std::mem::take(&mut is_first) {
                    let first = own.table()?;
                    return own.rows(first);
                }
                others.push(own.other_table()?);
                Ok(())
            })?;
            if others.is_empty() {
                return Err(bad());
            }
            self.steps.push(Transform::Append { sources: others });
            return self.reader.needs(")");
        }
        let first = self.table()?;
        self.rows(first)?;
        let nested = self.nested.take();
        if self.reader.takes(")")? {
            return match name {
                "Table.PromoteHeaders" => Ok(()),
                "Table.Distinct" => {
                    self.steps.push(Transform::RemoveSameRows {});
                    Ok(())
                }
                "Table.Skip" => {
                    self.steps.push(Transform::SkipRows { count: 1 });
                    Ok(())
                }
                _ => Err(bad()),
            };
        }
        self.reader.needs(",")?;
        match name {
            // The first row of every source here is its headings.
            "Table.PromoteHeaders" if self.steps.is_empty() => {
                self.reader.at -= 1;
                self.options()?;
            }
            "Table.SelectRows" => {
                let formula = self.each()?;
                self.steps.push(Transform::KeepRows { formula });
            }
            "Table.SelectColumns" => {
                let columns = self.names()?;
                self.steps.push(Transform::SelectColumns { columns });
            }
            "Table.RemoveColumns" => {
                let columns = self.names()?;
                // A join without its columns leaves nothing behind.
                if nested.as_ref().is_none_or(|own| columns != [own.clone()]) {
                    self.steps.push(Transform::RemoveColumns { columns });
                }
            }
            "Table.RenameColumns" => {
                let pairs = self.pairs(|own, column| {
                    let new = own.reader.text()?;
                    Ok(Transform::RenameColumn { column, new })
                })?;
                self.steps.extend(pairs);
            }
            "Table.AddColumn" => {
                let new = self.reader.text()?;
                self.reader.needs(",")?;
                let formula = self.each()?;
                if self.reader.takes(",")? {
                    // It only says what the values are already.
                    self.data_type()?;
                }
                self.steps.push(Transform::AddColumn { new, formula });
            }
            "Table.TransformColumnTypes" => {
                let kinds = self.pairs(|own, column| {
                    let to = own.data_type()?;
                    Ok(to.map(|to| Transform::ChangeType { column, to }))
                })?;
                self.steps.extend(kinds.into_iter().flatten());
                if self.reader.takes(",")? {
                    // The language of the numbers. Cells already have numbers.
                    self.reader.text()?;
                }
            }
            "Table.TransformColumns" => {
                let all = self.pairs(|own, column| {
                    let formula = own.each()?;
                    if own.reader.takes(",")? {
                        own.data_type()?;
                    }
                    Ok(Transform::TransformColumn { column, formula })
                })?;
                self.steps.extend(all);
            }
            "Table.Sort" => {
                let mut keys = self.sort_keys()?;
                // The last sort decides most.
                keys.reverse();
                self.steps.extend(keys);
            }
            "Table.Group" => {
                let keys = self.names()?;
                self.reader.needs(",")?;
                let values = self.pairs(|own, new| {
                    let (op, column) = own.aggregate()?;
                    if own.reader.takes(",")? {
                        own.data_type()?;
                    }
                    Ok(GroupValue { new, op, column })
                })?;
                self.steps.push(Transform::GroupRows { keys, values });
            }
            "Table.Distinct" => {
                let columns = self.names()?;
                self.steps.push(Transform::RemoveDuplicates { columns });
            }
            "Table.FirstN" => {
                let count = self.count()?;
                self.steps.push(Transform::FirstRows { count });
            }
            "Table.Skip" => {
                let count = self.count()?;
                self.steps.push(Transform::SkipRows { count });
            }
            "Table.SplitColumn" => {
                let column = self.reader.text()?;
                self.reader.needs(",")?;
                self.reader.needs("Splitter.SplitTextByEachDelimiter")?;
                self.reader.needs("(")?;
                let signs = self.names()?;
                self.reader.needs(")")?;
                self.reader.needs(",")?;
                let names = self.names()?;
                let ([delimiter], [first, new]) = (signs.as_slice(), names.as_slice()) else {
                    return Err(bad());
                };
                let (delimiter, new) = (delimiter.clone(), new.clone());
                let first = first.clone();
                self.steps.push(Transform::SplitColumn {
                    column: column.clone(),
                    delimiter,
                    new,
                });
                if first != column {
                    let new = first;
                    self.steps.push(Transform::RenameColumn { column, new });
                }
            }
            "Table.Unpivot" | "Table.UnpivotOtherColumns" => {
                let columns = self.names()?;
                self.reader.needs(",")?;
                let new = self.reader.text()?;
                self.reader.needs(",")?;
                let value = self.reader.text()?;
                self.steps.push(Transform::Unpivot {
                    columns,
                    others: name == "Table.UnpivotOtherColumns",
                    name: new,
                    value,
                });
            }
            "Table.NestedJoin" => self.join()?,
            "Table.ExpandTableColumn" => {
                let own = self.reader.text()?;
                self.reader.needs(",")?;
                let taken = self.names()?;
                let mut new = taken.clone();
                if self.reader.takes(",")? {
                    new = self.names()?;
                }
                match self.steps.last_mut() {
                    Some(Transform::Merge { columns, names, .. })
                        if nested.as_deref() == Some(own.as_str()) && new.len() == taken.len() =>
                    {
                        *columns = taken;
                        *names = new;
                    }
                    _ => return Err(bad()),
                }
            }
            _ => return Err(bad()),
        }
        self.reader.needs(")")
    }

    fn sort_keys(&mut self) -> Result<Vec<Transform>> {
        self.reader.space()?;
        let by = |column, descending| Transform::SortRows { column, descending };
        if self.reader.rest().starts_with('"') {
            return Ok(vec![by(self.reader.text()?, false)]);
        }
        let descending = |own: &mut Self| -> Result<bool> {
            match own.reader.name()? {
                "Order.Ascending" => Ok(false),
                "Order.Descending" => Ok(true),
                _ => Err(bad()),
            }
        };
        // `{"a", Order.Descending}` is one key, and `{"a", "b"}` are two.
        let mut ahead = self.reader.clone();
        ahead.needs("{")?;
        ahead.space()?;
        if ahead.rest().starts_with('"') {
            ahead.text()?;
            if ahead.takes(",")? && ahead.name()?.starts_with("Order.") {
                return self.pairs(|own, column| Ok(by(column, descending(own)?)));
            }
        }
        self.list(|own| {
            own.reader.space()?;
            if own.reader.rest().starts_with('"') {
                return Ok(by(own.reader.text()?, false));
            }
            own.reader.needs("{")?;
            let column = own.reader.text()?;
            own.reader.needs(",")?;
            let key = by(column, descending(own)?);
            own.reader.needs("}")?;
            Ok(key)
        })
    }

    fn join(&mut self) -> Result<()> {
        let left = self.names()?;
        self.reader.needs(",")?;
        let source = self.other_table()?;
        self.reader.needs(",")?;
        let right = self.names()?;
        self.reader.needs(",")?;
        let nested = self.reader.text()?;
        let mut kind = JoinKind::LeftOuter;
        if self.reader.takes(",")? {
            let name = self.reader.name()?;
            let name = name.strip_prefix("JoinKind.").ok_or_else(bad)?;
            kind = JoinKind::of(name).ok_or_else(bad)?;
        }
        self.steps.push(Transform::Merge {
            source,
            kind,
            left,
            right,
            columns: Vec::new(),
            names: Vec::new(),
        });
        self.nested = Some(nested);
        Ok(())
    }
}

fn list(names: &[String]) -> String {
    let names: Vec<String> = names.iter().map(|name| quoted(name)).collect();
    format!("{{{}}}", names.join(", "))
}

/// Another table of the workbook, in a script.
fn other(source: &str) -> String {
    if let Some(name) = source.strip_prefix("table:") {
        return format!(
            "Excel.CurrentWorkbook(){{[Name={}]}}[Content]",
            quoted(name)
        );
    }
    format!(
        "#{}",
        quoted(source.strip_prefix("query:").unwrap_or(source))
    )
}

fn first(path: &str, selector: &str, folder: bool) -> String {
    if path.starts_with("table:") || path.starts_with("query:") {
        return other(path);
    }
    let file = format!("File.Contents({})", quoted(path));
    let lower = path.to_ascii_lowercase();
    let is = |ends: &[&str]| ends.iter().any(|end| lower.ends_with(end));
    if folder {
        format!("Folder.Files({})", quoted(path))
    } else if is(&[".json"]) {
        format!("Json.Document({file})")
    } else if is(&[".csv", ".tsv", ".md", ".markdown"]) {
        format!("Csv.Document({file})")
    } else {
        let item = quoted(selector);
        format!("Excel.Workbook({file}){{[Item={item}]}}[Data]")
    }
}

fn data_type(kind: &DataType) -> &'static str {
    match kind {
        DataType::Number => "type number",
        DataType::Text => "type text",
        DataType::Boolean => "type logical",
    }
}

fn aggregate(op: &Aggregate, column: &str) -> String {
    let name = match op {
        Aggregate::Count if column.is_empty() => return "each Table.RowCount(_)".to_owned(),
        Aggregate::Count => "Count",
        Aggregate::Sum => "Sum",
        Aggregate::Average => "Average",
        Aggregate::Min => "Min",
        Aggregate::Max => "Max",
    };
    format!("each List.{name}({})", field(column))
}

/// The same test as the older step, which compares what the cells show.
fn filter(column: &str, op: &Comparison, wanted: &str) -> String {
    let own = field(column);
    let number = wanted.trim().parse::<f64>().ok().filter(|n| n.is_finite());
    let text = quoted(wanted);
    let limit = number.map_or(text.clone(), |n| n.to_string());
    match op {
        Comparison::Equal if wanted.is_empty() => format!("{own} = null or {own} = \"\""),
        Comparison::NotEqual if wanted.is_empty() => format!("{own} <> null and {own} <> \"\""),
        Comparison::Equal => format!("Text.From({own}) = {text}"),
        Comparison::NotEqual => format!("Text.From({own}) <> {text}"),
        Comparison::Less => format!("{own} < {limit}"),
        Comparison::Greater => format!("{own} > {limit}"),
        Comparison::Contains => format!("Text.Contains(Text.From({own}), {text})"),
    }
}

fn write(path: &str, selector: &str, folder: bool, steps: &[Transform]) -> String {
    let mut lines = vec![("Source".to_owned(), first(path, selector, folder))];
    for step in steps {
        let before = match lines.last() {
            Some((name, _)) => name.clone(),
            None => "Source".to_owned(),
        };
        for (title, call) in calls(step, &before) {
            // Two steps cannot have one name.
            let mut name = title.to_owned();
            let mut next = 1;
            while lines.iter().any(|(own, _)| *own == name) {
                name = format!("{title}{next}");
                next += 1;
            }
            // The second call of a step works with the first one.
            let call = match lines.last() {
                Some((last, _)) if *last != before => call.replacen(&before, last, 1),
                _ => call,
            };
            lines.push((name, call));
        }
    }
    let last = lines.last().map(|(name, _)| name.clone());
    let body: Vec<String> = lines
        .iter()
        .map(|(name, call)| format!("    {name} = {call}"))
        .collect();
    format!(
        "let\n{}\nin\n    {}",
        body.join(",\n"),
        last.unwrap_or_default()
    )
}

/// The functions of one step. Each one starts with the name of the step before it.
fn calls(step: &Transform, before: &str) -> Vec<(&'static str, String)> {
    use Transform as T;
    let one = |title, name: &str, rest: String| {
        let rest = match rest.is_empty() {
            true => rest,
            false => format!(", {rest}"),
        };
        vec![(title, format!("Table.{name}({before}{rest})"))]
    };
    match step {
        T::FilterRows { column, op, value } => one(
            "FilteredRows",
            "SelectRows",
            format!("each {}", filter(column, op, value)),
        ),
        T::KeepRows { formula } => one("FilteredRows", "SelectRows", format!("each {formula}")),
        T::SelectColumns { columns } => one("KeptColumns", "SelectColumns", list(columns)),
        T::RemoveColumns { columns } => one("RemovedColumns", "RemoveColumns", list(columns)),
        T::RenameColumn { column, new } => one(
            "RenamedColumns",
            "RenameColumns",
            format!("{{{}}}", list(&[column.clone(), new.clone()])),
        ),
        T::SplitColumn {
            column,
            delimiter,
            new,
        } => one(
            "SplitColumn",
            "SplitColumn",
            format!(
                "{}, Splitter.SplitTextByEachDelimiter({}), {}",
                quoted(column),
                list(std::slice::from_ref(delimiter)),
                list(&[column.clone(), new.clone()])
            ),
        ),
        T::ChangeType { column, to } => one(
            "ChangedType",
            "TransformColumnTypes",
            format!("{{{{{}, {}}}}}", quoted(column), data_type(to)),
        ),
        T::SortRows { column, descending } => {
            let order = if *descending {
                "Order.Descending"
            } else {
                "Order.Ascending"
            };
            one(
                "SortedRows",
                "Sort",
                format!("{{{{{}, {order}}}}}", quoted(column)),
            )
        }
        T::GroupByAggregate {
            key,
            column,
            op,
            new,
        } => {
            // The older step counts the rows and sorts the groups.
            let column = if *op == Aggregate::Count { "" } else { column };
            let mut all = one(
                "GroupedRows",
                "Group",
                format!(
                    "{}, {{{{{}, {}, type number}}}}",
                    list(std::slice::from_ref(key)),
                    quoted(new),
                    aggregate(op, column)
                ),
            );
            all.extend(one(
                "SortedGroups",
                "Sort",
                format!("{{{{{}, Order.Ascending}}}}", quoted(key)),
            ));
            all
        }
        T::GroupRows { keys, values } => {
            let values: Vec<String> = values
                .iter()
                .map(|own| {
                    format!(
                        "{{{}, {}, type number}}",
                        quoted(&own.new),
                        aggregate(&own.op, &own.column)
                    )
                })
                .collect();
            one(
                "GroupedRows",
                "Group",
                format!("{}, {{{}}}", list(keys), values.join(", ")),
            )
        }
        T::RemoveDuplicates { columns } => one("DistinctRows", "Distinct", list(columns)),
        T::RemoveSameRows {} => one("DistinctRows", "Distinct", String::new()),
        T::TrimClean { column } => one(
            "TrimmedText",
            "TransformColumns",
            format!(
                "{{{{{}, each if _ is text then Text.Trim(Text.Clean(_)) else _}}}}",
                quoted(column)
            ),
        ),
        T::TransformColumn { column, formula } => one(
            "TransformedColumn",
            "TransformColumns",
            format!("{{{{{}, each {formula}}}}}", quoted(column)),
        ),
        T::AddColumn { new, formula } => one(
            "AddedColumn",
            "AddColumn",
            format!("{}, each {formula}", quoted(new)),
        ),
        T::FirstRows { count } => one("FirstRows", "FirstN", count.to_string()),
        T::SkipRows { count } => one("SkippedRows", "Skip", count.to_string()),
        T::Unpivot {
            columns,
            others,
            name,
            value,
        } => {
            let call = if *others {
                "UnpivotOtherColumns"
            } else {
                "Unpivot"
            };
            let rest = format!("{}, {}, {}", list(columns), quoted(name), quoted(value));
            one("UnpivotedColumns", call, rest)
        }
        T::Append { sources } => {
            let others: Vec<String> = sources.iter().map(|own| other(own)).collect();
            vec![(
                "AppendedTables",
                format!("Table.Combine({{{before}, {}}})", others.join(", ")),
            )]
        }
        T::Merge {
            source,
            kind,
            left,
            right,
            columns,
            names,
        } => {
            let nested = quoted("Merged");
            let mut all = one(
                "MergedTables",
                "NestedJoin",
                format!(
                    "{}, {}, {}, {nested}, JoinKind.{}",
                    list(left),
                    other(source),
                    list(right),
                    kind.name()
                ),
            );
            if !columns.is_empty() {
                all.extend(one(
                    "ExpandedColumns",
                    "ExpandTableColumn",
                    format!("{nested}, {}, {}", list(columns), list(names)),
                ));
            }
            all
        }
    }
}

/// The elements of the part with the scripts.
pub(crate) const SCRIPTS: &str = "https://github.com/Hamza-Labs-Core/Jadawel/queries";

impl crate::Sheet {
    /// The script of the query on this sheet, as somebody wrote it or as its steps are. A query
    /// that only has a source has one if somebody wrote it.
    pub fn script(&self) -> Option<String> {
        let query = self.query()?;
        // Somebody can have changed the steps in another way since.
        let own = self.query_script.as_deref().filter(|text| {
            QueryScript::parse(text).is_ok_and(|own| {
                own.path == query.path
                    && own.selector == query.selector
                    && own.folder == query.folder
                    && own.steps == query.steps
            })
        });
        match own {
            Some(text) => Some(text.to_owned()),
            None => (!query.steps.is_empty()).then(|| QueryScript::of(&query)),
        }
    }
}

impl crate::Workbook {
    /// Give the sheets the scripts of a file.
    pub(crate) fn read_scripts(&mut self, root: roxmltree::Node<'_, '_>) {
        if !root.has_tag_name((SCRIPTS, "queries")) {
            return;
        }
        self.has_scripts = true;
        for node in crate::keep::elements(root) {
            let sheet = node.attribute("sheet");
            let mut sheets = self.sheets.iter_mut();
            let own = sheets.find(|own| Some(own.name.as_str()) == sheet);
            let text = node.text().filter(|text| text.len() <= MAX_SCRIPT);
            if let (Some(own), Some(text)) = (own, text) {
                own.query_script = Some(text.into());
            }
        }
    }
}
