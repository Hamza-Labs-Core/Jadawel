// SPDX-License-Identifier: MPL-2.0
//! Formatting rules that go along when cells are copied or filled.
//!
//! The formulas of a rule are relative, so a copied cell needs the same rule and not a
//! moved one. That is why a rule that is there already only gets more cells. Otherwise
//! every paste would leave one more copy of it in the file.
use super::rules::{first_cell, format_id, parts};
use super::*;
use crate::keep::all_without;
use crate::rules::{
    can_write, depends_on_place, in_text, moved, rules_of, Draft, InText, Limit, NewRule, RuleInfo,
    RuleSpec, RuleTest, MAX_PRIORITY, MAX_RULES,
};
use crate::table::DxfStyle;

/// One rule gets no more areas than this, for example when it is pasted on filtered rows.
const MAX_AREAS: usize = 1000;
/// So many rules that say the same are tried when a rule gets more cells.
const MAX_TRIES: usize = 20;
/// The formulas of two rules are compared as if both were written for this cell.
const SOMEWHERE: (u32, u32) = (500_000, 8_000);

/// The rules of copied cells, the first one first.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct CopiedRules {
    sheet: String,
    rules: Vec<CopiedRule>,
}

#[derive(Debug, Clone, PartialEq)]
struct CopiedRule {
    info: RuleInfo,
    says: Says,
    /// Where it applies in the copy, counted from its first row and column.
    parts: Vec<MergedRange>,
}

/// Where a copy lands. Each row and column has a number: 0 for the first one that is
/// copied, and after the last one it goes on with the first one again.
pub(super) struct Landing {
    pub skipped: Vec<MergedRange>,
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
    /// The cells keep the rules they had, because they could not be taken out of them.
    pub kept: bool,
}

impl CopiedRules {
    pub(super) fn transpose(&mut self) {
        for rule in &mut self.rules {
            for part in &mut rule.parts {
                super::paste::transpose_range(part);
            }
        }
    }
    /// `rows` gives the place of the source rows in the copy, if any of them is in it.
    pub fn of(
        wb: &Workbook,
        sheet: usize,
        range: MergedRange,
        rows: impl Fn(u32, u32) -> Option<(u32, u32)>,
    ) -> Self {
        Self::placed(wb, sheet, |area| {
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
        })
    }

    /// `place` gives the part of an area that is copied, where it is in the copy.
    pub fn placed(
        wb: &Workbook,
        sheet: usize,
        place: impl Fn(&MergedRange) -> Option<MergedRange>,
    ) -> Self {
        let xml = crate::keep::sheet_with_rules(wb, sheet);
        let rules = xml.map_or_else(Vec::new, |xml| {
            let texts = in_text(&xml, SOMEWHERE);
            let rules = rules_of(wb, sheet, &xml).into_iter();
            let rules = rules.map(|(_, info)| (Says::of(&info, &texts), info));
            rules.collect()
        });
        let rules = rules.into_iter();
        Self {
            sheet: wb.sheets[sheet].name.to_string(),
            // Those of a pivot table belong to it.
            rules: rules
                .filter(|(_, info)| !info.is_pivot)
                .map(|(says, info)| CopiedRule {
                    says,
                    parts: info.areas.iter().filter_map(&place).collect(),
                    info,
                })
                .filter(|rule| !rule.parts.is_empty())
                .collect(),
        }
    }

    /// Whether a rule has a formula. It no longer fits once cells have moved.
    pub fn has_formulas(&self) -> bool {
        let is_formula = |typed: &String| typed.trim_start().starts_with('=');
        let is_limit = |limit: &Limit| match limit {
            Limit::Number(typed) | Limit::Percent(typed) | Limit::Percentile(typed) => {
                is_formula(typed)
            }
            Limit::Lowest | Limit::Highest | Limit::Automatic => false,
        };
        self.rules.iter().any(|rule| match &rule.info.spec.test {
            RuleTest::Formula(_) => true,
            RuleTest::Compare(_, one, two) => is_formula(one) || is_formula(two),
            RuleTest::Scale(points) => points.iter().any(|(limit, _)| is_limit(limit)),
            RuleTest::Bar { low, high, .. } => is_limit(low) || is_limit(high),
            RuleTest::Icons { limits, .. } => limits.iter().any(|(limit, _)| is_limit(limit)),
            _ => matches!(
                rule.says,
                Says::Unknown {
                    has_formulas: true,
                    ..
                }
            ),
        })
    }
}

impl Landing {
    /// The ranges where a part of the copy lands, or `None` if there are too many.
    pub fn areas(&self, parts: &[MergedRange]) -> Option<Vec<MergedRange>> {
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
        if !self.skipped.is_empty() {
            if self.skipped.len() > MAX_AREAS {
                return None;
            }
            for hole in &self.skipped {
                areas = all_without(&areas, std::slice::from_ref(hole));
                if areas.len() > MAX_AREAS {
                    return None;
                }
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
pub(crate) fn compact(mut areas: Vec<MergedRange>) -> Vec<MergedRange> {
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

/// What a rule says, wherever its cells are. Two rules that say the same can be one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Says {
    Known(String),
    /// Of a kind that is not known.
    Unknown {
        text: String,
        has_formulas: bool,
    },
}

impl Says {
    fn of(info: &RuleInfo, texts: &[InText]) -> Self {
        let test = match info.spec.test {
            RuleTest::Other => None,
            _ => test_at(info, SOMEWHERE),
        };
        match test {
            Some(test) => {
                let RuleSpec { format, stop, .. } = &info.spec;
                Self::Known(format!("{test:?} {format:?} {stop}"))
            }
            None => {
                let text = texts.get(info.id);
                Self::Unknown {
                    text: text.map_or_else(String::new, |text| text.look.clone()),
                    has_formulas: text.is_some_and(|text| text.has_formulas),
                }
            }
        }
    }
}

/// A copied rule, ready for the cells where it lands.
struct Ready {
    areas: Vec<MergedRange>,
    /// The rules that it becomes if no other one takes its cells.
    parts: Vec<(RuleSpec, Vec<MergedRange>)>,
}

impl CopiedRule {
    /// `None` if this rule cannot be written there.
    fn ready(&self, wb: &Workbook, landing: &Landing) -> Option<Ready> {
        let areas = landing.areas(&self.parts)?;
        let part = |part: Vec<MergedRange>| {
            let first = first_cell(&part);
            let spec = RuleSpec {
                test: test_at(&self.info, first)?,
                ..self.info.spec.clone()
            };
            can_write(wb, &spec, first).then_some((spec, part))
        };
        let parts = match areas.is_empty() {
            true => Vec::new(),
            false => parts(areas.clone(), depends_on_place(&self.info.spec.test)),
        };
        Some(Ready {
            parts: parts.into_iter().map(part).collect::<Option<_>>()?,
            areas,
        })
    }

    /// Whether a rule that says the same can take these cells as well.
    fn can_join(&self, other: &RuleInfo, new: &[MergedRange], is_home: bool) -> bool {
        if other.is_pivot {
            return false;
        }
        if !compares_cells(&self.info.spec.test) {
            return true;
        }
        let shares = |area: &MergedRange| {
            let mut areas = self.info.areas.iter();
            areas.any(|own| ranges_intersect(*own, *area))
        };
        // Desktop Excel 16.0 build 20625 (#235) saved separate sqrefs for
        // A1:A10 copied to F1:F10 with a scale, bar, icon set or top-N rule.
        // Joining across the gap would let edits in F change the colors or ranks in A.
        is_home && other.areas.iter().any(shares) && touch(new, &other.areas)
    }
}

/// A rule on the sheet where the copy lands.
struct Planned {
    priority: i64,
    /// Its number and its priority in the text, if it was there before.
    old: Option<(usize, i64)>,
    info: RuleInfo,
    is_changed: bool,
}

/// The rules of the sheet where the copy lands. They are read and written once, however
/// many are copied.
struct Plan {
    all: Vec<Planned>,
    /// All of them by their priority.
    order: Vec<usize>,
    by_text: HashMap<Says, Vec<usize>>,
    has_pivot: bool,
}

impl Plan {
    fn of(wb: &Workbook, sheet: usize, xml: &str) -> Self {
        let texts = in_text(xml, SOMEWHERE);
        let mut plan = Self {
            all: Vec::new(),
            order: Vec::new(),
            by_text: HashMap::new(),
            has_pivot: false,
        };
        for (priority, info) in rules_of(wb, sheet, xml) {
            let says = Says::of(&info, &texts);
            plan.has_pivot |= info.is_pivot;
            plan.order.push(plan.all.len());
            plan.by_text.entry(says).or_default().push(plan.all.len());
            plan.all.push(Planned {
                priority,
                old: Some((info.id, priority)),
                info,
                is_changed: false,
            });
        }
        plan
    }

    /// Give the cells to a rule after this priority that says the same. Returns its own.
    fn join(
        &mut self,
        rule: &CopiedRule,
        new: &[MergedRange],
        after: i64,
        is_home: bool,
    ) -> Option<i64> {
        if !matches!(rule.says, Says::Known(_)) {
            return None;
        }
        let mut same: Vec<(i64, usize)> = (self.by_text.get(&rule.says)?.iter())
            .map(|&at| (self.all[at].priority, at))
            .filter(|(priority, _)| *priority > after)
            .collect();
        same.sort_unstable();
        let can_join = |at: &usize| rule.can_join(&self.all[*at].info, new, is_home);
        let same = same.into_iter().map(|(_, at)| at).filter(can_join);
        let (at, areas, test) = same.take(MAX_TRIES).find_map(|at| {
            let other = &self.all[at].info;
            let areas = compact([&other.areas, new].concat());
            // Its formulas need one first cell for all of them.
            let has_place =
                !depends_on_place(&other.spec.test) || crate::keep::anchor(&areas).is_some();
            let test = test_at(other, first_cell(&areas))?;
            (areas.len() <= MAX_AREAS && has_place).then_some((at, areas, test))
        })?;
        let other = &mut self.all[at];
        if other.info.areas != areas {
            other.info.anchor = Some(first_cell(&areas));
            other.info.areas = areas;
            other.info.spec.test = test;
            other.is_changed = true;
        }
        Some(other.priority)
    }

    /// The priority of a rule that stayed on some of these cells, if it comes after `after`.
    fn staying(&self, says: &Says, cells: &[MergedRange], after: i64) -> Option<i64> {
        let is_there = |info: &RuleInfo| {
            let mut areas = info.areas.iter();
            !info.is_pivot && areas.any(|a| cells.iter().any(|b| ranges_intersect(*a, *b)))
        };
        let same = self.by_text.get(says)?.iter().map(|&at| &self.all[at]);
        same.filter(|rule| rule.priority > after && is_there(&rule.info))
            .map(|rule| rule.priority)
            .min()
    }

    /// Add a rule after this priority. Returns its own, or `None` if there is no place.
    fn add(
        &mut self,
        says: &Says,
        spec: RuleSpec,
        areas: Vec<MergedRange>,
        after: i64,
    ) -> Option<i64> {
        let priority_of = |plan: &Self, at: &usize| plan.all[*at].priority;
        let mut priority = after + 1;
        let mut place = (self.order).partition_point(|at| priority_of(self, at) <= after);
        let next = self.order.get(place).map(|at| priority_of(self, at));
        // Those of a pivot table cannot move, so then it goes behind all of them.
        if self.has_pivot && next == Some(priority) {
            let numbers = self.order.iter().map(|at| priority_of(self, at));
            priority = numbers.filter(|number| *number < MAX_PRIORITY).max()? + 1;
            place = (self.order).partition_point(|at| priority_of(self, at) < priority);
        }
        if priority >= MAX_PRIORITY || self.all.len() >= MAX_RULES {
            return None;
        }
        let at = self.all.len();
        self.all.push(Planned {
            priority,
            old: None,
            info: RuleInfo {
                id: at,
                anchor: Some(first_cell(&areas)),
                spec,
                areas,
                is_pivot: false,
            },
            is_changed: true,
        });
        self.by_text.entry(says.clone()).or_default().push(at);
        self.order.insert(place, at);
        if !self.has_pivot {
            let mut last = priority;
            for &at in &self.order[place + 1..] {
                let number = &mut self.all[at].priority;
                if *number > last || *number >= MAX_PRIORITY {
                    break;
                }
                last += 1;
                *number = last;
            }
        }
        Some(priority)
    }

    /// Give the cells where a copied rule lands this rule. It comes after the priority
    /// `after`. Returns its own.
    fn put(
        &mut self,
        rule: &CopiedRule,
        ready: Ready,
        mut after: i64,
        is_home: bool,
    ) -> Option<i64> {
        if ready.areas.is_empty() {
            return Some(after);
        }
        if let Some(priority) = self.join(rule, &ready.areas, after, is_home) {
            return Some(priority);
        }
        for (spec, areas) in ready.parts {
            after = self.add(&rule.says, spec, areas, after)?;
        }
        Some(after)
    }

    /// Write what has changed.
    fn write(&self, wb: &mut Workbook, draft: &mut Draft) -> Option<()> {
        let (mut gone, mut priorities, mut new) = (Vec::new(), Vec::new(), Vec::new());
        for at in &self.order {
            let rule = &self.all[*at];
            match rule.old {
                Some((id, _)) if rule.is_changed => gone.push(id),
                Some((id, old)) if old != rule.priority => priorities.push((id, rule.priority)),
                _ => {}
            }
            if !rule.is_changed {
                continue;
            }
            let format = match rule.info.spec.test.has_format() {
                true => format_id(wb, &rule.info.spec.format).ok()?,
                false => None,
            };
            new.push(NewRule {
                spec: &rule.info.spec,
                areas: &rule.info.areas,
                first: first_cell(&rule.info.areas),
                format,
                priority: rule.priority,
            });
        }
        draft.renew(&gone, &priorities).ok()?;
        match new.is_empty() {
            true => Some(()),
            false => draft.add_all(wb, &new).ok(),
        }
    }
}

/// Sheet snapshots to install after the move, so it is not applied to them twice.
#[derive(Default)]
pub(super) struct CutRules {
    sheets: Vec<(usize, String, bool)>,
    formats: Vec<DxfStyle>,
}

impl CutRules {
    pub fn put(self, wb: &mut Workbook) {
        if self.sheets.is_empty() {
            return;
        }
        tracing::debug!(sheets = self.sheets.len(), "applied cut formatting rules");
        wb.dxf_styles.extend(self.formats);
        wb.dxfs.resize(wb.dxf_styles.len(), CellStyle::default());
        for (sheet, xml, lost) in self.sheets {
            crate::keep::set_with_loss(wb, sheet, xml, crate::keep::Family::Formats, lost);
        }
    }
}

impl EditSession {
    pub(super) fn cut_rules(
        &mut self,
        from: usize,
        source: MergedRange,
        to: usize,
        target: MergedRange,
        step: &crate::keep::Step,
    ) -> CutRules {
        let mut plan = CutRules::default();
        if ![from, to]
            .iter()
            .any(|&i| crate::keep::sheet_with_rules(&self.wb, i).is_some())
        {
            return plan;
        }
        let mut copied = CopiedRules::of(&self.wb, from, source, |a, b| {
            Some((a - source.start_row, b - source.start_row))
        });
        let lines = |first, last| (0..).zip(first..=last).collect();
        let landing = Landing {
            skipped: Vec::new(),
            rows: lines(target.start_row, target.end_row),
            cols: lines(target.start_col, target.end_col),
            height: target.end_row - target.start_row + 1,
            width: target.end_col - target.start_col + 1,
        };
        // Leave a block in place if any of its rules cannot be rewritten. Several
        // rules can share one sqref, including linked extension records.
        let unwritable: HashSet<_> = copied
            .rules
            .iter()
            .filter(|rule| rule.ready(&self.wb, &landing).is_none())
            .map(|rule| rule.info.id)
            .collect();
        let mut cleared = Vec::new();
        for sheet in std::iter::once(from).chain((from != to).then_some(to)) {
            let mut holes = Vec::new();
            if sheet == from {
                holes.push(source);
            }
            if sheet == to {
                holes.push(target);
            }
            let xml = crate::keep::alone(&self.wb, sheet);
            let texts = in_text(&xml, SOMEWHERE);
            let mut protected = HashSet::new();
            let mut touches = false;
            for (_, info) in rules_of(&self.wb, sheet, &xml) {
                if !info
                    .areas
                    .iter()
                    .any(|a| holes.iter().any(|h| ranges_intersect(*a, *h)))
                {
                    continue;
                }
                touches = true;
                if info.is_pivot
                    || !can_write(&self.wb, &info.spec, first_cell(&info.areas))
                    || (sheet == from && unwritable.contains(&info.id))
                {
                    if let Some(text) = texts.get(info.id) {
                        protected.extend(text.blocks.iter().copied());
                    }
                }
            }
            if sheet == from {
                copied.rules.retain(|r| {
                    texts
                        .get(r.info.id)
                        .is_some_and(|t| !t.blocks.iter().any(|block| protected.contains(block)))
                });
            }
            // Unrelated rules still follow references through the ordinary move step.
            if !touches && (sheet != to || copied.rules.is_empty()) {
                continue;
            }
            let lost = crate::keep::has_lost_rules(&self.wb, sheet, crate::keep::Family::Formats);
            let next = crate::keep::clear_for_move(
                &xml,
                &holes,
                &protected,
                &self.wb.sheets[sheet].name,
                step,
            )
            .ok();
            plan.sheets.push((sheet, xml, lost));
            cleared.push(next);
        }
        let Some(mut cleared) = cleared.into_iter().collect::<Option<Vec<_>>>() else {
            tracing::debug!("kept formatting rules because a cut could not split their ranges");
            return plan;
        };
        if !copied.rules.is_empty() {
            // The destination is last, also when it is the source.
            let Some(xml) = cleared.last_mut() else {
                return plan;
            };
            let next = self.plan_on(to, &copied, &landing, xml.clone(), true);
            if next.kept || next.left != 0 {
                tracing::debug!("kept formatting rules because a cut could not write them");
                return plan;
            }
            if let Some(new) = next.xml {
                *xml = new;
            }
            plan.formats = next.formats;
        }
        for ((_, old, _), xml) in plan.sheets.iter_mut().zip(cleared) {
            *old = xml;
        }
        plan
    }
}

impl NewRules {
    fn none(left: usize, kept: bool) -> Self {
        Self {
            xml: None,
            formats: Vec::new(),
            left,
            kept,
        }
    }

    pub fn put(self, wb: &mut Workbook, sheet: usize) {
        tracing::debug!(
            left = self.left,
            kept = self.kept,
            changed = self.xml.is_some(),
            "applied copied formatting rules"
        );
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
    ///
    /// A rule that cannot be written again is not taken away from cells that have it and
    /// would get it back.
    pub(super) fn plan_rules(
        &mut self,
        sheet: usize,
        copied: &CopiedRules,
        landing: &Landing,
    ) -> NewRules {
        let has_rules = crate::keep::sheet_with_rules(&self.wb, sheet).is_some();
        if copied.rules.is_empty() && !has_rules {
            return NewRules::none(0, false);
        }
        let old = crate::keep::alone(&self.wb, sheet);
        self.plan_on(sheet, copied, landing, old, false)
    }

    fn plan_on(
        &mut self,
        sheet: usize,
        copied: &CopiedRules,
        landing: &Landing,
        old: String,
        cleared_for_cut: bool,
    ) -> NewRules {
        let is_home = *self.wb.sheets[sheet].name == *copied.sheet;
        let cells = landing.all();
        let ready = copied.rules.iter();
        let ready: Vec<_> = ready.map(|rule| rule.ready(&self.wb, landing)).collect();

        let texts = in_text(&old, SOMEWHERE);
        let there = rules_of(&self.wb, sheet, &old).into_iter();
        let there: Vec<_> = there
            .filter(|(_, info)| !info.is_pivot)
            .map(|(_, info)| (Says::of(&info, &texts), info))
            .collect();
        let (mut spared, mut left) = (Vec::new(), 0);
        // For each copied rule, the cells where it stays.
        let mut staying = vec![Vec::new(); copied.rules.len()];
        for (at, rule) in copied.rules.iter().enumerate() {
            if ready[at].is_some() {
                continue;
            }
            let own = landing.areas(&rule.parts).or_else(|| cells.clone());
            let mut missing = own.clone();
            for (says, info) in &there {
                let (Some(own), Some(missing)) = (&own, &mut missing) else {
                    break;
                };
                if !is_home || *says != rule.says {
                    continue;
                }
                let blocks = texts.get(info.id).map_or(&[][..], |text| &text.blocks[..]);
                spared.extend(blocks.iter().map(|block| (*block, own.clone())));
                staying[at].clone_from(own);
                *missing = all_without(missing, &info.areas);
            }
            left += usize::from(missing.is_none_or(|missing| !missing.is_empty()));
        }

        let is_there = |area: &MergedRange| {
            let is_in = |lines: &[(u32, u32)], first: u32, last: u32| {
                let next = lines.partition_point(|(_, line)| *line < first);
                lines.get(next).is_some_and(|(_, line)| *line <= last)
            };
            is_in(&landing.rows, area.start_row, area.end_row)
                && is_in(&landing.cols, area.start_col, area.end_col)
        };
        let cleared =
            if !cleared_for_cut && there.iter().flat_map(|(_, info)| &info.areas).any(is_there) {
                cells.and_then(|cells| crate::keep::clear_rules(&old, &cells, &spared).ok())
            } else {
                Some(old.clone())
            };
        // The rules stay as they are if these cells cannot be taken out of them.
        let Some(cleared) = cleared else {
            return NewRules::none(copied.rules.len(), true);
        };
        let mut draft = Draft(cleared);
        let formats = self.wb.dxf_styles.len();
        if ready.iter().any(Option::is_some) {
            let done = (|| {
                draft.number().ok()?;
                let mut plan = Plan::of(&self.wb, sheet, &draft.0);
                let mut after = 0;
                for ((rule, ready), cells) in copied.rules.iter().zip(ready).zip(&staying) {
                    after = match ready {
                        Some(ready) => plan.put(rule, ready, after, is_home)?,
                        // The next ones still come after it.
                        None => plan.staying(&rule.says, cells, after).unwrap_or(after),
                    };
                }
                plan.write(&mut self.wb, &mut draft)
            })();
            if done.is_none() {
                self.wb.dxf_styles.truncate(formats);
                self.wb.dxfs.truncate(formats);
                return NewRules::none(copied.rules.len(), true);
            }
        }
        // They are only added together with the rules.
        let new_formats = self.wb.dxf_styles.split_off(formats);
        self.wb.dxfs.truncate(formats);
        NewRules {
            xml: (draft.0 != old).then_some(draft.0),
            formats: new_formats,
            left,
            kept: false,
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
            skipped: Vec::new(),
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
