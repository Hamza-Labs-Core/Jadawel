// SPDX-License-Identifier: MPL-2.0
//! The filter of a column: what its dialog lists, and the rule that it makes of it.
use super::*;
use crate::{FilterForm, FilterRow};
use jadawel_core::edit::{read_rule_areas, used_part};
use jadawel_core::filter::{
    Condition, DateGroup, FilterRule, FilterTest, MovingKind, MovingRule, TopRule,
};
use jadawel_core::model::MergedRange;
use jadawel_core::numfmt::month_name;
use std::collections::BTreeSet;

pub(super) const VALUE_MESSAGE: &str = "Type a value for the condition.";
pub(super) const COUNT_MESSAGE: &str = "Type a whole number in this range.";
pub(super) const COLOR_MESSAGE: &str = "This column has no colors.";
pub(super) const COLOR_TIME_MESSAGE: &str = "Not all colors could be found in time.";
pub(super) const COLOR_CHOICE_MESSAGE: &str = "Choose a color.";
pub(super) const PLACES_MESSAGE: &str = "Type cells of this sheet, such as A1:D20.";

/// The parts of the dialog, as in `ui/filter-dialog.slint`.
const VALUES: i32 = 0;
const CONDITION: i32 = 1;
const TOP: i32 = 2;
const DATE: i32 = 3;
const COLOR: i32 = 4;

pub(super) fn in_arabic(message: &str) -> Option<&'static str> {
    use jadawel_core::edit as e;
    Some(match message {
        VALUE_MESSAGE => "اكتب قيمة للشرط.",
        COUNT_MESSAGE => "اكتب عددًا صحيحًا ضمن هذا المجال.",
        e::CONDITION_LENGTH_MESSAGE => "لا يزيد طول الشرط على 255 حرفًا.",
        COLOR_MESSAGE => "لا توجد ألوان في هذا العمود.",
        COLOR_TIME_MESSAGE => "لم يكفِ الوقت للعثور على كل الألوان.",
        COLOR_CHOICE_MESSAGE => "اختر لونًا.",
        PLACES_MESSAGE => "اكتب خلايا من هذه الورقة، مثل \u{2068}A1:D20\u{2069}.",
        e::FILTER_NUMBERS_MESSAGE => "لا توجد أرقام في هذا العمود.",
        e::FILTER_KEPT_MESSAGE => {
            "تستخدم هذه التصفية قواعد يحتفظ بها جداول ولا يستطيع تطبيقها. امسحها لإنشاء غيرها."
        }
        e::FILTER_TIME_MESSAGE => {
            "تستغرق هذه التصفية وقتًا طويلًا مع هذا العدد من الصفوف أو مع نصوص بهذا الطول. لم يتغير شيء."
        }
        e::LIST_MESSAGE => "حدّد قائمة لها عناوين أعمدة وتحتها صف واحد على الأقل.",
        e::CRITERIA_MESSAGE => "تحتاج الشروط إلى عناوين أعمدة من القائمة، وتحتها صف واحد على الأقل.",
        e::TARGET_MESSAGE => "يجب أن تكون خلايا النسخ فارغة وظاهرة وبجانب القائمة.",
        _ => return None,
    })
}

/// A value of the column. All times of a day are one.
struct Item {
    /// As the file has it.
    text: String,
    /// As people see it.
    shown: SharedString,
    day: Option<DateGroup>,
}

#[derive(Clone, Copy)]
enum Row {
    Item(usize),
    Group(DateGroup),
}

type Counts = std::collections::HashMap<DateGroup, (usize, usize)>;

/// What the open dialog lists.
#[derive(Default)]
pub(super) struct State {
    /// What each part of the dialog had when it came up.
    opened: Vec<String>,
    items: Vec<Item>,
    ticks: Vec<bool>,
    /// Those of a search, which begins with all that it finds.
    found: Option<Vec<bool>>,
    /// Which items the search shows. The ticks of the others do not count.
    shown: Vec<bool>,
    open: BTreeSet<DateGroup>,
    /// What was open before the search.
    was_open: Option<BTreeSet<DateGroup>>,
    rows: Vec<Row>,
    /// The rows for the window.
    model: Rc<VecModel<FilterRow>>,
    /// The column of the dialog.
    place: Option<(MergedRange, u32)>,
    /// `None` until somebody wants to see them.
    colors: Option<Vec<(Color, bool)>>,
    arabic: bool,
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

fn row(text: impl Into<SharedString>) -> FilterRow {
    FilterRow {
        text: text.into(),
        ..Default::default()
    }
}

impl State {
    fn ticks(&mut self) -> &mut Vec<bool> {
        self.found.as_mut().unwrap_or(&mut self.ticks)
    }

    fn is_on(&self, item: usize) -> bool {
        let ticks = self.found.as_ref().unwrap_or(&self.ticks);
        ticks.get(item).copied().unwrap_or(false)
    }

    /// What a search looks at. A day is found by the name of its month too.
    fn is_found(&self, item: &Item, matcher: &FindMatcher) -> bool {
        let is_blank = item.shown.is_empty();
        let blank = if self.arabic { "(فارغ)" } else { "(Blank)" };
        let shown = if is_blank { blank } else { item.shown.as_str() };
        let is_month = item.day.is_some_and(|day| {
            let name = month_name(day.month.unwrap_or(0), self.arabic);
            matcher.matches_str(&format!("{name} {}", day.year))
        });
        is_month || matcher.matches_str(shown)
    }

    /// List what a search finds, and tick it. An empty one brings back all, as it was.
    fn search(&mut self, query: &str) {
        let matcher = FindMatcher::with(query.trim(), Default::default());
        let all = matcher.is_empty();
        let items = self.items.iter();
        self.shown = items
            .map(|item| all || self.is_found(item, &matcher))
            .collect();
        self.found = (!all).then(|| self.shown.clone());
        if self.found.is_some() {
            // Everything that was found is seen.
            let items = self.items.iter().zip(&self.shown);
            let days = items.filter_map(|(item, is_shown)| item.day.filter(|_| *is_shown));
            let months: BTreeSet<_> = days.filter_map(DateGroup::parent).collect();
            let years: BTreeSet<_> = months.iter().filter_map(|m| m.parent()).collect();
            let open = std::mem::replace(&mut self.open, &months | &years);
            self.was_open.get_or_insert(open);
        } else if let Some(open) = self.was_open.take() {
            self.open = open;
        }
        self.list_rows();
    }

    /// Work out the rows, and give them to the window.
    fn list_rows(&mut self) {
        let mut rows = Vec::new();
        let mut last: [Option<DateGroup>; 2] = [None, None];
        for (at, item) in self.items.iter().enumerate() {
            if !self.shown[at] {
                continue;
            }
            let Some(month) = item.day.and_then(DateGroup::parent) else {
                rows.push(Row::Item(at));
                continue;
            };
            let year = month.parent().unwrap_or(month);
            if last[0] != Some(year) {
                rows.push(Row::Group(year));
            }
            let is_open = self.open.contains(&year);
            if is_open && last[1] != Some(month) {
                rows.push(Row::Group(month));
            }
            if is_open && self.open.contains(&month) {
                rows.push(Row::Item(at));
            }
            last = [Some(year), Some(month)];
        }
        self.rows = rows;
        let counts = self.counts();
        let rows = self.rows.iter().map(|row| self.window_row(*row, &counts));
        self.model.set_vec(rows.collect::<Vec<_>>());
    }

    /// The items of a row, as far as the search shows them.
    fn items_of(&self, row: Row) -> Vec<usize> {
        let mut items = match row {
            Row::Item(at) => vec![at],
            Row::Group(group) => {
                let list = BTreeSet::from([group]);
                let days = self.items.iter().enumerate();
                days.filter(|(_, item)| item.day.is_some_and(|day| day.is_in(&list)))
                    .map(|(at, _)| at)
                    .collect()
            }
        };
        items.retain(|at| self.shown[*at]);
        items
    }

    fn toggle(&mut self, at: usize) {
        let Some(&row) = self.rows.get(at) else {
            return;
        };
        let items = self.items_of(row);
        let is_on = !items.iter().all(|at| self.is_on(*at));
        for at in items {
            self.ticks()[at] = is_on;
        }
        self.show_ticks();
    }

    fn toggle_all(&mut self, is_on: bool) {
        let ticks = self.shown.iter().map(|is_shown| is_on && *is_shown);
        let ticks = ticks.collect();
        *self.ticks() = ticks;
        self.show_ticks();
    }

    /// Open or close a row, or the one around it. The row to go to.
    fn fold(&mut self, at: usize, is_open: bool) -> usize {
        let Some(&row) = self.rows.get(at) else {
            return at;
        };
        let around = match row {
            Row::Item(item) => self.items[item].day.and_then(DateGroup::parent),
            Row::Group(group) if self.open.contains(&group) => Some(group),
            Row::Group(group) => group.parent(),
        };
        let place = match (row, is_open) {
            (Row::Group(group), true) => {
                if !self.open.insert(group) {
                    // It is open, so go inside.
                    return at + 1;
                }
                Some(group)
            }
            (Row::Item(_), true) => return at,
            (_, false) => {
                let Some(group) = around else {
                    return at;
                };
                self.open.remove(&group);
                around
            }
        };
        self.list_rows();
        let mut rows = self.rows.iter();
        rows.position(|row| matches!(row, Row::Group(group) if Some(*group) == place))
            .unwrap_or(at)
    }

    /// How many days of each month and year are ticked, and how many there are.
    fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for (at, item) in self
            .items
            .iter()
            .enumerate()
            .filter(|(at, _)| self.shown[*at])
        {
            let mut group = item.day.and_then(DateGroup::parent);
            while let Some(own) = group {
                let count = counts.entry(own).or_default();
                count.0 += usize::from(self.is_on(at));
                count.1 += 1;
                group = own.parent();
            }
        }
        counts
    }

    /// 0 for a row without a tick, 1 for one with it, and 2 when a part of it has one.
    fn state_of(&self, row: Row, counts: &Counts) -> i32 {
        match row {
            Row::Item(at) => i32::from(self.is_on(at)),
            Row::Group(group) => match counts.get(&group).copied().unwrap_or_default() {
                (0, _) => 0,
                (on, all) if on == all => 1,
                _ => 2,
            },
        }
    }

    fn window_row(&self, one: Row, counts: &Counts) -> FilterRow {
        let state = self.state_of(one, counts);
        match one {
            Row::Item(at) => FilterRow {
                level: if self.items[at].day.is_some() { 2 } else { 0 },
                state,
                ..row(self.items[at].shown.clone())
            },
            Row::Group(group) => FilterRow {
                level: i32::from(group.month.is_some()),
                state,
                branch: true,
                open: self.open.contains(&group),
                ..row(match group.month {
                    Some(month) => month_name(month, self.arabic).to_owned(),
                    None => group.year.to_string(),
                })
            },
        }
    }

    /// Give the window only the rows whose tick is another one now.
    fn show_ticks(&self) {
        let counts = self.counts();
        for (at, one) in self.rows.iter().enumerate() {
            let state = self.state_of(*one, &counts);
            if let Some(old) = self.model.row_data(at).filter(|old| old.state != state) {
                self.model.set_row_data(at, FilterRow { state, ..old });
            }
        }
    }

    /// What each part of the dialog has, in the order of its parts.
    fn choices(&self, w: &Window) -> Vec<String> {
        let form = w.global::<FilterForm>();
        let condition = (
            (form.get_test_one(), form.get_value_one()),
            form.get_join(),
            (form.get_test_two(), form.get_value_two()),
        );
        let copy = (form.get_list(), form.get_criteria(), form.get_target());
        vec![
            format!("{:?}", self.rule()),
            format!("{condition:?}"),
            format!("{:?}", (form.get_top(), form.get_count())),
            form.get_period().to_string(),
            form.get_color().to_string(),
            format!("{:?}", (copy, form.get_unique())),
        ]
    }

    /// The rule for the ticks. Whole months and years are written as such.
    fn rule(&self) -> FilterRule {
        let is_on = |at: usize| self.is_on(at) && self.shown[at];
        let mut values = BTreeSet::new();
        let mut groups = BTreeSet::new();
        let mut partly = BTreeSet::new();
        for (at, item) in self.items.iter().enumerate() {
            match item.day {
                Some(day) if is_on(at) => {
                    groups.insert(day);
                }
                Some(day) => {
                    partly.extend(day.parent());
                    partly.extend(day.parent().and_then(DateGroup::parent));
                }
                None if is_on(at) => {
                    values.insert(item.text.clone());
                }
                None => {}
            }
        }
        // First the days of a month, then the months of a year.
        for _ in 0..2 {
            let whole = groups.into_iter().map(|group: DateGroup| {
                let around = group.parent().filter(|around| !partly.contains(around));
                around.unwrap_or(group)
            });
            groups = whole.collect();
        }
        match groups.is_empty() {
            true => FilterRule::Values(values),
            false => FilterRule::Dates { values, groups },
        }
    }
}

fn period_name(kind: MovingKind, arabic: bool) -> String {
    use MovingKind as M;
    let (en, ar) = match kind {
        M::AboveAverage => ("Above average", "أعلى من المتوسط"),
        M::BelowAverage => ("Below average", "أقل من المتوسط"),
        M::Yesterday => ("Yesterday", "أمس"),
        M::Today => ("Today", "اليوم"),
        M::Tomorrow => ("Tomorrow", "غدًا"),
        M::LastWeek => ("Last week", "الأسبوع الماضي"),
        M::ThisWeek => ("This week", "هذا الأسبوع"),
        M::NextWeek => ("Next week", "الأسبوع القادم"),
        M::LastMonth => ("Last month", "الشهر الماضي"),
        M::ThisMonth => ("This month", "هذا الشهر"),
        M::NextMonth => ("Next month", "الشهر القادم"),
        M::LastQuarter => ("Last quarter", "ربع السنة الماضي"),
        M::ThisQuarter => ("This quarter", "ربع السنة الحالي"),
        M::NextQuarter => ("Next quarter", "ربع السنة القادم"),
        M::LastYear => ("Last year", "السنة الماضية"),
        M::ThisYear => ("This year", "هذه السنة"),
        M::NextYear => ("Next year", "السنة القادمة"),
        M::YearToDate => ("This year until today", "من أول السنة حتى اليوم"),
        M::Quarter(n) => {
            return match arabic {
                true => format!("الربع {n} من أي سنة"),
                false => format!("Quarter {n} of any year"),
            }
        }
        M::Month(n) => {
            let name = month_name(u32::from(n), arabic);
            return match arabic {
                true => format!("{name} من أي سنة"),
                false => format!("{name} of any year"),
            };
        }
    };
    if arabic { ar } else { en }.to_owned()
}

/// Put the numbers in the order of their size, after the blank cells and before the texts.
fn order(number: Option<f64>, text: &str) -> (u8, f64) {
    match number {
        _ if text.is_empty() => (0, 0.),
        Some(n) => (1, n),
        None => (2, 0.),
    }
}

fn is_same_color(one: Color, other: Color) -> bool {
    (one.r, one.g, one.b) == (other.r, other.g, other.b)
}

impl Editor {
    /// Fill the dialog for a column.
    pub(super) fn show_filter(&mut self, w: &Window, range: MergedRange, col: u32) {
        let arabic = w.get_ui_rtl();
        let book = self.session.workbook();
        let sheet = self.current();
        let rule = sheet.auto_filter.as_ref();
        let rule = rule.and_then(|f| f.columns.get(&(col - range.start_col)));
        let rule = rule.cloned();

        let mut seen: std::collections::HashSet<(Option<DateGroup>, String)> = Default::default();
        let mut found: Vec<((u8, f64), Item)> = Vec::new();
        let (mut has_numbers, mut has_dates) = (false, false);
        for row in range.start_row + 1..=range.end_row {
            let cell = sheet.get_cell(row, col);
            let day = cell.and_then(|cell| DateGroup::of(book, cell));
            let number = cell.and_then(|cell| match cell.value {
                CellValue::Number(n) => Some(n),
                _ => None,
            });
            has_numbers |= number.is_some();
            has_dates |= day.is_some();
            let text = sheet.formatted_cell_text(row, col, book);
            let key = match day {
                Some(_) => (day, String::new()),
                None => (None, text.clone()),
            };
            if seen.insert(key) {
                // The file has the standard signs, and people see their own.
                let shown = shown_text(book, self.sheet, row, col).into();
                found.push((order(number, &text), Item { text, shown, day }));
            }
        }
        if let Some(FilterRule::Values(values) | FilterRule::Dates { values, .. }) = &rule {
            let there: BTreeSet<String> = found.iter().map(|(_, item)| lower(item)).collect();
            for text in values.iter().filter(|v| !there.contains(&v.to_lowercase())) {
                let (shown, text) = (text.as_str().into(), text.clone());
                let day = None;
                found.push((order(None, &text), Item { text, shown, day }));
            }
        }
        found.sort_by(|(a, one), (b, other)| {
            let order = a.0.cmp(&b.0).then(a.1.total_cmp(&b.1));
            order.then_with(|| one.text.cmp(&other.text))
        });
        let items: Vec<Item> = found.into_iter().map(|(_, item)| item).collect();
        let ticks = match &rule {
            Some(FilterRule::Values(values)) => ticked(&items, values, &BTreeSet::new()),
            Some(FilterRule::Dates { values, groups }) => ticked(&items, values, groups),
            _ => vec![true; items.len()],
        };
        let mut state = State {
            shown: vec![true; items.len()],
            items,
            ticks,
            place: Some((range, col)),
            arabic,
            ..Default::default()
        };
        // A single year needs no click.
        let years: BTreeSet<_> = state
            .items
            .iter()
            .filter_map(|item| item.day?.parent()?.parent())
            .collect();
        if years.len() == 1 {
            state.open = years;
        }
        state.list_rows();
        self.filter = state;

        let form = w.global::<FilterForm>();
        form.set_query("".into());
        form.set_has_numbers(has_numbers);
        form.set_has_dates(has_dates);
        form.set_rows(self.filter.model.clone().into());
        form.set_colors(Default::default());
        form.set_more_colors(false);
        form.set_color(0);
        self.show_filter_rule(w, rule.as_ref(), has_dates);
        form.set_list(jadawel_core::edit::rule_areas_text(&[range]).into());
        self.filter.opened = self.filter.choices(w);
    }

    /// Fill the other parts, with the rule of the column if it has one.
    fn show_filter_rule(&mut self, w: &Window, rule: Option<&FilterRule>, is_date: bool) {
        let form = w.global::<FilterForm>();
        let book = self.session.workbook();
        let arabic = self.filter.arabic;
        let part = match rule {
            Some(FilterRule::Conditions { .. }) => CONDITION,
            Some(FilterRule::Top(_)) => TOP,
            Some(FilterRule::Moving(rule)) if rule.kind.is_average() => TOP,
            Some(FilterRule::Moving(_)) => DATE,
            Some(FilterRule::Color(_)) => COLOR,
            _ => VALUES,
        };
        form.set_part(part);

        let mut conditions = [
            (FilterTest::Is, String::new()),
            (FilterTest::Is, String::new()),
        ];
        let mut join = 0;
        if let Some(FilterRule::Conditions { list, all }) = rule {
            for (slot, condition) in conditions.iter_mut().zip(list) {
                *slot = condition.shown(book, is_date);
            }
            if list.len() > 1 {
                join = if *all { 1 } else { 2 };
            }
        }
        let test = |test: FilterTest| {
            let at = FilterTest::ALL.iter().position(|one| *one == test);
            at.unwrap_or(0) as i32
        };
        let [one, two] = conditions;
        form.set_test_one(test(one.0));
        form.set_value_one(one.1.into());
        form.set_join(join);
        form.set_test_two(test(two.0));
        form.set_value_two(two.1.into());

        let (mut top, mut count) = (0, "10".to_owned());
        match rule {
            Some(FilterRule::Top(rule)) => {
                top = i32::from(rule.percent) * 2 + i32::from(rule.smallest);
                count = rule.count.to_string();
            }
            Some(FilterRule::Moving(rule)) if rule.kind.is_average() => {
                top = if rule.kind == MovingKind::AboveAverage {
                    4
                } else {
                    5
                };
            }
            _ => {}
        }
        form.set_top(top);
        form.set_count(count.into());

        let periods = MovingKind::periods().map(|kind| row(period_name(kind, arabic)));
        form.set_periods(model(periods.collect()));
        let period = match rule {
            Some(FilterRule::Moving(rule)) => MovingKind::periods().position(|k| k == rule.kind),
            _ => None,
        };
        form.set_period(period.unwrap_or(0) as i32);

        if part == COLOR {
            self.show_filter_colors(w);
        }
    }

    /// Look for the colors of the column, which can take a while, when they are wanted.
    fn show_filter_colors(&mut self, w: &Window) {
        let (None, Some((range, col))) = (&self.filter.colors, self.filter.place) else {
            return;
        };
        let found = self.session.filter_colors(self.sheet, range, col);
        let cells = found.cells.into_iter().map(|color| (color, false));
        let colors = cells.chain(found.texts.into_iter().map(|color| (color, true)));
        let mut colors: Vec<_> = colors.collect();
        let filter = self.current().auto_filter.as_ref();
        let rule = filter.and_then(|f| f.columns.get(&(col - range.start_col)));
        let active = match rule {
            Some(FilterRule::Color(rule)) => {
                let color = rule.color(self.session.workbook()).flatten();
                color.map(|color| (color, rule.font))
            }
            _ => None,
        };
        let chosen = match active {
            Some((color, font)) => {
                let is_active = |one: &(Color, bool)| one.1 == font && is_same_color(one.0, color);
                let at = colors.iter().position(is_active);
                // No cell has it now, or it was not found in time.
                at.unwrap_or_else(|| {
                    colors.push((color, font));
                    colors.len() - 1
                }) as i32
            }
            // Another filter is only replaced when somebody chooses a color.
            None if rule.is_some() => -1,
            None => 0,
        };
        let arabic = self.filter.arabic;
        let rows = colors.iter().map(|&(color, font)| {
            let what = match (arabic, font) {
                (true, true) => "لون النص",
                (true, false) => "لون الخلية",
                (false, true) => "Text color",
                (false, false) => "Cell color",
            };
            let code = format!("{:02X}{:02X}{:02X}", color.r, color.g, color.b);
            FilterRow {
                painted: true,
                color: slint::Color::from_rgb_u8(color.r, color.g, color.b),
                ..row(format!("{what} \u{2066}#{code}\u{2069}"))
            }
        });
        let form = w.global::<FilterForm>();
        form.set_colors(model(rows.collect()));
        form.set_more_colors(found.has_more);
        form.set_color(chosen);
        self.filter.colors = Some(colors);
        // Nobody chose this one.
        if let Some(opened) = self.filter.opened.get_mut(COLOR as usize) {
            *opened = chosen.to_string();
        }
    }

    fn typed_condition(&self, test: i32, text: &str) -> Result<Condition> {
        let test = usize::try_from(test).ok();
        let test = test.and_then(|at| FilterTest::ALL.get(at).copied());
        let test = test.unwrap_or(FilterTest::Is);
        // Nothing stands for blank cells there, and means nothing in the others.
        if text.trim().is_empty() && !matches!(test, FilterTest::Is | FilterTest::IsNot) {
            return Err(invalid(VALUE_MESSAGE));
        }
        Condition::typed(self.session.workbook(), test, text)
    }

    /// Filter the column with what one part of the dialog says.
    pub(super) fn apply_filter(
        &mut self,
        w: &Window,
        range: MergedRange,
        col: u32,
        part: i32,
    ) -> Result<()> {
        let form = w.global::<FilterForm>();
        let rule = match part {
            CONDITION => {
                let one = self.typed_condition(form.get_test_one(), &form.get_value_one())?;
                let mut list = vec![one];
                if form.get_join() > 0 {
                    let two = self.typed_condition(form.get_test_two(), &form.get_value_two())?;
                    list.push(two);
                }
                let all = form.get_join() == 1;
                FilterRule::Conditions { list, all }
            }
            TOP if form.get_top() > 3 => {
                FilterRule::Moving(MovingRule::new(match form.get_top() {
                    4 => MovingKind::AboveAverage,
                    _ => MovingKind::BelowAverage,
                }))
            }
            TOP => {
                let region = self.session.workbook().region;
                let count = jadawel_core::rules::typed_number(&form.get_count(), region);
                let percent = form.get_top() > 1;
                let most = if percent { 100. } else { 500. };
                let count = count.filter(|n| n.fract() == 0. && (1. ..=most).contains(n));
                FilterRule::Top(TopRule {
                    count: count.ok_or_else(|| invalid(COUNT_MESSAGE))?,
                    percent,
                    smallest: form.get_top() % 2 == 1,
                    limit: None,
                })
            }
            DATE => {
                let at = usize::try_from(form.get_period()).unwrap_or(0);
                let kind = MovingKind::periods().nth(at);
                let kind = kind.ok_or_else(|| invalid(VALUE_MESSAGE))?;
                FilterRule::Moving(MovingRule::new(kind))
            }
            COLOR => {
                self.show_filter_colors(w);
                let colors = self.filter.colors.as_deref().unwrap_or_default();
                let at = usize::try_from(form.get_color()).ok();
                let color = at.and_then(|at| colors.get(at)).copied();
                let (color, font) = color.ok_or_else(|| {
                    invalid(match (colors.is_empty(), form.get_more_colors()) {
                        (false, _) => COLOR_CHOICE_MESSAGE,
                        (true, true) => COLOR_TIME_MESSAGE,
                        (true, false) => COLOR_MESSAGE,
                    })
                })?;
                return (self.session).filter_color(self.sheet, range, col, color, font);
            }
            _ => self.filter.rule(),
        };
        self.session.filter_column(self.sheet, range, col, rule)
    }

    /// Copy the rows that match the conditions in other cells.
    pub(super) fn copy_matching(&mut self, w: &Window) -> Result<()> {
        let form = w.global::<FilterForm>();
        let area = |text: SharedString| {
            let areas = read_rule_areas(&text).filter(|areas| areas.len() == 1);
            let area = areas.and_then(|areas| areas.first().copied());
            area.ok_or_else(|| invalid(PLACES_MESSAGE))
        };
        let list = used_part(self.current(), area(form.get_list())?);
        let criteria = used_part(self.current(), area(form.get_criteria())?);
        let to = area(form.get_target())?;
        let to = (to.start_row, to.start_col);
        let unique = form.get_unique();
        let count = (self.session).copy_matching(self.sheet, list, criteria, to, unique)?;
        self.viewport.selection = Some(SelectionRange::single(to.0, to.1));
        self.notice = Some(match w.get_ui_rtl() {
            true => format!("عدد الصفوف المنسوخة: {count}."),
            false => format!("Rows copied: {count}."),
        });
        Ok(())
    }
}

fn lower(item: &Item) -> String {
    item.text.to_lowercase()
}

fn ticked(items: &[Item], values: &BTreeSet<String>, groups: &BTreeSet<DateGroup>) -> Vec<bool> {
    let values: BTreeSet<String> = values.iter().map(|v| v.to_lowercase()).collect();
    let is_on = |item: &Item| {
        item.day.is_some_and(|day| day.is_in(groups)) || values.contains(&lower(item))
    };
    items.iter().map(is_on).collect()
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let form = win.global::<FilterForm>();
    // Let the state change, which changes the rows in the window.
    let changes = |change: fn(&mut State, usize, bool) -> usize| {
        let model = editor.clone();
        move |row: i32, is_on: bool| {
            let mut e = model.borrow_mut();
            change(&mut e.filter, row.max(0) as usize, is_on) as i32
        }
    };
    let toggle = changes(|state, row, _| {
        state.toggle(row);
        row
    });
    form.on_toggle(move |row| {
        toggle(row, true);
    });
    let toggle_all = changes(|state, row, is_on| {
        state.toggle_all(is_on);
        row
    });
    form.on_toggle_all(move |is_on| {
        toggle_all(0, is_on);
    });
    form.on_fold(changes(State::fold));
    let (weak, model) = (win.as_weak(), editor.clone());
    form.on_changed_part(move || {
        let Some(w) = weak.upgrade() else {
            return -1;
        };
        let e = model.borrow();
        let now = e.filter.choices(&w);
        let changed = |part: &i32| now.get(*part as usize) != e.filter.opened.get(*part as usize);
        let mut parts = (0..now.len() as i32).filter(changed);
        // A column has one filter, so nobody can say which of several is meant.
        match (parts.next(), parts.next()) {
            (Some(part), None) => part,
            (Some(_), Some(_)) => -2,
            _ => -1,
        }
    });
    let model = editor.clone();
    form.on_search(move |query| model.borrow_mut().filter.search(&query));
    let (weak, model) = (win.as_weak(), editor.clone());
    form.on_find_colors(move || {
        if let Some(w) = weak.upgrade() {
            model.borrow_mut().show_filter_colors(&w);
        }
    });
}
