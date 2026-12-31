// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::filter::Painted;
use crate::write::cell_ref_a1;
use std::cmp::Ordering;

#[derive(Clone, Copy, Default, Debug)]
pub struct SortOptions {
    pub horizontal: bool,
    pub headers: bool,
    pub case_sensitive: bool,
    pub ignore_al: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct SortLevel {
    /// Absolute zero-based column, or row for horizontal sorting.
    pub key: u32,
    pub descending: bool,
    pub on: SortOn,
}
#[derive(Clone, Debug, PartialEq)]
pub enum SortOn {
    Values,
    List(Vec<String>),
    Color { color: Color, font: bool },
    Icon { set: String, id: usize },
}
fn reference(b: MergedRange) -> String {
    format!(
        "{}:{}",
        cell_ref_a1(b.start_row, b.start_col),
        cell_ref_a1(b.end_row, b.end_col)
    )
}
fn state(
    wb: &mut Workbook,
    b: MergedRange,
    o: SortOptions,
    levels: &[SortLevel],
) -> Result<String> {
    use std::fmt::Write;
    let mut xml = format!(
        r#"<sortState ref="{}" columnSort="{}" caseSensitive="{}">"#,
        reference(b),
        o.horizontal as u8,
        o.case_sensitive as u8
    );
    for l in levels {
        let mut line = b;
        if o.horizontal {
            line.start_row = l.key;
            line.end_row = l.key;
        } else {
            line.start_col = l.key;
            line.end_col = l.key;
        }
        let _ = write!(
            xml,
            r#"<sortCondition ref="{}" descending="{}""#,
            reference(line),
            l.descending as u8
        );
        match &l.on {
            SortOn::Values => {}
            SortOn::List(items) => {
                let _ = write!(
                    xml,
                    r#" customList="{}""#,
                    crate::table_xml::escape_xml_attr(&items.join(","))
                );
            }
            SortOn::Color { color, font } => {
                let id = super::super::rules::format_id(wb, &ColorRule::format_for(*color, *font))?
                    .ok_or_else(|| invalid("Invalid sort level."))?;
                let _ = write!(
                    xml,
                    r#" sortBy="{}" dxfId="{}""#,
                    if *font { "fontColor" } else { "cellColor" },
                    id
                );
            }
            SortOn::Icon { set, id } => {
                let _ = write!(xml, r#" sortBy="icon" iconSet="{set}" iconId="{id}""#);
            }
        }
        xml.push_str("/>");
    }
    xml.push_str("</sortState>");
    Ok(xml)
}
fn compare(a: &Key, b: &Key, desc: bool, collator: &ArabicOrder) -> Ordering {
    use Ordering::*;
    let cmp = match (a, b) {
        (Key::Blank, Key::Blank) => return Equal,
        (Key::Blank, _) => return Greater,
        (_, Key::Blank) => return Less,
        (Key::Number(x), Key::Number(y)) => x.total_cmp(y),
        (Key::Number(_), _) => Less,
        (_, Key::Number(_)) => Greater,
        (Key::Text(x), Key::Text(y)) => collator.compare(x, y),
    };
    if desc {
        cmp.reverse()
    } else {
        cmp
    }
}
impl EditSession {
    pub fn custom_sort(
        &mut self,
        index: usize,
        mut b: MergedRange,
        o: SortOptions,
        levels: &[SortLevel],
    ) -> Result<RecalcReport> {
        self.check_permission(index, SheetPermission::Sort)?;
        self.ensure_editable()?;
        self.check_coords(index, b.end_row, b.end_col)?;
        let bad = || invalid("Invalid sort level.");
        let h = o.horizontal;
        if b.start_row > b.end_row || b.start_col > b.end_col {
            return Err(bad());
        }
        if o.headers {
            if h {
                b.start_col += 1;
            } else {
                b.start_row += 1;
            }
        }
        let (first, last, low, high) = if h {
            (b.start_col, b.end_col, b.start_row, b.end_row)
        } else {
            (b.start_row, b.end_row, b.start_col, b.end_col)
        };
        if first >= last
            || levels.is_empty()
            || levels.len() > 64
            || (last - first + 1) as usize > MAX_RANGE_EDIT_CELLS / levels.len()
            || levels.iter().any(|l| !(low..=high).contains(&l.key))
        {
            return Err(bad());
        }
        let sheet = &self.wb.sheets[index];
        self.check_pivot(sheet, b)?;
        if sheet.protected {
            self.check_unlocked(sheet, b)?;
        }
        let hits = |a: &MergedRange| ranges_intersect(*a, b);
        if sheet.auto_filter.as_ref().is_some_and(|f| hits(&f.range))
            || sheet.tables.iter().any(|t| hits(&t.range))
        {
            return Err(invalid("Clear the current filter first."));
        }
        if sheet.merged_cells.iter().any(hits)
            || sheet
                .cells
                .busy()
                .any(|(_, c)| c.array_range.as_ref().is_some_and(hits))
            || sheet
                .hidden_row_ranges
                .iter()
                .any(|&(a, z)| a <= b.end_row && z >= b.start_row)
        {
            return Err(invalid(
                "Cannot sort merged cells, array formulas or hidden row runs.",
            ));
        }
        let lines: Vec<_> = (first..=last)
            .filter(|&i| {
                if h {
                    !sheet.is_col_hidden(i)
                } else {
                    !sheet.skip_row(i, true)
                }
            })
            .collect();
        let at = |i, k| if h { (k, i) } else { (i, k) };
        let formulas: Vec<_> = levels
            .iter()
            .flat_map(|l| lines.iter().map(move |&i| at(i, l.key)))
            .filter(|&(r, c)| sheet.get_cell(r, c).is_some_and(|x| x.formula.is_some()))
            .collect();
        if !formulas.is_empty() {
            self.note_inputs();
            let report = self.recalculate()?;
            if formulas.iter().any(|&(r, c)| {
                !report.evaluated_coords.contains(&(index, r, c))
                    || self.wb.sheets[index]
                        .get_cell(r, c)
                        .is_none_or(|x| matches!(x.value, CellValue::Empty | CellValue::Error(_)))
            }) {
                return Err(invalid(
                    "Cannot sort because a formula result is unavailable.",
                ));
            }
            self.recalc = report;
        }
        let sheet = &self.wb.sheets[index];
        let collator = ArabicOrder::new(
            (!o.case_sensitive).then_some(icu_collator::options::Strength::Secondary),
        )
        .ok_or_else(bad)?;
        let normalize = |s: &str| {
            let s = if o.ignore_al {
                s.strip_prefix("ال").unwrap_or(s)
            } else {
                s
            };
            if o.case_sensitive {
                s.to_owned()
            } else {
                s.to_lowercase()
            }
        };
        let mut pass = self.filter_pass(Pass::ON_REQUEST);
        let mut painted = None;
        let mut permutation: Vec<_> = (0..lines.len()).collect();
        // Stable passes from least to most significant keep memory linear in line count.
        for l in levels.iter().rev() {
            let mut ranks = std::collections::HashMap::new();
            if let SortOn::List(items) = &l.on {
                if items.is_empty() || items.iter().map(String::len).sum::<usize>() > 32767 {
                    return Err(bad());
                }
                for (rank, item) in items.iter().enumerate() {
                    if item.is_empty()
                        || item.contains(',')
                        || item.chars().any(char::is_control)
                        || ranks.insert(normalize(item), rank).is_some()
                    {
                        return Err(bad());
                    }
                }
            }
            let icon = if let SortOn::Icon { set, id } = &l.on {
                if !crate::rules::SETS.contains(&set.as_str()) {
                    return Err(bad());
                }
                Some(*crate::rules::set_icons(set).get(*id).ok_or_else(bad)?)
            } else {
                None
            };
            let mut keys = Vec::with_capacity(lines.len());
            for chunk in lines.chunks(Painted::BLOCK) {
                let cells: Vec<_> = chunk.iter().map(|&i| at(i, l.key)).collect();
                if matches!(l.on, SortOn::Color { .. } | SortOn::Icon { .. }) {
                    painted
                        .get_or_insert_with(|| Painted::new(&self.wb, index, &pass))
                        .load(&self.wb, &cells, &mut pass);
                    if let Some(e) = pass.problem() {
                        return Err(invalid(e));
                    }
                }
                for pos in cells {
                    let value = sheet.get_cell(pos.0, pos.1).map(|x| &x.value);
                    let priority = |yes: bool| Key::Number(if yes { 0. } else { 1. });
                    keys.push(match &l.on {
                        SortOn::Color { color, font } => priority(
                            painted
                                .as_ref()
                                .ok_or_else(bad)?
                                .color(&self.wb, sheet, pos, *font)
                                .ok_or_else(bad)?
                                .is_some_and(|x| (x.r, x.g, x.b) == (color.r, color.g, color.b)),
                        ),
                        SortOn::Icon { .. } => priority(
                            painted
                                .as_ref()
                                .ok_or_else(bad)?
                                .icon(pos)
                                .map(|i| (i.shape, i.color))
                                == icon,
                        ),
                        SortOn::List(_) => value
                            .and_then(|v| ranks.get(&normalize(&v.to_plain_string())))
                            .map_or(Key::Blank, |&n| Key::Number(n as f64)),
                        SortOn::Values => match value {
                            None | Some(CellValue::Empty) => Key::Blank,
                            Some(CellValue::Number(x)) => Key::Number(*x),
                            Some(v) => Key::Text(normalize(&v.to_plain_string())),
                        },
                    });
                }
            }
            permutation.sort_by(|&a, &b| compare(&keys[a], &keys[b], l.descending, &collator));
        }
        let mut order: Vec<_> = (first..=last).collect();
        for (from, to) in permutation.into_iter().zip(&lines) {
            order[(lines[from] - first) as usize] = *to;
        }
        let before = self.wb.dxf_styles.len();
        let result = state(&mut self.wb, b, o, levels).and_then(|xml| {
            self.change_lines(index, first, order, false, Some((b, h)), |sh| {
                sh.filter_parts.sort = Some(xml);
                sh.filter_parts.remove_nested_sort();
            })
        });
        if result.is_err() {
            self.wb.dxf_styles.truncate(before);
            self.wb.dxfs.truncate(before);
        } else if self.wb.dxf_styles.len() > before {
            if let Some(UndoState::Rows(change)) = self.undo_stack.back_mut().map(|e| &mut e.state)
            {
                change.formats = Some((before, Vec::new()));
            }
        }
        result
    }
}
