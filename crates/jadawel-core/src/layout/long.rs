//! How long the text of a cell can be when it goes on over empty cells.
use super::GridLayout;
use crate::model::{CellStyle, CellValue, RichTextRun, Sheet, Workbook};
use crate::table::DxfStyle;

/// What a sheet can make of its texts, for a quick limit on their length.
#[derive(Debug, Clone, Default)]
pub struct LongText {
    /// The largest font that a table or a rule can give a cell, in points.
    largest: f32,
    /// How often the number format of a rule can repeat a text, and what it adds.
    repeats: usize,
    adds: usize,
}

/// How often a format can repeat a text, and the most characters it can add.
fn added(code: Option<&str>) -> (usize, usize) {
    let code = code.unwrap_or("General");
    if code.eq_ignore_ascii_case("General") {
        return (1, 0);
    }
    (code.matches('@').count().max(1), code.chars().count())
}

impl LongText {
    pub fn new(grid: &GridLayout, wb: &Workbook, sheet: &Sheet) -> Self {
        let mut all = Self::default();
        let mut add = |format: &DxfStyle| {
            let size = format.font_size_pt.filter(|size| size.is_finite());
            let size = size.map_or(0., |size| size.min(crate::model::MAX_FONT_SIZE_PT));
            all.largest = all.largest.max(size);
        };
        if !sheet.tables.is_empty() {
            wb.dxf_styles.iter().for_each(&mut add);
            for style in &wb.custom_table_styles {
                style.elements.iter().for_each(|e| add(&e.style));
            }
        }
        let rules = grid.rules.as_deref();
        for format in rules.into_iter().flat_map(|rules| rules.formats()) {
            add(format);
        }
        for format in rules.into_iter().flat_map(|rules| rules.formats()) {
            let (repeats, adds) = added(format.number_format(wb));
            all.repeats = all.repeats.max(repeats);
            all.adds = all.adds.max(adds);
        }
        all
    }

    /// No text of this cell is longer on one line, in logical pixels, with the words that
    /// its format adds. `None` for what is not text.
    pub fn most(&self, wb: &Workbook, cell: &crate::model::Cell) -> Option<f64> {
        let wide = |count: usize, points: f32| count as f64 * f64::from(points) * (96. / 72.) * 1.2;
        let size = wb.style(cell.style_id).font.size_pt.max(self.largest);
        Some(match &cell.value {
            CellValue::Text(text) => {
                let (repeats, adds) = added(wb.format_code_for(cell.style_id));
                let count = text.chars().count() * repeats.max(self.repeats);
                10. + wide(count + adds.max(self.adds), size)
            }
            // The format does not add to a text with several fonts.
            CellValue::RichText(runs) => {
                let run = |run: &RichTextRun| {
                    let own = run.font.as_ref().map_or(size, |f| f.size_pt);
                    wide(run.text.chars().count(), own)
                };
                10. + runs.iter().map(run).sum::<f64>()
            }
            _ => return None,
        })
    }
}

impl GridLayout {
    /// How a cell is drawn: its format with those of its table and of the rules, and its
    /// text as its number format shows it. The text is empty when only a bar or an icon
    /// is shown.
    pub fn drawn(
        &self,
        wb: &Workbook,
        sheet: &Sheet,
        row: u32,
        col: u32,
    ) -> Option<(CellStyle, String)> {
        let cell = sheet.get_cell(row, col)?;
        let mut style = crate::table::effective_cell_style(wb, sheet, row, col);
        let look = self.look(wb, row, col);
        let mut code = None;
        if let Some(look) = &look {
            look.apply(&mut style);
            if look.hides_value {
                return Some((style, String::new()));
            }
            code = look.number_format(wb);
        }
        let shown = match code {
            Some(code) => wb.format_with_code(&cell.value, code),
            None => wb.format_cell_styled(&cell.value, cell.style_id),
        };
        let text = match &cell.value {
            CellValue::RichText(_) if !shown.text.is_empty() => cell.value.to_plain_string(),
            _ => shown.text,
        };
        Some((style, text))
    }
}
