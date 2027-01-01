// SPDX-License-Identifier: MPL-2.0
//! Data validation: the pane with the rules, the list of a cell, the hint, the circles, and
//! the question about a value that does not fit.
use super::rules::{apart, compare, fill};
use super::*;
use crate::{EntryCheck, EntryForm, EntryMark, EntryPick, EntryRow};
use jadawel_core::model::MergedRange;
use jadawel_core::rules::{Compare, AREAS_MESSAGE, RULE_GONE_MESSAGE};
use jadawel_core::validation::*;
use jadawel_core::{read_rule_areas, rule_areas_text};

/// More rules or values than this are counted, but not listed.
const LISTED: usize = 200;
/// A sheet whose values take longer than this is not looked at again after each change.
const PATIENCE: Duration = Duration::from_millis(300);
/// The question about a typed value, as a dialog of the window.
const QUESTION: &str = "entry";

/// The kinds of rules, in the order of the list.
const KINDS: [What; 8] = [
    What::Any,
    What::List,
    What::Limit(Kind::Whole),
    What::Limit(Kind::Decimal),
    What::Limit(Kind::Date),
    What::Limit(Kind::Time),
    What::Limit(Kind::Length),
    What::Formula,
];
const COMPARES: [Compare; 8] = [
    Compare::Between,
    Compare::NotBetween,
    Compare::Equal,
    Compare::NotEqual,
    Compare::Greater,
    Compare::Less,
    Compare::GreaterOrEqual,
    Compare::LessOrEqual,
];
const SEVERITIES: [Severity; 3] = [Severity::Stop, Severity::Warning, Severity::Information];

#[derive(Clone, Copy, PartialEq)]
enum What {
    Any,
    List,
    Limit(Kind),
    Formula,
}

impl What {
    fn of(test: &EntryTest) -> Option<Self> {
        Some(match test {
            EntryTest::Any => Self::Any,
            EntryTest::Limit(kind, ..) => Self::Limit(*kind),
            EntryTest::List(_) => Self::List,
            EntryTest::Formula(_) => Self::Formula,
            EntryTest::Other => return None,
        })
    }

    fn name(self, ar: bool) -> &'static str {
        let (english, arabic) = match self {
            Self::Any => ("Any value", "أي قيمة"),
            Self::List => ("List", "قائمة"),
            Self::Limit(Kind::Whole) => ("Whole number", "عدد صحيح"),
            Self::Limit(Kind::Decimal) => ("Number", "رقم"),
            Self::Limit(Kind::Date) => ("Date", "تاريخ"),
            Self::Limit(Kind::Time) => ("Time", "وقت"),
            Self::Limit(Kind::Length) => ("Text length", "طول النص"),
            Self::Formula => ("Formula", "صيغة"),
        };
        if ar {
            arabic
        } else {
            english
        }
    }

    /// A rule of this kind that starts from another one.
    fn start(self, old: &EntryTest) -> EntryTest {
        match (self, old) {
            (Self::Any, _) => EntryTest::Any,
            (Self::List, _) => EntryTest::List(ListSource::Items(Vec::new())),
            (Self::Formula, _) => EntryTest::Formula(String::new()),
            (Self::Limit(kind), EntryTest::Limit(was, compare, one, two)) => {
                // A date is no number of characters, but a number is.
                let is_number = |kind| !matches!(kind, Kind::Date | Kind::Time);
                match is_number(kind) && is_number(*was) {
                    true => EntryTest::Limit(kind, *compare, one.clone(), two.clone()),
                    false => EntryTest::Limit(kind, *compare, String::new(), String::new()),
                }
            }
            (Self::Limit(kind), _) => {
                EntryTest::Limit(kind, Compare::Between, String::new(), String::new())
            }
        }
    }
}

/// What a rule allows, in one line.
fn describe(test: &EntryTest, ar: bool) -> String {
    let Some(what) = What::of(test) else {
        return match ar {
            true => "نوع لا يعرفه جداول",
            false => "A kind that Jadawel does not know",
        }
        .into();
    };
    let name = what.name(ar);
    match test {
        EntryTest::Limit(_, how, one, two) => {
            let (english, arabic) = compare(*how);
            let how_text = if ar {
                arabic.to_owned()
            } else {
                english.to_lowercase()
            };
            let one = apart(one);
            match (how.needs_two(), ar) {
                (true, false) => format!("{name}: {how_text} {one} and {}", apart(two)),
                (true, true) => format!("{name}: {how_text} {one} و{}", apart(two)),
                (false, _) => format!("{name}: {how_text} {one}"),
            }
        }
        EntryTest::List(ListSource::Items(items)) => {
            let mut text = items_text(items, if ar { "، " } else { ", " }, &MARKS);
            if let Some((at, _)) = text.char_indices().nth(120) {
                text.truncate(at);
                text.push('…');
            }
            format!("{name}: {}", apart(&text))
        }
        EntryTest::List(ListSource::Cells(typed)) | EntryTest::Formula(typed) => {
            format!("{name}: {}", apart(typed))
        }
        _ => name.to_owned(),
    }
}

/// What can be between items. An item that has one itself is in quotes.
const MARKS: [char; 4] = [',', '،', ';', '؛'];

fn editable_items(items: &[String]) -> String {
    // A leading equals sign otherwise turns the whole list into a range reference.
    items_text(items, ", ", &[',', '،', ';', '؛', '='])
}

/// The items of a list as somebody types them. A comma always parts them. Where there is
/// none, a semicolon or an Arabic comma does.
fn read_items(typed: &str) -> ListSource {
    let typed = typed.trim();
    if typed.starts_with('=') {
        return ListSource::Cells(typed.to_owned());
    }
    let marks: &[char] = match has_mark(typed, ',', &MARKS) {
        true => &MARKS[..1],
        false => &MARKS[1..],
    };
    ListSource::Items(split_items(typed, marks))
}

/// The form for a rule, while it is open.
#[derive(Clone)]
struct Form {
    /// The rule that is changed. A new one has none yet.
    id: Option<usize>,
    rule: EntryRule,
    /// The items of the list, once somebody types in them.
    items: Option<String>,
    cells: String,
    /// The cells are the selected ones until somebody types others.
    follows: bool,
    /// The revision and the sheet that it is for.
    of: (u64, usize),
    /// The rule before it was changed.
    was: Option<EntryInfo>,
    /// The rule and its cells when the form came up.
    opened: (EntryRule, String),
}

impl Form {
    /// Somebody changed it, and it waits for its button.
    fn is_changed(&self) -> bool {
        self.rule != self.opened.0 || (!self.follows && self.cells != self.opened.1)
    }

    fn what(&self) -> What {
        What::of(&self.rule.test).unwrap_or(What::Any)
    }
}

/// What a value was stored for, which goes on once it may stay.
pub(super) enum After {
    Step(i32, i32),
    Jump(String),
    Cell(u32, u32),
    Save,
}

#[derive(Default)]
pub(super) struct State {
    form: Option<Form>,
    /// What the pane shows: the revision, the sheet and the language.
    listed: Option<(u64, usize, bool)>,
    circles: bool,
    /// The values that do not fit, and for which revision and sheet.
    found: Option<((u64, usize), Misfits)>,
    /// The last look at them took long.
    is_slow: bool,
    /// The open list, and which of its items are shown.
    list: EntryList,
    shown: Vec<usize>,
    /// The value that is stored was looked at already.
    is_kept: bool,
    after: Option<After>,
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    win.global::<EntryForm>().on_run(move |kind, index, value| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let form = w.global::<EntryForm>();
        // A letter in a field changes nothing else.
        if e.type_in_entry(&kind, &value) {
            form.set_message("".into());
            return true;
        }
        if kind == "show" || kind == "cancel" {
            // Nothing in the workbook changes, and somebody may be typing in a cell.
            match kind.as_str() {
                "show" => e.entries.listed = None,
                _ => e.entries.form = None,
            }
            form.set_message("".into());
            e.sync_entry_pane(&w);
            return true;
        }
        let result = e.run_entries(&w, &kind, index);
        form.set_message(match &result {
            Err(error) => editor_error(error, w.get_ui_rtl()).into(),
            Ok(()) => "".into(),
        });
        e.finish(&w, result)
    });

    let pick = win.global::<EntryPick>();
    // A list that is still open is one of the workbook from before.
    pick.set_open(false);
    let weak = win.as_weak();
    let model = editor.clone();
    pick.on_read(move |typed| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        model.borrow_mut().read_list(&w, &typed)
    });
    let weak = win.as_weak();
    let model = editor.clone();
    pick.on_search(move |typed| {
        if let Some(w) = weak.upgrade() {
            model.borrow_mut().search_list(&w, &typed);
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    pick.on_take(move |index| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e.take_item(&w, index as usize);
        e.finish(&w, result)
    });

    let weak = win.as_weak();
    let model = editor.clone();
    win.global::<EntryCheck>().on_keep(move || {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return "failed".into();
        };
        let mut e = model.borrow_mut();
        let after = e.entries.after.take();
        e.entries.is_kept = true;
        let result = e.commit_here(&w);
        e.entries.is_kept = false;
        let is_stored = result.is_ok();
        match (&after, is_stored) {
            (Some(After::Step(dr, dc)), true) => {
                e.choose(false, Go::Move, |e| e.step(*dr, *dc, false));
            }
            (Some(After::Jump(kind)), true) => {
                e.choose(false, Go::Move, |e| e.jump(kind, false));
            }
            (Some(After::Cell(row, col)), true) => {
                e.choose(false, Go::Click, |e| e.select(*row, *col, false));
            }
            _ => {}
        }
        e.finish(&w, result);
        match (after, is_stored) {
            (_, false) => "failed".into(),
            (Some(After::Save), _) => "save".into(),
            _ => "".into(),
        }
    });
}

/// A text for the user that is in the right language already.
fn said(text: String) -> JadawelError {
    invalid(&format!("\u{2068}{text}\u{2069}"))
}

pub(super) fn is_said(message: &str) -> bool {
    message.starts_with('\u{2068}')
}

/// How many values do not fit, and the first of them.
fn count_text(cells: &[&Misfit], is_cut: bool, ar: bool) -> String {
    let count = cells.len();
    let first =
        (cells.first()).map_or_else(String::new, |cell| format_cell_ref(cell.row, cell.col));
    match (count, is_cut, ar) {
        (1, false, false) => format!("The value for {first} does not fit the rule of its cell."),
        (1, false, true) => format!("القيمة المخصصة للخلية {first} لا توافق قاعدتها."),
        (_, false, false) => format!(
            "{count} values do not fit the rules of their cells. The first one is for {first}."
        ),
        (_, true, false) => format!(
            "At least {count} values do not fit the rules of their cells. The first one is for {first}."
        ),
        (_, false, true) => {
            format!("عدد القيم التي لا توافق قواعد خلاياها {count}، وأولها للخلية {first}.")
        }
        (_, true, true) => format!(
            "عدد القيم التي لا توافق قواعد خلاياها {count} على الأقل، وأولها للخلية {first}."
        ),
    }
}

impl Editor {
    /// Look at what is typed before it is stored. If it does not fit the rule of the cell, a
    /// question opens and nothing is stored yet.
    pub(super) fn check_typed(
        &mut self,
        w: &Window,
        sheet: usize,
        (row, col): (u32, u32),
    ) -> Result<()> {
        let draft = w.get_draft();
        // What cannot be stored at all is told when it is stored.
        let found = self.session.check_entry(sheet, row, col, &draft);
        let Ok(Some(severity)) = found.map(|found| found.and_then(|cell| cell.severity)) else {
            return Ok(());
        };
        if self.entries.is_kept && !matches!(severity, Severity::Stop) {
            return Ok(());
        }
        let ar = w.get_ui_rtl();
        let rules = self.session.entry_rules(sheet);
        let rule = rules.as_ref().and_then(|rules| rules.at((row, col)));
        let Some(rule) = rule.map(|info| &info.rule) else {
            return Ok(());
        };
        tracing::debug!(?severity, "showing data validation alert");
        let title = match (severity, ar) {
            _ if !rule.error.title.is_empty() => rule.error.title.clone(),
            (Severity::Stop, false) => "This value is not allowed here".into(),
            (Severity::Stop, true) => "هذه القيمة غير مسموح بها هنا".into(),
            (_, false) => "This value does not fit the rule".into(),
            (_, true) => "هذه القيمة لا توافق القاعدة".into(),
        };
        let cell = format_cell_ref(row, col);
        let allowed = describe(&rule.test, ar);
        let text = match ar {
            _ if !rule.error.text.is_empty() => rule.error.text.clone(),
            false => format!("Allowed in {cell}: {allowed}."),
            true => format!("المسموح به في {cell}: {allowed}."),
        };
        let check = w.global::<EntryCheck>();
        check.set_title(title.as_str().into());
        check.set_text(text.as_str().into());
        check.set_severity(match severity {
            Severity::Information => 0,
            Severity::Warning => 1,
            Severity::Stop => 2,
        });
        self.entries.after = None;
        w.set_dialog(QUESTION.into());
        Err(said(format!("{title} — {text}")))
    }

    /// The question about a value is open.
    pub(super) fn asks_about_entry(w: &Window) -> bool {
        w.get_dialog() == QUESTION
    }

    /// What to do after the value is kept.
    pub(super) fn after_entry(&mut self, w: &Window, after: After) {
        if Self::asks_about_entry(w) {
            self.entries.after = Some(after);
        }
    }

    /// Look at the values that an edit would put in this sheet. Values that their rules refuse
    /// refuse the edit. About others there is only something to say.
    pub(super) fn try_here(
        &mut self,
        ar: bool,
        edit: impl FnOnce(&mut jadawel_core::edit::EntryTrial<'_>) -> Result<Vec<MergedRange>>,
    ) -> Result<Option<String>> {
        let sheet = self.sheet;
        let rules = self.session.entry_rules(sheet);
        if rules.is_none_or(|rules| rules.is_empty()) {
            return Ok(None);
        }
        let found = self.session.try_entries(sheet, edit)?;
        let refused = |cell: &&Misfit| cell.severity == Some(Severity::Stop);
        let refused: Vec<&Misfit> = found.cells.iter().filter(refused).collect();
        if !refused.is_empty() {
            let text = count_text(&refused, found.is_cut, ar);
            return Err(said(match ar {
                false => format!("Nothing was changed. {text}"),
                true => format!("لم يتغيّر شيء. {text}"),
            }));
        }
        let told = found.cells.iter().filter(|cell| cell.severity.is_some());
        let told: Vec<&Misfit> = told.collect();
        let mut text = (!told.is_empty()).then(|| count_text(&told, found.is_cut, ar));
        if found.is_cut {
            let more = match ar {
                false => "Not all new values could be checked. Circle the values that do not fit to look at them again.",
                true => "تعذّر فحص كل القيم الجديدة. ضع دوائر حول القيم المخالفة لفحصها من جديد.",
            };
            text = Some(text.map_or_else(|| more.to_owned(), |text| format!("{text} {more}")));
        }
        Ok(text)
    }

    /// Say something more about an action that worked.
    pub(super) fn add_notice(&mut self, text: String) {
        self.notice = Some(match self.notice.take() {
            Some(notice) => format!("{notice} {text}"),
            None => text,
        });
    }

    fn read_list(&mut self, w: &Window, typed: &str) -> bool {
        if self.viewport.selection.is_none() || self.session.ensure_editable().is_err() {
            return false;
        }
        let (row, col) = self.active();
        let wb = self.session.workbook();
        if let Some(control) = self.current().control(wb, row, col, false) {
            if let Some(list) = control.items(wb) {
                self.entries.list = list;
                self.search_list(w, typed);
                if let Some(at) = control
                    .selected
                    .filter(|at| typed.is_empty() && *at < self.entries.shown.len())
                {
                    w.global::<EntryPick>().set_chosen(at as i32);
                }
                return true;
            }
        }
        let Some(list) = self.session.entry_list(self.sheet, row, col) else {
            return false;
        };
        tracing::debug!(
            items = list.items.len(),
            unresolved = list.is_unknown,
            "opened data validation list"
        );
        self.entries.list = list;
        self.search_list(w, typed);
        if typed.trim().is_empty() {
            // From the item that the cell has now.
            let now = w.get_display_value();
            let mut items = self.entries.list.items.iter();
            let at = items.position(|item| item.text.trim() == now.trim());
            if let Some(at) = at {
                w.global::<EntryPick>().set_chosen(at as i32);
            }
        }
        true
    }

    fn search_list(&mut self, w: &Window, typed: &str) {
        let list = &self.entries.list;
        let matcher = FindMatcher::new(typed);
        let goes_with = |item: &ListItem| matcher.is_empty() || matcher.matches_str(&item.text);
        let items = list.items.iter().enumerate();
        let mut shown: Vec<usize> = items
            .filter(|(_, item)| goes_with(item))
            .map(|(at, _)| at)
            .collect();
        if !matcher.is_empty() {
            // What begins with the text comes first.
            let is_inside = |at: &usize| {
                let ranges = matcher.ranges(&list.items[*at].text);
                ranges.first().is_none_or(|range| range.start != 0)
            };
            shown.sort_by_cached_key(is_inside);
        }
        let ar = w.get_ui_rtl();
        let note = match (shown.is_empty(), ar) {
            (true, false) if list.is_unknown => {
                "Jadawel cannot work out this list, so nothing is refused here.".into()
            }
            (true, true) if list.is_unknown => {
                "لا يستطيع جداول حساب هذه القائمة، لذلك لا يرفض هنا أي قيمة.".into()
            }
            (true, false) if list.items.is_empty() => "The list is empty.".into(),
            (true, true) if list.items.is_empty() => "القائمة فارغة.".into(),
            (true, false) => "No item has this text.".into(),
            (true, true) => "لا يوجد عنصر فيه هذا النص.".into(),
            (false, false) if list.more > 0 => format!(
                "Only the first {} items are listed. You can type the others.",
                list.items.len()
            ),
            (false, true) if list.more > 0 => format!(
                "تظهر أول {} عنصر فقط، ويمكنك كتابة غيرها.",
                list.items.len()
            ),
            _ => String::new(),
        };
        let pick = w.global::<EntryPick>();
        let text = |at: &usize| SharedString::from(list.items[*at].text.as_str());
        let items: Vec<SharedString> = shown.iter().map(text).collect();
        pick.set_chosen(if items.is_empty() { -1 } else { 0 });
        pick.set_items(ModelRc::from(Rc::new(VecModel::from(items))));
        pick.set_note(note.into());
        self.entries.shown = shown;
    }

    /// The items belong to a cell of a workbook that is not here any more.
    #[cfg(feature = "cloud")]
    pub(super) fn forget_list(&mut self) {
        self.entries.list = EntryList::default();
        self.entries.shown.clear();
    }

    fn take_item(&mut self, w: &Window, index: usize) -> Result<()> {
        self.commit_here(w)?;
        self.session.ensure_editable()?;
        let item = self.entries.shown.get(index);
        let item = item
            .and_then(|at| self.entries.list.items.get(*at))
            .cloned();
        let item = item.ok_or_else(|| invalid(NO_LIST_ITEM_MESSAGE))?;
        let before = self.place();
        let (row, col) = self.active();
        if w.get_control_list() {
            self.session
                .pick_control(self.sheet, row, col, self.entries.shown[index])?;
        } else {
            self.session.pick_entry(self.sheet, row, col, &item)?;
        }
        tracing::debug!("picked data validation item");
        self.remember_place(before);
        self.lay_out();
        Ok(())
    }

    /// The form has something that waits for its button. Then it shows, for what there is to
    /// say about it.
    pub(super) fn brings_changed_entry(&mut self, w: &Window) -> bool {
        if !w.global::<EntryForm>().get_open() || !self.has_changed_entry() {
            return false;
        }
        w.set_inspector_open(true);
        // The rule may be gone by now.
        self.sync_entry_pane(w);
        self.has_changed_entry()
    }

    /// Somebody changed the rule in the form, and it waits for its button.
    pub(super) fn has_changed_entry(&self) -> bool {
        self.entries.form.as_ref().is_some_and(Form::is_changed)
    }

    /// Keep what is typed. `false` when it is something else to do.
    fn type_in_entry(&mut self, kind: &str, value: &str) -> bool {
        let Some(form) = self.entries.form.as_mut() else {
            return false;
        };
        let rule = &mut form.rule;
        let text = match (kind, &mut rule.test) {
            ("cells", _) => {
                form.follows = false;
                &mut form.cells
            }
            ("one", EntryTest::List(source)) => {
                *source = read_items(value);
                form.items = Some(value.to_owned());
                return true;
            }
            ("one", EntryTest::Limit(_, _, one, _) | EntryTest::Formula(one)) => one,
            ("two", EntryTest::Limit(_, _, _, two)) => two,
            ("hint-title", _) => &mut rule.hint.title,
            ("hint-text", _) => &mut rule.hint.text,
            ("error-title", _) => &mut rule.error.title,
            ("error-text", _) => &mut rule.error.text,
            _ => return false,
        };
        *text = value.to_owned();
        true
    }

    fn run_entries(&mut self, w: &Window, kind: &str, index: i32) -> Result<()> {
        let ar = w.get_ui_rtl();
        self.commit_here(w)?;
        if self.viewport.selection.is_none() {
            return Err(invalid("No visible cells"));
        }
        let at = index as usize;
        // These change nothing in the workbook.
        match kind {
            "circle" | "next" => {
                self.entries.circles = true;
                self.look_for_misfits();
                let found = self.entries.found.as_ref().map(|(_, found)| found);
                let cells: Vec<&Misfit> = found.iter().flat_map(|found| &found.cells).collect();
                let is_cut = found.is_some_and(|found| found.is_cut);
                let text = match (cells.is_empty(), is_cut, ar) {
                    (false, ..) => count_text(&cells, is_cut, ar),
                    (true, false, false) => "All values in this sheet fit their rules.".into(),
                    (true, false, true) => "كل قيم هذه الورقة توافق قواعدها.".into(),
                    (true, true, false) => {
                        "Jadawel could not look at all values. It found none that does not fit."
                            .into()
                    }
                    (true, true, true) => {
                        "لم يستطع جداول فحص كل القيم، ولم يجد قيمة مخالفة.".into()
                    }
                };
                if kind == "next" && !cells.is_empty() {
                    let next = cells
                        .iter()
                        .find(|cell| (cell.row, cell.col) > self.active());
                    let next = next.or(cells.first()).map(|cell| (cell.row, cell.col));
                    if let Some((row, col)) = next {
                        self.choose(false, Go::Move, |e| e.select(row, col, false));
                    }
                } else {
                    self.notice = Some(text);
                }
                return Ok(());
            }
            "clear-circles" => {
                self.entries.circles = false;
                return Ok(());
            }
            "go" => {
                let found = self.entries.found.as_ref();
                let cell = found.and_then(|(_, found)| found.cells.get(at).copied());
                let cell = cell.ok_or_else(|| invalid(RULE_GONE_MESSAGE))?;
                self.choose(false, Go::Move, |e| e.select(cell.row, cell.col, false));
                return Ok(());
            }
            _ => {}
        }
        self.session.ensure_editable()?;
        let before = self.place();
        let of = (self.session.revision(), self.sheet);
        let sheet = self.sheet;
        match kind {
            "new" => {
                // The rule that the active cell has is a good start for the others.
                let active = self.active();
                let rules = self.session.entry_rules(sheet);
                let old = rules.as_ref().and_then(|rules| rules.at(active));
                let old = old
                    .filter(|old| old.anchor == Some(active) && old.rule.test != EntryTest::Other);
                let first = EntryRule {
                    test: EntryTest::List(ListSource::Items(Vec::new())),
                    ..EntryRule::default()
                };
                let rule = old.map_or(first, |old| old.rule.clone());
                let cells = rule_areas_text(&self.selected_areas());
                self.entries.form = Some(Form {
                    id: None,
                    opened: (rule.clone(), cells.clone()),
                    rule,
                    items: None,
                    cells,
                    follows: true,
                    of,
                    was: None,
                });
            }
            "edit" => {
                let rules = self.session.entry_rules(sheet);
                let mut rules = rules.iter().flat_map(|rules| rules.rules());
                let info = rules.find(|info| info.id == at).cloned();
                let info = info.ok_or_else(|| invalid(RULE_GONE_MESSAGE))?;
                if info.rule.test == EntryTest::Other {
                    return Err(invalid(OTHER_ENTRY_MESSAGE));
                }
                self.entries.form = Some(Form {
                    opened: (info.rule.clone(), rule_areas_text(&info.areas)),
                    id: Some(at),
                    rule: info.rule.clone(),
                    items: None,
                    cells: rule_areas_text(&info.areas),
                    follows: false,
                    of,
                    was: Some(info),
                });
            }
            "delete" => self.session.remove_entry_rules(sheet, &[at])?,
            "clear-cells" => {
                let areas = self.selected_areas();
                if !self.session.clear_entry_rules(sheet, &areas)? {
                    return Err(invalid(super::rules::NO_RULES_MESSAGE));
                }
            }
            "apply" => {
                let form = self.entries.form.clone();
                let form = form.ok_or_else(|| invalid(RULE_GONE_MESSAGE))?;
                let areas = read_rule_areas(&form.cells).ok_or_else(|| invalid(AREAS_MESSAGE))?;
                match form.id {
                    None => self.session.add_entry_rule(sheet, &areas, &form.rule)?,
                    Some(id) => {
                        (self.session).change_entry_rule(sheet, id, &areas, &form.rule)?;
                    }
                }
                self.entries.form = None;
                // A rule says nothing about what was there before, unless somebody looks.
                let found = self.session.misfits(sheet, &areas);
                if !found.cells.is_empty() {
                    let cells: Vec<&Misfit> = found.cells.iter().collect();
                    self.notice = Some(count_text(&cells, found.is_cut, ar));
                }
            }
            _ => self.change_entry_form(kind, at),
        }
        self.remember_place(before);
        Ok(())
    }

    /// Everything in the form that is not typed.
    fn change_entry_form(&mut self, kind: &str, index: usize) {
        let Some(form) = self.entries.form.as_mut() else {
            return;
        };
        let what = form.what();
        let rule = &mut form.rule;
        match kind {
            "kind" => {
                if let Some(new) = KINDS.get(index).filter(|new| **new != what) {
                    rule.test = new.start(&rule.test);
                    form.items = None;
                }
            }
            "compare" => {
                if let (EntryTest::Limit(_, compare, ..), Some(new)) =
                    (&mut rule.test, COMPARES.get(index))
                {
                    *compare = *new;
                }
            }
            "severity" => {
                if let Some(new) = SEVERITIES.get(index) {
                    rule.severity = *new;
                }
            }
            "blank" => rule.allows_blank = !rule.allows_blank,
            "button" => rule.has_button = !rule.has_button,
            "hint" => rule.shows_hint = !rule.shows_hint,
            "error" => rule.shows_error = !rule.shows_error,
            _ => {}
        }
    }

    /// Find the values of the sheet that do not fit, if it changed.
    fn look_for_misfits(&mut self) {
        let now = (self.session.revision(), self.sheet);
        if self
            .entries
            .found
            .as_ref()
            .is_some_and(|(of, _)| *of == now)
        {
            return;
        }
        let whole = MergedRange::clamped(0, 0, MAX_EXCEL_ROWS - 1, MAX_EXCEL_COLS - 1);
        let start = Instant::now();
        let found = self.session.misfits(self.sheet, &[whole]);
        tracing::debug!(
            invalid = found.cells.len(),
            truncated = found.is_cut,
            "checked data validation rules"
        );
        self.entries.is_slow = start.elapsed() > PATIENCE;
        self.entries.found = Some((now, found));
    }

    /// The hint, the list and the circles for the cells that are shown now.
    pub(super) fn sync_entries(&mut self, w: &Window) {
        let check = w.global::<EntryCheck>();
        let now = (self.session.revision(), self.sheet);
        let at = self.viewport.selection.map(|_| self.active());
        let rules = self.session.entry_rules(self.sheet);
        let rules = rules.filter(|rules| !rules.is_empty());
        let is_editable = self.session.ensure_editable().is_ok();
        let here = rules.as_ref().zip(at);
        check.set_has_list(is_editable && here.is_some_and(|(rules, at)| rules.has_list(at)));
        check.set_has_button(is_editable && here.is_some_and(|(rules, at)| rules.has_button(at)));
        let hint = here.and_then(|(rules, at)| rules.hint(at));
        let hint = hint.cloned().unwrap_or_default();
        check.set_hint_title(hint.title.as_str().into());
        check.set_hint_text(hint.text.as_str().into());
        if rules.is_none() {
            self.entries.found = None;
            self.entries.circles = false;
        }
        if self.entries.circles {
            let is_old = self.entries.found.as_ref().is_none_or(|(of, _)| *of != now);
            // Such a sheet would make each change slow.
            if is_old && self.entries.is_slow {
                self.entries.circles = false;
            } else {
                self.look_for_misfits();
            }
        }
        if !self.entries.circles {
            self.entries.found = None;
        }
        let found = self
            .entries
            .found
            .iter()
            .flat_map(|(_, found)| &found.cells);
        let mut cells = found.map(|cell| (cell.row, cell.col));
        check.set_misfit(at.is_some_and(|at| cells.any(|cell| cell == at)));
        self.sync_entry_pane(w);
    }

    fn sync_entry_pane(&mut self, w: &Window) {
        let pane = w.global::<EntryForm>();
        if !pane.get_open() || !w.get_inspector_open() {
            return;
        }
        let ar = w.get_ui_rtl();
        let now = (self.session.revision(), self.sheet);
        let rules = self.session.entry_rules(self.sheet);
        let all = || rules.iter().flat_map(|rules| rules.rules());
        // The rule may be another one now.
        if let Some(form) = self.entries.form.as_mut().filter(|form| form.of != now) {
            let is_same = form.of.1 == now.1
                && (form.was.as_ref()).is_none_or(|was| all().any(|info| info == was));
            form.of = now;
            if !is_same {
                self.entries.form = None;
            }
        }
        let selected = self.viewport.selection;
        let cells = selected.map(|_| rule_areas_text(&self.selected_areas()));
        if let (Some(form), Some(cells)) = (self.entries.form.as_mut(), cells) {
            if form.follows {
                form.cells = cells;
            }
        }
        pane.set_editing(self.entries.form.is_some());
        let key = (now.0, now.1, ar);
        if self.entries.listed != Some(key) {
            let row = |info: &EntryInfo| EntryRow {
                id: info.id as i32,
                text: describe(&info.rule.test, ar).into(),
                cells: rule_areas_text(&info.areas).into(),
                can_edit: info.rule.test != EntryTest::Other,
            };
            let rows: Vec<EntryRow> = all().take(LISTED).map(row).collect();
            if let Some(new) = fill(&pane.get_rows(), rows) {
                pane.set_rows(new);
            }
            pane.set_more(match (all().count().saturating_sub(LISTED), ar) {
                (0, _) => "".into(),
                (n, true) => format!("وقواعد أخرى عددها {n}").into(),
                (n, false) => format!("and {n} more").into(),
            });
        }
        self.entries.listed = Some(key);
        let here = rules.as_ref().zip(selected.map(|_| self.active()));
        let here = here
            .and_then(|(rules, at)| rules.at(at))
            .map(|info| info.id);
        let here = here.and_then(|id| all().take(LISTED).position(|info| info.id == id));
        pane.set_active(here.map_or(-1, |at| at as i32));
        self.sync_misfits(&pane, ar);
        if let Some(form) = &self.entries.form {
            show_form(&pane, form, ar);
        }
    }

    fn sync_misfits(&self, pane: &EntryForm<'_>, ar: bool) {
        pane.set_circled(self.entries.circles);
        let found = self.entries.found.as_ref().map(|(_, found)| found);
        let cells = found
            .map(|found| found.cells.as_slice())
            .unwrap_or_default();
        let book = self.session.workbook();
        let rows = cells.iter().take(LISTED).enumerate().map(|(at, cell)| {
            let text = shown_text(book, self.sheet, cell.row, cell.col);
            EntryRow {
                id: at as i32,
                text: match (text.trim().is_empty(), ar) {
                    (false, _) => apart(&text).into(),
                    (true, false) => "(Empty)".into(),
                    (true, true) => "(فارغة)".into(),
                },
                cells: format_cell_ref(cell.row, cell.col).into(),
                can_edit: true,
            }
        });
        if let Some(new) = fill(&pane.get_misfits(), rows.collect()) {
            pane.set_misfits(new);
        }
        let is_cut = found.is_some_and(|found| found.is_cut);
        let count = cells.len();
        let mut note = match (count, is_cut, ar) {
            (0, false, false) => "All values fit.".to_owned(),
            (0, false, true) => "كل القيم موافقة.".to_owned(),
            (0, true, false) => "Not all values could be looked at.".to_owned(),
            (0, true, true) => "تعذّر فحص كل القيم.".to_owned(),
            (_, false, false) => format!("Found: {count}"),
            (_, false, true) => format!("العدد: {count}"),
            (_, true, false) => format!("Found so far: {count}. There may be more."),
            (_, true, true) => format!("العدد حتى الآن: {count}، وقد يوجد غيرها."),
        };
        if count > LISTED {
            note += &match ar {
                false => format!(" The first {LISTED} are listed."),
                true => format!(" تظهر هنا أول {LISTED}."),
            };
        }
        pane.set_misfits_note(note.into());
    }

    /// Where a cell is in the grid, as far as it is seen.
    fn seen(&self, (row, col): (u32, u32)) -> Option<EntryMark> {
        let (l, v) = (&self.layout, &self.viewport);
        let area = l.merged_range_at(row, col);
        let area = area.unwrap_or(MergedRange::clamped(row, col, row, col));
        let span = |start: f64, end: f64, frozen: f64, scroll: f64, header: f32, size: f32| {
            let (start, end) = match start < frozen {
                true => (start, end),
                false => ((start - scroll).max(frozen), end - scroll),
            };
            let place = |at: f64| (header + at as f32) * v.zoom;
            let (start, end) = (place(start), place(end).min(size));
            (end - start > 1.).then_some((start, end - start))
        };
        let (x, width) = span(
            l.col_offset(area.start_col),
            l.col_offset(area.end_col.saturating_add(1)),
            l.frozen_width(),
            v.scroll_x,
            l.header_col_width(),
            v.width,
        )?;
        let (y, height) = span(
            l.row_offset(area.start_row),
            l.row_offset(area.end_row.saturating_add(1)),
            l.frozen_height(),
            v.scroll_y,
            l.header_row_height(),
            v.height,
        )?;
        let is_rtl = self.current().right_to_left;
        Some(EntryMark {
            x: if is_rtl { v.width - x - width } else { x },
            y,
            width,
            height,
        })
    }

    /// Put the button, the hint and the circles where their cells are.
    pub(super) fn place_entries(&self, w: &Window) {
        let check = w.global::<EntryCheck>();
        let cell = self
            .viewport
            .selection
            .and_then(|_| self.seen(self.active()));
        check.set_on_screen(cell.is_some());
        check.set_cell(cell.unwrap_or_default());
        let found = self.entries.found.iter();
        let found = found.filter(|((_, sheet), _)| *sheet == self.sheet);
        let cells = found.flat_map(|(_, found)| &found.cells);
        let marks = cells.filter_map(|cell| self.seen((cell.row, cell.col)));
        if let Some(new) = fill(&check.get_marks(), marks.collect()) {
            check.set_marks(new);
        }
    }
}

fn show_form(pane: &EntryForm<'_>, form: &Form, ar: bool) {
    let rule = &form.rule;
    let pick = |english: &'static str, arabic: &'static str| if ar { arabic } else { english };
    let list = |old: ModelRc<SharedString>, names: Vec<&str>| {
        fill(&old, names.into_iter().map(SharedString::from).collect())
    };
    pane.set_cells(form.cells.as_str().into());
    if let Some(new) = list(pane.get_kinds(), KINDS.map(|kind| kind.name(ar)).to_vec()) {
        pane.set_kinds(new);
    }
    let kind = KINDS.iter().position(|kind| *kind == form.what());
    pane.set_kind(kind.map_or(0, |at| at as i32));
    let compares = COMPARES.map(|how| {
        let (english, arabic) = compare(how);
        pick(english, arabic)
    });
    if let Some(new) = list(pane.get_compares(), compares.to_vec()) {
        pane.set_compares(new);
    }
    let severities = SEVERITIES.map(|severity| match severity {
        Severity::Stop => pick("Refuse it", "رفضها"),
        Severity::Warning => pick("Ask before it stays", "السؤال قبل إبقائها"),
        Severity::Information => pick("Only tell about it", "التنبيه إليها فقط"),
    });
    if let Some(new) = list(pane.get_severities(), severities.to_vec()) {
        pane.set_severities(new);
    }
    let severity = SEVERITIES.iter().position(|s| *s == rule.severity);
    pane.set_severity(severity.map_or(0, |at| at as i32));

    let none = String::new();
    let (mut names, mut values) = (["", ""], [none.clone(), none]);
    let mut help = "";
    let mut how = None;
    match &rule.test {
        EntryTest::Limit(kind, compare, one, two) => {
            how = COMPARES.iter().position(|other| other == compare);
            names[0] = pick("Value", "القيمة");
            values[0].clone_from(one);
            if compare.needs_two() {
                names = [pick("From", "من"), pick("To", "إلى")];
                values[1].clone_from(two);
            }
            help = match kind {
                Kind::Date => pick(
                    "A date such as 2026-12-31, or a formula such as =TODAY().",
                    "تاريخ مثل \u{2068}2026-12-31\u{2069}، أو صيغة مثل \u{2068}=TODAY()\u{2069}.",
                ),
                Kind::Time => pick(
                    "A time such as 08:30, or a formula such as =A1.",
                    "وقت مثل \u{2068}08:30\u{2069}، أو صيغة مثل \u{2068}=A1\u{2069}.",
                ),
                _ => pick(
                    "A number, or a formula such as =A1.",
                    "رقم، أو صيغة مثل \u{2068}=A1\u{2069}.",
                ),
            };
        }
        EntryTest::List(source) => {
            names[0] = pick("Items", "العناصر");
            values[0] = match (&form.items, source) {
                (Some(typed), _) => typed.clone(),
                (None, ListSource::Items(items)) => editable_items(items),
                (None, ListSource::Cells(typed)) => typed.clone(),
            };
            help = pick(
                "Items with commas between them, or the cells that have them, such as =$A$1:$A$9.",
                "عناصر بينها فواصل، أو الخلايا التي فيها العناصر، مثل \u{2068}=$A$1:$A$9\u{2069}.",
            );
        }
        EntryTest::Formula(formula) => {
            names[0] = pick("Formula that is true", "صيغة نتيجتها TRUE");
            values[0].clone_from(formula);
            help = pick(
                "Written for the first cell, such as =LEN(A1)=6.",
                "تُكتب للخلية الأولى، مثل \u{2068}=LEN(A1)=6\u{2069}.",
            );
        }
        _ => {}
    }
    pane.set_compare(how.map_or(-1, |at| at as i32));
    pane.set_one_name(names[0].into());
    pane.set_one(values[0].as_str().into());
    pane.set_two_name(names[1].into());
    pane.set_two(values[1].as_str().into());
    pane.set_help(help.into());
    pane.set_has_test(rule.test != EntryTest::Any);
    pane.set_is_list(matches!(rule.test, EntryTest::List(_)));
    pane.set_allows_blank(rule.allows_blank);
    pane.set_has_button(rule.has_button);
    pane.set_shows_hint(rule.shows_hint);
    pane.set_hint_title(rule.hint.title.as_str().into());
    pane.set_hint_text(rule.hint.text.as_str().into());
    pane.set_shows_error(rule.shows_error);
    pane.set_error_title(rule.error.title.as_str().into());
    pane.set_error_text(rule.error.text.as_str().into());
}

const NO_LIST_ITEM_MESSAGE: &str = "This item is not in the list any more.";

/// What the messages about these rules say in Arabic.
pub(super) fn arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        NO_LIST_ITEM_MESSAGE => "لم يعد هذا العنصر في القائمة.",
        NO_VALUE_MESSAGE => "اكتب قيمة للحد.",
        NO_NUMBER_MESSAGE => "اكتب رقمًا مثل 100، أو صيغة تبدأ بعلامة يساوي.",
        NO_DATE_MESSAGE => {
            "اكتب تاريخًا مثل \u{2068}2026-12-31\u{2069}، أو صيغة تبدأ بعلامة يساوي."
        }
        NO_TIME_MESSAGE => "اكتب وقتًا مثل \u{2068}08:30\u{2069}، أو صيغة تبدأ بعلامة يساوي.",
        ORDER_MESSAGE => "يجب أن تكون القيمة الأولى هي الأصغر.",
        NO_ITEMS_MESSAGE => "اكتب عناصر القائمة، أو الخلايا التي فيها العناصر.",
        ITEM_COMMA_MESSAGE => {
            "لا يمكن أن يحتوي العنصر على فاصلة. اكتب العناصر في خلايا، ثم اكتب هذه الخلايا هنا، مثل \u{2068}=$A$1:$A$9\u{2069}."
        }
        ITEMS_LENGTH_MESSAGE => {
            "القائمة أطول من أن تُكتب هنا. اكتب العناصر في خلايا، ثم اكتب هذه الخلايا هنا، مثل \u{2068}=$A$1:$A$9\u{2069}."
        }
        FORMULA_LENGTH_MESSAGE => "أقصى طول للصيغة في القاعدة 255 حرفًا.",
        LIST_CELLS_MESSAGE => {
            "تحتاج القائمة إلى خلايا مثل \u{2068}=$A$1:$A$9\u{2069}، أو إلى اسم أو صيغة تعطي خلايا."
        }
        LIST_SHAPE_MESSAGE => "يجب أن تكون خلايا القائمة في صف واحد أو عمود واحد.",
        TITLE_LENGTH_MESSAGE => "أقصى طول للعنوان 32 حرفًا.",
        HINT_LENGTH_MESSAGE => "أقصى طول للتلميح 255 حرفًا.",
        ERROR_LENGTH_MESSAGE => "أقصى طول للرسالة 225 حرفًا.",
        NOTHING_MESSAGE => "اختر المسموح به، أو اكتب تلميحًا.",
        OTHER_ENTRY_MESSAGE => "يمكن هنا نقل هذا النوع من القواعد أو حذفه فقط. غيّره في Excel.",
        TOO_MANY_ENTRIES_MESSAGE => "في هذه الورقة عدد كبير جدًا من قواعد التحقق.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_items_are_parted() {
        let items = |typed: &str| match read_items(typed) {
            ListSource::Items(items) => items,
            ListSource::Cells(cells) => vec![format!("cells {cells}")],
        };
        assert_eq!(items("Yes, No ,, Later"), ["Yes", "No", "Later"]);
        assert_eq!(items("نعم، لا"), ["نعم", "لا"]);
        assert_eq!(items("a;b"), ["a", "b"]);
        // With a comma, the other signs are a part of the items.
        assert_eq!(items("a;b, c"), ["a;b", "c"]);
        assert_eq!(items(" =$A$1:$A$3"), ["cells =$A$1:$A$3"]);
        assert!(items(" ").is_empty());
        // An item in quotes can have a comma, and is shown like that again.
        assert_eq!(items(r#"Yes, "No, thanks""#), ["Yes", "No, thanks"]);
        assert_eq!(items(r#"نعم، "a, b""#), ["نعم", "a, b"]);
        assert_eq!(items(r#""a, ""b""",c"#), [r#"a, "b""#, "c"]);
        assert_eq!(items(r#"5" pipe, 6"#), [r#"5" pipe"#, "6"]);
        for all in [
            vec!["=1+1", "نعم"],
            vec!["Yes", "No, thanks"],
            vec!["a;b"],
            vec![r#""x""#, "y"],
        ] {
            let all: Vec<String> = all.into_iter().map(Into::into).collect();
            assert_eq!(items(&editable_items(&all)), all);
        }
    }
}
