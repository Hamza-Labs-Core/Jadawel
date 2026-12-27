// SPDX-License-Identifier: MPL-2.0
use super::{
    bad, numeric_key, put, ArrayBudgetProjection, EditSession, MergedRange, Result, Sheet, V,
};
use crate::{
    edit::{ranges_intersect, UndoEntry, UndoState, MAX_EDIT_WORKBOOK_CELLS, MAX_HISTORY_BYTES},
    model::{parse_cell_ref, MAX_EXCEL_COLS, MAX_EXCEL_ROWS},
    CellError, JadawelError,
};
use std::collections::{BTreeSet, HashMap};
use std::hash::{Hash, Hasher};

#[derive(Default)]
struct Stats {
    count: u32,
    numbers: u32,
    sum: f64,
    min: f64,
    max: f64,
    error: Option<CellError>,
}
impl Stats {
    fn add(&mut self, v: &V) {
        if !v.is_empty() {
            self.count += 1;
        }
        match v {
            V::Number(n) => {
                if self.numbers == 0 {
                    self.min = *n;
                    self.max = *n;
                }
                self.numbers += 1;
                self.sum += n;
                self.min = self.min.min(*n);
                self.max = self.max.max(*n);
            }
            V::Error(e) if self.error.is_none() => self.error = Some(*e),
            _ => (),
        }
    }
    fn result(&self, op: &str) -> V {
        match op {
            "count" => V::Number(self.count.into()),
            "numbers" => V::Number(self.numbers.into()),
            _ if self.error.is_some() => V::Error(self.error.unwrap_or(CellError::Div0)),
            "average" if self.numbers == 0 => V::Error(CellError::Div0),
            "average" => V::Number(self.sum / f64::from(self.numbers)),
            "min" => V::Number(self.min),
            "max" => V::Number(self.max),
            _ => V::Number(self.sum),
        }
    }
}

type Axis = Vec<(u8, u64, String)>;
fn value(s: &Sheet, r: u32, c: u32) -> &V {
    s.get_cell(r, c).map_or(&V::Empty, |cell| &cell.value)
}
fn axis(s: &Sheet, r: u32, fields: &[u32]) -> Axis {
    fields
        .iter()
        .map(|&c| {
            let v = value(s, r, c);
            let (kind, key) = match v {
                V::Number(n) => (0, numeric_key(*n)),
                V::Bool(_) => (2, 0),
                V::Error(_) => (3, 0),
                V::Empty => (4, 0),
                _ => (1, 0),
            };
            (kind, key, v.to_plain_string())
        })
        .collect()
}
fn label(key: &Axis, depth: usize, rtl: bool) -> String {
    if key.is_empty() {
        return if rtl {
            "الإجمالي العام"
        } else {
            "Grand Total"
        }
        .into();
    }
    let mut name = key
        .iter()
        .map(|(kind, _, text)| {
            if *kind == 4 {
                if rtl {
                    "(فارغ)"
                } else {
                    "(blank)"
                }
            } else {
                text.as_str()
            }
        })
        .collect::<Vec<_>>()
        .join(" / ");
    if key.len() < depth {
        name.push_str(if rtl { " الإجمالي" } else { " Total" });
    }
    name
}
fn ordered(mut items: BTreeSet<Axis>) -> Vec<Axis> {
    items.insert(vec![]);
    let mut items: Vec<_> = items.into_iter().collect();
    items.sort_by(|a, b| {
        let n = a.len().min(b.len());
        a[..n].cmp(&b[..n]).then(b.len().cmp(&a.len()))
    });
    items
}
fn occupied() -> JadawelError {
    JadawelError::MalformedContent("Pivot destination contains data".into())
}

// Detect edits to the result rectangle before replacing it, including newly populated gaps.
fn fingerprint(sheet: &Sheet, a: MergedRange) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for r in a.start_row + 1..=a.end_row {
        for c in a.start_col..=a.end_col {
            value(sheet, r, c).to_plain_string().hash(&mut h);
            sheet
                .get_cell(r, c)
                .and_then(|cell| cell.formula.as_ref())
                .hash(&mut h);
        }
    }
    h.finish()
}

impl EditSession {
    /// The editable layout and original headings at the current report cell.
    pub fn pivot_layout(
        &self,
        index: usize,
        r: u32,
        c: u32,
    ) -> Option<(usize, MergedRange, String)> {
        let sheet = self.wb.sheets.get(index)?;
        if sheet.protected || sheet.copied.is_some() || sheet.moved {
            return None;
        }
        let report = sheet
            .summaries
            .iter()
            .find(|(key, p)| {
                **key == (r, c)
                    || p.output.contains(r, c)
                    || (p.output.start_row == r + 1
                        && p.output.start_col == c
                        && value(sheet, r, c).to_plain_string().starts_with("Pivot/2 "))
            })?
            .1;
        let source = self
            .wb
            .sheets
            .iter()
            .position(|s| s.name == report.source)?;
        Some((source, report.range, report.command()))
    }

    pub(super) fn pivot_summary(
        &mut self,
        index: usize,
        selected: MergedRange,
        command: &str,
        rtl: bool,
    ) -> Result<usize> {
        self.ensure_editable()?;
        let mut source = index;
        let mut a = selected;
        let mut dest = None;
        let mut prior = None;
        let stored;
        let mut origin = None;
        let mut spec = command;
        if command == "refresh" || command.starts_with("edit ") {
            let sheet = &self.wb.sheets[index];
            let (r, c) = sheet
                .summaries
                .iter()
                .find(|(_, p)| {
                    p.origin.is_none() && p.output.contains(selected.start_row, selected.start_col)
                })
                .map_or((selected.start_row, selected.start_col), |(key, _)| *key);
            if let Some(report) = sheet.summaries.values().find(|p| {
                p.origin.is_some()
                    && (p.output.contains(r, c)
                        || (p.output.start_col == c
                            && p.output.start_row == r + 1
                            && value(sheet, r, c).to_plain_string().starts_with("Pivot/2 ")))
            }) {
                let mut imported = report.origin.clone().ok_or_else(bad)?;
                if sheet.moved
                    || sheet.copied.is_some()
                    || sheet.protected
                    || !self
                        .wb
                        .pivot_ranges(sheet)
                        .any(|area| area == imported.protected)
                {
                    return Err(bad());
                }
                imported.dirty = true;
                origin = Some(imported);
                source = self
                    .wb
                    .sheets
                    .iter()
                    .position(|sh| sh.name == report.source)
                    .ok_or_else(bad)?;
                a = report.range;
                prior = Some(report.output);
                dest = Some((report.output.start_row, report.output.start_col));
                stored = report.command();
                spec = command.strip_prefix("edit ").unwrap_or(&stored);
            } else {
                stored = value(sheet, r, c).to_plain_string();
                let mut parts = stored
                    .strip_prefix("Pivot/2 ")
                    .ok_or_else(bad)?
                    .splitn(3, ' ');
                let coords = parts
                    .next()
                    .ok_or_else(bad)?
                    .split(',')
                    .map(str::parse::<u32>)
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(|_| bad())?;
                let &[sid, top, left, bottom, right, last, end] = coords.as_slice() else {
                    return Err(bad());
                };
                source = sid as usize;
                a = MergedRange::clamped(top, left, bottom, right);
                if last <= r
                    || end < c
                    || last >= MAX_EXCEL_ROWS
                    || end >= MAX_EXCEL_COLS
                    || u64::from(last - r) * u64::from(end - c + 1) > MAX_EDIT_WORKBOOK_CELLS as u64
                {
                    return Err(bad());
                }
                let old = MergedRange::clamped(r, c, last, end);
                if parts.next().and_then(|s| s.parse::<u64>().ok()) != Some(fingerprint(sheet, old))
                {
                    return Err(occupied());
                }
                prior = Some(old);
                dest = Some((r, c));
                spec = command
                    .strip_prefix("edit ")
                    .unwrap_or(parts.next().ok_or_else(bad)?);
            }
        }
        self.check_permission(source, crate::edit::SheetPermission::PivotTables)?;
        let s = self
            .wb
            .sheets
            .get(source)
            .filter(|s| s.is_visible())
            .ok_or_else(bad)?;
        if a.start_row >= a.end_row
            || a.end_row >= MAX_EXCEL_ROWS
            || a.end_col >= MAX_EXCEL_COLS
            || a.start_col > a.end_col
            || spec.len() > 2048
        {
            return Err(bad());
        }
        if u64::from(a.end_row - a.start_row) * u64::from(a.end_col - a.start_col + 1)
            > MAX_EDIT_WORKBOOK_CELLS as u64
        {
            return Err(bad());
        }
        let field = |n: &str| {
            n.parse::<u32>()
                .ok()
                .filter(|n| *n > 0 && *n <= a.end_col - a.start_col + 1)
                .map(|n| a.start_col + n - 1)
                .ok_or_else(bad)
        };
        let fields = |v: &str| v.split(',').map(field).collect::<Result<Vec<_>>>();
        let mut rows = vec![];
        let mut cols = vec![];
        let mut measures = vec![];
        let mut filters = vec![];
        for arg in spec.split_whitespace() {
            let (k, v) = arg.split_once('=').ok_or_else(bad)?;
            match k {
                "rows" if v == "-" => rows.clear(),
                "rows" => rows = fields(v)?,
                "columns" => cols = fields(v)?,
                "at" if prior.is_none() => dest = Some(parse_cell_ref(v).ok_or_else(bad)?),
                "filter" => {
                    let (n, items) = v.split_once(':').ok_or_else(bad)?;
                    if items == "*" {
                        filters.push((field(n)?, Vec::new()));
                        continue;
                    }
                    filters.push((
                        field(n)?,
                        items
                            .split('|')
                            .map(|v| {
                                v.replace("%20", " ")
                                    .replace("%7C", "|")
                                    .replace("%25", "%")
                            })
                            .collect::<Vec<_>>(),
                    ));
                }
                "values" => {
                    for item in v.split(',') {
                        let (n, op) = item.split_once(':').unwrap_or((item, "sum"));
                        let title = match op {
                            "sum" => ("Sum", "المجموع"),
                            "count" => ("Count", "العدد"),
                            "numbers" => ("Count Numbers", "عدد الأرقام"),
                            "average" => ("Average", "المتوسط"),
                            "min" => ("Min", "الأدنى"),
                            "max" => ("Max", "الأقصى"),
                            _ => return Err(bad()),
                        };
                        measures.push((field(n)?, op, if rtl { title.1 } else { title.0 }));
                    }
                }
                _ => return Err(bad()),
            }
        }
        if measures.is_empty() || measures.len() * (rows.len() + 1) * (cols.len() + 1) > 128 {
            return Err(bad());
        }
        let heading = |c| value(s, a.start_row, c).to_plain_string();
        let mut headings = BTreeSet::new();
        for c in a.start_col..=a.end_col {
            let name = heading(c).trim().to_lowercase();
            if name.is_empty() || !headings.insert(name) {
                return Err(bad());
            }
        }
        if rows.iter().chain(&cols).collect::<BTreeSet<_>>().len() != rows.len() + cols.len() {
            return Err(bad());
        }
        let mut groups = HashMap::new();
        let mut vertical = BTreeSet::new();
        let mut horizontal = BTreeSet::new();
        for r in a.start_row + 1..=a.end_row {
            if filters.iter().any(|(c, items)| {
                !items.is_empty() && !items.contains(&value(s, r, *c).to_plain_string())
            }) {
                continue;
            }
            let y = axis(s, r, &rows);
            let x = axis(s, r, &cols);
            for i in 0..=y.len() {
                let yp = y[..i].to_vec();
                vertical.insert(yp.clone());
                for j in 0..=x.len() {
                    let xp = x[..j].to_vec();
                    horizontal.insert(xp.clone());
                    let stats = groups.entry((yp.clone(), xp)).or_insert_with(|| {
                        (0..measures.len())
                            .map(|_| Stats::default())
                            .collect::<Vec<_>>()
                    });
                    for (stat, (c, _, _)) in stats.iter_mut().zip(&measures) {
                        stat.add(value(s, r, *c));
                    }
                }
            }
            if vertical.len().saturating_mul(horizontal.len())
                > MAX_EDIT_WORKBOOK_CELLS / measures.len()
            {
                return Err(bad());
            }
        }
        let ys = ordered(vertical);
        let xs = ordered(horizontal);
        let (r, c) = dest.unwrap_or_default();
        let header = r + u32::from(origin.is_none());
        let last = header + ys.len() as u32;
        if prior.is_some_and(|p| {
            u64::from(p.end_row - p.start_row + 1) * u64::from(p.end_col - p.start_col + 1)
                > MAX_EDIT_WORKBOOK_CELLS as u64
        }) {
            return Err(bad());
        }
        let end = c + (xs.len() * measures.len()) as u32;
        if last >= MAX_EXCEL_ROWS
            || end >= MAX_EXCEL_COLS
            || ys.len() * (1 + xs.len() * measures.len()) > MAX_EDIT_WORKBOOK_CELLS
        {
            return Err(bad());
        }
        let area = MergedRange::clamped(r, c, last, end);
        let mut out = if dest.is_none() {
            self.report_sheet(if rtl { "محور" } else { "Pivot" }, rtl)?
        } else {
            let target = &self.wb.sheets[index];
            for rect in [Some(area), prior].into_iter().flatten() {
                if let Some(ref imported) = origin {
                    if self.wb.pivot_ranges(target).any(|other| {
                        other != imported.protected
                            && Some(other) != prior
                            && ranges_intersect(other, rect)
                    }) {
                        return Err(occupied());
                    }
                } else {
                    self.check_unlocked(target, rect)?;
                }
                if target
                    .tables
                    .iter()
                    .any(|t| ranges_intersect(t.range, rect))
                    || (index == source && ranges_intersect(rect, a))
                    || target
                        .merged_cells
                        .iter()
                        .any(|m| ranges_intersect(*m, rect))
                {
                    return Err(occupied());
                }
            }
            for rr in r..=last {
                for cc in c..=end {
                    if rr < header && cc != c {
                        continue;
                    }
                    if target.comments.contains_key(&(rr, cc))
                        || target
                            .get_cell(rr, cc)
                            .is_some_and(|cell| cell.hyperlink.is_some())
                    {
                        return Err(occupied());
                    }
                    if prior.is_some_and(|old| rr <= old.end_row && cc <= old.end_col) {
                        continue;
                    }
                    if target.get_cell(rr, cc).is_some() {
                        return Err(occupied());
                    }
                }
            }
            Sheet::new(String::new())
        };
        put(
            &mut out,
            header,
            c,
            V::text(
                rows.iter()
                    .map(|&n| heading(n))
                    .collect::<Vec<_>>()
                    .join(" / "),
            ),
            0,
        );
        let mut cc = c;
        for x in &xs {
            for &(n, _, title) in &measures {
                cc += 1;
                let prefix = if cols.is_empty() {
                    String::new()
                } else {
                    format!("{} · ", label(x, cols.len(), rtl))
                };
                put(
                    &mut out,
                    header,
                    cc,
                    V::text(format!("{prefix}{title} {}", heading(n))),
                    0,
                );
            }
        }
        for (i, y) in ys.into_iter().enumerate() {
            let rr = header + 1 + i as u32;
            put(&mut out, rr, c, V::text(label(&y, rows.len(), rtl)), 0);
            for (j, x) in xs.iter().enumerate() {
                if let Some(stats) = groups.get(&(y.clone(), x.clone())) {
                    for (k, (stat, (_, op, _))) in stats.iter().zip(&measures).enumerate() {
                        put(
                            &mut out,
                            rr,
                            c + 1 + (j * measures.len() + k) as u32,
                            stat.result(op),
                            0,
                        );
                    }
                }
            }
        }
        let spec = spec
            .split_whitespace()
            .filter(|v| !v.starts_with("at="))
            .collect::<Vec<_>>()
            .join(" ");
        if origin.is_none() {
            let marker = format!(
                "Pivot/2 {source},{},{},{},{},{last},{end} {} {spec}",
                a.start_row,
                a.start_col,
                a.end_row,
                a.end_col,
                fingerprint(&out, area)
            );
            put(&mut out, r, c, V::text(marker), 0);
        }
        {
            out.summaries.insert(
                (r, c),
                crate::model::PivotSummary {
                    origin,
                    filters: filters.into_iter().collect(),
                    source: s.name.clone(),
                    range: a,
                    output: MergedRange::clamped(header, c, last, end),
                    rows,
                    columns: cols,
                    measures: measures
                        .iter()
                        .map(|&(n, op, title)| {
                            (
                                n,
                                match op {
                                    "numbers" => "countNums",
                                    other => other,
                                }
                                .to_owned(),
                                format!("{title} {}", heading(n)),
                            )
                        })
                        .collect(),
                },
            );
        }
        if dest.is_some() {
            let change = if self
                .wb
                .sheets
                .iter()
                .all(|sh| sh.cells.values().all(|cell| cell.formula.is_none()))
            {
                let mut keys: BTreeSet<_> = out.cells.keys().copied().collect();
                if let Some(old) = prior {
                    for rr in header..=old.end_row {
                        for cc in c..=old.end_col {
                            if self.wb.sheets[index].get_cell(rr, cc).is_some() {
                                keys.insert((rr, cc));
                            }
                        }
                    }
                }
                let replaced = keys
                    .iter()
                    .filter(|key| self.wb.sheets[index].cells.contains_key(*key))
                    .count();
                if self.total_cells() - replaced + out.cells.len() > MAX_EDIT_WORKBOOK_CELLS {
                    return Err(bad());
                }
                let change =
                    crate::edit::cell_change::CellChange::report(&mut self.wb, index, keys);
                if change.size() > MAX_HISTORY_BYTES {
                    return Err(bad());
                }
                Some(change)
            } else {
                None
            };
            let apply = move |wb: &mut crate::Workbook| {
                let sheet = &mut wb.sheets[index];
                sheet.summaries.remove(&(r, c));
                sheet.summaries.extend(out.summaries);
                if let Some(old) = prior {
                    for rr in header..=old.end_row {
                        for cc in c..=old.end_col {
                            sheet.cells.remove(&(rr, cc));
                        }
                    }
                }
                for ((rr, cc), cell) in out.cells {
                    sheet.set_cell(rr, cc, cell);
                }
            };
            if let Some(change) = change {
                let size = change.size();
                apply(&mut self.wb);
                self.record_summary(UndoState::Cells(Box::new(change)), size);
            } else {
                self.run_recalc_transaction(ArrayBudgetProjection::None, apply)?;
            }
            return Ok(index);
        }
        let size = out.cells.len() * std::mem::size_of::<crate::Cell>()
            + out
                .cells
                .values()
                .map(|cell| match &cell.value {
                    V::Text(t) => t.len(),
                    _ => 0,
                })
                .sum::<usize>();
        if self.total_cells() + out.cells.len() > MAX_EDIT_WORKBOOK_CELLS
            || size > MAX_HISTORY_BYTES
        {
            return Err(bad());
        }
        self.record_summary(UndoState::AppendPivot(None), size);
        self.wb.sheets.push(out);
        Ok(self.wb.sheets.len() - 1)
    }
    fn record_summary(&mut self, state: UndoState, size: usize) {
        for ev in self.redo_stack.drain(..) {
            self.history_bytes = self.history_bytes.saturating_sub(ev.approx_bytes);
        }
        self.history_bytes += size;
        self.undo_stack.push_back(UndoEntry {
            state,
            recalc: self.recalc.clone(),
            revision: self.revision,
            approx_bytes: size,
        });
        self.trim_history();
        self.revision = self.alloc_revision();
    }
}
