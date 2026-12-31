// SPDX-License-Identifier: MPL-2.0
//! The window for the layout of a pivot table, its values and its calculated fields, and the
//! slicers and timelines.
//! The window works on a draft, so that all of it is one step for undo.
use super::bench::{or_blank, say, strings};
use super::*;
use crate::{PivotStudio, SlicerChip, SlicerView, Slicers};
use jadawel_core::edit::{
    pivot_functions, pivot_show_ways, PivotBase, PivotItem, PivotItemKind, PivotMeasureSetup,
    PivotSetup,
};
use jadawel_core::{CalculatedField, TimelineLevel};

const NO_PIVOT: (&str, &str) = (
    "Select a cell in a PivotTable that Jadawel can change.",
    "حدّد خلية في جدول محوري يستطيع جداول تغييره.",
);
const CHECK: (&str, &str) = (
    "Check the fields, the way of showing and the formulas. Nothing changed.",
    "تحقق من الحقول وطريقة العرض والصيغ. لم يتغير شيء.",
);
const SLICER_CHECK: (&str, &str) = (
    "This slicer cannot be changed. Check the sheet protection and the connected tables.",
    "لا يمكن تغيير هذا المقسم. تحقق من حماية الورقة والجداول المتصلة.",
);

struct Draft {
    sheet: usize,
    cell: (u32, u32),
    setup: PivotSetup,
    /// The value that the lists are about.
    value: usize,
    formula: Option<usize>,
    /// The column of the data that is chosen for the layout, and the chosen place in the rows,
    /// the columns and the filters.
    field: usize,
    places: [usize; 3],
}

/// The names of items. Two that look the same say what they are.
fn item_names(items: &[PivotItem], ar: bool) -> Vec<SharedString> {
    let mut uses = std::collections::HashMap::new();
    for item in items {
        *uses.entry(item.name.as_str()).or_insert(0) += 1;
    }
    let name = |item: &PivotItem| {
        let own = or_blank(&item.name, ar);
        let kind = match (item.kind, ar) {
            _ if uses.get(item.name.as_str()).is_none_or(|uses| *uses < 2) => return own,
            (Some(PivotItemKind::Number), true) => "رقم",
            (Some(PivotItemKind::Number), false) => "number",
            (Some(PivotItemKind::Text), true) => "نص",
            (Some(PivotItemKind::Text), false) => "text",
            (Some(PivotItemKind::Logical), true) => "قيمة منطقية",
            (Some(PivotItemKind::Logical), false) => "logical",
            (Some(PivotItemKind::Error), true) => "خطأ",
            (Some(PivotItemKind::Error), false) => "error",
            _ => return own,
        };
        format!("\u{2068}{own}\u{2069} ({kind})").into()
    };
    items.iter().map(name).collect()
}

fn chips(chips: impl Iterator<Item = SlicerChip>) -> ModelRc<SlicerChip> {
    ModelRc::from(Rc::new(VecModel::from(chips.collect::<Vec<_>>())))
}

/// A period such as `2026-Q1`, `2026-03` or `2026-03-05` for people.
fn period_name(name: &str, ar: bool) -> String {
    const MONTHS: [(&str, &str); 12] = [
        ("Jan", "يناير"),
        ("Feb", "فبراير"),
        ("Mar", "مارس"),
        ("Apr", "أبريل"),
        ("May", "مايو"),
        ("Jun", "يونيو"),
        ("Jul", "يوليو"),
        ("Aug", "أغسطس"),
        ("Sep", "سبتمبر"),
        ("Oct", "أكتوبر"),
        ("Nov", "نوفمبر"),
        ("Dec", "ديسمبر"),
    ];
    let mut parts = name.splitn(3, '-');
    let year = parts.next().unwrap_or_default();
    let (Some(part), day) = (parts.next(), parts.next()) else {
        return year.to_owned();
    };
    if let Some(quarter) = part.strip_prefix('Q') {
        return match ar {
            true => format!("الربع {quarter} · {year}"),
            false => format!("Q{quarter} {year}"),
        };
    }
    let month = part.parse::<usize>().ok().and_then(|at| at.checked_sub(1));
    let Some((english, arabic)) = month.and_then(|at| MONTHS.get(at)) else {
        return name.to_owned();
    };
    let month = if ar { arabic } else { english };
    match day {
        Some(day) => format!("{} {month} {year}", day.trim_start_matches('0')),
        None => format!("{month} {year}"),
    }
}

impl Draft {
    fn field_name(&self, field: usize, ar: bool) -> String {
        let width = self.setup.fields.len();
        let name = match self.setup.fields.get(field) {
            Some(name) => Some(name),
            None => self.setup.calculated.get(field - width).map(|f| &f.name),
        };
        let name = name.filter(|name| !name.trim().is_empty());
        name.cloned().unwrap_or_else(|| match ar {
            true => format!("العمود {}", field + 1),
            false => format!("Column {}", field + 1),
        })
    }

    /// The fields of the rows, the columns and the filters.
    fn area(&self, area: usize) -> Vec<usize> {
        match area {
            0 => self.setup.rows.clone(),
            1 => self.setup.columns.clone(),
            _ => self.setup.filters.iter().map(|(field, _)| *field).collect(),
        }
    }

    /// The items of the chosen filter by their names, and those that it keeps.
    fn filter_items(&self, session: &EditSession) -> Vec<(String, bool)> {
        let Some((field, kept)) = self.setup.filters.get(self.places[2]) else {
            return Vec::new();
        };
        let items = session.pivot_field_items(&self.setup, *field).into_iter();
        let mut names: Vec<String> = items.map(|item| item.name).collect();
        // A filter knows names only.
        names.dedup();
        let mut known = std::collections::HashSet::new();
        names.retain(|name| known.insert(name.clone()));
        names.extend(kept.iter().filter(|name| !known.contains(*name)).cloned());
        let is_on = |name: &String| kept.is_empty() || kept.contains(name);
        let items = names.into_iter();
        items
            .map(|name| {
                let on = is_on(&name);
                (name, on)
            })
            .collect()
    }

    /// Put a field into a part of the layout, move it there or take it out.
    fn arrange(&mut self, session: &EditSession, area: usize, what: &str) -> bool {
        let at = self.places[area];
        let count = self.area(area).len();
        let to = match what {
            "add" => {
                let field = self.field;
                if field >= self.setup.fields.len() || self.area(area).contains(&field) {
                    return false;
                }
                match area {
                    2 => self.setup.filters.push((field, Vec::new())),
                    _ => {
                        // A field makes either rows or columns.
                        self.setup.rows.retain(|own| *own != field);
                        self.setup.columns.retain(|own| *own != field);
                        match area {
                            0 => self.setup.rows.push(field),
                            _ => self.setup.columns.push(field),
                        }
                    }
                }
                count
            }
            "remove" if at < count => {
                match area {
                    0 => {
                        self.setup.rows.remove(at);
                    }
                    1 => {
                        self.setup.columns.remove(at);
                    }
                    _ => {
                        self.setup.filters.remove(at);
                    }
                }
                at
            }
            "up" | "down" if at < count => {
                let to = match what {
                    "up" => at.checked_sub(1),
                    _ => Some(at + 1).filter(|to| *to < count),
                };
                let Some(to) = to else {
                    return false;
                };
                match area {
                    0 => self.setup.rows.swap(at, to),
                    1 => self.setup.columns.swap(at, to),
                    _ => self.setup.filters.swap(at, to),
                }
                to
            }
            "all" => {
                let Some((_, kept)) = self.setup.filters.get_mut(at) else {
                    return false;
                };
                kept.clear();
                at
            }
            what => {
                let item = what.parse::<usize>().ok();
                let mut items = self.filter_items(session);
                let Some((_, on)) = item.and_then(|item| items.get_mut(item)) else {
                    return false;
                };
                *on = !*on;
                // A report has to show something.
                if items.iter().all(|(_, on)| !on) {
                    return false;
                }
                let all = items.iter().all(|(_, on)| *on);
                let kept = items.into_iter().filter(|(_, on)| *on && !all);
                let kept = kept.map(|(name, _)| name).collect();
                match self.setup.filters.get_mut(at) {
                    Some((_, own)) => *own = kept,
                    None => return false,
                }
                at
            }
        };
        self.places[area] = to;
        for area in 0..3 {
            let last = self.area(area).len().saturating_sub(1);
            self.places[area] = self.places[area].min(last);
        }
        true
    }

    fn show_layout(&self, form: &PivotStudio, session: &EditSession, ar: bool) {
        let names = |area: usize| {
            let own = self.area(area).into_iter();
            strings(own.map(|field| self.field_name(field, ar)))
        };
        let place = |area: usize| match self.area(area).is_empty() {
            true => -1,
            false => self.places[area] as i32,
        };
        form.set_layout_field(self.field as i32);
        form.set_rows(names(0));
        form.set_row(place(0));
        form.set_columns(names(1));
        form.set_column(place(1));
        let filters = self.setup.filters.iter().map(|(field, kept)| {
            let name = self.field_name(*field, ar);
            match (kept.len(), ar) {
                (0, _) => name,
                (count, true) => format!("\u{2068}{name}\u{2069} · العناصر: {count}"),
                (count, false) => format!("\u{2068}{name}\u{2069} · items: {count}"),
            }
        });
        form.set_filters(strings(filters));
        form.set_filter(place(2));
        let items = self.filter_items(session).into_iter();
        form.set_filter_items(chips(items.map(|(name, on)| SlicerChip {
            text: or_blank(&name, ar),
            on,
            faint: false,
        })));
    }

    fn items(&self, session: &EditSession) -> Vec<PivotItem> {
        let measure = self.setup.measures.get(self.value);
        let base = measure.and_then(|measure| measure.base_field);
        base.map_or_else(Vec::new, |base| {
            session.pivot_field_items(&self.setup, base)
        })
    }

    /// Without a calculated field, the values that show it go too.
    fn remove_formula(&mut self, at: usize) -> bool {
        let gone = self.setup.fields.len() + at;
        if self.setup.measures.iter().all(|m| m.field == gone) {
            return false;
        }
        self.setup.calculated.remove(at);
        self.setup.measures.retain(|m| m.field != gone);
        for measure in &mut self.setup.measures {
            if measure.field > gone {
                measure.field -= 1;
            }
        }
        self.value = self.value.min(self.setup.measures.len() - 1);
        self.formula = None;
        true
    }

    fn show(&self, form: &PivotStudio, session: &EditSession, ar: bool) {
        self.show_layout(form, session, ar);
        let (functions, ways) = (pivot_functions(), pivot_show_ways());
        let title = |english: &'static str, arabic: &'static str| if ar { arabic } else { english };
        let values = self.setup.measures.iter().map(|measure| {
            let field = self.field_name(measure.field, ar);
            let function = functions.iter().find(|way| way.name == measure.function);
            let function = function.map_or("", |way| title(way.english, way.arabic));
            let mut text = match measure.field < self.setup.fields.len() {
                true => format!("{function} · \u{2068}{field}\u{2069}"),
                false => format!("\u{2068}{field}\u{2069}"),
            };
            let way = ways.iter().find(|way| way.name == measure.show_as);
            if let Some(way) = way.filter(|way| way.name != "normal") {
                text.push_str(&format!(" · {}", title(way.english, way.arabic)));
            }
            text
        });
        form.set_values(strings(values));
        form.set_value(self.value as i32);
        let count = self.setup.fields.len();
        let all = count + self.setup.calculated.len();
        form.set_fields(strings((0..all).map(|at| self.field_name(at, ar))));
        form.set_base_fields(strings((0..count).map(|at| self.field_name(at, ar))));
        form.set_functions(strings(
            functions.iter().map(|way| title(way.english, way.arabic)),
        ));
        form.set_ways(strings(
            ways.iter().map(|way| title(way.english, way.arabic)),
        ));
        if let Some(measure) = self.setup.measures.get(self.value) {
            let place = |at: Option<usize>| at.map_or(-1, |at| at as i32);
            let way = ways.iter().position(|way| way.name == measure.show_as);
            form.set_field(measure.field as i32);
            form.set_has_function(measure.field < count);
            let function = functions
                .iter()
                .position(|way| way.name == measure.function);
            form.set_function(place(function));
            form.set_way(place(way));
            let needs = way.and_then(|at| ways.get(at));
            form.set_needs_field(needs.is_some_and(|way| way.needs_field));
            form.set_needs_item(needs.is_some_and(|way| way.needs_item));
            form.set_base_field(place(measure.base_field));
            let items = self.items(session);
            let item = match &measure.base_item {
                None => None,
                Some(PivotBase::Previous) => Some(0),
                Some(PivotBase::Next) => Some(1),
                Some(PivotBase::Item(own)) => {
                    let same = items.iter().position(|item| item == own);
                    let named = || items.iter().position(|item| item.name == own.name);
                    let at = match own.kind {
                        Some(_) => same,
                        None => named(),
                    };
                    at.map(|at| at + 2)
                }
            };
            let fixed: [SharedString; 2] = [
                title("(previous)", "(السابق)").into(),
                title("(next)", "(التالي)").into(),
            ];
            let items = item_names(&items, ar);
            form.set_base_items(strings(fixed.into_iter().chain(items)));
            form.set_base_item(place(item));
        }
        let formulas = self.setup.calculated.iter().map(|own| own.name.as_str());
        form.set_formulas(strings(formulas));
        form.set_formula(self.formula.map_or(-1, |at| at as i32));
    }

    /// Change the draft. `false` when that is not possible.
    fn change(&mut self, form: &PivotStudio, session: &EditSession, kind: &str, at: usize) -> bool {
        let (functions, ways) = (pivot_functions(), pivot_show_ways());
        let width = self.setup.fields.len();
        let count = self.setup.measures.len();
        for (area, name) in ["row", "column", "filter"].into_iter().enumerate() {
            let what = kind.strip_prefix(name).and_then(|what| {
                (what.is_empty() || what.starts_with('-')).then(|| what.trim_start_matches('-'))
            });
            match what {
                None => {}
                Some("") => {
                    let is_there = at < self.area(area).len();
                    if is_there {
                        self.places[area] = at;
                    }
                    return is_there;
                }
                Some("item") => return self.arrange(session, area, &at.to_string()),
                Some(what) => return self.arrange(session, area, what),
            }
        }
        match kind {
            "layout-field" => {
                self.field = at.min(width.saturating_sub(1));
                return at < width;
            }
            "value" => {
                self.value = at.min(count.saturating_sub(1));
                return at < count;
            }
            "add" => {
                self.setup.measures.push(PivotMeasureSetup {
                    field: width.saturating_sub(1),
                    function: "sum".to_owned(),
                    show_as: "normal".to_owned(),
                    base_field: None,
                    base_item: None,
                    name: String::new(),
                });
                self.value = count;
                return true;
            }
            "remove" if count > 1 && self.value < count => {
                self.setup.measures.remove(self.value);
                self.value = self.value.min(count - 2);
                return true;
            }
            "up" if self.value > 0 => {
                self.setup.measures.swap(self.value, self.value - 1);
                self.value -= 1;
                return true;
            }
            "down" if self.value + 1 < count => {
                self.setup.measures.swap(self.value, self.value + 1);
                self.value += 1;
                return true;
            }
            "formula" => {
                let Some(own) = self.setup.calculated.get(at) else {
                    return false;
                };
                form.set_formula_name(own.name.as_str().into());
                form.set_formula_text(format!("={}", own.formula.trim_start_matches('=')).into());
                self.formula = Some(at);
                return true;
            }
            "formula-new" => {
                form.set_formula_name("".into());
                form.set_formula_text("=".into());
                self.formula = None;
                return true;
            }
            "formula-save" => {
                let name = form.get_formula_name().trim().to_owned();
                let formula = form.get_formula_text();
                let formula = formula.trim().trim_start_matches('=').trim().to_owned();
                if name.is_empty() || formula.is_empty() {
                    return false;
                }
                let new = CalculatedField { name, formula };
                match self
                    .formula
                    .and_then(|at| self.setup.calculated.get_mut(at))
                {
                    Some(own) => *own = new,
                    None => {
                        let field = width + self.setup.calculated.len();
                        self.formula = Some(self.setup.calculated.len());
                        self.setup.calculated.push(new);
                        self.setup.measures.push(PivotMeasureSetup {
                            field,
                            function: "sum".to_owned(),
                            show_as: "normal".to_owned(),
                            base_field: None,
                            base_item: None,
                            name: String::new(),
                        });
                        self.value = count;
                    }
                }
                return true;
            }
            "formula-remove" => {
                let done = self
                    .formula
                    .is_some_and(|at| at < self.setup.calculated.len() && self.remove_formula(at));
                if done {
                    form.set_formula_name("".into());
                    form.set_formula_text("".into());
                }
                return done;
            }
            _ => {}
        }
        let items = match kind {
            "base-item" => self.items(session),
            _ => Vec::new(),
        };
        let first = self.setup.rows.first().or(self.setup.columns.first());
        let first = first.copied().filter(|field| *field < width).unwrap_or(0);
        let Some(measure) = self.setup.measures.get_mut(self.value) else {
            return false;
        };
        match kind {
            "field" if at < width + self.setup.calculated.len() => {
                measure.field = at;
                if at >= width {
                    measure.function = "sum".to_owned();
                }
            }
            "function" if at < functions.len() && measure.field < width => {
                measure.function = functions[at].name.to_owned();
            }
            "way" if at < ways.len() => {
                let way = ways[at];
                measure.show_as = way.name.to_owned();
                let old = measure.base_field.take();
                let item = measure.base_item.take();
                if way.needs_field {
                    measure.base_field = old.or(Some(first));
                }
                if way.needs_item {
                    measure.base_item = item.or(Some(PivotBase::Previous));
                }
            }
            "base-field" if at < width => {
                if measure.base_field != Some(at) && measure.base_item.is_some() {
                    measure.base_item = Some(PivotBase::Previous);
                }
                measure.base_field = Some(at);
            }
            "base-item" => {
                measure.base_item = Some(match at {
                    0 => PivotBase::Previous,
                    1 => PivotBase::Next,
                    _ => match items.get(at - 2) {
                        Some(item) => PivotBase::Item(item.clone()),
                        None => return false,
                    },
                });
            }
            _ => return false,
        }
        true
    }
}

fn bind_values(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let draft: Rc<RefCell<Option<Draft>>> = Rc::default();
    let form = win.global::<PivotStudio>();
    let (weak, model, own) = (win.as_weak(), editor.clone(), draft.clone());
    form.on_prepare(move || {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        if w.get_read_only() {
            return false;
        }
        let mut e = model.borrow_mut();
        let (sheet, cell, ar) = (e.sheet, e.active(), w.get_ui_rtl());
        let Some(setup) = e.session.pivot_setup(sheet, cell.0, cell.1) else {
            e.told = Some((if ar { NO_PIVOT.1 } else { NO_PIVOT.0 }).to_owned());
            e.finish(&w, Err(invalid(NO_PIVOT.0)));
            return false;
        };
        let new = Draft {
            sheet,
            cell,
            setup,
            value: 0,
            formula: None,
            field: 0,
            places: [0; 3],
        };
        let form = w.global::<PivotStudio>();
        form.set_status("".into());
        form.set_failed(false);
        form.set_formula_name("".into());
        form.set_formula_text("=".into());
        new.show(&form, &e.session, ar);
        *own.borrow_mut() = Some(new);
        true
    });
    let (weak, model) = (win.as_weak(), editor.clone());
    form.on_run(move |kind, at| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut own = draft.borrow_mut();
        let Some(draft) = own.as_mut().filter(|_| !w.get_read_only()) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let ar = w.get_ui_rtl();
        let form = w.global::<PivotStudio>();
        form.set_status("".into());
        form.set_failed(false);
        if kind == "apply" {
            let before = e.place();
            let result = e
                .session
                .set_pivot_setup(draft.sheet, draft.cell, &draft.setup, ar);
            match result {
                Ok(sheet) => {
                    if sheet != e.sheet {
                        e.open_sheet(sheet);
                    }
                    e.show_done(&w);
                    e.remember_place(before);
                    return true;
                }
                Err(error) => {
                    form.set_failed(true);
                    form.set_status(say(&error, ar, CHECK).into());
                    return false;
                }
            }
        }
        let at = usize::try_from(at).unwrap_or(0);
        let done = draft.change(&form, &e.session, kind.as_str(), at);
        draft.show(&form, &e.session, ar);
        if !done {
            form.set_failed(true);
            form.set_status((if ar { CHECK.1 } else { CHECK.0 }).into());
        }
        done
    });
}

impl Editor {
    pub(super) fn sync_slicers(&mut self, w: &Window) {
        let pane = w.global::<Slicers>();
        if !pane.get_open() {
            self.shown_slicers = None;
            return;
        }
        let ar = w.get_ui_rtl();
        let (row, col) = self.active();
        let setup = self.session.pivot_setup(self.sheet, row, col);
        let fields = setup.map_or_else(Vec::new, |setup| setup.fields);
        pane.set_fields(strings(fields.iter().map(|name| or_blank(name, ar))));
        // Another cell alone leaves the cards and the place in their lists.
        let now = Some((self.session.revision(), self.sheet, ar));
        if self.shown_slicers == now {
            return;
        }
        self.shown_slicers = now;
        let book = self.session.workbook();
        let cards = book.slicer_cards().into_iter().map(|card| {
            let is_timeline = card.level.is_some();
            let mut picked = card.items.iter().filter(|item| item.selected);
            let first = picked.next().map(|item| period_name(&item.name, ar));
            let last = picked.next_back().map(|item| period_name(&item.name, ar));
            let chosen = card.items.iter().filter(|item| item.selected).count();
            let all = card.items.len();
            let periods = match (first.filter(|_| card.is_filtered), last, ar) {
                (Some(first), Some(last), _) => {
                    format!("\u{2068}{first}\u{2069} – \u{2068}{last}\u{2069}")
                }
                (Some(first), None, _) => first,
                (None, _, true) => "كل الفترات".to_owned(),
                (None, _, false) => "All periods".to_owned(),
            };
            let mut note = match ar {
                true if is_timeline => format!("{periods} · الجداول: {}", card.targets),
                false if is_timeline => format!("{periods} · tables: {}", card.targets),
                true => format!("{chosen} من {all} · الجداول: {}", card.targets),
                false => format!("{chosen} of {all} · tables: {}", card.targets),
            };
            if let Some(sheet) = book
                .sheets
                .get(card.sheet)
                .filter(|_| card.sheet != self.sheet)
            {
                note.push_str(&format!(" · \u{2068}{}\u{2069}", sheet.name));
            }
            let items = card.items.iter().map(|item| SlicerChip {
                text: match is_timeline {
                    true => period_name(&item.name, ar).into(),
                    false => or_blank(&item.name, ar),
                },
                on: item.selected,
                faint: !item.has_data,
            });
            let targets = self.session.slicer_targets(card.id).into_iter();
            let targets = targets.map(|target| SlicerChip {
                text: target.name.into(),
                on: target.connected,
                faint: false,
            });
            SlicerView {
                id: card.id as i32,
                caption: card.caption.as_str().into(),
                note: note.into(),
                filtered: card.is_filtered,
                items: chips(items),
                targets: chips(targets),
                timeline: is_timeline,
                level: card
                    .level
                    .and_then(|own| TimelineLevel::ALL.iter().position(|level| *level == own))
                    .map_or(0, |at| at as i32),
            }
        });
        let cards: Vec<SlicerView> = cards.collect();
        pane.set_cards(ModelRc::from(Rc::new(VecModel::from(cards))));
    }

    fn run_slicer(&mut self, id: u32, kind: &str, at: usize, keeps_others: bool) -> Result<()> {
        let bad = || invalid(jadawel_core::edit::SLICER_MESSAGE);
        match kind {
            "add" => {
                let (row, col) = self.active();
                self.session.add_slicer(self.sheet, row, col, at)?;
            }
            "timeline" => {
                let (row, col) = self.active();
                self.session.add_timeline(self.sheet, row, col, at)?;
            }
            "level" => {
                let level = TimelineLevel::ALL.get(at).ok_or_else(bad)?;
                self.session.set_timeline_level(id, *level)?;
            }
            "item" => {
                let cards = self.session.workbook().slicer_cards();
                let card = cards.iter().find(|card| card.id == id).ok_or_else(bad)?;
                let item = card.items.get(at).ok_or_else(bad)?;
                if card.level.is_some() {
                    // One period, or all from the ones that are chosen to this one.
                    let places = card.items.iter().enumerate();
                    let mut chosen = places.filter(|(_, item)| item.selected).map(|(at, _)| at);
                    let first = chosen.next().filter(|_| keeps_others && card.is_filtered);
                    let last = chosen.next_back().or(first);
                    let (from, to) = match (first, last) {
                        (Some(first), _) if at >= first => (first, at),
                        (Some(_), Some(last)) => (at, last),
                        _ => (at, at),
                    };
                    return self.session.choose_timeline(id, from, to);
                }
                self.session
                    .toggle_slicer_item(id, &item.name, keeps_others)?;
            }
            "target" => {
                let targets = self.session.slicer_targets(id).into_iter().enumerate();
                let wanted: Vec<_> = targets
                    .filter(|(i, target)| target.connected != (*i == at))
                    .map(|(_, target)| (target.sheet, target.cell))
                    .collect();
                self.session.connect_slicer(id, &wanted)?;
            }
            "clear" => self.session.clear_slicer(id)?,
            "remove" => self.session.delete_slicer(id)?,
            _ => return Err(bad()),
        }
        Ok(())
    }
}

fn bind_slicers(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let pane = win.global::<Slicers>();
    let (weak, model) = (win.as_weak(), editor.clone());
    pane.on_show(move || {
        if let Some(w) = weak.upgrade() {
            w.global::<Slicers>().set_message("".into());
            let mut e = model.borrow_mut();
            e.shown_slicers = None;
            e.sync_slicers(&w);
        }
    });
    let (weak, model) = (win.as_weak(), editor.clone());
    pane.on_run(move |id, kind, at, keeps_others| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        if w.get_read_only() {
            return false;
        }
        let mut e = model.borrow_mut();
        let before = e.place();
        let (id, at) = (id.max(0) as u32, at.max(0) as usize);
        let result = e.run_slicer(id, kind.as_str(), at, keeps_others);
        let ar = w.get_ui_rtl();
        let message = match &result {
            Ok(()) => String::new(),
            Err(error) => say(error, ar, SLICER_CHECK),
        };
        w.global::<Slicers>().set_message(message.into());
        if result.is_ok() {
            e.show_done(&w);
            e.remember_place(before);
        } else {
            // A chip shows what is so, not what somebody wanted.
            e.shown_slicers = None;
            e.sync_slicers(&w);
        }
        result.is_ok()
    });
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    bind_values(win, editor);
    bind_slicers(win, editor);
}
