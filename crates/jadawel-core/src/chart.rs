// SPDX-License-Identifier: MPL-2.0
//! Range-backed spreadsheet charts.
use crate::{model::*, EditSession, JadawelError, Result};

const MAX_POINTS: u32 = 4096;

fn source<'a>(
    book: &'a Workbook,
    sheet: &'a Sheet,
    formula: &str,
) -> Option<(&'a Sheet, MergedRange)> {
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
    (range.start_col == range.end_col && range.end_row - range.start_row < MAX_POINTS)
        .then_some((source, range))
}

impl ChartModel {
    /// Resolve local ranges for display and export. Unsupported sources retain Excel's cache.
    pub fn resolved(&self, book: &Workbook, sheet: &Sheet) -> Self {
        let mut result = self.clone();
        let mut remaining = 1024 * 1024usize;
        for series in result.series.iter_mut().take(32) {
            if let Some((src, range)) = series
                .values_formula
                .as_deref()
                .and_then(|f| source(book, sheet, f))
            {
                let mut numbers = Vec::new();

                for r in range.start_row..=range.end_row {
                    let value = src
                        .get_cell(r, range.start_col)
                        .and_then(|c| c.value.as_f64());

                    numbers.push(value.unwrap_or(0.));
                }
                series.cached_values = numbers;
            }
            if let Some((src, range)) = series
                .categories_formula
                .as_deref()
                .and_then(|f| source(book, sheet, f))
            {
                let labels = (range.start_row..=range.end_row)
                    .map(|r| {
                        let label = src.formatted_cell_text(r, range.start_col, book);
                        remaining = remaining.checked_sub(label.len() + 24)?;
                        Some(label)
                    })
                    .collect::<Option<Vec<_>>>();
                if let Some(labels) = labels {
                    series.cached_categories = labels;
                }
            }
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
                categories_formula: Some(formula(range.start_col)),
                values_formula: Some(formula(col)),
                ..Default::default()
            });
        }
        let from_row = (range.end_row + 2).min(MAX_EXCEL_ROWS - 15);
        let from_col = range.start_col.min(MAX_EXCEL_COLS - 7);
        let mut chart = ChartModel {
            kind,
            title: series.first().and_then(|s| s.name.clone()),
            show_legend: series.len() > 1 || kind == ChartKind::Pie,
            series,
            anchor: DrawingAnchor {
                from_row,
                from_col,
                to_row: from_row + 13,
                to_col: from_col + 5,
                ..Default::default()
            },
        };
        while sheet
            .charts
            .iter()
            .any(|ch| ch.anchor.from_row == chart.anchor.from_row && ch.anchor.from_col == from_col)
        {
            if chart.anchor.to_row + 15 >= MAX_EXCEL_ROWS {
                return Err(invalid());
            }
            chart.anchor.from_row += 15;
            chart.anchor.to_row += 15;
        }
        let chart = chart.resolved(book, sheet);
        self.append_chart(index, chart);
        Ok(())
    }
}
