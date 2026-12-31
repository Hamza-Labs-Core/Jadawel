// SPDX-License-Identifier: MPL-2.0
use super::{bad, put, show, ArrayBudgetProjection, EditSession, MergedRange, Result, Sheet, V};
use crate::{
    edit::{ranges_intersect, UndoEntry, UndoState, MAX_EDIT_WORKBOOK_CELLS, MAX_HISTORY_BYTES},
    model::{parse_cell_ref, MAX_EXCEL_COLS, MAX_EXCEL_ROWS},
    pivot_calc::{CalculatedField, Formulas, CALCULATED},
    pivot_show::{
        is_same, items_of, key, origins, places, unpacked, BaseItem, Frame, Key, PivotMeasure,
        PivotShow, ShowAs, Side,
    },
    CellError, CellStyle, JadawelError,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// The longest command. A cell has room for it beside the marks of the report.
const MAX_COMMAND: usize = 30_000;

#[derive(Default)]
pub(super) struct Stats {
    /// What a formula made, instead of the values of a column.
    made: Option<V>,
    count: u32,
    numbers: u32,
    sum: f64,
    min: f64,
    max: f64,
    product: f64,
    mean: f64,
    /// The squares of the distances from the mean, added up.
    squares: f64,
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
                    self.product = 1.;
                }
                self.numbers += 1;
                self.product *= n;
                let distance = n - self.mean;
                self.mean += distance / f64::from(self.numbers);
                self.squares += distance * (n - self.mean);
                self.sum += n;
                self.min = self.min.min(*n);
                self.max = self.max.max(*n);
            }
            V::Error(e) if self.error.is_none() => self.error = Some(*e),
            _ => (),
        }
    }
    /// `op` has the name that files have for it.
    pub(super) fn result(&self, op: &str) -> V {
        if let Some(made) = &self.made {
            return made.clone();
        }
        // One value is no sample of others.
        let spread = |but: u32| {
            let left = self.numbers.saturating_sub(but);
            // Rounding can leave a bit less than nothing. What is no number stays so.
            let squares = match self.squares.is_finite() {
                true => self.squares.max(0.),
                false => self.squares,
            };
            (left > 0).then(|| squares / f64::from(left))
        };
        // A cell cannot have a number that is too large, and neither can a file.
        let shown = |n: f64| match n.is_finite() {
            true => V::Number(n),
            false => V::Error(CellError::Num),
        };
        let of = |value: Option<f64>| value.map_or(V::Error(CellError::Div0), shown);
        match op {
            "count" => V::Number(self.count.into()),
            "countNums" => V::Number(self.numbers.into()),
            _ if self.error.is_some() => V::Error(self.error.unwrap_or(CellError::Div0)),
            "average" if self.numbers == 0 => V::Error(CellError::Div0),
            "average" => shown(self.sum / f64::from(self.numbers)),
            "min" => shown(self.min),
            "max" => shown(self.max),
            "product" => shown(self.product),
            "stdDev" => of(spread(1).map(f64::sqrt)),
            "stdDevp" => of(spread(0).map(f64::sqrt)),
            "var" => of(spread(1)),
            "varp" => of(spread(0)),
            _ => shown(self.sum),
        }
    }
}

pub(super) type Axis = Vec<Key>;
pub(super) type Groups = HashMap<(Axis, Axis), Vec<Stats>>;

/// The name in files and the two titles of what a field is summarized by.
fn operation(name: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match name {
        "sum" => ("sum", "Sum", "المجموع"),
        "count" => ("count", "Count", "العدد"),
        "numbers" | "countNums" => ("countNums", "Count Numbers", "عدد الأرقام"),
        "average" => ("average", "Average", "المتوسط"),
        "min" => ("min", "Min", "الأدنى"),
        "max" => ("max", "Max", "الأقصى"),
        "product" => ("product", "Product", "حاصل الضرب"),
        "stdDev" => ("stdDev", "StdDev", "الانحراف المعياري للعينة"),
        "stdDevp" => ("stdDevp", "StdDevp", "الانحراف المعياري"),
        "var" => ("var", "Var", "تباين العينة"),
        "varp" => ("varp", "Varp", "التباين"),
        _ => return None,
    })
}

/// A measure of a command, such as `3:sum:difference:2:East`.
struct Asked {
    field: u32,
    op: &'static str,
    title: &'static str,
    show: Option<PivotShow>,
}

/// `any` also knows the calculated fields, and `field` only those of the source.
fn asked(
    text: &str,
    rtl: bool,
    any: impl Fn(&str) -> Result<u32>,
    field: impl Fn(&str) -> Result<u32>,
) -> Result<Asked> {
    let mut parts = text.splitn(5, ':');
    let own = any(parts.next().ok_or_else(bad)?)?;
    let op = parts.next().unwrap_or("sum");
    // A formula already works with sums.
    let op = if own >= CALCULATED { "sum" } else { op };
    let (op, english, arabic) = operation(op).ok_or_else(bad)?;
    let show = match parts.next() {
        None | Some("normal") => None,
        Some(name) => Some(PivotShow {
            mode: ShowAs::of(name).ok_or_else(bad)?,
            field: parts.next().map(&field).transpose()?,
            item: match parts.next() {
                Some(name) => Some(BaseItem::read(name).ok_or_else(bad)?),
                None => None,
            },
        }),
    };
    if show.as_ref().is_some_and(|show| {
        (show.field.is_some() && !show.mode.needs_field())
            || (show.item.is_some() && !show.mode.needs_item())
    }) {
        return Err(bad());
    }
    Ok(Asked {
        field: own,
        op,
        title: if rtl { arabic } else { english },
        show,
    })
}

/// The measures with a field and an item to compare with, and each with a name of its own.
fn named(
    asked: Vec<Asked>,
    first: Option<u32>,
    rtl: bool,
    heading: impl Fn(u32) -> String,
) -> Result<Vec<PivotMeasure>> {
    let mut names = BTreeSet::new();
    let mut measures = Vec::with_capacity(asked.len());
    for mut one in asked {
        let mut name = format!("{} {}", one.title, heading(one.field));
        if let Some(show) = &mut one.show {
            if show.mode.needs_field() && show.field.is_none() {
                show.field = Some(first.ok_or_else(bad)?);
            }
            if show.mode.needs_item() && show.item.is_none() {
                show.item = Some(BaseItem::Previous);
            }
            name.push_str(&format!(" ({})", show.mode.title(rtl)));
        }
        // Excel takes no two fields with one name.
        let whole = name.clone();
        let mut next = 2;
        while !names.insert(name.to_lowercase()) {
            name = format!("{whole} {next}");
            next += 1;
        }
        measures.push(PivotMeasure {
            field: one.field,
            op: one.op.to_owned(),
            name,
            show: one.show,
            source: None,
        });
    }
    Ok(measures)
}
fn value(s: &Sheet, r: u32, c: u32) -> &V {
    s.get_cell(r, c).map_or(&V::Empty, |cell| &cell.value)
}
fn axis(s: &Sheet, r: u32, fields: &[u32]) -> Axis {
    fields
        .iter()
        .map(|&c| crate::pivot_show::key(value(s, r, c)))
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
/// `orders` has the items of each field that have an order of their own. All others come after
/// them.
fn ordered(mut items: BTreeSet<Axis>, orders: &[&[V]]) -> Vec<Axis> {
    items.insert(vec![]);
    let orders: Vec<_> = orders.iter().map(|order| places(order)).collect();
    let place = |level: usize, key: &Key| {
        let own = orders.get(level).and_then(|own| own.get(key));
        own.copied().unwrap_or(usize::MAX)
    };
    let mut items: Vec<_> = items.into_iter().collect();
    items.sort_by(|a, b| {
        let both = a.iter().zip(b).enumerate();
        let mut both = both.map(|(at, (a, b))| place(at, a).cmp(&place(at, b)).then(a.cmp(b)));
        let first = both.find(|found| found.is_ne());
        first.unwrap_or_else(|| b.len().cmp(&a.len()))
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
        let mut order = BTreeMap::new();
        let mut grand_totals = (true, true);
        let mut frame = None;
        let mut old_report = None;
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
                order = report.order.clone();
                grand_totals = report.grand_totals;
                frame = report.frame;
                old_report = Some(report);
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
                old_report = sheet.summaries.get(&(r, c));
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
            || spec.len() > MAX_COMMAND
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
        // The other words name them by their numbers.
        let mut calculated = Vec::new();
        for word in spec.split_whitespace() {
            let Some(own) = word.strip_prefix("calc=") else {
                continue;
            };
            let (name, formula) = own.split_once(':').ok_or_else(bad)?;
            calculated.push(CalculatedField {
                name: unpacked(name).ok_or_else(bad)?,
                formula: unpacked(formula).ok_or_else(bad)?,
            });
        }
        let width = a.end_col - a.start_col + 1;
        let any = |n: &str| {
            let made = n.parse::<u32>().ok().and_then(|n| n.checked_sub(width + 1));
            match made.filter(|at| (*at as usize) < calculated.len()) {
                Some(at) => Ok(CALCULATED + at),
                None => field(n),
            }
        };
        for arg in spec.split_whitespace() {
            let (k, v) = arg.split_once('=').ok_or_else(bad)?;
            match k {
                "calc" => {}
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
                            .map(|v| unpacked(v).unwrap_or_else(|| v.to_owned()))
                            .collect::<Vec<_>>(),
                    ));
                }
                "values" => {
                    for item in v.split(',') {
                        measures.push(asked(item, rtl, any, field)?);
                    }
                }
                _ => return Err(bad()),
            }
        }
        // The days of a timeline can have other dates now. Those that nobody finds any more
        // stay, so that nothing else is shown for them.
        if let Some(old) = old_report {
            for (c, items) in &mut filters {
                let is_kept = command == "refresh" || old.filters.get(*c) == Some(&*items);
                let days = is_kept.then(|| self.wb.days_of(old, *c)).flatten();
                if let Some(days) = days.filter(|days| !days.is_empty()) {
                    *items = days;
                }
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
        let columns: Vec<String> = (a.start_col..=a.end_col).map(heading).collect();
        let formulas = Formulas::of(&calculated, &columns)?;
        let old_calculated = old_report.map_or(&[][..], |old| old.calculated.as_slice());
        // A file can have a formula that this program does not know. Nobody can make one here.
        let is_known = |(at, own): (usize, &CalculatedField)| {
            formulas.is_good(at) || old_calculated.contains(own)
        };
        let made: Vec<usize> = measures
            .iter()
            .filter(|m| m.field >= CALCULATED)
            .map(|m| (m.field - CALCULATED) as usize)
            .collect();
        if !calculated.iter().enumerate().all(is_known)
            || !made.iter().all(|at| formulas.is_good(*at))
        {
            return Err(JadawelError::MalformedContent(
                crate::pivot_calc::CALCULATED_FORMULA_MESSAGE.into(),
            ));
        }
        let any_heading = |c: u32| match c.checked_sub(CALCULATED) {
            Some(at) => calculated[at as usize].name.clone(),
            None => heading(c),
        };
        let first = rows.first().or(cols.first()).copied();
        let mut measures = named(measures, first, rtl, any_heading)?;
        // Another list of calculated fields has other numbers for them.
        let old_measures: Vec<PivotMeasure> = old_report.map_or_else(Vec::new, |old| {
            let own = old.measures.iter().cloned();
            own.map(|mut measure| {
                measure.field =
                    crate::pivot_calc::renumbered(measure.field, &old.calculated, &calculated);
                measure
            })
            .collect()
        });
        let from = origins(&old_measures, &measures);
        // Somebody who says which kind of item it is means that one, also if it is gone and
        // another kind of value looks the same.
        let is_exact = |measure: &PivotMeasure| {
            let show = measure.show.as_ref();
            show.is_some_and(|show| matches!(show.item, Some(BaseItem::Exact(..))))
        };
        let are_exact: Vec<bool> = measures.iter().map(is_exact).collect();
        for (measure, was) in measures.iter_mut().zip(&from) {
            let Some(old) = was.map(|at| &old_measures[at]) else {
                continue;
            };
            measure.source = old.source;
            // A command only has the name of an item. It is still the one that it was, also if
            // it is compared in another way now.
            if let (Some(show), Some(old)) = (&mut measure.show, &old.show) {
                if show.has_item_of(old) {
                    show.item = old.item.clone();
                }
            }
        }
        let is_shown = |r: u32| {
            filters.iter().all(|(c, items)| {
                items.is_empty() || items.contains(&value(s, r, *c).to_plain_string())
            })
        };
        // Somebody who edits a report and changes nothing chooses its items again. All other
        // edits are about something else, and have the names only because they have everything.
        let chooses_again = command != "refresh"
            && old_report.is_some_and(|old| {
                old.rows == rows
                    && old.calculated == calculated
                    && old.columns == cols
                    && old.filters.iter().eq(&filters)
                    && old_measures.len() == measures.len()
                    && old_measures
                        .iter()
                        .zip(&measures)
                        .all(|(old, own)| is_same(old, own))
            });
        // A name can be that of two kinds of values. It means the item that it was, or else one
        // that the report shows now, or else one that the source has. Files get that one.
        for (measure, is_exact) in measures.iter_mut().zip(are_exact) {
            let Some(show) = &mut measure.show else {
                continue;
            };
            let Some((c, item)) = show.certain_item() else {
                continue;
            };
            if is_exact {
                if let BaseItem::Exact(..) = item {
                    let own = item.value().ok_or_else(bad)?;
                    let known = key(&own);
                    let mut all = (a.start_row + 1..=a.end_row).map(|r| value(s, r, c));
                    let found = all.find(|v| key(v) == known).cloned();
                    show.item = Some(BaseItem::Typed(found.unwrap_or(own)));
                }
                continue;
            }
            let Some(name) = item.name().map(|name| name.into_owned()) else {
                continue;
            };
            let known = match item {
                BaseItem::Typed(v) => Some(key(v)),
                _ => None,
            };
            if known.is_some() && !chooses_again {
                continue;
            }
            let all = (a.start_row + 1..=a.end_row).map(|r| (r, value(s, r, c)));
            let named = all.filter(|(_, v)| v.to_plain_string() == name);
            let found = named.min_by_key(|(r, v)| {
                let own = key(v);
                let is_other = known.as_ref().is_some_and(|known| *known != own);
                (is_other, !is_shown(*r), own)
            });
            if let Some((_, v)) = found {
                show.item = Some(BaseItem::Typed(v.clone()));
            }
        }
        // The sums that the formulas need are behind the measures.
        let needed = formulas.columns(&made);
        let summed: Vec<Option<u32>> = measures
            .iter()
            .map(|m| (m.field < CALCULATED).then_some(m.field))
            .chain(needed.iter().map(|at| Some(a.start_col + *at as u32)))
            .collect();
        let mut groups = Groups::new();
        let mut vertical = BTreeSet::new();
        let mut horizontal = BTreeSet::new();
        for r in a.start_row + 1..=a.end_row {
            if !is_shown(r) {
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
                        (0..summed.len())
                            .map(|_| Stats::default())
                            .collect::<Vec<_>>()
                    });
                    for (stat, c) in stats.iter_mut().zip(&summed) {
                        if let Some(c) = c {
                            stat.add(value(s, r, *c));
                        }
                    }
                }
            }
            if vertical.len().saturating_mul(horizontal.len())
                > MAX_EDIT_WORKBOOK_CELLS / summed.len()
            {
                return Err(bad());
            }
        }
        if !made.is_empty() {
            for stats in groups.values_mut() {
                let (own, sums) = stats.split_at_mut(measures.len());
                let sums: Vec<_> = needed
                    .iter()
                    .zip(sums.iter())
                    .map(|(at, sum)| match sum.result("sum") {
                        V::Error(error) => (*at, Err(error)),
                        V::Number(n) => (*at, Ok(n)),
                        _ => (*at, Ok(0.)),
                    })
                    .collect();
                let values = formulas.values(&sums);
                for (stat, measure) in own.iter_mut().zip(&measures) {
                    let at = measure.field.checked_sub(CALCULATED);
                    if let Some(found) = at.and_then(|at| values.get(at as usize)) {
                        stat.made = Some(found.map_or_else(V::Error, V::Number));
                    }
                }
            }
        }
        // New items go behind the others in an order that somebody made. They stay there when
        // more come, as they do in a file.
        for (&c, list) in &mut order {
            let mut known: HashSet<Key> = list.iter().map(key).collect();
            let mut new = Vec::new();
            for r in a.start_row + 1..=a.end_row {
                let v = value(s, r, c);
                if known.insert(key(v)) {
                    new.push(v.clone());
                }
            }
            for item in items_of(&measures, c) {
                if item.found_in(known.iter()).is_some() {
                    continue;
                }
                if let Some(gone) = item.value() {
                    known.insert(key(&gone));
                    new.push(gone);
                }
            }
            new.sort_by_cached_key(key);
            list.append(&mut new);
        }
        let orders = |fields: &[u32]| -> Vec<&[V]> {
            let order = |c: &u32| order.get(c).map_or(&[][..], Vec::as_slice);
            fields.iter().map(order).collect()
        };
        let ys = ordered(vertical, &orders(&rows));
        let xs = ordered(horizontal, &orders(&cols));
        // Grand totals are last. Others need them, also if they are not shown.
        let shown_rows = ys.len() - usize::from(!grand_totals.0 && ys.len() > 1);
        let shown_cols = xs.len() - usize::from(!grand_totals.1 && xs.len() > 1);
        let (r, c) = dest.unwrap_or_default();
        let header = r + u32::from(origin.is_none());
        let last = header + shown_rows as u32;
        if prior.is_some_and(|p| {
            u64::from(p.end_row - p.start_row + 1) * u64::from(p.end_col - p.start_col + 1)
                > MAX_EDIT_WORKBOOK_CELLS as u64
        }) {
            return Err(bad());
        }
        let end = c + (shown_cols * measures.len()) as u32;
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
        let title = rows.iter().map(|&n| heading(n)).collect::<Vec<_>>();
        let source_name = s.name.clone();
        let slicers = old_report.map_or_else(Vec::new, |old| old.slicers.clone());
        let is_share = |m: &PivotMeasure| m.show.as_ref().is_some_and(|show| show.mode.is_share());
        let percent = match measures.iter().any(is_share) {
            true => self.intern_style(CellStyle {
                num_fmt_code: Some("0.00%".into()),
                ..CellStyle::default()
            }),
            false => 0,
        };
        put(&mut out, header, c, V::text(title.join(" / ")), 0);
        let mut cc = c;
        for x in &xs[..shown_cols] {
            for measure in &measures {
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
                    V::text(format!("{prefix}{}", measure.name)),
                    0,
                );
            }
        }
        for (i, y) in ys[..shown_rows].iter().enumerate() {
            let rr = header + 1 + i as u32;
            put(&mut out, rr, c, V::text(label(y, rows.len(), rtl)), 0);
        }
        for (k, measure) in measures.iter().enumerate() {
            let style = if is_share(measure) { percent } else { 0 };
            let values = show::Values::of(&groups, (&ys, &rows), (&xs, &cols), k, &measure.op);
            for (at, value) in values.shown(measure).into_iter().enumerate() {
                let is_shown = at / xs.len() < shown_rows && at % xs.len() < shown_cols;
                if let Some(value) = value.filter(|_| is_shown) {
                    let rr = header + 1 + (at / xs.len()) as u32;
                    let cc = c + 1 + (at % xs.len() * measures.len() + k) as u32;
                    put(&mut out, rr, cc, value, style);
                }
            }
        }
        tracing::debug!(
            rows = ys.len(),
            columns = xs.len(),
            measures = measures.len(),
            calc_fields = calculated.len(),
            shown = measures.iter().filter(|m| m.show.is_some()).count(),
            show_mode = measures
                .iter()
                .find_map(|m| m.show.as_ref())
                .map_or("normal", |show| show.mode.name()),
            "worked out a pivot report"
        );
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
        let group = measures.len() as u32;
        let new_frame = Frame {
            rows: Side {
                titles: 1,
                group: 1,
                totals: u32::from(shown_rows == ys.len()),
            },
            cols: Side {
                titles: 1,
                group,
                totals: if shown_cols == xs.len() { group } else { 0 },
            },
        };
        {
            out.summaries.insert(
                (r, c),
                crate::model::PivotSummary {
                    origin,
                    filters: filters.into_iter().collect(),
                    source: source_name,
                    range: a,
                    output: MergedRange::clamped(header, c, last, end),
                    rows,
                    columns: cols,
                    measures,
                    order,
                    grand_totals,
                    frame: Some(new_frame),
                    calculated,
                    slicers,
                },
            );
        }
        if dest.is_some() {
            // The rules of the table follow its results.
            let mut rules = None;
            if let Some(old) = prior.zip(frame).filter(|_| header == r) {
                let before = crate::keep::alone(&self.wb, index);
                let mut draft = crate::rules::Draft(before.clone());
                draft.follow_report(old, (area, new_frame), &from)?;
                rules = (draft.0 != before).then_some(draft.0);
            }
            tracing::debug!(rules_follow = rules.is_some(), "replaced a pivot report");
            let change = if self
                .wb
                .sheets
                .iter()
                .all(|sh| sh.cells.busy().all(|(_, cell)| cell.formula.is_none()))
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
                    .filter(|key| self.wb.sheets[index].cells.contains_key(key))
                    .count();
                if self.total_cells() - replaced + out.cells.len() > self.wb.max_cells() {
                    return Err(bad());
                }
                let change = crate::edit::cell_change::CellChange::report(&self.wb, index, keys);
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
                if let Some(rules) = rules {
                    crate::keep::set_rules(wb, index, rules);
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
        if self.total_cells() + out.cells.len() > self.wb.max_cells() || size > MAX_HISTORY_BYTES {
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
