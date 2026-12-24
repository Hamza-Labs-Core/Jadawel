// SPDX-License-Identifier: MPL-2.0
//! What a cell says that shows `####` because its number does not fit.
use super::*;

impl Editor {
    /// Why the cell shows `####`, with its number and what helps.
    pub(super) fn narrow_note(&self, row: u32, col: u32, ar: bool) -> Option<String> {
        let merged = self.layout.merged_range_at(row, col);
        let (row, col) = merged.map_or((row, col), |area| (area.start_row, area.start_col));
        if !self.cut_numbers.contains(&(row, col)) {
            return None;
        }
        let book = self.session.workbook();
        let sheet = &book.sheets[self.sheet];
        let cell = sheet.get_cell(row, col)?;
        let look = self.layout.look(book, row, col);
        let code = look.as_ref().and_then(|look| look.number_format(book));
        let text = match code {
            Some(_) => jadawel_core::numfmt::format_value(&cell.value, code, book.date_1904),
            None => book.format_cell_styled(&cell.value, cell.style_id),
        }
        .text;
        // Its own direction, also between Arabic words.
        let text = format!("\u{2068}{}\u{2069}", text.trim());
        let is_level = matches!(book.style(cell.style_id).alignment.text_rotation, 0 | 255);
        let is_wide = merged.is_some_and(|area| area.start_col != area.end_col);
        Some(match (is_level, is_wide, ar) {
            (false, _, false) => format!(
                "The cell is too small to show {text}. Make its row taller or its column wider."
            ),
            (false, _, true) => {
                format!("لا تتسع الخلية لعرض {text}. زد ارتفاع صفها أو عرض عمودها.")
            }
            (true, true, false) => format!(
                "The merged cell is too narrow to show {text}. Make one of its columns wider."
            ),
            (true, true, true) => {
                format!("لا تتسع الخلية المدمجة لعرض {text}. وسّع أحد أعمدتها.")
            }
            (true, false, false) => format!(
                "The column is too narrow to show {text}. Double-click the edge of its header, \
                 or use Best fit columns."
            ),
            (true, false, true) => format!(
                "لا يتسع العمود لعرض {text}. انقر حافة رأسه نقرًا مزدوجًا، أو استخدم «ملاءمة عرض \
                 الأعمدة»."
            ),
        })
    }

    pub(super) fn sync_narrow_note(&self, w: &Window) {
        let (row, col) = self.active();
        let note = self.viewport.selection;
        let note = note.and_then(|_| self.narrow_note(row, col, w.get_ui_rtl()));
        w.set_narrow_note(note.unwrap_or_default().into());
    }
}
