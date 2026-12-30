// SPDX-License-Identifier: MPL-2.0
//! A spelling correction uses the same transaction as Replace, including table headers.
use super::*;
use crate::chart_edit::Charts;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TextPlace {
    Cell(u32, u32),
    Comment(u32, u32, usize),
    Chart(usize, usize),
}

impl EditSession {
    /// Editable literals in reading order, excluding authors, formulas and chart caches.
    pub fn spelling_text(&self, index: usize) -> Vec<(TextPlace, String)> {
        let Some(sheet) = self.wb.sheets.get(index) else {
            return Vec::new();
        };
        let arrays = size::Merges::new(
            sheet
                .cells
                .busy()
                .filter(|(_, c)| c.formula.is_some())
                .filter_map(|(_, c)| c.array_range)
                .collect(),
        );
        let mut out = Vec::new();
        for (&(r, c), cell) in sheet.cells.scan() {
            if cell.formula.is_none()
                && matches!(cell.value, CellValue::Text(_) | CellValue::RichText(_))
                && (!sheet.protected || self.wb.style(cell.style_id).unlocked)
                && arrays.at(r, c).is_none()
            {
                out.push((TextPlace::Cell(r, c), cell.value.to_plain_string()));
            }
        }
        if sheet.protected {
            return out;
        }
        if let Some(kept) = &sheet.kept {
            let notes = &kept.comments;
            for (i, b) in notes.bodies.iter().enumerate() {
                if let Some((r, c)) = crate::keep::Comments::current(&self.wb, sheet, b.at) {
                    out.push((
                        TextPlace::Comment(r, c, i),
                        notes.text[&b.at][b.range.clone()].to_owned(),
                    ));
                }
            }
        }
        if !sheet.charts.is_empty() {
            if let Ok(charts) = Charts::of(&self.wb, index) {
                out.extend(charts.texts().map(|(n, i, s)| (TextPlace::Chart(n, i), s)));
            }
        }
        out
    }

    /// Ranges are UTF-8 byte offsets, in order, in the current spelling text.
    pub fn correct_spelling(
        &mut self,
        index: usize,
        mut edits: BTreeMap<TextPlace, Vec<Range<usize>>>,
        with: &str,
    ) -> Result<()> {
        self.ensure_editable()?;
        if edits.is_empty() {
            return Ok(());
        }
        let invalid =
            || JadawelError::MalformedContent("The spelling selection has changed.".into());
        let sheet = self.wb.sheets.get(index).ok_or_else(invalid)?;
        let mut plan = Vec::new();
        let mut notes = BTreeMap::new();
        let mut charts = BTreeMap::<_, Vec<_>>::new();
        let mut total = 0usize;
        for (place, text) in self.spelling_text(index) {
            let Some(ranges) = edits.remove(&place) else {
                continue;
            };
            if ranges.is_empty()
                || ranges
                    .iter()
                    .any(|r| r.is_empty() || text.get(r.clone()).is_none())
                || ranges.windows(2).any(|w| w[0].end > w[1].start)
            {
                return Err(invalid());
            }
            check_size(&text, &ranges, with)?;
            let new = replaced(&text, &ranges, with);
            total = total.saturating_add(new.len());
            if total > MAX_REPLACED_BYTES {
                return Err(too_long());
            }
            match place {
                TextPlace::Cell(r, c) => {
                    // The scan already excluded all array results and locked cells.
                    let mut cell = sheet.cells[&(r, c)].clone();
                    cell.value = match &cell.value {
                        CellValue::RichText(runs) => {
                            CellValue::RichText(replaced_runs(runs, &ranges, with).into())
                        }
                        _ => CellValue::Text(new.as_str().into()),
                    };
                    check_length(&cell)?;
                    let change = match sheet
                        .tables
                        .iter()
                        .position(|t| t.is_header_row(r) && t.column_index_for_col(c).is_some())
                    {
                        Some(table) => Change::Header(table, format!("'{new}")),
                        None => Change::Cell((cell, None)),
                    };
                    plan.push(((index, r, c), change));
                }
                TextPlace::Comment(_, _, i) => {
                    let mut ends = sheet.kept.as_ref().unwrap().comments.bodies[i].ends.clone();
                    // A word spanning runs takes the font of its first letter.
                    for end in &mut ends {
                        let mut shifted = *end;
                        for r in ranges.iter().take_while(|r| r.start < *end) {
                            shifted = shifted - ((*end).min(r.end) - r.start) + with.len();
                        }
                        *end = shifted;
                    }
                    notes.insert(i, (new, ends));
                }
                TextPlace::Chart(n, i) => charts.entry(n).or_default().push((i, new)),
            }
        }
        if !edits.is_empty() {
            return Err(invalid());
        }
        let updated = if charts.is_empty() {
            None
        } else {
            let mut parts = Charts::of(&self.wb, index)?;
            parts.correct(&self.wb, charts)?;
            Some(parts)
        };
        self.apply_replacements(plan, ArrayBudgetProjection::None, move |wb| {
            let sheet = &mut wb.sheets[index];
            if let Some(parts) = updated {
                parts.put(sheet)
            }
            if !notes.is_empty() {
                let comments = &mut Arc::make_mut(sheet.kept.as_mut().unwrap()).comments;
                let mut shifts = BTreeMap::new();
                for (i, b) in comments.bodies.iter_mut().enumerate() {
                    let offset = shifts.entry(b.at).or_insert(0isize);
                    b.range = b.range.start.saturating_add_signed(*offset)
                        ..b.range.end.saturating_add_signed(*offset);
                    if let Some((new, ends)) = notes.remove(&i) {
                        b.ends = ends;
                        comments
                            .text
                            .get_mut(&b.at)
                            .unwrap()
                            .replace_range(b.range.clone(), &new);
                        *offset += new.len() as isize - b.range.len() as isize;
                        b.range.end = b.range.start + new.len();
                        b.changed = true;
                    }
                }
            }
        })
    }
}
