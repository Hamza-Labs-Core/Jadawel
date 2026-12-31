// SPDX-License-Identifier: MPL-2.0
//! Formula-backed pivot reports. The sorted detail block keeps each aggregate
//! contiguous, so recalculation visits each input once for the base sums.
use super::{ArrayBudgetProjection, EditSession, MAX_SHEETS};
use crate::{
    col_index_to_letters as col, hijri,
    model::{ChartKind, MergedRange},
    pivot_show::numeric_key,
    validation::{EntryRule, EntryTest, ListSource},
    Cell, CellStyle, CellValue as V, JadawelError, Result, Sheet,
};
use std::collections::{BTreeMap, BTreeSet};

mod setup;
mod show;
mod summary;
pub use setup::{
    pivot_functions, pivot_show_ways, PivotBase, PivotItem, PivotItemKind, PivotMeasureSetup,
    PivotSetup, PivotWay, CALCULATED_USED_MESSAGE,
};
const MARKER: &str = "Jadawel Pivot 1";
fn bad() -> JadawelError {
    JadawelError::MalformedContent("Invalid pivot selection or fields".into())
}
#[derive(Default)]
enum Group {
    #[default]
    Plain,
    Year,
    Quarter,
    Month,
    Day,
    Hijri,
    Bin(f64),
}
#[derive(Default)]
enum Show {
    #[default]
    Sum,
    Grand,
    Row,
    Column,
    Difference,
    Running,
}
#[derive(Default)]
enum Layout {
    #[default]
    Compact,
    Outline,
    Tabular,
}
#[derive(Default)]
struct Spec {
    rows: u32,
    value: u32,
    calc: Option<(char, u32)>,
    columns: Option<u32>,
    secondary: Option<u32>,
    group: Group,
    show: Show,
    layout: Layout,
    descending: bool,
    chart: bool,
    accent: bool,
    slicer: Option<u32>,
    timeline: Option<u32>,
}
impl Spec {
    fn parse(text: &str, width: u32) -> Result<Self> {
        let field = |s: &str| {
            s.parse::<u32>()
                .ok()
                .filter(|i| (1..=width).contains(i))
                .map(|i| i - 1)
                .ok_or_else(bad)
        };
        let mut args = text.split_whitespace();
        let rows = field(args.next().ok_or_else(bad)?)?;
        let expr = args.next().ok_or_else(bad)?;
        let (value, calc) = if let Some(i) = expr.find(['+', '-', '*', '/']) {
            (
                field(&expr[..i])?,
                Some((expr.as_bytes()[i] as char, field(&expr[i + 1..])?)),
            )
        } else {
            (field(expr)?, None)
        };
        let mut s = Self {
            rows,
            value,
            calc,
            ..Self::default()
        };
        for arg in args {
            if let Some((key, v)) = arg.split_once('=') {
                match key {
                    "columns" => s.columns = Some(field(v)?),
                    "then" => s.secondary = Some(field(v)?),
                    "slicer" => s.slicer = Some(field(v)?),
                    "timeline" => s.timeline = Some(field(v)?),
                    "bin" => {
                        s.group = Group::Bin(
                            v.parse::<f64>()
                                .ok()
                                .filter(|n| n.is_finite() && *n > 0.)
                                .ok_or_else(bad)?,
                        )
                    }
                    _ => return Err(bad()),
                }
                continue;
            }
            match arg {
                "year" => s.group = Group::Year,
                "quarter" => s.group = Group::Quarter,
                "month" => s.group = Group::Month,
                "day" => s.group = Group::Day,
                "hijri" => s.group = Group::Hijri,
                "grand" => s.show = Show::Grand,
                "row" => s.show = Show::Row,
                "column" => s.show = Show::Column,
                "difference" => s.show = Show::Difference,
                "running" => s.show = Show::Running,
                "sum" => s.show = Show::Sum,
                "compact" => s.layout = Layout::Compact,
                "outline" => s.layout = Layout::Outline,
                "tabular" => s.layout = Layout::Tabular,
                "desc" => s.descending = true,
                "asc" => s.descending = false,
                "chart" => s.chart = true,
                "accent" => s.accent = true,
                _ => return Err(bad()),
            }
        }
        Ok(s)
    }
}

// Keep sort keys independent of translated captions.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key(u64, String);
fn plain(v: &V) -> Key {
    Key(
        if let V::Number(n) = v {
            numeric_key(*n)
        } else {
            u64::MAX
        },
        v.to_plain_string(),
    )
}
impl Group {
    fn key(&self, v: &V, epoch: bool, rtl: bool) -> Result<Key> {
        if matches!(self, Self::Plain) {
            return Ok(plain(v));
        }
        let V::Number(n) = *v else { return Err(bad()) };
        if let Self::Bin(step) = *self {
            let low = (n / step).floor() * step;
            if !(low + step).is_finite() {
                return Err(bad());
            }
            return Ok(Key(numeric_key(low), format!("{low} – {}", low + step)));
        }
        if matches!(self, Self::Hijri) {
            let h = hijri::excel_serial_to_hijri(n, epoch).ok_or_else(bad)?;
            let lang = if rtl {
                hijri::HijriLang::Arabic
            } else {
                hijri::HijriLang::English
            };
            return Ok(Key(
                h.year as u64 * 12 + h.month as u64,
                format!("{} {}", hijri::month_full(h.month, lang), h.year),
            ));
        }
        let (y, m, d) = hijri::excel_serial_to_date_parts(n, epoch).ok_or_else(bad)?;
        Ok(Key(
            0,
            match self {
                Self::Year => format!("{y:04}"),
                Self::Quarter => format!("{y:04}-Q{}", (m - 1) / 3 + 1),
                Self::Month => format!("{y:04}-{m:02}"),
                _ => format!("{y:04}-{m:02}-{d:02}"),
            },
        ))
    }
}
fn put(s: &mut Sheet, r: u32, c: u32, value: V, style_id: usize) {
    s.set_cell(
        r,
        c,
        Cell {
            value,
            style_id,
            ..Cell::default()
        },
    )
}
fn formula(s: &mut Sheet, r: u32, c: u32, f: String, style_id: usize) {
    s.set_cell(
        r,
        c,
        Cell {
            formula: Some(f.into()),
            style_id,
            ..Cell::default()
        },
    )
}
fn number(s: &Sheet, r: u32, c: u32) -> Result<u32> {
    match s.get_cell(r, c).map(|x| &x.value) {
        Some(V::Number(n)) if *n >= 0. && n.fract() == 0. && *n <= 100_000. => Ok(*n as u32),
        _ => Err(bad()),
    }
}

impl EditSession {
    pub(super) fn report_sheet(&self, base: &str, rtl: bool) -> Result<Sheet> {
        self.check_structure()?;
        self.ensure_editable()?;
        if self.wb.sheets.len() >= MAX_SHEETS {
            return Err(bad());
        }
        let name = (1..=MAX_SHEETS)
            .map(|i| format!("{base} {i}"))
            .find(|n| {
                !self
                    .wb
                    .sheets
                    .iter()
                    .any(|s| s.name.eq_ignore_ascii_case(n))
            })
            .ok_or_else(bad)?;
        let mut sheet = Sheet::new(name);
        sheet.right_to_left = rtl;
        Ok(sheet)
    }

    /// Field numbers in the command are one-based within the selected rectangle.
    pub fn create_pivot(
        &mut self,
        index: usize,
        a: MergedRange,
        command: &str,
        rtl: bool,
    ) -> Result<usize> {
        self.check_permission(index, crate::edit::SheetPermission::PivotTables)?;
        // The other kind of report starts with the number of a field.
        let starts = ["rows=", "columns=", "values=", "edit "];
        if command == "refresh" || starts.iter().any(|start| command.starts_with(start)) {
            return self.pivot_with_slicers(index, a, command, rtl);
        }
        let mut out = self.report_sheet(if rtl { "محور" } else { "Pivot" }, rtl)?;
        if a.start_row >= a.end_row
            || a.start_col >= a.end_col
            || a.end_col >= crate::model::MAX_EXCEL_COLS
            || a.end_row >= crate::model::MAX_EXCEL_ROWS
        {
            return Err(bad());
        }
        let width = a.end_col - a.start_col + 1;
        let count = a.end_row - a.start_row;
        if width > 256 || count > 10000 || count * width > 50000 {
            return Err(bad());
        }
        let p = Spec::parse(command, width)?;
        let source = self
            .wb
            .sheets
            .get(index)
            .filter(|s| s.is_visible())
            .ok_or_else(bad)?;
        let get = |r, c| {
            source
                .get_cell(r, a.start_col + c)
                .map(|x| &x.value)
                .unwrap_or(&V::Empty)
        };
        let heading = |c| get(a.start_row, c).to_plain_string();
        let mut groups = BTreeMap::new();
        let mut columns = BTreeSet::new();
        for r in a.start_row + 1..=a.end_row {
            let key = (
                p.group.key(get(r, p.rows), self.wb.date_1904, rtl)?,
                p.secondary.map(|c| plain(get(r, c))),
            );
            let category = p.columns.map(|c| plain(get(r, c)));
            columns.insert(category.clone());
            groups
                .entry(key)
                .or_insert_with(BTreeMap::new)
                .entry(category)
                .or_insert_with(Vec::new)
                .push(r);
        }
        let rows = groups.len() as u32;
        let cols = columns.len() as u32;
        if rows * cols > 10000 || cols > 256 || p.chart && (cols > 12 || rows > 4096) {
            return Err(bad());
        }
        let mut staged = Self::from_workbook(self.wb.clone());
        staged.eval_limits = self.eval_limits.clone();
        staged.clock = self.clock.clone();
        staged.eval_time = self.eval_time;
        staged.civil_date = self.civil_date;
        out.default_col_width_px = 128.;
        out.columns.entry(0).or_default().width_px = Some(180.);
        out.rows.entry(1).or_default().hidden = true;
        let mut header = CellStyle::default();
        header.font.bold = true;
        if p.accent {
            header.font.theme_text = false;
            header.font.color = crate::model::Color::from_hex("007777");
        }
        let bold = staged.intern_style(header);
        let percent = staged.intern_style(CellStyle {
            num_fmt_code: Some("0.00%".into()),
            ..CellStyle::default()
        });
        let offset = if p.secondary.is_some() && !matches!(p.layout, Layout::Compact) {
            2
        } else {
            1
        };
        // Row 2 identifies the report and bounds the detail block for drill-down.
        let raw = rows + 24;
        let details = raw + rows + 2;
        put(&mut out, 1, 0, V::text(MARKER), 0);
        for (i, n) in [details, count, width, rows, cols, offset]
            .into_iter()
            .enumerate()
        {
            put(&mut out, 1, i as u32 + 1, V::Number(n.into()), 0);
        }
        if let Some(c) = p.slicer {
            let label = if rtl { "تصفية" } else { "Slice" };
            put(
                &mut out,
                0,
                0,
                V::text(format!("{label} {}", heading(c))),
                bold,
            );
        }
        if p.timeline.is_some() {
            put(
                &mut out,
                0,
                2,
                V::text(if rtl { "من" } else { "From" }),
                bold,
            );
            put(
                &mut out,
                0,
                4,
                V::text(if rtl { "إلى" } else { "Through" }),
                bold,
            );
        }
        put(&mut out, 2, 0, V::text(heading(p.rows)), bold);
        if let Some(c) = p.secondary.filter(|_| offset == 2) {
            put(&mut out, 2, 1, V::text(heading(c)), bold);
        }
        for (j, key) in columns.iter().enumerate() {
            let title = key
                .as_ref()
                .map_or_else(|| heading(p.value), |k| k.1.clone());
            put(&mut out, 2, offset + j as u32, V::text(title), bold);
        }
        let prefix = super::format_sheet_qualifier(&source.name);
        for c in 0..width {
            put(&mut out, details - 1, c + 4, V::text(heading(c)), bold);
        }
        let mut ordered: Vec<_> = groups.into_iter().collect();
        if p.descending {
            ordered.reverse();
        }
        let mut cursor = details;
        let mut last = None;
        for (i, ((key, sub), mut buckets)) in ordered.into_iter().enumerate() {
            let i = i as u32;
            let r = i + 3;
            let label = match (&p.layout, sub) {
                (Layout::Compact, Some(k)) => format!("{} / {}", key.1, k.1),
                (_, Some(k)) => {
                    put(&mut out, r, 1, V::text(k.1), 0);
                    if matches!(p.layout, Layout::Outline) && last.as_ref() == Some(&key) {
                        String::new()
                    } else {
                        key.1.clone()
                    }
                }
                _ => key.1.clone(),
            };
            last = Some(key);
            put(&mut out, r, 0, V::text(label), 0);
            for (j, cat) in columns.iter().enumerate() {
                let j = j as u32;
                let start = cursor;
                for sr in buckets.remove(cat).unwrap_or_default() {
                    let line = cursor + 1;
                    put(&mut out, cursor, 0, V::Number(r.into()), 0);
                    put(&mut out, cursor, 1, V::Number((offset + j).into()), 0);
                    for c in 0..width {
                        let addr = format!("{prefix}{}{}", col(a.start_col + c), sr + 1);
                        formula(
                            &mut out,
                            cursor,
                            c + 4,
                            format!("IF(ISBLANK({addr}),\"\",{addr})"),
                            source
                                .get_cell(sr, a.start_col + c)
                                .map_or(0, |x| x.style_id),
                        );
                    }
                    let field = |c: u32| format!("{}{line}", col(4 + c));
                    let mut tests = Vec::new();
                    if let Some(c) = p.slicer {
                        tests.push(format!("OR(ISBLANK(B1),{}=B1)", field(c)));
                    }
                    if let Some(c) = p.timeline {
                        tests.push(format!("OR(ISBLANK(D1),{}>=D1)", field(c)));
                        tests.push(format!("OR(ISBLANK(F1),{}<F1+1)", field(c)));
                    }
                    let included = if tests.is_empty() {
                        "1".into()
                    } else {
                        format!("IF(AND({}),1,0)", tests.join(","))
                    };
                    formula(&mut out, cursor, 2, included, 0);
                    let mut measure = field(p.value);
                    if let Some((op, c)) = p.calc {
                        measure.push(op);
                        measure.push_str(&field(c));
                    }
                    formula(
                        &mut out,
                        cursor,
                        3,
                        format!("IF(C{line},IFERROR({measure},0),0)"),
                        0,
                    );
                    cursor += 1;
                }
                let sum = if cursor == start {
                    "0".into()
                } else {
                    format!("SUM(D{}:D{cursor})", start + 1)
                };
                formula(&mut out, raw + i, j, sum, 0);
                let x = col(j);
                let y = raw + i + 1;
                let end = col(cols - 1);
                let first = raw + 1;
                let bottom = raw + rows;
                let f = match p.show {
                    Show::Sum => format!("{x}{y}"),
                    Show::Difference if i == 0 => "0".into(),
                    Show::Difference => format!("{x}{y}-{x}{}", y - 1),
                    Show::Running => format!("SUM({x}{first}:{x}{y})"),
                    _ => {
                        let total_col = col(cols);
                        let total_row = bottom + 1;
                        let total = match p.show {
                            Show::Row => {
                                if j == 0 {
                                    formula(
                                        &mut out,
                                        raw + i,
                                        cols,
                                        format!("SUM(A{y}:{end}{y})"),
                                        0,
                                    );
                                }
                                format!("{total_col}{y}")
                            }
                            Show::Column => {
                                if i == 0 {
                                    formula(
                                        &mut out,
                                        bottom,
                                        j,
                                        format!("SUM({x}{first}:{x}{bottom})"),
                                        0,
                                    );
                                }
                                format!("{x}{total_row}")
                            }
                            _ => {
                                if i == 0 && j == 0 {
                                    formula(
                                        &mut out,
                                        bottom,
                                        cols,
                                        format!("SUM(A{first}:{end}{bottom})"),
                                        0,
                                    );
                                }
                                format!("{total_col}{total_row}")
                            }
                        };
                        format!("IFERROR({x}{y}/{total},0)")
                    }
                };
                let style = if matches!(p.show, Show::Row | Show::Column | Show::Grand) {
                    percent
                } else {
                    0
                };
                formula(&mut out, r, offset + j, f, style);
            }
        }
        // The validation dropdown reads a distinct list on the same sheet,
        // which also works in Excel without a workbook-scoped name.
        let mut filters = Vec::new();
        for (field, targets) in [(p.slicer, &[1u32][..]), (p.timeline, &[3u32, 5][..])] {
            let Some(field) = field else { continue };
            let mut items = BTreeMap::new();
            for r in a.start_row + 1..=a.end_row {
                let value = get(r, field);
                if !value.is_empty() {
                    items.entry(plain(value)).or_insert(r);
                }
            }
            if items.is_empty() {
                continue;
            }
            let list_col = width + 4 + filters.len() as u32;
            let letter = col(list_col);
            let range = format!(
                "=${letter}${}:${letter}${}",
                details + 1,
                details + items.len() as u32
            );
            for (i, r) in items.into_values().enumerate() {
                let style = source
                    .get_cell(r, a.start_col + field)
                    .map_or(0, |x| x.style_id);
                put(
                    &mut out,
                    details + i as u32,
                    list_col,
                    get(r, field).clone(),
                    style,
                );
            }
            for &target in targets {
                filters.push((
                    target,
                    EntryRule {
                        test: EntryTest::List(ListSource::Cells(range.clone())),
                        shows_error: target == 1,
                        ..EntryRule::default()
                    },
                ));
            }
        }
        for r in raw..cursor {
            out.rows.entry(r).or_default().hidden = true;
        }
        let dest = self.wb.sheets.len();
        staged.wb.sheets.push(out);
        for (c, rule) in filters {
            staged.add_entry_rule(dest, &[MergedRange::clamped(0, c, 0, c)], &rule)?;
        }
        if p.chart {
            staged.recalculate()?;
            staged.insert_chart(
                dest,
                MergedRange::clamped(2, offset - 1, rows + 2, offset + cols - 1),
                ChartKind::Column,
            )?;
        }
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            *wb = std::sync::Arc::unwrap_or_clone(staged.wb.0)
        })?;
        tracing::debug!(rows, cols, chart = p.chart, "Created pivot report");
        Ok(dest)
    }

    /// Materialize only included records, with values and formats but no formulas.
    pub fn pivot_details(&mut self, index: usize, row: u32, column: u32) -> Result<usize> {
        self.check_permission(index, crate::edit::SheetPermission::PivotTables)?;
        let s = self.wb.sheets.get(index).ok_or_else(bad)?;
        if s.get_cell(1, 0).is_none_or(|c| c.value != V::text(MARKER)) {
            return Err(bad());
        }
        let start = number(s, 1, 1)?;
        let count = number(s, 1, 2)?;
        let width = number(s, 1, 3)?;
        let offset = number(s, 1, 6)?;
        if start == 0
            || width > 256
            || count > 10000
            || width * count > 50000
            || !(3..3 + number(s, 1, 4)?).contains(&row)
            || !(offset..offset + number(s, 1, 5)?).contains(&column)
        {
            return Err(bad());
        }
        let rtl = s.right_to_left;
        let mut out = self.report_sheet(if rtl { "تفاصيل" } else { "Details" }, rtl)?;
        let mut dest = 0;
        for r in start - 1..start + count {
            if r != start - 1
                && (number(s, r, 0)? != row || number(s, r, 1)? != column || number(s, r, 2)? != 1)
            {
                continue;
            }
            for c in 0..width {
                if let Some(v) = s.get_cell(r, c + 4) {
                    put(&mut out, dest, c, v.value.clone(), v.style_id);
                }
            }
            dest += 1;
        }
        let result = self.wb.sheets.len();
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| wb.sheets.push(out))?;
        Ok(result)
    }
}
