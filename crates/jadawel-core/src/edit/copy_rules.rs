// SPDX-License-Identifier: MPL-2.0
//! Formatting rules that go along when cells are copied or filled.
//!
//! The formulas of a rule are relative, so a copied cell needs the same rule and not a
//! moved one. That is why a rule that is there already only gets more cells. Otherwise
//! every paste would leave one more copy of it in the file.
use super::rules::{first_cell, format_id, parts};
use super::*;
use crate::rules::{depends_on_place, moved, rules_of, Draft, RuleInfo, RuleSpec, RuleTest};
use crate::table::DxfStyle;

/// One rule gets no more areas than this, for example when it is pasted on filtered rows.
const MAX_AREAS: usize = 1000;

/// The rules of copied cells, the first one first.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct CopiedRules {
    sheet: String,
    rules: Vec<CopiedRule>,
}

#[derive(Debug, Clone, PartialEq)]
struct CopiedRule {
    info: RuleInfo,
    /// Where it applies in the copy, counted from its first row and column.
    parts: Vec<MergedRange>,
}

/// Where a copy lands. Each row and column has a number: 0 for the first one that is
/// copied, and after the last one it goes on with the first one again.
pub(super) struct Landing {
    pub rows: Vec<(u32, u32)>,
    pub cols: Vec<(u32, u32)>,
    pub height: u32,
    pub width: u32,
}

/// The new rules of a sheet.
pub(super) struct NewRules {
    xml: Option<String>,
    formats: Vec<DxfStyle>,
    /// Rules that could not go along.
    pub left: usize,
}

impl CopiedRules {
    /// `rows` gives the place of the source rows in the copy, if any of them is in it.
    pub fn of(
        wb: &Workbook,
        sheet: usize,
        range: MergedRange,
        rows: impl Fn(u32, u32) -> Option<(u32, u32)>,
    ) -> Self {
        let part = |area: &MergedRange| {
            if !ranges_intersect(*area, range) {
                return None;
            }
            let (start_row, end_row) = rows(
                area.start_row.max(range.start_row),
                area.end_row.min(range.end_row),
            )?;
            Some(MergedRange {
                start_row,
                end_row,
                start_col: area.start_col.max(range.start_col) - range.start_col,
                end_col: area.end_col.min(range.end_col) - range.start_col,
            })
        };
        let xml = crate::keep::sheet_with_rules(wb, sheet);
        let rules = xml.map_or_else(Vec::new, |xml| rules_of(wb, sheet, &xml));
        let rules = rules.into_iter().map(|(_, info)| info);
        Self {
            sheet: wb.sheets[sheet].name.to_string(),
            // Those of a pivot table belong to it.
            rules: rules
                .filter(|info| !info.is_pivot)
                .map(|info| CopiedRule {
                    parts: info.areas.iter().filter_map(part).collect(),
                    info,
                })
                .filter(|rule| !rule.parts.is_empty())
                .collect(),
        }
    }
}

impl Landing {
    /// The ranges where a part of the copy lands, or `None` if there are too many.
    fn areas(&self, parts: &[MergedRange]) -> Option<Vec<MergedRange>> {
        let runs = |lines: &[(u32, u32)], period: u32, first: u32, last: u32| {
            let mut runs: Vec<(u32, u32)> = Vec::new();
            for &(number, line) in lines {
                if !(first..=last).contains(&(number % period)) {
                    continue;
                }
                match runs.last_mut() {
                    Some(run) if run.1 + 1 == line => run.1 = line,
                    _ => runs.push((line, line)),
                }
            }
            runs
        };
        let mut areas = Vec::new();
        for part in parts {
            let rows = runs(&self.rows, self.height, part.start_row, part.end_row);
            let cols = runs(&self.cols, self.width, part.start_col, part.end_col);
            if areas.len() + rows.len() * cols.len() > MAX_AREAS {
                return None;
            }
            for (start_row, end_row) in rows {
                areas.extend(cols.iter().map(|&(start_col, end_col)| MergedRange {
                    start_row,
                    start_col,
                    end_row,
                    end_col,
                }));
            }
        }
        Some(compact(areas))
    }

    fn all(&self) -> Option<Vec<MergedRange>> {
        self.areas(&[MergedRange {
            start_row: 0,
            start_col: 0,
            end_row: self.height - 1,
            end_col: self.width - 1,
        }])
    }
}

/// The same cells in fewer ranges, the first one first.
fn compact(mut areas: Vec<MergedRange>) -> Vec<MergedRange> {
    loop {
        let before = areas.len();
        areas.sort_by_key(|a| (a.start_col, a.end_col, a.start_row));
        areas.dedup_by(|next, area| {
            let joins = (next.start_col, next.end_col) == (area.start_col, area.end_col)
                && next.start_row <= area.end_row.saturating_add(1);
            if joins {
                area.end_row = area.end_row.max(next.end_row);
            }
            joins
        });
        areas.sort_by_key(|a| (a.start_row, a.end_row, a.start_col));
        areas.dedup_by(|next, area| {
            let joins = (next.start_row, next.end_row) == (area.start_row, area.end_row)
                && next.start_col <= area.end_col.saturating_add(1);
            if joins {
                area.end_col = area.end_col.max(next.end_col);
            }
            joins
        });
        if areas.len() == before {
            areas.sort_by_key(|a| (a.start_row, a.start_col));
            return areas;
        }
    }
}

/// Whether a cell of one is beside, above or below a cell of the other.
fn touch(one: &[MergedRange], other: &[MergedRange]) -> bool {
    one.iter().any(|a| {
        let wider = MergedRange {
            start_col: a.start_col.saturating_sub(1),
            end_col: a.end_col.saturating_add(1),
            ..*a
        };
        let taller = MergedRange {
            start_row: a.start_row.saturating_sub(1),
            end_row: a.end_row.saturating_add(1),
            ..*a
        };
        let meets = |b: &MergedRange| ranges_intersect(wider, *b) || ranges_intersect(taller, *b);
        other.iter().any(meets)
    })
}

/// Whether a rule compares its cells with each other, so that more cells change what it
/// shows in the others.
fn compares_cells(test: &RuleTest) -> bool {
    matches!(
        test,
        RuleTest::Same(_)
            | RuleTest::Top { .. }
            | RuleTest::Average { .. }
            | RuleTest::Scale(_)
            | RuleTest::Bar { .. }
            | RuleTest::Icons { .. }
    )
}

/// What a rule says in the cell `at`. `None` if a formula would leave the sheet there.
fn test_at(info: &RuleInfo, at: (u32, u32)) -> Option<RuleTest> {
    if !depends_on_place(&info.spec.test) {
        return Some(info.spec.test.clone());
    }
    moved(&info.spec.test, info.anchor?, at)
}

impl CopiedRule {
    /// Whether a rule of the sheet where it lands says the same, and can take more cells.
    fn is_same(&self, other: &RuleInfo, new: &[MergedRange], is_home: bool) -> bool {
        let (own, their) = (&self.info.spec, &other.spec);
        if other.is_pivot || own.format != their.format || own.stop != their.stop {
            return false;
        }
        if compares_cells(&own.test) {
            let shares = |area: &MergedRange| {
                let mut areas = self.info.areas.iter();
                areas.any(|own| ranges_intersect(*own, *area))
            };
            if !is_home || !other.areas.iter().any(shares) || !touch(new, &other.areas) {
                return false;
            }
        }
        let first = first_cell(new);
        let test = test_at(&self.info, first);
        test.is_some() && test == test_at(other, first)
    }

    /// Give these cells the rule. It comes after the priority `after`. Returns its own.
    fn put(
        &self,
        wb: &mut Workbook,
        sheet: usize,
        draft: &mut Draft,
        new: &[MergedRange],
        after: i64,
        is_home: bool,
    ) -> Option<i64> {
        if self.info.spec.test == RuleTest::Other {
            return None;
        }
        let mut areas = new.to_vec();
        let mut from = None;
        let mut priority = after + 1;
        for (number, other) in rules_of(wb, sheet, &draft.0) {
            if number <= after || !self.is_same(&other, new, is_home) {
                continue;
            }
            let all = compact([&other.areas, new].concat());
            // Its formulas need one first cell for all of them.
            let has_place =
                !depends_on_place(&other.spec.test) || crate::keep::anchor(&all).is_some();
            if all.len() <= MAX_AREAS && has_place {
                priority = draft.remove(&[other.id]).ok()?;
                from = Some(first_cell(&all));
                areas = all;
                break;
            }
        }
        let depends = depends_on_place(&self.info.spec.test);
        let parts = match from {
            Some(_) => vec![areas],
            None => parts(areas, depends),
        };
        let format = match self.info.spec.test.has_format() {
            true => format_id(wb, &self.info.spec.format).ok()?,
            false => None,
        };
        let mut last = after;
        for part in parts {
            let first = first_cell(&part);
            let spec = RuleSpec {
                test: test_at(&self.info, first)?,
                ..self.info.spec.clone()
            };
            let number = draft.make_room(priority).ok()?;
            draft.add(wb, &spec, &part, first, format, number).ok()?;
            last = last.max(number);
            priority = number + 1;
        }
        Some(last)
    }
}

impl NewRules {
    pub fn put(self, wb: &mut Workbook, sheet: usize) {
        let Some(xml) = self.xml else { return };
        wb.dxf_styles.extend(self.formats);
        // The two lists go together.
        let count = wb.dxf_styles.len();
        wb.dxfs.resize(count, CellStyle::default());
        crate::keep::set_rules(wb, sheet, xml);
    }
}

impl EditSession {
    /// The rules of a sheet once a copy has landed on it: the cells there have those of the
    /// copied cells, and no others. Nothing is changed yet.
    pub(super) fn plan_rules(
        &mut self,
        sheet: usize,
        copied: &CopiedRules,
        landing: &Landing,
    ) -> NewRules {
        let none = |left: usize| NewRules {
            xml: None,
            formats: Vec::new(),
            left,
        };
        let has_rules = crate::keep::sheet_with_rules(&self.wb, sheet).is_some();
        if copied.rules.is_empty() && !has_rules {
            return none(0);
        }
        let old = crate::keep::alone(&self.wb, sheet);
        let cleared = landing
            .all()
            .and_then(|cells| crate::keep::clear_rules(&old, &cells).ok());
        // The rules stay as they are if these cells cannot be taken out of them.
        let Some(cleared) = cleared else {
            return none(copied.rules.len());
        };
        let mut draft = Draft(cleared);
        if copied.rules.is_empty() {
            return NewRules {
                xml: (draft.0 != old).then_some(draft.0),
                ..none(0)
            };
        }
        if draft.number().is_err() {
            return none(copied.rules.len());
        }
        let is_home = *self.wb.sheets[sheet].name == *copied.sheet;
        let formats = self.wb.dxf_styles.len();
        let (mut after, mut left) = (0, 0);
        for rule in &copied.rules {
            let before = draft.0.clone();
            let put = landing
                .areas(&rule.parts)
                .filter(|new| !new.is_empty())
                .and_then(|new| rule.put(&mut self.wb, sheet, &mut draft, &new, after, is_home));
            match put {
                Some(number) => after = number,
                None => {
                    draft.0 = before;
                    left += 1;
                }
            }
        }
        // They are only added together with the rules.
        let new_formats = self.wb.dxf_styles.split_off(formats);
        self.wb.dxfs.truncate(formats);
        NewRules {
            xml: (draft.0 != old).then_some(draft.0),
            formats: new_formats,
            left,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn areas(text: &str) -> Vec<MergedRange> {
        crate::keep::read_areas(text).unwrap()
    }

    #[test]
    fn ranges_that_touch_become_one() {
        for (text, wanted) in [
            ("A1:A5 A6:A10", "A1:A10"),
            ("B2 C2 B3 C3", "B2:C3"),
            ("A1 B2", "A1 B2"),
            ("C1:C4 A1:A4 B1:B4 E9", "A1:C4 E9"),
            ("A1:A5 A3:A9", "A1:A9"),
        ] {
            assert_eq!(crate::keep::write_areas(&compact(areas(text))), wanted);
        }
    }

    #[test]
    fn a_copy_lands_as_often_as_it_fits() {
        // Two rows and two columns, on six rows of which one is hidden, and four columns.
        let landing = Landing {
            rows: [4, 5, 7, 8, 9, 10]
                .into_iter()
                .zip(0..)
                .map(|(at, i)| (i, at))
                .collect(),
            cols: (0..4).map(|i| (i, i + 1)).collect(),
            height: 2,
            width: 2,
        };
        let name = |parts: &str| crate::keep::write_areas(&landing.areas(&areas(parts)).unwrap());
        assert_eq!(name("A1:B2"), "B5:E6 B8:E11");
        assert_eq!(name("A1:B1"), "B5:E5 B8:E8 B10:E10");
        assert_eq!(name("B2"), "C6 E6 C9 E9 C11 E11");
        assert_eq!(landing.all().unwrap(), areas("B5:E6 B8:E11"));
    }

    #[test]
    fn a_corner_is_no_side() {
        assert!(touch(&areas("A1:A5"), &areas("B5")));
        assert!(touch(&areas("A1:A5"), &areas("A6")));
        assert!(!touch(&areas("A1:A5"), &areas("B6")));
        assert!(!touch(&areas("A1:A5"), &areas("C1:C5")));
    }
}
