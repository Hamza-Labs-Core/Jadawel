// SPDX-License-Identifier: MPL-2.0
//! Range-backed spreadsheet charts.
use crate::{model::*, EditSession, JadawelError, Result};

const MAX_POINTS: u32 = 4096;

pub(crate) fn source<'a>(
    book: &'a Workbook,
    sheet: &'a Sheet,
    formula: &str,
) -> Option<(&'a Sheet, MergedRange)> {
    source_block(book, sheet, formula)
        .filter(|(_, range)| range.start_col == range.end_col || range.start_row == range.end_row)
}

pub(crate) fn source_block<'a>(
    book: &'a Workbook,
    sheet: &'a Sheet,
    formula: &str,
) -> Option<(&'a Sheet, MergedRange)> {
    if let Some(start) = formula.find('[') {
        use crate::table_xml::{parse_sref_items, SrefItem};
        let (name, tail) = formula.split_at(start);
        let items = parse_sref_items(tail)?;
        let column = match items.as_slice() {
            [SrefItem::Column(column)] => column,
            [SrefItem::Special(selector), SrefItem::Column(column)]
                if selector.eq_ignore_ascii_case("#Data") =>
            {
                column
            }
            _ => return None,
        };
        for sheet in &book.sheets {
            if let Some(table) = sheet
                .tables
                .iter()
                .find(|t| t.name.to_lowercase() == name.to_lowercase())
            {
                let col = table.range.start_col
                    + table.columns.iter().position(|c| {
                        crate::table::column_text(&c.name).eq_ignore_ascii_case(column)
                    })? as u32;
                let (start, end) = table.data_row_bounds()?;
                return Some((sheet, MergedRange::clamped(start, col, end, col)));
            }
        }
        return None;
    }
    let (source, address) = if let Some((name, cells)) = formula.rsplit_once('!') {
        let name = name
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .unwrap_or(name)
            .replace("''", "'");
        (
            book.sheets
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(&name))?,
            cells,
        )
    } else {
        (sheet, formula)
    };
    let range = parse_range_ref(address)?;
    Some((source, range))
}

/// The cells of a series, one under or beside the other.
#[derive(Clone, Copy)]
struct Line {
    row: u32,
    col: u32,
    count: u32,
    is_row: bool,
}

impl Line {
    fn of(range: MergedRange) -> Self {
        let is_row = range.start_row == range.end_row && range.start_col < range.end_col;
        Self {
            row: range.start_row,
            col: range.start_col,
            count: match is_row {
                true => range.end_col - range.start_col + 1,
                false => range.end_row - range.start_row + 1,
            },
            is_row,
        }
    }

    fn at(self, index: u32) -> (u32, u32) {
        match self.is_row {
            true => (self.row, self.col + index),
            false => (self.row + index, self.col),
        }
    }

    /// Whether the whole line is hidden.
    fn is_hidden(self, sheet: &Sheet) -> bool {
        match self.is_row {
            true => sheet.is_row_hidden(self.row),
            false => sheet.is_col_hidden(self.col),
        }
    }

    fn hides(self, sheet: &Sheet, index: u32) -> bool {
        match self.is_row {
            true => sheet.is_col_hidden(self.col + index),
            false => sheet.is_row_hidden(self.row + index),
        }
    }
}

// Apostrophes inside quoted sheet names are doubled, so each pair
// leaves the quoting state unchanged.
fn broken_ref(formula: &str) -> bool {
    formula
        .split('\'')
        .step_by(2)
        .any(|part| part.contains("#REF!"))
}

impl ChartModel {
    /// Resolve local ranges for display and export. Unsupported sources retain Excel's cache.
    pub fn display_title(&self, book: &Workbook, sheet: &Sheet) -> Option<String> {
        if self.look.has_no_title {
            return None;
        }
        if let Some(first) = self.series.first() {
            if self.title == first.name {
                if let Some(f) = &first.name_formula {
                    return source(book, sheet, f)
                        .map(|(src, r)| src.formatted_cell_text(r.start_row, r.start_col, book));
                }
            }
        }
        self.title.clone()
    }

    pub fn resolved(&self, book: &Workbook, sheet: &Sheet) -> Self {
        self.resolve_sources(book, sheet, false)
    }

    /// Excel cache indices refer to the original range, including rows hidden
    /// from the plot. Filtering is a display operation only.
    pub(crate) fn workbook_cache(&self, book: &Workbook, sheet: &Sheet) -> Self {
        self.resolve_sources(book, sheet, true)
    }

    fn resolve_sources(&self, book: &Workbook, sheet: &Sheet, include_hidden: bool) -> Self {
        let mut result = self.clone();
        // The insertion limit does not apply to imported or expanded ranges.
        // Bound total work across the whole chart, never use stale cached points.
        let mut points_left = 262_144usize;
        let mut bytes_left = 8 * 1024 * 1024usize;
        for series in &mut result.series {
            if series.too_large && self.kind.modern() {
                break;
            }
            series.too_large = false;
            if let Some(f) = &series.name_formula {
                series.name = source(book, sheet, f)
                    .map(|(src, r)| src.formatted_cell_text(r.start_row, r.start_col, book));
            }
            if series.values_formula.as_deref().is_some_and(broken_ref) {
                series.cached_values.clear();
                series.cached_categories.clear();
                series.missing.clear();
                continue;
            }
            let values = series
                .values_formula
                .as_deref()
                .and_then(|f| source(book, sheet, f));
            let labels = series
                .categories_formula
                .as_deref()
                .and_then(|f| source_block(book, sheet, f))
                .filter(|(_, r)| {
                    self.kind.modern() || r.start_col == r.end_col || r.start_row == r.end_row
                });
            if series.categories_formula.as_deref().is_some_and(broken_ref) {
                series.cached_categories.clear();
                series.modern.parents.clear();
            }
            if let Some((src, range)) = values.or(labels) {
                let line = Line::of(range);
                // chartEx stores a rectangular hierarchy in one category formula.
                let mut levels = Vec::new();
                if let Some((ls, r)) = labels {
                    let rows = series.modern.in_rows;
                    let depth = if !self.kind.modern() {
                        1
                    } else if rows {
                        r.end_row - r.start_row + 1
                    } else {
                        r.end_col - r.start_col + 1
                    };
                    if depth > 64 {
                        series.too_large = true;
                        break;
                    }
                    for i in 0..depth {
                        let mut level = r;
                        if self.kind.modern() {
                            if rows {
                                level.start_row += i;
                                level.end_row = level.start_row;
                            } else {
                                level.start_col += i;
                                level.end_col = level.start_col;
                            }
                        }
                        levels.push((ls, Line::of(level)));
                    }
                }
                let labels = levels.pop();
                let count = line.count as usize;
                let sizes = series
                    .size_formula
                    .as_deref()
                    .and_then(|f| source(book, sheet, f))
                    .map(|(src, r)| (src, Line::of(r)));
                if sizes.is_some() {
                    series.sizes.clear();
                }
                let xy = series.group.xy() || self.kind.xy();
                if values.is_some() {
                    series.cached_values.clear();
                    if let Some(classes) = &mut series.modern.map_classes {
                        classes.clear();
                    }
                    series.missing.clear();
                }
                if labels.is_some() {
                    series.cached_categories.clear();
                    series.modern.parents = vec![Vec::new(); levels.len()];
                }
                let subtotals = if values.is_some() && !include_hidden && !series.plot_hidden {
                    std::mem::take(&mut series.modern.subtotals)
                } else {
                    Default::default()
                };
                let Some(left) = points_left.checked_sub(count) else {
                    series.too_large = true;
                    break;
                };
                points_left = left;
                if !include_hidden && !series.plot_hidden && line.is_hidden(src) {
                    continue;
                }
                for index in 0..line.count {
                    if !include_hidden && !series.plot_hidden && line.hides(src, index) {
                        continue;
                    }
                    if subtotals.contains(&(index as usize)) {
                        series.modern.subtotals.insert(series.cached_values.len());
                    }
                    if let Some((ss, sl)) = sizes {
                        let (row, col) = sl.at(index);
                        let size = if index < sl.count {
                            ss.get_cell(row, col).and_then(|c| c.value.as_f64())
                        } else {
                            None
                        };
                        series.sizes.push(size.unwrap_or_default());
                    }
                    if values.is_some() {
                        let (row, col) = line.at(index);
                        if let Some(classes) = &mut series.modern.map_classes {
                            let text = src.formatted_cell_text(row, col, book);
                            let Some(left) = bytes_left.checked_sub(text.len() + 24) else {
                                series.too_large = true;
                                break;
                            };
                            bytes_left = left;
                            classes.push(text);
                        }
                        let cell = src.get_cell(row, col).map(|c| &c.value);
                        let number = cell.and_then(|v| v.as_f64()).filter(|v| v.is_finite());
                        if number.is_none()
                            && (series.blanks != ChartBlanks::Zero
                                || matches!(cell, Some(CellValue::Error(_))))
                        {
                            series.missing.insert(series.cached_values.len());
                        }
                        series.cached_values.push(number.unwrap_or_default());
                    }
                    for ((ls, level), names) in levels.iter().zip(&mut series.modern.parents) {
                        let (row, col) = level.at(index);
                        let label = if index < level.count {
                            ls.formatted_cell_text(row, col, book)
                        } else {
                            String::new()
                        };
                        let Some(left) = bytes_left.checked_sub(label.len() + 24) else {
                            series.too_large = true;
                            break;
                        };
                        bytes_left = left;
                        names.push(label);
                    }
                    if series.too_large {
                        break;
                    }
                    if let Some((ls, names)) = labels {
                        let label = if index < names.count {
                            let (row, col) = names.at(index);
                            if xy {
                                ls.get_cell(row, col)
                                    .and_then(|c| c.value.as_f64())
                                    .map(|x| x.to_string())
                                    .unwrap_or_default()
                            } else {
                                ls.formatted_cell_text(row, col, book)
                            }
                        } else {
                            String::new()
                        };
                        let Some(left) = bytes_left.checked_sub(label.len() + 24) else {
                            series.too_large = true;
                            break;
                        };
                        bytes_left = left;
                        series.cached_categories.push(label);
                    }
                }
            }
        }
        if result.series.iter().any(|s| s.too_large) {
            for s in &mut result.series {
                s.cached_values.clear();
                s.cached_categories.clear();
                s.modern.parents.clear();
                s.modern.map_classes = None;
            }
        }
        // Without a title of its own, a chart has that of its first series.
        let named = self.series.first().map(|s| &s.name);
        if !self.look.has_no_title && named == Some(&self.title) {
            result.title = result.series.first().and_then(|s| s.name.clone());
        }
        result
    }
}

/// `'Sheet'!$A$1:$A$5`, or a single cell.
pub(crate) fn cells_text(sheet: &Sheet, range: MergedRange) -> String {
    let cell = |row: u32, col: u32| format!("${}${}", col_index_to_name(col), row + 1);
    let first = cell(range.start_row, range.start_col);
    let last = cell(range.end_row, range.end_col);
    let name = sheet.name.replace('\'', "''");
    match first == last {
        true => format!("'{name}'!{first}"),
        false => format!("'{name}'!{first}:{last}"),
    }
}

/// Whether the name of a point says that it is a total of those before it.
pub(crate) fn is_total(label: &str) -> bool {
    matches!(
        label.trim().to_lowercase().as_str(),
        "total"
            | "subtotal"
            | "grand total"
            | "المجموع"
            | "الإجمالي"
            | "المجموع الفرعي"
            | "الإجمالي الفرعي"
    )
}

pub(crate) fn configure(kind: ChartKind, series: &mut Vec<ChartSeries>) {
    use ChartKind::*;
    if kind == Bubble && series.len() == 2 && series[0].size_formula.is_none() {
        let size = series.remove(1);
        series[0].size_formula = size.values_formula;
        series[0].sizes = size.cached_values;
    }
    let last = series.len().saturating_sub(1);
    for (i, s) in series.iter_mut().enumerate() {
        (s.group, s.secondary) = match kind {
            Combo if i == last => (Line, true),
            Combo => (Column, false),
            StockVolumeHlc | StockVolumeOhlc if i == 0 => (Column, false),
            StockVolumeHlc => (StockHlc, true),
            StockVolumeOhlc => (StockOhlc, true),
            _ => (kind, false),
        };
        if kind != Bubble {
            s.size_formula = None;
            s.sizes.clear();
        }
        if !s.group.supports_analysis() {
            s.trend = None;
            s.errors = None;
        }
    }
}
/// The series in a range whose first row has their names and whose first column has the
/// categories, or the other way round for series in rows. `None` without numbers for each.
pub(crate) fn series_of(
    book: &Workbook,
    sheet: &Sheet,
    range: MergedRange,
    kind: ChartKind,
    in_rows: bool,
) -> Option<Vec<ChartSeries>> {
    let (top, left) = (range.start_row, range.start_col);
    let (bottom, right) = (range.end_row, range.end_col);
    let samples = matches!(
        kind,
        ChartKind::Histogram | ChartKind::Pareto | ChartKind::BoxWhisker
    );
    let (points, series) = if in_rows {
        (right - left, bottom - top)
    } else {
        (bottom - top, right - left)
    };
    if points == 0 || (series == 0 && !samples) {
        return None;
    }
    let tree = matches!(kind, ChartKind::Treemap | ChartKind::Sunburst);
    let area = |r1, c1, r2, c2| MergedRange::clamped(r1, c1, r2, c2);
    let categories = match in_rows {
        true => area(top, left + 1, if tree { bottom - 1 } else { top }, right),
        false => area(top + 1, left, bottom, if tree { right - 1 } else { left }),
    };
    // A box plot can also start with a column of measurements, with
    // no separate labels column at all.
    let first = Line::of(categories);
    let no_labels = series == 0
        || (kind == ChartKind::BoxWhisker
            && (0..first.count).all(|i| {
                let (r, c) = first.at(i);
                sheet
                    .get_cell(r, c)
                    .and_then(|cell| cell.value.as_f64())
                    .is_some()
            }));
    let (start, end) = if in_rows {
        (top, bottom)
    } else {
        (left, right)
    };
    let lines = (if tree {
        end
    } else {
        start + u32::from(!no_labels)
    })..=end;
    let mut series = Vec::new();
    for line in lines {
        let (name, values) = match in_rows {
            true => ((line, left), area(line, left + 1, line, right)),
            false => ((top, line), area(top + 1, line, bottom, line)),
        };
        let mut any = false;
        let mut modern = crate::modern_chart::Options {
            in_rows: kind.modern() && in_rows,
            ..Default::default()
        };
        let cells = Line::of(values);
        for index in 0..cells.count {
            let (row, col) = cells.at(index);
            if let Some(n) = sheet.get_cell(row, col).and_then(|c| c.value.as_f64()) {
                if kind == ChartKind::Waterfall {
                    let (r, c) = Line::of(categories).at(index);
                    let label = sheet.formatted_cell_text(r, c, book);
                    if is_total(&label) {
                        modern.subtotals.insert(index as usize);
                    }
                }
                if (kind == ChartKind::Pie || tree || kind == ChartKind::Funnel) && n < 0. {
                    return None;
                }
                any |= !(kind == ChartKind::Pie || tree || kind == ChartKind::Funnel) || n > 0.;
            }
        }
        if !any {
            return None;
        }
        series.push(ChartSeries {
            name: Some(sheet.formatted_cell_text(name.0, name.1, book)),
            name_formula: Some(cells_text(sheet, area(name.0, name.1, name.0, name.1))),
            modern,
            categories_formula: (!no_labels).then(|| cells_text(sheet, categories)),
            values_formula: Some(cells_text(sheet, values)),
            ..Default::default()
        });
    }
    Some(series)
}

impl EditSession {
    /// The first row names the series, the first column supplies categories.
    pub fn insert_chart(
        &mut self,
        index: usize,
        range: MergedRange,
        kind: ChartKind,
    ) -> Result<()> {
        self.check_permission(index, crate::edit::SheetPermission::Objects)?;
        self.ensure_editable()?;
        let invalid = || {
            JadawelError::MalformedContent(
                "Select headings, labels and numeric values for the chart.".into(),
            )
        };
        let book = self.workbook();
        let sheet = book.sheets.get(index).ok_or_else(invalid)?;
        let single = matches!(
            kind,
            ChartKind::Histogram | ChartKind::Pareto | ChartKind::BoxWhisker
        ) && range.start_col == range.end_col;
        if !kind.accepts(if single {
            1
        } else {
            range.end_col.saturating_sub(range.start_col) as usize
        }) || range.start_row >= range.end_row
            || (range.start_col >= range.end_col && !single)
            || range.end_row >= MAX_EXCEL_ROWS
            || range.end_col >= MAX_EXCEL_COLS
            || range.end_row - range.start_row > MAX_POINTS
            || range.end_col - range.start_col > 12
            || (kind == ChartKind::Pie && range.end_col - range.start_col != 1)
            || sheet.charts.len() >= 128
        {
            return Err(invalid());
        }
        if !crate::chart_parts::has_room_for_chart(book) {
            return Err(crate::edit::drawings_too_large());
        }
        let mut series = series_of(book, sheet, range, kind, false).ok_or_else(invalid)?;
        configure(kind, &mut series);
        let wide = kind.modern() || range.end_row - range.start_row > 6 || series.len() > 1;
        let rows = if wide { 17 } else { 13 };
        let cols = if wide { 10 } else { 5 };
        let from_row = (range.end_row + 2).min(MAX_EXCEL_ROWS - rows - 1);
        let from_col = range.start_col.min(MAX_EXCEL_COLS - cols - 1);
        let mut chart = ChartModel {
            kind,
            title: series.first().and_then(|s| s.name.clone()),
            show_legend: series.len() > 1
                || matches!(
                    kind,
                    ChartKind::Pie | ChartKind::Waterfall | ChartKind::Pareto
                ),
            series,
            anchor: DrawingAnchor {
                from_row,
                from_col,
                to_row: from_row + rows,
                to_col: from_col + cols,
                ..Default::default()
            },
            ..Default::default()
        };
        while sheet
            .charts
            .iter()
            .any(|ch| ch.anchor.from_row == chart.anchor.from_row && ch.anchor.from_col == from_col)
        {
            if chart.anchor.to_row + rows + 2 >= MAX_EXCEL_ROWS {
                return Err(invalid());
            }
            chart.anchor.from_row += rows + 2;
            chart.anchor.to_row += rows + 2;
        }
        // A subtotal index refers to the complete range, including hidden rows.
        let chart = if kind.modern() {
            chart.workbook_cache(book, sheet)
        } else {
            chart.resolved(book, sheet)
        };
        self.append_chart(index, chart);
        Ok(())
    }
}

/// Shared by DrawingML and the native renderer.
pub fn series_color(i: usize, pie: bool) -> Color {
    const SERIES: [u32; 12] = [
        0x078578, 0x3E70B9, 0xC57640, 0x795B9E, 0x50945A, 0x9D5567, 0x28758C, 0x967034, 0x707D9C,
        0x7B7240, 0x9D6557, 0x4D5671,
    ];
    // Alternate lightness. Adjacent slices remain distinct in greyscale.
    const SLICES: [u32; 12] = [
        0x115A55, 0x489F97, 0x164B85, 0x6B9E57, 0x654181, 0xBF8A43, 0x842B50, 0x7296BF, 0x44601C,
        0xB37B94, 0x854024, 0x9F84CD,
    ];
    let palette = if pie { &SLICES[..] } else { &SERIES[..] };
    let c = palette[i % palette.len()];
    Color::rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

impl ChartModel {
    /// The format of the numbers on the axis: the one of the chart, or that of the cells.
    pub fn number_format<'a>(&'a self, book: &'a Workbook, sheet: &'a Sheet) -> Option<&'a str> {
        if let Some(own) = &self.look.format {
            return Some(own);
        }
        let (src, range) = source(book, sheet, self.series.first()?.values_formula.as_deref()?)?;
        let line = Line::of(range);
        let cell = (0..line.count).find_map(|index| {
            let (row, col) = line.at(index);
            src.get_cell(row, col)
                .filter(|c| c.value.as_f64().is_some())
        })?;
        book.format_code_for(cell.style_id)
            .filter(|s| !s.eq_ignore_ascii_case("General"))
    }

    pub fn axis(&self) -> (f64, f64, usize) {
        let (low, high) = self
            .series
            .iter()
            .flat_map(|s| &s.cached_values)
            .filter(|v| v.is_finite())
            .fold((0_f64, 0_f64), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        if low == high {
            return (0., 1., 4);
        }
        let Some(step) = round_step((high - low) / 4.) else {
            return (0., 1., 4);
        };
        let first = if low < 0. {
            (low / step).ceil() - 1.
        } else {
            0.
        };
        let last = if high > 0. {
            (high / step).floor() + 1.
        } else {
            0.
        };
        (first * step, step, (last - first) as usize)
    }

    /// The axis of the values: as the chart says, and otherwise as the values need it.
    pub fn scale(&self) -> Scale {
        let (low, step, intervals) = self.axis();
        let auto = Scale {
            low,
            high: low + step * intervals as f64,
            step,
        };
        let own = |value: Option<f64>| value.filter(|v| v.is_finite());
        let (min, max) = (own(self.look.min), own(self.look.max));
        let given = own(self.look.step).filter(|step| *step > 0.);
        if min.is_none() && max.is_none() && given.is_none() {
            return auto;
        }
        let (mut low, mut high) = (min.unwrap_or(auto.low), max.unwrap_or(auto.high));
        // One end can be beyond all values.
        if low >= high {
            match (min, max) {
                (Some(min), None) => high = min + auto.step * 4.,
                (None, Some(max)) => low = max - auto.step * 4.,
                _ => return auto,
            }
        }
        let has_ends = min.is_some() || max.is_some();
        let round = round_step((high - low) / 4.).filter(|_| has_ends);
        let round = round.unwrap_or(auto.step);
        let step = given
            .filter(|step| (high - low) / step <= MAX_TICKS)
            .unwrap_or(round);
        if min.is_none() {
            low = (low / step + 1e-9).floor() * step;
        }
        if max.is_none() {
            // From a given start, the steps may not hit a round end.
            let start = min.unwrap_or(low);
            high = start + ((high - start) / step - 1e-9).ceil() * step;
        }
        let scale = Scale { low, high, step };
        let is_usable = low < high && low.is_finite() && high.is_finite() && low + step > low;
        if is_usable {
            scale
        } else {
            auto
        }
    }
}

/// More numbers than this on an axis are not a scale.
pub const MAX_TICKS: f64 = 1000.;

/// Where the axis of the values begins and ends, and how far its numbers are apart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    pub low: f64,
    pub high: f64,
    pub step: f64,
}

impl Scale {
    /// How many steps fit. The last one can end before the axis does.
    pub fn intervals(&self) -> usize {
        ((self.high - self.low) / self.step + 1e-9).floor().max(0.) as usize
    }
}

/// The next step of 1, 2, 2.5 or 5 that is not smaller.
fn round_step(target: f64) -> Option<f64> {
    let scale = 10_f64.powf(target.log10().floor());
    let step = [1., 2., 2.5, 5., 10.]
        .into_iter()
        .map(|k| k * scale)
        .find(|&v| v >= target)
        .unwrap_or(scale * 10.);
    (step.is_finite() && step > 0.).then_some(step)
}

/// Derived screen colours only. Chart XML always uses the workbook palette.
pub fn pie_screen_color(index: usize, dark: bool) -> Color {
    if !dark {
        return series_color(index, true);
    }
    const DARK: [u32; 12] = [
        0x23847A, 0x68CDBC, 0x327CC5, 0xA2CC74, 0x925DB3, 0xEAB15F, 0xB14A78, 0x90BFF4, 0x5E8326,
        0xE89FB8, 0xAE592C, 0xC0A7FA,
    ];
    let c = DARK[index % DARK.len()];
    Color::rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}
