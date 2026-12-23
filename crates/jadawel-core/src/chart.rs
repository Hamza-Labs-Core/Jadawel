// SPDX-License-Identifier: MPL-2.0
//! Range-backed spreadsheet charts.
use crate::{model::*, EditSession, JadawelError, Result};

const MAX_POINTS: u32 = 4096;

fn source<'a>(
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
                    + table
                        .columns
                        .iter()
                        .position(|c| c.name.eq_ignore_ascii_case(column))?
                        as u32;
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
    (range.start_col == range.end_col).then_some((source, range))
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
                .and_then(|f| source(book, sheet, f));
            if series.categories_formula.as_deref().is_some_and(broken_ref) {
                series.cached_categories.clear();
            }
            if let Some((src, range)) = values.or(labels) {
                let count = (range.end_row - range.start_row + 1) as usize;
                if values.is_some() {
                    series.cached_values.clear();
                    series.missing.clear();
                }
                if labels.is_some() {
                    series.cached_categories.clear();
                }
                let Some(left) = points_left.checked_sub(count) else {
                    series.too_large = true;
                    break;
                };
                points_left = left;
                if !include_hidden && !series.plot_hidden && src.is_col_hidden(range.start_col) {
                    continue;
                }
                for row in range.start_row..=range.end_row {
                    if !include_hidden && !series.plot_hidden && src.is_row_hidden(row) {
                        continue;
                    }
                    if values.is_some() {
                        let cell = src.get_cell(row, range.start_col).map(|c| &c.value);
                        let number = cell.and_then(|v| v.as_f64()).filter(|v| v.is_finite());
                        if number.is_none()
                            && (series.blanks != ChartBlanks::Zero
                                || matches!(cell, Some(CellValue::Error(_))))
                        {
                            series.missing.insert(series.cached_values.len());
                        }
                        series.cached_values.push(number.unwrap_or_default());
                    }
                    if let Some((ls, r)) = labels {
                        let index = r.start_row + (row - range.start_row);
                        let label = if index <= r.end_row {
                            ls.formatted_cell_text(index, r.start_col, book)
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
            }
        }
        if self.title.is_some() && self.title == self.series.first().and_then(|s| s.name.clone()) {
            result.title = result.series.first().and_then(|s| s.name.clone());
        }
        result
    }
}

impl EditSession {
    /// The first row names the series, the first column supplies categories.
    pub fn insert_chart(
        &mut self,
        index: usize,
        range: MergedRange,
        kind: ChartKind,
    ) -> Result<()> {
        self.ensure_editable()?;
        let invalid = || {
            JadawelError::MalformedContent(
                "Select headings, labels and numeric values for the chart.".into(),
            )
        };
        let book = self.workbook();
        let sheet = book.sheets.get(index).ok_or_else(invalid)?;
        if !matches!(
            kind,
            ChartKind::Column | ChartKind::Area | ChartKind::Line | ChartKind::Pie
        ) || range.start_row >= range.end_row
            || range.start_col >= range.end_col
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
        let formula = |col| {
            let col = col_index_to_name(col);
            format!(
                "'{}'!${col}${}:${col}${}",
                sheet.name.replace('\'', "''"),
                range.start_row + 2,
                range.end_row + 1
            )
        };
        let mut series = Vec::new();
        for col in range.start_col + 1..=range.end_col {
            let mut any = false;
            for r in range.start_row + 1..=range.end_row {
                if let Some(n) = sheet.get_cell(r, col).and_then(|c| c.value.as_f64()) {
                    if kind == ChartKind::Pie && n < 0. {
                        return Err(invalid());
                    }
                    any |= kind != ChartKind::Pie || n > 0.;
                }
            }
            if !any {
                return Err(invalid());
            }
            series.push(ChartSeries {
                name: Some(sheet.formatted_cell_text(range.start_row, col, book)),
                name_formula: Some(format!(
                    "'{}'!${}${}",
                    sheet.name.replace("'", "''"),
                    col_index_to_name(col),
                    range.start_row + 1
                )),
                categories_formula: Some(formula(range.start_col)),
                values_formula: Some(formula(col)),
                ..Default::default()
            });
        }
        let wide = range.end_row - range.start_row > 6 || series.len() > 1;
        let rows = if wide { 17 } else { 13 };
        let cols = if wide { 10 } else { 5 };
        let from_row = (range.end_row + 2).min(MAX_EXCEL_ROWS - rows - 1);
        let from_col = range.start_col.min(MAX_EXCEL_COLS - cols - 1);
        let mut chart = ChartModel {
            kind,
            title: series.first().and_then(|s| s.name.clone()),
            show_legend: series.len() > 1 || kind == ChartKind::Pie,
            series,
            anchor: DrawingAnchor {
                from_row,
                from_col,
                to_row: from_row + rows,
                to_col: from_col + cols,
                ..Default::default()
            },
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
        let chart = chart.resolved(book, sheet);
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
    pub fn number_format<'a>(&self, book: &'a Workbook, sheet: &'a Sheet) -> Option<&'a str> {
        let (src, range) = source(book, sheet, self.series.first()?.values_formula.as_deref()?)?;
        let cell = (range.start_row..=range.end_row).find_map(|r| {
            src.get_cell(r, range.start_col)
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
        let target = (high - low) / 4.;
        let scale = 10_f64.powf(target.log10().floor());
        let step = [1., 2., 2.5, 5., 10.]
            .into_iter()
            .map(|k| k * scale)
            .find(|&v| v >= target)
            .unwrap_or(scale * 10.);
        if !step.is_finite() || step <= 0. {
            return (0., 1., 4);
        }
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
