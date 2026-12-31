// SPDX-License-Identifier: MPL-2.0
//! Conditional formatting: what the rules of a sheet make of the cells on the screen.
//!
//! A wrong color is worse than none. A rule that is not known, cannot be worked out for sure
//! or takes too long draws nothing, and neither do the rules after it in that cell.
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use chrono::NaiveDateTime;

use crate::edit::shift_formula_relative;
use crate::formula::ast::BinaryOp;
use crate::formula::eval::{holds, Checks, Shared};
use crate::keep::{Kept, OwnRules, Step};
use crate::model::{BorderEdge, CellStyle, CellValue, Color, MergedRange, Workbook};
use crate::table::DxfStyle;

mod icons;
mod read;
mod report;
mod spec;
pub(crate) mod typed;
mod xml;
pub use icons::{set_icons, Icon, Shape, SETS};
pub use spec::*;
pub use typed::typed_number;
pub use xml::sheet_rules;
pub(crate) use xml::{
    can_write, depends_on_place, in_text, moved, refuse, rule_formula, rules_of, Draft, InText,
    NewRule, MAX_PRIORITY, MAX_RULES,
};

/// How many cells are remembered while somebody scrolls.
const MAX_CELLS: usize = 200_000;
/// A range in more parts than this is not looked at as a whole.
const MAX_AREAS: usize = 1000;
/// A rule that was too slow this often is not tried again.
const MAX_FAILS: u8 = 3;
/// How often one screen is tried again without the slowest rule.
const TRIES: usize = 3;

/// A bar in a cell, in parts of the room for it from where the row starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    /// The end at the axis, or at the edge without one.
    pub from: f32,
    pub to: f32,
    pub color: Color,
    pub border: Option<Color>,
    /// It gets paler towards its end.
    pub fades: bool,
    pub axis: Option<(f32, Color)>,
    /// Which way it grows. Otherwise it follows the sheet.
    pub to_left: Option<bool>,
}

/// What the rules make of a cell. Everything that is not set stays as it is.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Look {
    pub format: DxfStyle,
    pub bar: Option<Bar>,
    pub icon: Option<Icon>,
    /// Only the bar or the icon is shown.
    pub hides_value: bool,
}

impl Look {
    fn is_empty(&self) -> bool {
        self.format.is_empty() && self.bar.is_none() && self.icon.is_none() && !self.hides_value
    }

    /// Take what an earlier rule did not set.
    fn add(&mut self, other: &DxfStyle) {
        let format = &mut self.format;
        macro_rules! take {
            ($($name:ident).+) => {
                if format.$($name).+.is_none() {
                    format.$($name).+.clone_from(&other.$($name).+);
                }
            };
        }
        if format.text_color.is_none() {
            format.theme_text = other.theme_text;
        }
        if format.num_fmt_code.is_none() && format.num_fmt_id.is_none() {
            format.num_fmt_code = other.num_fmt_code.clone();
            format.num_fmt_id = other.num_fmt_id;
        }
        take!(text_color);
        take!(fill_color);
        take!(font_family);
        take!(font_size_pt);
        take!(bold);
        take!(italic);
        take!(underline);
        take!(strikethrough);
        take!(borders.left);
        take!(borders.right);
        take!(borders.top);
        take!(borders.bottom);
    }

    /// Put the format of the rules over the one of the cell.
    pub fn apply(&self, style: &mut CellStyle) {
        let format = &self.format;
        let font = &mut style.font;
        if let Some(family) = &format.font_family {
            font.family = Arc::clone(family);
        }
        if let Some(size) = format.font_size_pt.filter(|size| size.is_finite()) {
            use crate::model::{MAX_FONT_SIZE_PT, MIN_FONT_SIZE_PT};
            font.size_pt = size.clamp(MIN_FONT_SIZE_PT, MAX_FONT_SIZE_PT);
        }
        font.bold = format.bold.unwrap_or(font.bold);
        font.italic = format.italic.unwrap_or(font.italic);
        font.underline = format.underline.unwrap_or(font.underline);
        font.strikethrough = format.strikethrough.unwrap_or(font.strikethrough);
        if let Some(color) = format.text_color {
            font.color = Some(color);
            font.theme_text = format.theme_text;
        }
        if let Some(color) = format.fill_color {
            style.fill.background = Some(color);
        }
        let put = |edge: &mut BorderEdge, new: Option<BorderEdge>| *edge = new.unwrap_or(*edge);
        put(&mut style.borders.left, format.borders.left);
        put(&mut style.borders.right, format.borders.right);
        put(&mut style.borders.top, format.borders.top);
        put(&mut style.borders.bottom, format.borders.bottom);
    }

    /// The number format of the rules, if they have one.
    pub fn number_format<'a>(&'a self, wb: &'a Workbook) -> Option<&'a str> {
        self.format.number_format(wb)
    }
}

impl DxfStyle {
    /// Its number format, if it has one.
    pub fn number_format<'a>(&'a self, wb: &'a Workbook) -> Option<&'a str> {
        let id = self.num_fmt_id;
        let code = self.num_fmt_code.as_deref();
        code.or_else(|| wb.number_formats.get(&id?).map(AsRef::as_ref))
            .or_else(|| crate::numfmt::builtin_format_code(id?))
    }
}

#[derive(Debug)]
pub(crate) enum Operand {
    Fixed(CellValue),
    Formula(String),
}

impl Operand {
    pub(crate) fn read(text: &str) -> Self {
        let text = text.trim().trim_start_matches('=');
        if let Some(number) = text.parse().ok().filter(|n: &f64| n.is_finite()) {
            // Other texts that Rust reads as a number, such as `inf`, are not finite.
            return Self::Fixed(CellValue::Number(number));
        }
        let quoted = text.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
        match quoted {
            Some(text) if !text.contains('"') => Self::Fixed(CellValue::Text(text.into())),
            _ => Self::Formula(text.to_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Point {
    Min,
    Max,
    /// The smaller of zero and the lowest value.
    AutoMin,
    AutoMax,
    Number(f64),
    Percent(f64),
    Percentile(f64),
    Formula(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Axis {
    /// The older bars have none.
    Without,
    Automatic,
    Middle,
}

#[derive(Debug)]
struct BarRule {
    low: Point,
    high: Point,
    lengths: (f64, f64),
    color: Color,
    negative: Color,
    border: Option<Color>,
    negative_border: Option<Color>,
    fades: bool,
    hides_value: bool,
    axis: Axis,
    axis_color: Color,
    to_left: Option<bool>,
}

#[derive(Debug)]
enum Test {
    Unknown,
    Formula(Operand),
    Compare(BinaryOp, Operand),
    /// Inside, or outside, both included.
    Between(bool, Operand, Operand),
    Top {
        rank: u32,
        is_percent: bool,
        is_bottom: bool,
    },
    Average {
        is_above: bool,
        or_equal: bool,
        deviations: u32,
    },
    /// More than once, or only once.
    Same(bool),
    Scale(Vec<Point>, Vec<Color>),
    Bar(Box<BarRule>),
    Icons {
        /// With whether a value on the point is part of the higher icon.
        points: Vec<(Point, bool)>,
        icons: Vec<Option<Icon>>,
        hides_value: bool,
    },
}

#[derive(Debug)]
struct Rule {
    areas: Arc<[MergedRange]>,
    /// The cell that the formulas are written for.
    anchor: Option<(u32, u32)>,
    priority: i64,
    stop: bool,
    test: Test,
    format: DxfStyle,
}

/// What a rule needs to know of its whole range.
#[derive(Debug)]
enum Ready {
    Unknown,
    /// Every cell stands for itself.
    Alone,
    /// No value can be part of it.
    Nothing,
    /// The cells up to, or from, this value.
    Bound {
        at: f64,
        is_above: bool,
    },
    /// The cells beyond a value. Those next to it are the same as it, except for rounding.
    Beyond {
        at: f64,
        near: f64,
        is_above: bool,
        or_equal: bool,
    },
    /// The same, and all that is said for sure lies outside of these two.
    Outside {
        near: f64,
        far: f64,
        is_above: bool,
    },
    Counts(HashMap<Key, Count>),
    Points(Vec<f64>),
}

/// A value as the search for duplicates sees it: no matter the case, and with the digits
/// that Excel shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Number(String),
    Text(String),
    Bool(bool),
}

#[derive(Debug, Default)]
struct Count {
    count: u32,
    first: u64,
    /// Whether the numbers are only the same as they are shown, or a text looks like them.
    is_doubtful: bool,
}

/// Whether Excel may take a text for a number or a date.
fn is_like_number(text: &str) -> bool {
    let starts = |c: char| c.is_numeric() || "+-.,($%\u{2212}".contains(c);
    let letters: String = text.chars().filter(|c| c.is_alphabetic()).collect();
    let letters = letters.to_lowercase();
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let is_month = months.iter().any(|month| letters.starts_with(month));
    let has_digit = text.contains(char::is_numeric);
    let is_part = ["", "e", "am", "pm"].contains(&&*letters);
    (text.trim_start().starts_with(starts) && is_part) || (is_month && has_digit)
}

/// `None` if it is not known what Excel takes a value for.
fn key(value: &CellValue) -> Option<Key> {
    Some(match value {
        CellValue::Number(n) => Key::Number(format!("{:.14e}", if *n == 0. { 0. } else { *n })),
        CellValue::Bool(b) => Key::Bool(*b),
        CellValue::Text(_) | CellValue::RichText(_) => {
            let text = value.to_plain_string();
            let is_plain = !text.is_empty()
                && text.chars().count() <= 255
                && !text.contains(['*', '?', '~'])
                && !text.starts_with(['=', '<', '>'])
                && !is_like_number(&text)
                && !text.trim().is_empty();
            let text = text.to_lowercase();
            if !is_plain || text == "true" || text == "false" {
                return None;
            }
            Key::Text(text)
        }
        _ => return None,
    })
}

/// The numbers of a range in order, or why nothing can be said.
struct Numbers {
    sorted: Vec<f64>,
    has_error: bool,
}

/// What a rule says about one cell.
enum Found {
    Unknown,
    No,
    Format,
    Fill(Color),
    Bar(Bar),
    Icon(Option<Icon>),
}

/// The rules as they were read, and what they were read from.
#[derive(Debug)]
struct Rules {
    list: Vec<Rule>,
    fails: Vec<AtomicU8>,
    kept: Option<Arc<Kept>>,
    own: Option<Arc<OwnRules>>,
    steps: Vec<Arc<Step>>,
    name: String,
    moved: bool,
}

fn same<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

impl Rules {
    fn is_for(&self, wb: &Workbook, index: usize) -> bool {
        let sheet = &wb.sheets[index];
        let same_steps = self.steps.len() == wb.steps.len()
            && self
                .steps
                .iter()
                .zip(&wb.steps)
                .all(|(a, b)| Arc::ptr_eq(a, b));
        same(&sheet.kept, &self.kept)
            && same(&sheet.rules, &self.own)
            && same_steps
            && self.name == *sheet.name
            && self.moved == sheet.moved
    }
}

#[derive(Default)]
struct State {
    shared: Shared,
    ready: Vec<Option<Arc<Ready>>>,
    slow: HashSet<usize>,
    cells: HashMap<(u32, u32), Option<Arc<Look>>>,
    /// Those for which a rule was left out because it takes too long.
    unsure: HashSet<(u32, u32)>,
}

/// The formatting rules of one sheet, for one state of the workbook.
pub struct SheetRules {
    sheet: usize,
    rules: Arc<Rules>,
    now: Option<NaiveDateTime>,
    state: Mutex<State>,
}

impl std::fmt::Debug for SheetRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SheetRules")
            .field("sheet", &self.sheet)
            .field("rules", &self.rules.list.len())
            .finish()
    }
}

impl SheetRules {
    /// The rules of a sheet, if it has any. `before` are those of an earlier state, which
    /// need not be read again if they are still the same.
    pub fn for_sheet(
        wb: &Workbook,
        sheet: usize,
        now: Option<NaiveDateTime>,
        before: Option<&Self>,
    ) -> Option<Arc<Self>> {
        let page = wb.sheets.get(sheet)?;
        if page.kept.is_none() && page.rules.is_none() {
            return None;
        }
        let same = before.filter(|before| before.rules.is_for(wb, sheet));
        let rules = match same {
            Some(before) => Arc::clone(&before.rules),
            None => {
                let list = read::read(wb, sheet);
                Arc::new(Rules {
                    fails: list.iter().map(|_| AtomicU8::new(0)).collect(),
                    list,
                    kept: page.kept.clone(),
                    own: page.rules.clone(),
                    steps: wb.steps.clone(),
                    name: wb.sheets[sheet].name.to_string(),
                    moved: wb.sheets[sheet].moved,
                })
            }
        };
        if rules.list.is_empty() {
            return None;
        }
        let is_slow = |i: &usize| rules.fails[*i].load(Ordering::Relaxed) >= MAX_FAILS;
        let state = State {
            ready: rules.list.iter().map(|_| None).collect(),
            slow: (0..rules.list.len()).filter(is_slow).collect(),
            ..State::default()
        };
        Some(Arc::new(Self {
            sheet,
            now,
            state: Mutex::new(state),
            rules,
        }))
    }

    /// The formats that the rules can give a cell.
    pub(crate) fn formats(&self) -> impl Iterator<Item = &DxfStyle> {
        self.rules.list.iter().map(|rule| &rule.format)
    }

    /// What the rules make of a cell, if anything.
    pub fn look(&self, wb: &Workbook, at: (u32, u32)) -> Option<Arc<Look>> {
        self.looks(wb, &[at]).remove(&at)
    }

    /// What the rules make of some cells. All of them are looked at in the same way: when a
    /// rule takes too long, it is left out in every cell.
    pub fn looks(&self, wb: &Workbook, cells: &[(u32, u32)]) -> HashMap<(u32, u32), Arc<Look>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let state = &mut *state;
        let mut row = (u32::MAX, 0);
        let mut col = (u32::MAX, 0);
        for &(r, c) in cells {
            row = (row.0.min(r), row.1.max(r));
            col = (col.0.min(c), col.1.max(c));
        }
        // Most rules are for other parts of the sheet.
        let near: Vec<(usize, Vec<MergedRange>)> = (self.rules.list.iter().enumerate())
            .map(|(index, rule)| {
                let areas = rule.areas.iter().copied().filter(|a| {
                    a.start_row <= row.1
                        && a.end_row >= row.0
                        && a.start_col <= col.1
                        && a.end_col >= col.0
                });
                (index, areas.collect::<Vec<_>>())
            })
            .filter(|(_, areas)| !areas.is_empty())
            .collect();
        if near.is_empty() {
            return HashMap::new();
        }
        for attempt in 0..=TRIES + 1 {
            if attempt > TRIES {
                state.slow.extend(near.iter().map(|(index, _)| *index));
            }
            let known = state.ready.iter().flatten().count();
            let Err(slowest) = self.work(wb, state, cells, &near) else {
                break;
            };
            // Reading whole ranges takes time only once. That is no fault of the rule that
            // came last.
            if attempt == 0 && state.ready.iter().flatten().count() > known {
                continue;
            }
            state.slow.insert(slowest);
            self.rules.fails[slowest].fetch_add(1, Ordering::Relaxed);
            // What was found with it does not go with what is found without it.
            state.cells.clear();
            state.unsure.clear();
        }
        let found = cells.iter().filter_map(|at| {
            let look = state.cells.get(at)?.as_ref()?;
            Some((*at, Arc::clone(look)))
        });
        found.collect()
    }

    /// The same, without the cells for which a rule was left out because it takes too long.
    pub(crate) fn sure_looks(
        &self,
        wb: &Workbook,
        cells: &[(u32, u32)],
    ) -> HashMap<(u32, u32), Option<Arc<Look>>> {
        let mut looks = self.looks(wb, cells);
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let sure = cells.iter().filter(|at| !state.unsure.contains(at));
        sure.map(|at| (*at, looks.remove(at))).collect()
    }

    /// Returns the slowest rule if the time was not enough.
    fn work(
        &self,
        wb: &Workbook,
        state: &mut State,
        cells: &[(u32, u32)],
        near: &[(usize, Vec<MergedRange>)],
    ) -> Result<(), usize> {
        if state.cells.len() > MAX_CELLS {
            state.cells.clear();
            state.unsure.clear();
        }
        let mut costs = vec![0; near.len()];
        let Some(mut checks) = Checks::new(wb, &mut state.shared, self.now) else {
            return Ok(());
        };
        for &at in cells {
            if state.cells.contains_key(&at) {
                continue;
            }
            let mut look = Look::default();
            for (place, (index, areas)) in near.iter().enumerate() {
                if !areas.iter().any(|area| area.contains(at.0, at.1)) {
                    continue;
                }
                let rule = &self.rules.list[*index];
                let before = checks.work();
                let found = if state.slow.contains(index) {
                    state.unsure.insert(at);
                    Found::Unknown
                } else {
                    let ready = match &state.ready[*index] {
                        Some(ready) => Arc::clone(ready),
                        None => Arc::new(self.prepare(rule, &mut checks)),
                    };
                    let found = self.test(rule, &ready, at, &mut checks);
                    if !checks.is_late() {
                        state.ready[*index] = Some(ready);
                    }
                    found
                };
                costs[place] += checks.work() - before + 1;
                if checks.is_late() {
                    let slowest = (0..near.len()).max_by_key(|place| costs[*place]);
                    return Err(near[slowest.unwrap_or(place)].0);
                }
                match found {
                    Found::Unknown => break,
                    Found::No => continue,
                    // A gradient or a pattern would be here.
                    Found::Format
                        if rule.format.has_other_fill && look.format.fill_color.is_none() =>
                    {
                        break;
                    }
                    Found::Format => look.add(&rule.format),
                    Found::Fill(color) => {
                        look.format.fill_color.get_or_insert(color);
                    }
                    Found::Bar(bar) => {
                        if look.bar.is_none() {
                            look.bar = Some(bar);
                            let Test::Bar(rule) = &rule.test else { break };
                            look.hides_value |= rule.hides_value;
                        }
                    }
                    Found::Icon(icon) => {
                        if look.icon.is_none() {
                            look.icon = icon;
                            let Test::Icons { hides_value, .. } = &rule.test else {
                                break;
                            };
                            look.hides_value |= hides_value;
                        }
                    }
                }
                if rule.stop {
                    break;
                }
            }
            let look = (!look.is_empty()).then(|| Arc::new(look));
            state.cells.insert(at, look);
        }
        Ok(())
    }

    /// Look at every filled cell of a range once. Returns whether nothing was left out.
    fn each(
        &self,
        areas: &[MergedRange],
        checks: &mut Checks<'_>,
        mut look: impl FnMut(&CellValue),
    ) -> bool {
        if areas.len() > MAX_AREAS || areas.iter().any(|a| checks.has_unknown(self.sheet, *a)) {
            return false;
        }
        let cells = &checks.workbook().sheets[self.sheet].cells;
        for (index, area) in areas.iter().enumerate() {
            let mut at = (area.start_row, area.start_col);
            // Past the last column of the range, go on with the next row.
            'rows: while at.0 <= area.end_row {
                for (&(row, col), cell) in cells.scan_range(at..=(area.end_row, area.end_col)) {
                    if !checks.look() {
                        return false;
                    }
                    if col < area.start_col {
                        at = (row, area.start_col);
                        continue 'rows;
                    }
                    if col > area.end_col {
                        at = (row + 1, area.start_col);
                        continue 'rows;
                    }
                    if !areas[..index].iter().any(|a| a.contains(row, col)) {
                        look(&cell.value);
                    }
                }
                break;
            }
        }
        true
    }

    fn numbers(&self, areas: &[MergedRange], checks: &mut Checks<'_>) -> Option<Numbers> {
        let mut sorted = Vec::new();
        let (mut has_error, mut is_sure) = (false, true);
        let is_whole = self.each(areas, checks, |value| match value {
            CellValue::Number(n) if n.is_finite() => sorted.push(*n),
            CellValue::Number(_) => is_sure = false,
            CellValue::Error(_) => has_error = true,
            _ => {}
        });
        sorted.sort_unstable_by(f64::total_cmp);
        (is_whole && is_sure).then_some(Numbers { sorted, has_error })
    }

    fn prepare(&self, rule: &Rule, checks: &mut Checks<'_>) -> Ready {
        self.try_prepare(rule, checks).unwrap_or(Ready::Unknown)
    }

    fn try_prepare(&self, rule: &Rule, checks: &mut Checks<'_>) -> Option<Ready> {
        let points: Vec<&Point> = match &rule.test {
            Test::Unknown => return None,
            Test::Formula(_) | Test::Compare(..) | Test::Between(..) => return Some(Ready::Alone),
            Test::Same(_) => return self.counts(rule, checks),
            Test::Top {
                rank,
                is_percent,
                is_bottom,
            } => {
                let numbers = self.numbers(&rule.areas, checks)?;
                let count = numbers.sorted.len();
                if numbers.has_error || *rank == 0 {
                    return None;
                }
                if count == 0 {
                    return Some(Ready::Nothing);
                }
                let rank = *rank as usize;
                let part = if *is_percent {
                    count.checked_mul(rank)? / 100
                } else {
                    rank
                };
                let part = part.clamp(1, count);
                let place = if *is_bottom { part - 1 } else { count - part };
                return Some(Ready::Bound {
                    at: numbers.sorted[place],
                    is_above: !is_bottom,
                });
            }
            Test::Average {
                is_above,
                or_equal,
                deviations,
            } => return self.average(rule, *is_above, *or_equal, *deviations, checks),
            Test::Scale(points, _) => points.iter().collect(),
            Test::Bar(bar) => vec![&bar.low, &bar.high],
            Test::Icons { points, .. } => points.iter().map(|(point, _)| point).collect(),
        };
        let numbers = self.numbers(&rule.areas, checks)?;
        if numbers.has_error {
            return None;
        }
        if numbers.sorted.is_empty() {
            return Some(Ready::Nothing);
        }
        let places: Option<Vec<f64>> = points
            .into_iter()
            .map(|point| self.place(point, &numbers.sorted, rule, checks))
            .collect();
        let places = places?;
        // The first icon is for everything below the second one.
        let ordered = match rule.test {
            Test::Icons { .. } => &places[1..],
            _ => &places[..],
        };
        let is_ordered = ordered.windows(2).all(|pair| pair[0] <= pair[1]);
        let is_flat = numbers.sorted.first() == numbers.sorted.last();
        let from_range = !matches!(&rule.test, Test::Icons { points, .. }
            if points[1..].iter().all(|(p, _)| matches!(p, Point::Number(_) | Point::Formula(_))));
        if !is_ordered || (is_flat && from_range && ordered.first() == ordered.last()) {
            return None;
        }
        Some(Ready::Points(places))
    }

    fn place(
        &self,
        point: &Point,
        sorted: &[f64],
        rule: &Rule,
        checks: &mut Checks<'_>,
    ) -> Option<f64> {
        let (low, high) = (*sorted.first()?, *sorted.last()?);
        let place = match point {
            Point::Min => low,
            Point::Max => high,
            Point::AutoMin => low.min(0.),
            Point::AutoMax => high.max(0.),
            Point::Number(number) => *number,
            Point::Percent(share) => low + (high - low) * share / 100.,
            Point::Percentile(share) => {
                let at = (sorted.len() - 1) as f64 * share / 100.;
                let below = sorted[at.floor() as usize];
                below + (sorted[at.ceil() as usize] - below) * at.fract()
            }
            Point::Formula(formula) => {
                // Such a formula is for the whole range, so it cannot be relative.
                if !shift_formula_relative(formula, 1, 1).eq_ignore_ascii_case(formula) {
                    return None;
                }
                let first = rule.areas.first()?;
                let at = (self.sheet, first.start_row, first.start_col);
                match checks.value(at, formula)? {
                    CellValue::Number(number) => number,
                    _ => return None,
                }
            }
        };
        place.is_finite().then_some(place)
    }

    fn average(
        &self,
        rule: &Rule,
        is_above: bool,
        or_equal: bool,
        deviations: u32,
        checks: &mut Checks<'_>,
    ) -> Option<Ready> {
        let numbers = self.numbers(&rule.areas, checks)?;
        if numbers.has_error {
            return None;
        }
        let sorted = &numbers.sorted;
        let count = sorted.len() as f64;
        if sorted.is_empty() {
            return Some(Ready::Nothing);
        }
        let mean = sorted.iter().sum::<f64>() / count;
        let largest = sorted.iter().fold(0f64, |max, n| max.max(n.abs()));
        let near = largest * 1e-13;
        if !mean.is_finite() {
            return None;
        }
        if deviations == 0 {
            return Some(Ready::Beyond {
                at: mean,
                near,
                is_above,
                or_equal,
            });
        }
        if sorted.len() < 2 {
            return None;
        }
        let squares: f64 = sorted.iter().map(|n| (n - mean).powi(2)).sum();
        // Of a sample or of everything: nothing is said about the values between the two.
        let side = f64::from(deviations) * if is_above { 1. } else { -1. };
        let ends = [count, count - 1.].map(|n| mean + side * (squares / n).sqrt());
        ends.iter()
            .all(|end| end.is_finite())
            .then_some(Ready::Outside {
                near: ends[0] - side.signum() * near,
                far: ends[1] + side.signum() * near,
                is_above,
            })
    }

    fn counts(&self, rule: &Rule, checks: &mut Checks<'_>) -> Option<Ready> {
        let mut counts: HashMap<Key, Count> = HashMap::new();
        let is_whole = self.each(&rule.areas, checks, |value| {
            let Some(key) = key(value) else {
                // A text such as "5" may count as the number.
                let text = value.to_plain_string();
                if let Some(number) = text.trim().parse().ok().filter(|n: &f64| n.is_finite()) {
                    if let Some(key) = self::key(&CellValue::Number(number)) {
                        counts.entry(key).or_default().is_doubtful = true;
                    }
                }
                return;
            };
            let entry = counts.entry(key).or_default();
            if let CellValue::Number(n) = value {
                let bits = (if *n == 0. { 0. } else { *n }).to_bits();
                entry.is_doubtful |= entry.count > 0 && entry.first != bits;
                entry.first = bits;
            }
            entry.count += 1;
        });
        is_whole.then_some(Ready::Counts(counts))
    }

    /// The value of a formula in a cell of the rule.
    fn value(
        &self,
        rule: &Rule,
        operand: &Operand,
        at: (u32, u32),
        checks: &mut Checks<'_>,
    ) -> Option<CellValue> {
        let formula = match operand {
            Operand::Fixed(value) => return Some(value.clone()),
            Operand::Formula(formula) => formula,
        };
        let place = (self.sheet, at.0, at.1);
        let Some(anchor) = rule.anchor else {
            let is_relative = !shift_formula_relative(formula, 1, 1).eq_ignore_ascii_case(formula);
            return (!is_relative)
                .then(|| checks.value(place, formula))
                .flatten();
        };
        let distance = |a: u32, b: u32| i64::from(a) - i64::from(b);
        let (rows, cols) = (distance(at.0, anchor.0), distance(at.1, anchor.1));
        checks.value(place, &shift_formula_relative(formula, rows, cols))
    }

    fn test(&self, rule: &Rule, ready: &Ready, at: (u32, u32), checks: &mut Checks<'_>) -> Found {
        self.try_test(rule, ready, at, checks)
            .unwrap_or(Found::Unknown)
    }

    fn try_test(
        &self,
        rule: &Rule,
        ready: &Ready,
        at: (u32, u32),
        checks: &mut Checks<'_>,
    ) -> Option<Found> {
        checks.look();
        let when = |holds: bool| Some(if holds { Found::Format } else { Found::No });
        if let Test::Formula(operand) = &rule.test {
            return match self.value(rule, operand, at, checks)? {
                CellValue::Number(n) => when(n != 0.),
                CellValue::Bool(b) => when(b),
                CellValue::Empty | CellValue::Error(_) => Some(Found::No),
                _ => None,
            };
        }
        if checks.is_unknown((self.sheet, at.0, at.1)) {
            return None;
        }
        let sheet = &checks.workbook().sheets[self.sheet];
        let cell = sheet.get_cell(at.0, at.1);
        let value = cell.map_or(CellValue::Empty, |cell| cell.value.clone());
        match &rule.test {
            Test::Compare(op, operand) => {
                let operand = self.value(rule, operand, at, checks)?;
                return when(holds(&value, *op, &operand));
            }
            Test::Between(is_inside, low, high) => {
                let low = self.value(rule, low, at, checks)?;
                let high = self.value(rule, high, at, checks)?;
                let errors = [&value, &low, &high];
                if errors.iter().any(|v| matches!(v, CellValue::Error(_))) {
                    return Some(Found::No);
                }
                if !holds(&low, BinaryOp::Lte, &high) {
                    return None;
                }
                let inside =
                    holds(&value, BinaryOp::Gte, &low) && holds(&value, BinaryOp::Lte, &high);
                return when(inside == *is_inside);
            }
            Test::Same(is_twice) => {
                let Ready::Counts(counts) = ready else {
                    return None;
                };
                if value.is_empty() && *is_twice {
                    return Some(Found::No);
                }
                let count = counts.get(&key(&value)?)?;
                return match (count.count, count.is_doubtful) {
                    (_, true) => None,
                    (count, false) => when((count > 1) == *is_twice),
                };
            }
            _ => {}
        }
        let number = match value {
            CellValue::Number(n) if n.is_finite() => n,
            CellValue::Number(_) | CellValue::Error(_) => return None,
            // Only numbers have a place among numbers.
            _ if matches!(ready, Ready::Unknown) => return None,
            _ => return Some(Found::No),
        };
        let points = match *ready {
            Ready::Nothing => return Some(Found::No),
            Ready::Bound { at, is_above } => {
                return when(if is_above { number >= at } else { number <= at });
            }
            Ready::Beyond {
                at,
                near,
                is_above,
                or_equal,
            } => {
                let is_equal = (number - at).abs() <= near;
                let is_beyond = (number > at) == is_above;
                return when(if is_equal { or_equal } else { is_beyond });
            }
            Ready::Outside {
                near,
                far,
                is_above,
            } => {
                let beyond = |end: f64| if is_above { number > end } else { number < end };
                return match (beyond(near), beyond(far)) {
                    (_, true) => when(true),
                    (false, false) => when(false),
                    (true, false) => None,
                };
            }
            Ready::Points(ref points) => points,
            _ => return None,
        };
        match &rule.test {
            Test::Scale(_, colors) => scale(number, points, colors).map(Found::Fill),
            Test::Bar(rule) => bar(number, (points[0], points[1]), rule).map(Found::Bar),
            Test::Icons {
                points: rules,
                icons,
                ..
            } => {
                let near = number.abs() * 1e-14;
                let reached = |(place, (_, or_equal)): (&f64, &(Point, bool))| {
                    if (number - place).abs() <= near {
                        *or_equal
                    } else {
                        number > *place
                    }
                };
                let above = points.iter().zip(rules).skip(1).map(reached);
                let index = above.take_while(|reached| *reached).count();
                Some(Found::Icon(icons.get(index).copied()?))
            }
            _ => None,
        }
    }
}

/// The color of a value between two or three points.
fn scale(number: f64, points: &[f64], colors: &[Color]) -> Option<Color> {
    let last = points.len() - 1;
    // Which color a value has that is on two points at once is not known.
    let on = points.iter().filter(|point| **point == number).count();
    if on > 1 {
        return None;
    }
    if number <= points[0] {
        return Some(colors[0]);
    }
    if number >= points[last] {
        return Some(colors[last]);
    }
    let above = points.iter().position(|point| number < *point)?;
    let (low, high) = (points[above - 1], points[above]);
    let share = (number - low) / (high - low);
    let mix = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * share).round() as u8;
    let (a, b) = (colors[above - 1], colors[above]);
    Some(Color::rgb(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b)))
}

fn bar(number: f64, (low, high): (f64, f64), rule: &BarRule) -> Option<Bar> {
    if low >= high {
        return None;
    }
    let number = number.clamp(low, high);
    let (short, long) = (rule.lengths.0 / 100., rule.lengths.1 / 100.);
    if short > long {
        return None;
    }
    let bar = |from: f64, to: f64, axis: Option<f64>| {
        let is_negative = number < 0.;
        Bar {
            from: from as f32,
            to: to as f32,
            color: if is_negative {
                rule.negative
            } else {
                rule.color
            },
            border: if is_negative {
                rule.negative_border
            } else {
                rule.border
            },
            fades: rule.fades,
            axis: axis.map(|at| (at as f32, rule.axis_color)),
            to_left: rule.to_left,
        }
    };
    if rule.axis == Axis::Middle {
        let extent = low.abs().max(high.abs());
        let length = if number == 0. {
            0.
        } else {
            short + (long - short) * number.abs() / extent
        };
        return Some(bar(0.5, 0.5 + 0.5 * length.copysign(number), Some(0.5)));
    }
    if low >= 0. || rule.axis == Axis::Without {
        let share = (number - low) / (high - low);
        return Some(bar(0., short + (long - short) * share, None));
    }
    let zero = (-low / (high - low)).min(1.);
    let span = if number < 0. { zero } else { 1. - zero };
    let distance = (number - low) / (high - low) - zero;
    let length = if number == 0. {
        0.
    } else {
        short * span + (long - short) * distance.abs()
    };
    Some(bar(zero, zero + length.copysign(number), Some(zero)))
}

#[test]
fn a_rule_that_takes_too_long_leaves_its_cells_unsure() {
    let mut s = crate::EditSession::new_blank(false);
    for row in 0..4 {
        s.set_cell_input(0, row, 0, "5").unwrap();
    }
    let spec = RuleSpec {
        test: RuleTest::Compare(Compare::Greater, "1".into(), String::new()),
        format: ReadyLook::GreenFillDarkText.format(),
        stop: false,
    };
    let area = MergedRange::clamped(0, 0, 1, 0);
    s.add_format_rule(0, &[area], &spec).unwrap();
    let cells = [(0, 0), (1, 0), (2, 0), (3, 0)];
    let rules = SheetRules::for_sheet(s.workbook(), 0, None, None).unwrap();
    let looks = rules.sure_looks(s.workbook(), &cells);
    assert!(looks[&(1, 0)].is_some() && looks[&(2, 0)].is_none());

    rules.rules.fails[0].store(MAX_FAILS, Ordering::Relaxed);
    let rules = SheetRules::for_sheet(s.workbook(), 0, None, Some(&rules)).unwrap();
    let looks = rules.sure_looks(s.workbook(), &cells);
    assert!(!looks.contains_key(&(1, 0)) && looks[&(2, 0)].is_none());
}
