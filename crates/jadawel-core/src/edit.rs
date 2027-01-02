// SPDX-License-Identifier: MPL-2.0
//! Reversible spreadsheet editing session (`EditSession`), live formula recalculation,
//! structural row/column shifting with A1 reference rewriting, and bounded undo/redo.

mod advanced_filter;
mod auto_sum;
mod axis;
mod cells;
pub use cells::ClearKind;
mod cell_change;
pub mod cleanup;
mod commits;
pub use commits::{Commit, HELD_MESSAGE};
pub(crate) mod copy_rules;
mod cut;
pub(crate) mod entries;
mod format;
mod inputs;
pub(crate) mod names;
pub use names::{Headings, ManagedName};
pub mod automation;
pub mod outline;
mod paint;
mod paste;
mod pivot;
pub use pivot::{
    pivot_functions, pivot_show_ways, PivotBase, PivotItem, PivotItemKind, PivotMeasureSetup,
    PivotSetup, PivotWay, CALCULATED_USED_MESSAGE,
};
mod protection;
pub mod queries;
mod replace;
mod results;
pub use results::{MOVE_RESULTS_MESSAGE, RESULTS_UNCLEAR_MESSAGE};
mod rules;
pub mod series;
mod sheet_ranges;
mod sheets;
pub use protection::SheetPermission;
mod size;
mod slicers;
pub use slicers::{SLICER_MESSAGE, TIMELINE_MESSAGE};
mod sort_filter;
mod tables;
mod threads;
mod totals;
mod views;
mod what_if;
pub use what_if::{Forecast, GoalSolution};

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use chrono::NaiveDateTime;

use crate::clock::{CalcClock, CivilDate, MonotonicDeadline, SystemClock};
use crate::drawing_shift;
use crate::error::{JadawelError, Result};
use crate::filter::{KnownRules, Pass};
use crate::formula::{
    can_give_block, recalculate_workbook_with_clock, recalculate_workbook_with_date_and_clock,
    spill, CellCoord, EvalLimits, OldResult, RecalcReport,
};
use crate::keep::Step;
use crate::model::{
    new_reference_state, Cell, CellError, CellStyle, CellValue, Color, DrawingChange, FillStyle,
    FreezePanes, HorizontalAlign, MergedRange, Sheet, SourceFormat, Spill, VerticalAlign, Workbook,
    MAX_CELL_TEXT_CHARS, MAX_EXCEL_COLS, MAX_EXCEL_ROWS, MAX_FONT_SIZE_PT, MAX_INDENT,
    MIN_CELL_SIZE_PX, MIN_FONT_SIZE_PT,
};
use crate::parser::parse_bytes;
use crate::rules::SheetRules;
use crate::security::SecurityLimits;
use crate::table::{
    column_text, unique_column_name_against, validate_table_name, OpaqueTablePart, Table,
    TableAutoFilter, TableColumn, TableCreateOptions, TableOptionsPatch, MAX_TABLE_NAME_CHARS,
};
use crate::table_xml::{
    remap_autofilter_xml, shift_autofilter_nested_sort, shift_sort_state_xml, FilterColOp,
    ShiftAxis, StructuredRefRewrite,
};
use crate::validation::SheetEntries;
use crate::xml_text::to_column;

pub use advanced_filter::{CRITERIA_MESSAGE, LIST_MESSAGE, TARGET_MESSAGE};
pub use auto_sum::{
    auto_sum, AutoSum, DATES_MESSAGE, HAS_TOTALS_MESSAGE, HIDDEN_TOTALS_MESSAGE, IN_TABLE_MESSAGE,
    NO_NUMBERS_MESSAGE, PARTLY_TABLE_MESSAGE, TOO_MANY_TOTALS_MESSAGE, TOTAL_SPACE_MESSAGE,
};
pub use cell_change::UNDO_WARNING;
use copy_rules::{CopiedRules, Landing};
pub(crate) use cut::{holds, map_references, same_name, Move, Moved};
pub use cut::{MOVE_FILTER_MESSAGE, MOVE_HEADER_MESSAGE, MOVE_SPACE_MESSAGE};
use entries::CopiedEntries;
pub use entries::{EntryTrial, MAX_MISFITS};
pub use format::{
    font_size, number_format_is_valid, shown_borders, BorderPatch, CELL_FORMATS_MESSAGE,
    NUMBER_FORMAT_MESSAGE,
};
pub use inputs::{
    CellInput, INPUT_HEADER_MESSAGE, INPUT_HISTORY_MESSAGE, INPUT_SPILL_MESSAGE,
    INPUT_TWICE_MESSAGE,
};
pub use paint::{
    CellLook, PaintReport, PAINT_SIZE_MESSAGE, PAINT_SPACE_MESSAGE, PAINT_WHOLE_MESSAGE,
};
pub use paste::{
    PasteMode, PasteOperation, PasteOptions, PasteReport, ARRAY_IN_TABLE_MESSAGE,
    PASTE_ARRAY_FILTER_MESSAGE, PASTE_CELL_FORMATS_MESSAGE, PASTE_FILTER_MESSAGE,
    PASTE_MERGE_MESSAGE, PASTE_NUMBER_FORMATS_MESSAGE, PASTE_SPACE_MESSAGE,
};
use sheet_ranges::{Ends, SheetChange};

pub use crate::filter::CONDITION_LENGTH_MESSAGE;
pub use replace::{ReplaceIn, ReplaceReport, TextPlace};
pub use rules::{read_rule_areas, rule_areas_text};
pub use sheets::HIDE_LAST_SHEET_MESSAGE;
pub use size::{HIDE_ALL_MESSAGE, MAX_COL_WIDTH_PX, MAX_ROW_HEIGHT_PX};
pub use sort_filter::{
    SortLevel, SortOn, SortOptions, FILTER_KEPT_MESSAGE, FILTER_NUMBERS_MESSAGE,
    FILTER_TIME_MESSAGE, SORT_RULES_MESSAGE,
};
pub use tables::{TableSetup, SHEET_END_MESSAGE, TABLE_ROOM_MESSAGE, TABLE_ROWS_MESSAGE};
pub use views::{
    AppliedView, SHEET_VIEW_KEPT_MESSAGE, SHEET_VIEW_TABLE_MESSAGE, VIEW_NAME_MESSAGE,
    VIEW_SIZE_MESSAGE,
};

/// Shown when merged cells make a fill impossible. Same wording as Excel.
pub const MERGE_SIZE_MESSAGE: &str = "To do this, all the merged cells need to be the same size.";
/// Shown when a table range would overlap an existing table.
pub const TABLE_OVERLAP_MESSAGE: &str = "Table range cannot overlap an existing table.";
/// Shown when a table range would contain merged cells.
pub const TABLE_MERGE_MESSAGE: &str = "Tables cannot contain merged cells.";
/// Shown when an edit would overwrite pivot results.
pub const PIVOT_MESSAGE: &str =
    "These cells belong to a pivot table. Edit the source data and refresh the table in Excel.";
/// Shown when attempting to merge cells inside a table.
pub const MERGE_IN_TABLE_MESSAGE: &str = "Cannot merge cells inside a table.";
/// Prefix shown when a structural edit would collide with a preserved unreadable or overlapping table.
pub const OPAQUE_TABLE_COLLISION_PREFIX: &str =
    "Cannot modify this sheet because it contains an unreadable or overlapping table";
/// Shown when an edit would change some of the cells of an array formula.
const PART_OF_ARRAY_MESSAGE: &str =
    "Cannot change part of an array formula. Select the entire array.";
/// Maximum tables permitted per sheet during editing.
pub const MAX_TABLES_PER_SHEET: usize = 4_096;
/// Maximum columns permitted in a single table during editing.
pub const MAX_TABLE_COLUMNS: usize = 4_096;

/// Maximum undo/redo snapshots retained per session.
pub const MAX_UNDO_STEPS: usize = 128;
/// Maximum cumulative memory retained across undo + redo history (16 MiB).
pub const MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;
/// Maximum cells of a pivot table, a text query or a what-if table. How large a workbook may
/// become depends on the limits that it was opened with.
pub const MAX_EDIT_WORKBOOK_CELLS: usize = 500_000;
/// Maximum sheets permitted in an edited workbook.
pub const MAX_SHEETS: usize = 256;
/// Maximum cells modified in a single range operation.
pub const MAX_RANGE_EDIT_CELLS: usize = 250_000;

/// Direction of a batched range fill operation (`Ctrl+D` / `Ctrl+R`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillDirection {
    /// Fill each column down from its top cell (or single selected row from the row above).
    Down,
    /// Fill each row right from its left cell (or single selected column from the column left).
    Right,
}

/// Partial style update applied to a cell or range via [`EditSession::set_range_style`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StylePatch {
    pub unlocked: Option<bool>,
    pub hidden_formula: Option<bool>,
    pub named: Option<Arc<CellStyle>>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strikethrough: Option<bool>,
    pub font_family: Option<Arc<str>>,
    pub font_size_pt: Option<f32>,
    pub text_color: Option<Option<Color>>,
    pub fill_color: Option<Option<Color>>,
    pub horizontal_align: Option<HorizontalAlign>,
    pub vertical_align: Option<VerticalAlign>,
    pub indent: Option<u8>,
    pub wrap_text: Option<bool>,
    pub text_rotation: Option<i16>,
    pub shrink_to_fit: Option<bool>,
    pub reading_order: Option<u8>,
    pub num_fmt_id: Option<u32>,
    pub num_fmt_code: Option<Option<Arc<str>>>,
}

impl StylePatch {
    pub fn apply_to(&self, style: &mut CellStyle) {
        if let Some(template) = &self.named {
            crate::styles::apply(style, template);
        }
        if let Some(v) = self.unlocked {
            style.unlocked = v;
        }
        if let Some(v) = self.hidden_formula {
            style.hidden_formula = v;
        }
        if let Some(b) = self.bold {
            style.font.bold = b;
        }
        if let Some(i) = self.italic {
            style.font.italic = i;
        }
        if let Some(u) = self.underline {
            style.font.underline = u;
            if !u {
                style.font.effects.underline = Default::default();
            }
        }
        if let Some(s) = self.strikethrough {
            style.font.strikethrough = s;
        }
        if let Some(ref fam) = self.font_family {
            style.font.family = Arc::clone(fam);
            style.font.effects.scheme = None;
            style.font.effects.charset = None;
            style.font.effects.family_class = None;
        }
        if let Some(sz) = self.font_size_pt {
            if sz.is_finite() {
                style.font.size_pt = sz.clamp(MIN_FONT_SIZE_PT, MAX_FONT_SIZE_PT);
            }
        }
        if let Some(c) = self.text_color {
            style.theme_ink = None;
            style.font.color = c;
            style.font.theme_text = false;
        }
        if let Some(bg) = self.fill_color {
            style.theme_fill = None;
            style.fill = FillStyle {
                background: bg,
                ..FillStyle::default()
            };
        }
        if let Some(h) = self.horizontal_align {
            style.alignment.horizontal = h;
        }
        if let Some(v) = self.vertical_align {
            style.alignment.vertical = v;
        }
        if let Some(indent) = self.indent {
            style.alignment.indent = indent.min(MAX_INDENT);
        }
        if let Some(w) = self.wrap_text {
            style.alignment.wrap_text = w;
        }
        if let Some(angle) = self.text_rotation {
            style.alignment.text_rotation = if angle == 255 {
                angle
            } else {
                angle.clamp(-90, 90)
            };
        }
        if let Some(shrink) = self.shrink_to_fit {
            style.alignment.shrink_to_fit = shrink;
        }
        if let Some(ro) = self.reading_order {
            style.alignment.reading_order = ro.min(2);
        }
        if let Some(id) = self.num_fmt_id {
            style.num_fmt_id = id;
        }
        if let Some(ref code) = self.num_fmt_code {
            style.num_fmt_code = code.clone();
        }
        if self.num_fmt_id.is_some() || self.num_fmt_code.is_some() {
            // An explicit non-General format already behaves like an imported one.
            let general = style
                .num_fmt_code
                .as_deref()
                .map_or(style.num_fmt_id == 0, |code| {
                    code.eq_ignore_ascii_case("General")
                });
            style.format_source = if general {
                crate::model::FormatSource::ChosenGeneral
            } else {
                crate::model::FormatSource::Original
            };
        }
    }
}

#[derive(Debug, Clone)]
enum UndoState {
    AppendPivot(Option<Box<Sheet>>),
    Full(Box<Workbook>),
    Rows(Box<sort_filter::RowChange>),
    Cells(Box<cell_change::CellChange>),
}

impl UndoState {
    /// The workbook that a step keeps, with its cells or without them.
    fn book(&self) -> Option<&Workbook> {
        match self {
            Self::Full(wb) => Some(wb.as_ref()),
            Self::Cells(change) => Some(&change.shell),
            Self::Rows(_) | Self::AppendPivot(_) => None,
        }
    }
}

#[derive(Debug, Clone)]
struct UndoEntry {
    state: UndoState,
    recalc: RecalcReport,
    revision: u64,
    approx_bytes: usize,
}

#[cfg(test)]
thread_local! {
    /// How often a test had its workbooks worked out.
    static CALCULATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Cloning the workbook for recovery belongs on the writer thread. Keep the
/// handle private so every edit, including undo, detaches a live snapshot.
#[derive(Debug)]
struct CurrentBook(Arc<Workbook>);

impl std::ops::Deref for CurrentBook {
    type Target = Workbook;
    fn deref(&self) -> &Workbook {
        &self.0
    }
}
impl std::ops::DerefMut for CurrentBook {
    fn deref_mut(&mut self) -> &mut Workbook {
        Arc::make_mut(&mut self.0)
    }
}

/// Interactive spreadsheet editing session wrapping a [`Workbook`] with live recalculation
/// and bounded undo/redo history.
pub struct EditSession {
    force_calculation: bool,
    wb: CurrentBook,
    eval_limits: EvalLimits,
    /// Somebody chose them, so they do not follow those of the workbook.
    custom_eval_limits: bool,
    eval_time: Option<NaiveDateTime>,
    civil_date: Option<CivilDate>,
    // Numeric input normally normalizes digits. Remember only the position and
    // revision so a subsequent series can inherit the script, never the input.
    indic_seed: Option<(u64, CellCoord)>,
    clock: Arc<dyn CalcClock>,
    recalc: RecalcReport,
    revision: u64,
    next_revision: u64,
    saved_revision: u64,
    undo_stack: VecDeque<UndoEntry>,
    redo_stack: VecDeque<UndoEntry>,
    history_bytes: usize,
    measurer: Option<Arc<dyn crate::text::TextMeasurer>>,
    /// The formatting rules that were shown last, with the state and sheet they are for.
    shown_rules: Option<(u64, usize, Option<Arc<SheetRules>>)>,
    /// Those that filters by color look at.
    filter_rules: KnownRules,
    /// The same for the rules that say what may be typed.
    shown_entries: Option<(u64, usize, Arc<SheetEntries>)>,
    /// The same edit is under way for several areas, which is one undo step.
    in_step: bool,
    trial: bool,
    pending_range: Option<Box<cell_change::Pending>>,
    /// A host wants to know what the edits change.
    watch: Option<commits::Watch>,
    /// A host refuses edits for now.
    held: bool,
}

impl std::fmt::Debug for EditSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditSession")
            .field("wb", &self.wb)
            .field("eval_limits", &self.eval_limits)
            .field("eval_time", &self.eval_time)
            .field("civil_date", &self.civil_date)
            .field("recalc", &self.recalc)
            .field("revision", &self.revision)
            .field("saved_revision", &self.saved_revision)
            .field("undo_len", &self.undo_stack.len())
            .field("redo_len", &self.redo_stack.len())
            .finish()
    }
}

impl EditSession {
    /// Create a fresh blank workbook with one sheet (`"ورقة 1"` for RTL, `"Sheet1"` for LTR).
    pub fn new_blank(rtl: bool) -> Self {
        let mut wb = Workbook::new(
            if rtl { "مصنف جديد" } else { "Untitled" },
            SourceFormat::Xlsx,
        );
        let mut sheet = Sheet::new(if rtl { "ورقة 1" } else { "Sheet1" });
        sheet.right_to_left = rtl;
        wb.sheets.push(sheet);
        Self::from_workbook(wb)
    }

    /// Parse spreadsheet bytes into an editable session.
    pub fn open(bytes: &[u8], filename: Option<&str>, limits: &SecurityLimits) -> Result<Self> {
        let wb = parse_bytes(bytes, filename, limits)?;
        Ok(Self::from_workbook(wb))
    }

    /// The same as [`Self::from_workbook`], with these limits for how large the workbook may
    /// become. None of them is above [`SecurityLimits::desktop`] here, and smaller ones stay
    /// as they are.
    pub fn from_workbook_with_limits(wb: Workbook, limits: &SecurityLimits) -> Self {
        let mut session = Self::from_workbook(wb);
        session.set_workbook_limits(limits);
        session
    }

    /// See [`Self::from_workbook_with_limits`].
    pub fn set_workbook_limits(&mut self, limits: &SecurityLimits) {
        self.wb.limits = Arc::new(limits.for_editing());
        if !self.custom_eval_limits {
            self.eval_limits = EvalLimits::for_security_limits(&self.wb.limits);
        }
    }

    /// Wrap an already-loaded [`Workbook`] in an editing session. The limits that it was
    /// opened with also say how large it may become.
    pub fn from_workbook(wb: Workbook) -> Self {
        let recalc = RecalcReport {
            // Those that were out of date when the file was saved.
            old_results: wb.old_results.clone(),
            ..Default::default()
        };
        Self {
            eval_limits: EvalLimits::for_security_limits(&wb.limits),
            custom_eval_limits: false,
            wb: CurrentBook(Arc::new(wb)),
            force_calculation: false,
            eval_time: None,
            civil_date: None,
            indic_seed: None,
            clock: Arc::new(SystemClock),
            recalc,
            revision: 0,
            next_revision: 1,
            saved_revision: 0,
            undo_stack: VecDeque::new(),
            redo_stack: VecDeque::new(),
            history_bytes: 0,
            measurer: None,
            shown_rules: None,
            filter_rules: KnownRules::default(),
            shown_entries: None,
            in_step: false,
            trial: false,
            pending_range: None,
            watch: None,
            held: false,
        }
    }

    /// Configure formula recalculation budgets for this session.
    pub fn set_eval_limits(&mut self, limits: EvalLimits) {
        self.eval_limits = limits;
        self.custom_eval_limits = true;
    }

    /// How many formulas of the workbook had to be read so far. Those that are known from an
    /// earlier edit do not count again.
    pub fn parsed_formulas(&self) -> u64 {
        self.wb.formulas.parsed()
    }

    /// Inject a monotonic and civil-date clock used by every recalculation in this session.
    pub fn set_clock(&mut self, clock: Arc<dyn CalcClock>) {
        self.clock = clock;
    }

    /// Supply a validated civil date for subsequent edits. Clear it to sample the injected clock.
    pub fn set_civil_date(&mut self, date: Option<CivilDate>) {
        self.civil_date = date;
    }

    /// Supply a local timestamp for subsequent edits. Clear it to use the platform clock.
    pub fn set_eval_time(&mut self, now: Option<NaiveDateTime>) {
        self.eval_time = now;
    }

    /// The formatting rules of a sheet for the workbook as it is now, if it has any.
    pub fn rules(&mut self, sheet: usize) -> Option<Arc<SheetRules>> {
        if let Some((revision, index, rules)) = &self.shown_rules {
            if (*revision, *index) == (self.revision, sheet) {
                return rules.clone();
            }
        }
        let now = self.now();
        let before = self.shown_rules.take().and_then(|(_, _, rules)| rules);
        let rules = SheetRules::for_sheet(&self.wb, sheet, now, before.as_deref());
        self.shown_rules = Some((self.revision, sheet, rules.clone()));
        rules
    }

    /// The day and the time for rules and filters that depend on them.
    fn now(&self) -> Option<NaiveDateTime> {
        match (self.civil_date, self.eval_time) {
            (Some(date), _) => date.to_naive_datetime(),
            (None, Some(now)) => Some(now),
            (None, None) => self.clock.local_datetime().ok(),
        }
    }

    /// A look at the rows of filters that takes about this long at most.
    fn filter_pass(&self, time: std::time::Duration) -> Pass {
        Pass::new(self.now(), &self.filter_rules, time)
    }

    /// Take down what the formulas read before an edit changes it.
    fn note_inputs(&mut self) {
        let old = &self.recalc.old_results;
        crate::formula::note_inputs(&mut self.wb, |at| old.contains_key(&at));
    }

    /// Refresh only from a workbook the caller explicitly supplied.
    pub fn update_link(&mut self, index: usize, source: &Workbook) -> Result<()> {
        self.ensure_not_held()?;
        let link = self
            .wb
            .links
            .get(index)
            .and_then(|link| link.updated(source))
            .ok_or_else(|| {
                JadawelError::MalformedContent("Cannot update this workbook link".into())
            })?;
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            wb.links[index] = link.into()
        })?;
        tracing::info!(index, "updated workbook link");
        Ok(())
    }

    pub fn set_calculation(&mut self, options: crate::calculation::Calculation) -> Result<()> {
        self.ensure_editable()?;
        if options.count == 0 || !options.delta.is_finite() || options.delta < 0. {
            return Err(JadawelError::MalformedContent(
                "Invalid iteration limits".into(),
            ));
        }
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| wb.calculation = options)?;
        Ok(())
    }

    /// Evaluate this sheet against the last saved values of the other sheets.
    pub fn calculate_sheet(&mut self, index: usize) -> Result<()> {
        self.ensure_not_held()?;
        if index >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent("Missing sheet".into()));
        }
        let mut view = self.wb.clone();
        for (s, sheet) in view.sheets.iter_mut().enumerate() {
            if s != index {
                for (_, cell) in sheet.cells.busy_mut() {
                    cell.formula = None;
                }
            }
        }
        std::mem::swap(&mut *self.wb, &mut view);
        self.force_calculation = true;
        let result = self.calculate_now(None);
        self.force_calculation = false;
        std::mem::swap(&mut *self.wb, &mut view);
        let mut report = result?;
        let old = Arc::make_mut(&mut report.old_results);
        old.retain(|at, _| at.0 == index);
        old.extend(
            self.wb
                .old_results
                .iter()
                .filter(|(at, _)| at.0 != index)
                .map(|(at, v)| (*at, v.clone())),
        );
        self.push_undo_checkpoint();
        self.wb.old_results = report.old_results.clone();
        self.wb.sheets[index] = view.sheets.swap_remove(index);
        self.wb.circular_path = view.circular_path;
        self.wb.needs_calculation =
            report.timed_out
                || (self.wb.needs_calculation
                    && self.wb.sheets.iter().enumerate().any(|(i, s)| {
                        i != index && s.cells.busy().any(|(_, c)| c.formula.is_some())
                    }));
        self.recalc = report;
        Ok(())
    }

    fn deferred(&self) -> bool {
        !self.force_calculation && self.wb.calculation.mode == crate::calculation::Mode::Manual
    }

    fn recalculate(&mut self) -> Result<RecalcReport> {
        self.recalculate_with_restored_rows(None)
    }

    fn recalculate_with_restored_rows(&mut self, restored: Option<usize>) -> Result<RecalcReport> {
        if self.deferred() {
            self.wb.needs_calculation = true;
            self.wb.circular_path.clear();
            return Ok(RecalcReport {
                old_results: self.wb.old_results.clone(),
                ..Default::default()
            });
        }
        self.calculate_now(restored)
    }
    fn calculate_now(&mut self, restored: Option<usize>) -> Result<RecalcReport> {
        // F9 and explicit analyses also refresh tables in automatic-except-tables mode.
        let mode = self.wb.calculation.mode;
        if self.force_calculation && mode == crate::calculation::Mode::AutoNoTable {
            self.wb.calculation.mode = crate::calculation::Mode::Automatic;
        }
        let result = self.calculate_filtered(restored);
        self.wb.calculation.mode = mode;
        result
    }

    fn calculate_filtered(&mut self, restored: Option<usize>) -> Result<RecalcReport> {
        let report = self.calculate_values()?;
        // Filter keys can depend on cells anywhere in the workbook. Check the
        // evaluated results, then refresh visibility-dependent subtotals once.
        use crate::filter::{visibility, Visibility};
        let mut before = Vec::new();
        let mut pass = self.filter_pass(Pass::AFTER_EDIT);
        for index in 0..self.wb.sheets.len() {
            let sheet = &self.wb.sheets[index];
            // Row undo/redo restored the exact saved visibility on this sheet.
            // Recompute SUBTOTAL with those rows, even if Reapply would show
            // some of them. Keys on other sheets can still depend on this edit.
            if restored == Some(index) || sheet.filter_hidden_rows.is_empty() {
                continue;
            }
            let next = visibility(&self.wb, sheet, Visibility::Recalculated, &mut pass);
            if next.changed(sheet) {
                before.push((
                    index,
                    visibility(&self.wb, sheet, Visibility::Restore, &mut pass),
                ));
                next.apply(&mut self.wb.sheets[index]);
            }
        }
        if before.is_empty() {
            return Ok(report);
        }
        let result = self.calculate_values();
        if result.is_err() {
            for (index, visibility) in before {
                visibility.apply(&mut self.wb.sheets[index]);
            }
        }
        result
    }

    fn calculate_values(&mut self) -> Result<RecalcReport> {
        #[cfg(test)]
        CALCULATIONS.with(|count| count.set(count.get() + 1));
        if let Some((revision, ..)) = &mut self.shown_rules {
            // The values may change without a new state.
            *revision = u64::MAX;
        }
        if let Some(date) = self.civil_date {
            recalculate_workbook_with_date_and_clock(
                &mut self.wb,
                &self.eval_limits,
                Some(date),
                self.clock.as_ref(),
            )
        } else if let Some(now) = self.eval_time {
            let date = CivilDate::from_naive_date(now.date());
            // Preserve sub-day precision when an explicit NaiveDateTime was configured.
            if now == date.to_naive_datetime().unwrap_or(now) {
                recalculate_workbook_with_date_and_clock(
                    &mut self.wb,
                    &self.eval_limits,
                    Some(date),
                    self.clock.as_ref(),
                )
            } else {
                crate::formula::recalculate_workbook_at(&mut self.wb, &self.eval_limits, Some(now))
            }
        } else {
            recalculate_workbook_with_clock(&mut self.wb, &self.eval_limits, self.clock.as_ref())
        }
    }

    /// Explicitly recalculate the workbook using an optional journaled [`CivilDate`],
    /// recording an undo checkpoint atomically.
    pub fn recalculate_with_date(&mut self, date: Option<CivilDate>) -> Result<RecalcReport> {
        self.ensure_not_held()?;
        let prev_date = self.civil_date;
        self.civil_date = date;
        self.force_calculation = true;
        let res = self.run_recalc_transaction(ArrayBudgetProjection::None, |_| {});
        self.force_calculation = false;
        self.civil_date = prev_date;
        res
    }

    /// Recalculate the workbook using an optional journaled [`CivilDate`] without
    /// pushing an undo checkpoint or clearing the redo stack (e.g. after undo/redo).
    pub fn recalculate_in_place_with_date(
        &mut self,
        date: Option<CivilDate>,
    ) -> Result<RecalcReport> {
        self.ensure_not_held()?;
        let prev_date = self.civil_date;
        self.civil_date = date;
        self.note_inputs();
        let res = self.calculate_now(None);
        self.civil_date = prev_date;
        match res {
            Ok(report) => {
                self.recalc = report.clone();
                Ok(report)
            }
            Err(e) => Err(e),
        }
    }

    /// Set a cell's raw input and recalculate using the explicit journaled [`CivilDate`].
    pub fn set_cell_input_on(
        &mut self,
        sheet_idx: usize,
        row: u32,
        col: u32,
        raw: &str,
        date: CivilDate,
    ) -> Result<RecalcReport> {
        let prev_date = self.civil_date;
        self.civil_date = Some(date);
        let res = self.set_cell_input(sheet_idx, row, col, raw);
        self.civil_date = prev_date;
        res
    }

    /// Fill a rectangular range down or right using an explicit journaled [`CivilDate`],
    /// recalculating once and recording a single atomic undo step.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_range_on(
        &mut self,
        sheet_idx: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
        direction: FillDirection,
        date: CivilDate,
    ) -> Result<RecalcReport> {
        let prev_date = self.civil_date;
        self.civil_date = Some(date);
        let res = self.fill_range(sheet_idx, r1, c1, r2, c2, direction);
        self.civil_date = prev_date;
        res
    }

    /// Whether an edit is possible: the workbook is complete, and no host holds its edits.
    pub fn ensure_editable(&self) -> Result<()> {
        self.ensure_complete()?;
        self.ensure_not_held()
    }

    /// Fail while a host holds the edits. A workbook that is not complete can still be
    /// calculated, so this is all that stands in the way of that.
    fn ensure_not_held(&self) -> Result<()> {
        if self.held {
            return Err(JadawelError::SecurityLimit(HELD_MESSAGE.to_string()));
        }
        Ok(())
    }

    /// Fail closed if the workbook or any sheet was truncated during bounded loading or exceeds
    /// the session cell budget.
    pub fn ensure_complete(&self) -> Result<()> {
        if !self.wb.truncation_warnings.is_empty() || self.wb.sheets.iter().any(|s| s.truncated) {
            return Err(JadawelError::SecurityLimit(
                "cannot edit a truncated workbook (saving would lose omitted data)".to_string(),
            ));
        }
        if self.total_cells() > self.wb.max_cells() {
            return Err(JadawelError::SecurityLimit(
                "workbook exceeds session cell budget".to_string(),
            ));
        }
        Ok(())
    }

    pub(crate) fn append_chart(&mut self, index: usize, chart: crate::model::ChartModel) {
        self.push_undo_checkpoint();
        self.wb.sheets[index].charts.push(chart);
    }

    /// Change something on a sheet that no formula depends on, as one step.
    pub(crate) fn replace_sheet(
        &mut self,
        index: usize,
        change: impl FnOnce(&mut crate::model::Sheet),
    ) {
        self.push_undo_checkpoint();
        change(&mut self.wb.sheets[index]);
    }

    pub(crate) fn edit_styles(&mut self) -> Result<&mut Workbook> {
        self.ensure_editable()?;
        self.push_undo_checkpoint();
        Ok(&mut self.wb)
    }
    /// A constant-time, immutable view of this revision for background readers.
    pub fn snapshot(&self) -> Arc<Workbook> {
        Arc::clone(&self.wb.0)
    }

    pub fn workbook(&self) -> &Workbook {
        &self.wb
    }

    /// How numbers and dates are typed on this computer.
    pub fn set_region(&mut self, region: crate::typing::Region) {
        self.wb.region = region;
    }

    /// Most recent recalculation for this revision, including sheet operations.
    /// Style and view edits inherit it. Opening a workbook is cache-first.
    pub fn recalc_report(&self) -> &RecalcReport {
        &self.recalc
    }

    /// Why the result in a cell may be out of date, if it may be, and the cell with the
    /// formula. That is another one if the formula fills more cells.
    pub fn old_result(&self, sheet: usize, row: u32, col: u32) -> Option<(CellCoord, &OldResult)> {
        let old = &self.recalc.old_results;
        if old.is_empty() {
            return None;
        }
        let find = |at: CellCoord| old.get(&at).map(|why| (at, why));
        find((sheet, row, col)).or_else(|| {
            let area = self.wb.sheets.get(sheet)?.filled_by(row, col)?;
            find((sheet, area.start_row, area.start_col))
        })
    }

    /// Changes when cells or sheets that formulas refer to move, are renamed or go away
    /// (first), or tables and their columns do (second). A formula that was copied
    /// before that no longer fits.
    pub fn reference_state(&self) -> (u64, u64) {
        self.wb.references
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    pub fn mark_saved(&mut self) {
        self.saved_revision = self.revision;
    }

    /// This is unsaved work from the start, such as a recovered copy. No undo makes it saved.
    pub fn mark_unsaved(&mut self) {
        self.saved_revision = u64::MAX;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Undo the most recent editing mutation.
    pub fn undo(&mut self) -> bool {
        self.step_history(false)
    }
    pub fn redo(&mut self) -> bool {
        self.step_history(true)
    }

    /// Put the state of a step in place, and keep the one that was there. Twice is nothing.
    fn swap_state(&mut self, state: &mut UndoState) {
        match state {
            UndoState::AppendPivot(sheet) => {
                if let Some(out) = sheet.take() {
                    self.wb.sheets.push(*out);
                } else {
                    *sheet = self.wb.sheets.pop().map(Box::new);
                }
            }
            UndoState::Full(wb) => {
                // How large the workbook may become is no part of an edit.
                let limits = self.wb.limits.clone();
                std::mem::swap(&mut *self.wb, wb);
                self.wb.limits = limits;
            }
            UndoState::Rows(change) => change.swap(&mut self.wb),
            UndoState::Cells(change) => change.swap(&mut self.wb),
        }
    }

    fn step_history(&mut self, redo: bool) -> bool {
        if self.held {
            return false;
        }
        let Some(mut entry) = (if redo {
            self.redo_stack.pop_back()
        } else {
            self.undo_stack.pop_back()
        }) else {
            return false;
        };
        self.history_bytes = self.history_bytes.saturating_sub(entry.approx_bytes);
        self.swap_state(&mut entry.state);
        // The workbook may have had more cells than it may have now. Look before anything is
        // worked out, which also changes what is out of date.
        let is_possible = self.total_cells() <= self.wb.max_cells()
            && match &entry.state {
                UndoState::Rows(change) => {
                    self.recalculate_with_restored_rows(Some(change.index))
                        .is_ok()
                        && self.total_cells() <= self.wb.max_cells()
                }
                _ => true,
            };
        if !is_possible {
            tracing::debug!(
                redo,
                cells = self.total_cells(),
                most = self.wb.max_cells(),
                "a step of the history is not possible now"
            );
            self.swap_state(&mut entry.state);
            self.wb.pack_cells();
            self.history_bytes += entry.approx_bytes;
            if redo {
                self.redo_stack.push_back(entry)
            } else {
                self.undo_stack.push_back(entry)
            }
            return false;
        }
        match &entry.state {
            UndoState::AppendPivot(_) => {}
            UndoState::Full(wb) => entry.approx_bytes = approx_workbook_bytes(wb),
            UndoState::Rows(change) => entry.approx_bytes = change.size(),
            UndoState::Cells(change) => entry.approx_bytes = change.size(),
        }
        // Restore the exact visibility snapshot, including filters that have
        // not been reapplied since a visible cell was edited.
        for i in 0..self.wb.sheets.len() {
            crate::filter::visibility(
                &self.wb,
                &self.wb.sheets[i],
                crate::filter::Visibility::Restore,
                &mut Pass::default(),
            )
            .apply(&mut self.wb.sheets[i]);
        }
        std::mem::swap(&mut entry.recalc, &mut self.recalc);
        self.wb.old_results = self.recalc.old_results.clone();
        std::mem::swap(&mut entry.revision, &mut self.revision);
        let target = if redo {
            &mut self.undo_stack
        } else {
            &mut self.redo_stack
        };
        if entry.approx_bytes <= MAX_HISTORY_BYTES {
            self.history_bytes += entry.approx_bytes;
            target.push_back(entry);
        } else {
            for item in target.drain(..) {
                self.history_bytes = self.history_bytes.saturating_sub(item.approx_bytes);
            }
        }
        self.trim_history();
        self.wb.pack_cells();
        true
    }

    fn alloc_revision(&mut self) -> u64 {
        self.next_state(false)
    }

    /// Drawing parts and columns held only by the history, each counted once.
    fn history_shared_bytes(&self) -> usize {
        let steps = self.undo_stack.iter().chain(&self.redo_stack);
        self.retained_parts(steps.filter_map(|entry| entry.state.book()))
    }

    fn retained_parts<'a>(&self, workbooks: impl Iterator<Item = &'a Workbook>) -> usize {
        let mut seen = HashSet::new();
        let mut columns = HashSet::new();
        let mut count = |wb: &Workbook| {
            let sheets = wb.sheets.iter();
            let columns = sheets.map(|s| s.columns.unshared_bytes(&mut columns));
            columns.sum::<usize>() + count_drawing_parts(wb, &mut seen)
        };
        count(&self.wb);
        workbooks.map(count).sum()
    }

    /// Whether the drawings still fit in a file after an edit.
    fn drawings_fit(&mut self) -> bool {
        match std::mem::take(&mut self.wb.drawing_change) {
            DrawingChange::None => true,
            DrawingChange::TooLarge => false,
            DrawingChange::Rewritten => {
                crate::chart_parts::stored_bytes(&self.wb) <= crate::chart_parts::MAX_STORED_BYTES
            }
        }
    }

    fn trim_history(&mut self) {
        while self.undo_stack.len() > MAX_UNDO_STEPS {
            if let Some(ev) = self.undo_stack.pop_front() {
                self.history_bytes = self.history_bytes.saturating_sub(ev.approx_bytes);
            }
        }
        while self.redo_stack.len() > MAX_UNDO_STEPS {
            if let Some(ev) = self.redo_stack.pop_front() {
                self.history_bytes = self.history_bytes.saturating_sub(ev.approx_bytes);
            }
        }
        while self
            .history_bytes
            .saturating_add(self.history_shared_bytes())
            > MAX_HISTORY_BYTES
        {
            if let Some(ev) = self.redo_stack.pop_front() {
                self.history_bytes = self.history_bytes.saturating_sub(ev.approx_bytes);
            } else if let Some(ev) = self.undo_stack.pop_front() {
                self.history_bytes = self.history_bytes.saturating_sub(ev.approx_bytes);
            } else {
                break;
            }
        }
    }

    fn push_undo_checkpoint(&mut self) {
        if self.in_step {
            // The step keeps the workbook from before all of its edits.
            self.revision = self.alloc_revision();
            return;
        }
        for ev in self.redo_stack.drain(..) {
            self.history_bytes = self.history_bytes.saturating_sub(ev.approx_bytes);
        }
        let cur_bytes = approx_workbook_bytes(&self.wb);
        if cur_bytes <= MAX_HISTORY_BYTES {
            self.history_bytes = self.history_bytes.saturating_add(cur_bytes);
            self.undo_stack.push_back(UndoEntry {
                state: UndoState::Full(Box::new(self.wb.clone())),
                recalc: self.recalc.clone(),
                revision: self.revision,
                approx_bytes: cur_bytes,
            });
            self.trim_history();
        } else {
            // Establish a hard history barrier so undo never jumps across skipped edits.
            self.undo_stack.clear();
            self.history_bytes = 0;
        }
        self.revision = self.alloc_revision();
    }

    /// Execute a mutating edit + formula recalculation atomically so any recalculation error
    /// (such as array-follower cell-budget exhaustion or an invalid clock reading) leaves
    /// the workbook, revision, and undo/redo history completely unchanged.
    fn run_recalc_transaction<F>(
        &mut self,
        proj: ArrayBudgetProjection,
        mutate: F,
    ) -> Result<RecalcReport>
    where
        F: FnOnce(&mut Workbook),
    {
        let keeps_cells = match proj {
            ArrayBudgetProjection::FillRange { .. } | ArrayBudgetProjection::ClearRange { .. } => {
                true
            }
            ArrayBudgetProjection::SetCell { .. } => self.trial,
            _ => false,
        };
        if keeps_cells {
            return self.edit_cells(proj, mutate);
        }
        self.run_checked_transaction(proj, mutate, |_, _, _| Ok(()))
    }

    /// The same, and `check` can still refuse the edit when everything is worked out. It gets
    /// the workbook from before.
    fn run_checked_transaction(
        &mut self,
        proj: ArrayBudgetProjection,
        mutate: impl FnOnce(&mut Workbook),
        check: impl FnOnce(&Self, &Workbook, &RecalcReport) -> Result<()>,
    ) -> Result<RecalcReport> {
        let types_in_cells = matches!(proj, ArrayBudgetProjection::SetCell { .. });
        self.note_inputs();
        if approx_workbook_bytes(&self.wb) > MAX_HISTORY_BYTES {
            // Say no to a formula that fills too many cells before anything is worked out.
            preflight_projected_array_budget(
                &self.wb,
                &self.eval_limits,
                self.clock.as_ref(),
                proj,
            )?;
        }
        let totals = totals::Totals::of(&self.wb);
        // The copy shares all cells but those of the pages that this edit changes.
        let before = self.wb.clone();
        // An edit sees what somebody typed, and no results in cells of their own.
        if !self.deferred() {
            spill::retract(&mut self.wb);
        }
        mutate(&mut self.wb);
        totals.follow(&mut self.wb);
        let result = if self.drawings_fit() {
            self.recalculate()
        } else {
            Err(drawings_too_large())
        };
        let report = match result {
            Ok(report) if self.total_cells() <= self.wb.max_cells() => report,
            Ok(_) => {
                *self.wb = before;
                return Err(JadawelError::SecurityLimit(
                    "recalculation exceeded session cell budget".to_string(),
                ));
            }
            Err(error) => {
                *self.wb = before;
                return Err(error);
            }
        };
        if let Err(error) = check(self, &before, &report) {
            *self.wb = before;
            return Err(error);
        }
        let recalc = std::mem::replace(&mut self.recalc, report.clone());
        self.remember(before, recalc, self.revision);
        self.revision = self.next_state(types_in_cells);
        Ok(report)
    }

    /// Make a finished edit one undo step that leads back to `before`. Without room for that
    /// there is no history from here on, because undo must not jump over an edit.
    fn remember(&mut self, before: Workbook, recalc: RecalcReport, revision: u64) {
        for entry in self.redo_stack.drain(..) {
            self.history_bytes = self.history_bytes.saturating_sub(entry.approx_bytes);
        }
        let Some((state, approx_bytes)) = self.way_back(before) else {
            tracing::debug!(
                cells = self.total_cells(),
                steps = self.undo_stack.len(),
                most_bytes = MAX_HISTORY_BYTES,
                "an edit is too large for the history"
            );
            self.undo_stack.clear();
            self.history_bytes = 0;
            self.wb.pack_cells();
            return;
        };
        self.history_bytes = self.history_bytes.saturating_add(approx_bytes);
        self.undo_stack.push_back(UndoEntry {
            state,
            recalc,
            revision,
            approx_bytes,
        });
        self.trim_history();
        self.wb.pack_cells();
    }

    /// What the history keeps of the workbook before an edit, and its size: all of a small
    /// one, and only the cells that are different of a large one.
    fn way_back(&self, before: Workbook) -> Option<(UndoState, usize)> {
        let size = approx_workbook_bytes(&before);
        if size <= MAX_HISTORY_BYTES {
            return Some((UndoState::Full(Box::new(before)), size));
        }
        if before.sheets.len() != self.wb.sheets.len() {
            return None;
        }
        let change = cell_change::CellChange::within(before, &self.wb, MAX_HISTORY_BYTES)?;
        let size = change.size();
        let parts = self.retained_parts(std::iter::once(&change.shell));
        let fits = size.saturating_add(parts) <= MAX_HISTORY_BYTES;
        fits.then(|| (UndoState::Cells(Box::new(change)), size))
    }

    /// The mark of a formula that fills more than its own cell at `at`.
    fn spill_of(&self, at: CellCoord, formula: Option<&str>) -> Option<Arc<Spill>> {
        let spills = formula.is_some_and(|formula| can_give_block(&self.wb, at, formula));
        spills.then(Arc::default)
    }

    fn total_cells(&self) -> usize {
        self.wb
            .sheets
            .iter()
            .map(|s| s.cells.len())
            .fold(0usize, usize::saturating_add)
    }

    fn check_structure(&self) -> Result<()> {
        if self.wb.structure_locked {
            return Err(JadawelError::MalformedContent(
                "The workbook structure is protected.".into(),
            ));
        }
        Ok(())
    }

    fn check_coords(&self, sheet_idx: usize, row: u32, col: u32) -> Result<()> {
        if sheet_idx >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            ));
        }
        if row >= MAX_EXCEL_ROWS || col >= MAX_EXCEL_COLS {
            return Err(JadawelError::MalformedContent(
                "cell coordinates exceed Excel grid bounds".to_string(),
            ));
        }
        Ok(())
    }

    fn check_pivot(&self, sheet: &Sheet, area: MergedRange) -> Result<()> {
        check_pivot(&self.wb, sheet, area)
    }

    fn check_unlocked(&self, sheet: &Sheet, area: MergedRange) -> Result<()> {
        check_unlocked(&self.wb, sheet, area)
    }

    // All content edits, including paste and fill, must pass both checks before mutation.
    // Followers can be absent from the sparse cell map. Check declared arrays
    // before taking a checkpoint, including on the no-history transaction path.
    fn check_content_edit(&self, sheet: usize, target: MergedRange) -> Result<()> {
        self.check_content_edits(sheet, &[target])
    }

    /// All areas together have to hold all of an array, or none of it.
    fn check_content_edits(&self, sheet: usize, targets: &[MergedRange]) -> Result<()> {
        let page = &self.wb.sheets[sheet];
        for area in targets {
            self.check_unlocked(page, *area)?;
        }
        for (_, cell) in page.cells.busy() {
            // Something typed over a spilled result shows `#SPILL!` at its formula.
            let Some(array) = cell.fixed_array().filter(|_| cell.formula.is_some()) else {
                continue;
            };
            let near = targets.iter().filter(|t| ranges_intersect(**t, array));
            let near: Vec<MergedRange> = near.copied().collect();
            if !near.is_empty() && !crate::keep::all_without(&[array], &near).is_empty() {
                return Err(JadawelError::MalformedContent(PART_OF_ARRAY_MESSAGE.into()));
            }
        }
        Ok(())
    }

    /// Change only the link unless a new literal label was requested.
    pub fn set_hyperlink(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        target: Option<&str>,
        label: &str,
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet, row, col)?;
        self.check_content_edit(sheet, MergedRange::clamped(row, col, row, col))?;
        self.check_permission(sheet, SheetPermission::InsertHyperlinks)?;
        let old = self.wb.sheets[sheet].get_cell(row, col);
        let mut display = None;
        let mut link = None;
        if let Some(address) = target {
            check_text_length(address)?;
            check_text_length(label)?;
            let external = Workbook::safe_external_link(address);
            let internal = || {
                is_place(address)
                    && crate::find_places_at(
                        &self.wb,
                        sheet,
                        (row, col),
                        address.trim_start_matches('#'),
                    )
                    .is_ok()
            };
            if !(external || internal()) {
                return Err(JadawelError::MalformedContent("Invalid hyperlink".into()));
            }
            let prior = old.and_then(|c| c.hyperlink.as_ref());
            if !label.is_empty() && prior.and_then(|l| l.display.as_deref()) != Some(label) {
                display = Some(label);
            } else if old.is_none_or(|c| c.value.is_empty() && c.formula.is_none()) {
                display = Some(address);
            }
            link = Some(Arc::new(crate::model::Hyperlink {
                target: address.into(),
                display: (!label.is_empty()).then(|| label.into()),
                tooltip: prior.and_then(|l| l.tooltip.clone()),
                is_external: external,
            }));
        }
        self.as_one_step(|edit| {
            if let Some(text) = display {
                edit.put_input(sheet, row, col, &format!("'{text}"), false)?;
            }
            edit.push_undo_checkpoint();
            if let Some(cell) = edit.wb.sheets[sheet].get_cell_mut(row, col) {
                cell.hyperlink = link;
            }
            Ok(())
        })
    }

    /// An empty override hides a deleted note in an opened Excel package.
    pub fn set_comment(
        &mut self,
        index: usize,
        row: u32,
        col: u32,
        text: Option<&str>,
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(index, row, col)?;
        self.check_content_edit(index, MergedRange::clamped(row, col, row, col))?;
        self.check_permission(index, SheetPermission::Objects)?;
        let text = text.unwrap_or_default();
        check_text_length(text)?;
        if !text.is_empty()
            && self.wb.sheets[index].get_cell(row, col).is_none()
            && self.total_cells() >= self.wb.max_cells()
        {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".into(),
            ));
        }
        let had_replies = self.wb.comment_thread(index, row, col).is_conversation;
        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[index];
        if text.is_empty() && had_replies {
            // The replies go with their comment. A new one does not bring them back.
            sheet.threads.insert((row, col), Arc::default());
        } else if let Some(posts) = sheet.threads.get_mut(&(row, col)) {
            let mut new = posts.to_vec();
            if let Some(first) = new.first_mut().filter(|post| post.text != text) {
                first.set_text(text);
                *posts = new.into();
            }
        }
        if text.is_empty() && sheet.kept.is_none() {
            sheet.comments.remove(&(row, col));
            sheet.note_authors.remove(&(row, col));
        } else {
            sheet.comments.insert((row, col), text.into());
        }
        if !text.is_empty() && sheet.get_cell(row, col).is_none() {
            sheet.set_cell(row, col, Cell::default());
        }
        sheet.has_comments = sheet
            .kept
            .as_ref()
            .is_some_and(|k| !k.comments.text.is_empty())
            || sheet.comments.values().any(|s| !s.is_empty());
        Ok(())
    }

    /// Parse raw user input (`""`, `"=SUM(A1:A5)"`, `"42.5"`, `"TRUE"`, `"#N/A"`, or text),
    /// update cell `(row, col)` on `sheet_idx`, and immediately recalculate dependent formulas.
    pub fn set_cell_input(
        &mut self,
        sheet_idx: usize,
        row: u32,
        col: u32,
        raw: &str,
    ) -> Result<RecalcReport> {
        let report = self.put_input(sheet_idx, row, col, raw, true)?;
        self.indic_seed = raw
            .contains(['٠', '١', '٢', '٣', '٤', '٥', '٦', '٧', '٨', '٩'])
            .then_some((self.revision, (sheet_idx, row, col)));
        Ok(report)
    }

    /// The same. With `grows_table`, a table right above the cell gets its row.
    fn put_input(
        &mut self,
        sheet_idx: usize,
        row: u32,
        col: u32,
        raw: &str,
        grows_table: bool,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, row, col)?;
        self.check_content_edit(sheet_idx, MergedRange::clamped(row, col, row, col))?;
        check_text_length(raw)?;
        let old_results = self.check_results(sheet_idx, || HashSet::from([(row, col)]))?;
        let already_exists = self.wb.sheets[sheet_idx].get_cell(row, col).is_some();
        let header_table_idx = self.wb.sheets[sheet_idx]
            .tables
            .iter()
            .position(|t| t.is_header_row(row) && t.column_index_for_col(col).is_some());
        let will_materialize = !raw.is_empty() || header_table_idx.is_some();
        if will_materialize && !already_exists && self.total_cells() >= self.wb.max_cells() {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".to_string(),
            ));
        }
        let existing_style = format::base_style(&self.wb, &self.wb.sheets[sheet_idx], row, col);
        let formula = self.formula_in((sheet_idx, row, col), existing_style, raw)?;
        // Without a cell, the style of the row or column would show again.
        let inherits = self.wb.sheets[sheet_idx].empty_style(row, col).is_some();
        let want_quote_prefix = header_table_idx.is_none() && raw.starts_with('\'');
        let clear_qp_style_is_default =
            if !want_quote_prefix && self.wb.style(existing_style).quote_prefix {
                let mut stripped = self.wb.style(existing_style).clone();
                stripped.quote_prefix = false;
                stripped == *self.wb.style(0)
            } else {
                existing_style == 0
            };
        let removes_cell = header_table_idx.is_none()
            && raw.is_empty()
            && already_exists
            && !inherits
            && clear_qp_style_is_default;
        let adds_cell = will_materialize && !already_exists;

        // Old results can be much more than what is typed. Without room to undo that, nothing
        // may change, and the steps before it stay.
        let history = if old_results.is_empty() || self.trial {
            None
        } else {
            self.keep_history()
        };
        if let Some(t_idx) = header_table_idx {
            // Editing a table header cell renames the table column, keeps the header cell
            // as a matching unique non-empty text value (preserving spaces verbatim), and
            // rewrites all structured references across the entire workbook in one undo step.
            let result = self.run_recalc_transaction(
                ArrayBudgetProjection::SetCell {
                    sheet: sheet_idx,
                    row,
                    col,
                    removes_cell,
                    adds_cell,
                },
                |wb| {
                    old_results.take_away(wb);
                    rename_table_header(wb, sheet_idx, t_idx, row, col, raw)
                },
            );
            if result.is_err() {
                self.put_history_back(history);
            } else {
                self.add_to_history(history)?;
            }
            return result;
        }

        // Typing directly under a table (without a total row) extends the table and its
        // autofilter, unless something is in the way of the new row.
        let grown = (grows_table && !raw.is_empty())
            .then(|| self.table_for_input(sheet_idx, row, col))
            .flatten();
        // The first cell of a new row in a table is read like the ones above it.
        let style_above = (existing_style == 0)
            .then_some(grown)
            .and_then(|table| inputs::style_above(&self.wb, (sheet_idx, row, col), table));
        let existing_style = style_above.unwrap_or(existing_style);
        let result = self.run_recalc_transaction(
            ArrayBudgetProjection::SetCell {
                sheet: sheet_idx,
                row,
                col,
                removes_cell,
                adds_cell,
            },
            |wb| {
                old_results.take_away(wb);
                let input = inputs::Typed {
                    raw,
                    formula: formula.as_deref(),
                    style: existing_style,
                    inherits,
                };
                let at = (sheet_idx, row, col);
                if inputs::write(wb, at, &input, &mut Default::default()) {
                    recompute_sheet_extents(&mut wb.sheets[sheet_idx]);
                }
                if let Some(table) = grown {
                    extend_table(&mut wb.sheets[sheet_idx].tables[table], row);
                    tables::dress_row(wb, sheet_idx, table, row, &mut Default::default());
                }
            },
        );
        if result.is_err() {
            self.put_history_back(history);
            return result;
        }
        let sheet = &self.wb.sheets[sheet_idx];
        let wraps = sheet.get_cell(row, col).is_some_and(|cell| {
            let a = self.wb.style(cell.style_id).alignment;
            a.wrap_text || a.text_rotation != 0
        });
        if wraps || sheet.rows.get(&row).is_some_and(|spec| spec.fitted) {
            self.refit_rows(sheet_idx, row..=row);
        }
        self.widen_for_number(sheet_idx, row, col);
        self.add_to_history(history)?;
        result
    }

    /// Fill an inclusive rectangular range down (`Ctrl+D`) or right (`Ctrl+R`) matching Excel
    /// semantics:
    /// - `FillDirection::Down`: fills each column from its own top cell (`r_lo`), or when
    ///   `r_lo == r_hi` fills row `r_lo` from `r_lo - 1` (no-op on row 0).
    /// - `FillDirection::Right`: fills each row from its own left cell (`c_lo`), or when
    ///   `c_lo == c_hi` fills column `c_lo` from `c_lo - 1` (no-op on column 0).
    ///
    /// Relative A1 references inside formulas are shifted per destination cell while respecting
    /// `$` absolute markers. All target cells are applied in one batch, recalculated once,
    /// recorded as a single undo step, and rolled back atomically on any error.
    ///
    /// Merged cells follow Excel: the source is repeated together with its merges, replacing
    /// any merges it lands on. The fill is refused, changing nothing, when the source does not
    /// repeat a whole number of times, when a merge is only partly selected, or when merged
    /// targets have different sizes or sit beside unmerged ones.
    pub fn fill_range(
        &mut self,
        sheet_idx: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
        direction: FillDirection,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, r1, c1)?;
        self.check_coords(sheet_idx, r2, c2)?;
        let range = MergedRange::clamped(r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2));
        let range = used_part(&self.wb.sheets[sheet_idx], range);
        let (r_lo, r_hi) = (range.start_row, range.end_row);
        let (c_lo, c_hi) = (range.start_col, range.end_col);

        let (t_r_lo, t_r_hi, t_c_lo, t_c_hi, src_axis) = match direction {
            FillDirection::Down => {
                if r_lo == r_hi {
                    if r_lo == 0 {
                        return Ok(self.recalc.clone());
                    }
                    let Some(previous) = (0..r_lo)
                        .rev()
                        .find(|&r| !self.wb.sheets[sheet_idx].filtered_out(r))
                    else {
                        return Ok(self.recalc.clone());
                    };
                    (r_lo, r_lo, c_lo, c_hi, previous)
                } else {
                    let Some(first) =
                        (r_lo..r_hi).find(|&r| !self.wb.sheets[sheet_idx].filtered_out(r))
                    else {
                        return Ok(self.recalc.clone());
                    };
                    (first + 1, r_hi, c_lo, c_hi, first)
                }
            }
            FillDirection::Right => {
                if c_lo == c_hi {
                    if c_lo == 0 {
                        return Ok(self.recalc.clone());
                    }
                    (r_lo, r_hi, c_lo, c_lo, c_lo - 1)
                } else {
                    (r_lo, r_hi, c_lo + 1, c_hi, c_lo)
                }
            }
        };

        let target_area =
            u64::from(t_r_hi - t_r_lo + 1).saturating_mul(u64::from(t_c_hi - t_c_lo + 1));
        if target_area > MAX_RANGE_EDIT_CELLS as u64 {
            return Err(JadawelError::SecurityLimit(
                "fill range exceeds maximum cell count".to_string(),
            ));
        }

        self.check_content_edit(
            sheet_idx,
            MergedRange::clamped(t_r_lo, t_c_lo, t_r_hi, t_c_hi),
        )?;

        let sheet = &self.wb.sheets[sheet_idx];
        let single_line = match direction {
            FillDirection::Down => r_lo == r_hi,
            FillDirection::Right => c_lo == c_hi,
        };
        let target = MergedRange::clamped(t_r_lo, t_c_lo, t_r_hi, t_c_hi);
        let Some(merges) = plan_fill_merges(sheet, direction, src_axis, target, single_line)?
        else {
            // The selection is one merged source with nothing after it to fill.
            return Ok(self.recalc.clone());
        };
        if !sheet.tables.is_empty()
            && merges
                .source
                .iter()
                .any(|(m, _)| m.start_row != m.end_row || m.start_col != m.end_col)
            && sheet
                .tables
                .iter()
                .any(|t| ranges_intersect(t.range, merges.target))
        {
            return Err(JadawelError::MalformedContent(
                MERGE_IN_TABLE_MESSAGE.to_string(),
            ));
        }
        let mut planned: Vec<((u32, u32), Option<Cell>)> = Vec::with_capacity(target_area as usize);
        let mut net_added: isize = 0;
        let headers = paste::Headers::of(sheet, merges.target);
        let mut as_values = 0;

        for r in t_r_lo..=t_r_hi {
            if sheet.filtered_out(r) {
                continue;
            }
            for c in t_c_lo..=t_c_hi {
                if !merges.writes(r, c) {
                    continue;
                }
                let (src_r, src_c, hidden) = merges.source_of(r, c);
                let (dr, dc) = (
                    i64::from(r) - i64::from(src_r),
                    i64::from(c) - i64::from(src_c),
                );
                let next_cell = match sheet.get_cell(src_r, src_c) {
                    None => None,
                    // Cells covered by a merge carry formatting only.
                    Some(src) if hidden => (src.style_id != 0).then(|| Cell {
                        style_id: src.style_id,
                        ..Cell::default()
                    }),
                    Some(src)
                        if src.formula.is_none()
                            && src.value.is_empty()
                            && src.style_id == 0
                            && src.hyperlink.is_none() =>
                    {
                        None
                    }
                    // A header names its column with what the cell shows.
                    Some(src) if headers.contain(r, c) => {
                        as_values += usize::from(src.formula.is_some());
                        let shown = self.wb.format_cell_value(&src.value, src.style_id);
                        Some(Cell {
                            value: CellValue::text(shown),
                            style_id: src.style_id,
                            hyperlink: src.hyperlink.clone(),
                            ..Cell::default()
                        })
                    }
                    Some(src) => {
                        let shifted_formula = if let Some(f) = src
                            .formula
                            .as_ref()
                            .filter(|_| !sheet.hides_formula(&self.wb, src))
                        {
                            let shifted = shift_formula_relative(f, dr, dc);
                            check_formula_length(&shifted)?;
                            Some(Arc::<str>::from(shifted))
                        } else {
                            None
                        };
                        let value = if shifted_formula.is_some() {
                            CellValue::Empty
                        } else {
                            src.value.clone()
                        };
                        Some(Cell {
                            value,
                            formula: shifted_formula,
                            style_id: src.style_id,
                            hyperlink: src.hyperlink.clone(),
                            array_range: None,
                            spill: src.spill.as_ref().map(|_| Arc::default()),
                            worked_out: Default::default(),
                            inputs: Default::default(),
                            picture: src.picture().cloned(),
                        })
                    }
                };
                // Filling a form must not overwrite the destination's protection.
                let next_cell = if sheet.protected {
                    let id = format::base_style(&self.wb, sheet, r, c);
                    let mut cell = next_cell.unwrap_or_default();
                    cell.style_id = id;
                    Some(cell)
                } else {
                    next_cell
                };
                let had_existing = sheet.get_cell(r, c).is_some();
                match (had_existing, next_cell.is_some()) {
                    (false, true) => net_added += 1,
                    (true, false) => net_added -= 1,
                    _ => {}
                }
                planned.push(((r, c), next_cell));
            }
        }

        let projected_total = if net_added >= 0 {
            self.total_cells().saturating_add(net_added as usize)
        } else {
            self.total_cells().saturating_sub((-net_added) as usize)
        };
        if projected_total > self.wb.max_cells() {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".to_string(),
            ));
        }

        let places = || planned.iter().map(|(at, _)| *at).collect();
        let old_results = self.check_results(sheet_idx, places)?;
        let (rules, entries, landing) = merges.rules(&self.wb, sheet_idx);
        let rules = self.plan_rules(sheet_idx, &rules, &landing);
        let entries = self.plan_entries(sheet_idx, &entries, &landing);
        let entries_left = entries.left;
        let (rules_left, rules_kept) = (rules.left, rules.kept);
        let touches_table_header = self.wb.sheets[sheet_idx].tables.iter().any(|t| {
            t.header_row
                && t.range.start_row >= merges.target.start_row
                && t.range.start_row <= merges.target.end_row
                && t.range.start_col <= merges.target.end_col
                && t.range.end_col >= merges.target.start_col
        });
        let proj = ArrayBudgetProjection::FillRange {
            sheet: sheet_idx,
            r_lo: t_r_lo,
            r_hi: t_r_hi,
            c_lo: t_c_lo,
            c_hi: t_c_hi,
            net_added,
        };
        if touches_table_header {
            let mut report = self.run_recalc_transaction(proj, move |wb| {
                old_results.take_away(wb);
                let sheet = &mut wb.sheets[sheet_idx];
                merges.apply(&mut sheet.merged_cells);
                let mut written = Vec::with_capacity(planned.len());
                for ((r, c), next_cell) in planned {
                    written.push((r, c));
                    match next_cell {
                        Some(cell) => sheet.set_cell(r, c, cell),
                        None => {
                            sheet.cells.remove(&(r, c));
                        }
                    }
                }
                paste::rename_table_headers(wb, sheet_idx, &written);
                recompute_sheet_extents(&mut wb.sheets[sheet_idx]);
                rules.put(wb, sheet_idx);
                entries.put(wb, sheet_idx);
            })?;
            report.formulas_as_values = as_values;
            report.rules_left = rules_left;
            report.entries_left = entries_left;
            report.rules_kept = rules_kept;
            return Ok(report);
        }

        let mut report = self.run_recalc_transaction(proj, |wb| {
            old_results.take_away(wb);
            let sheet = &mut wb.sheets[sheet_idx];
            merges.apply(&mut sheet.merged_cells);
            for ((r, c), next_cell) in planned {
                match next_cell {
                    Some(cell) => sheet.set_cell(r, c, cell),
                    None => {
                        sheet.cells.remove(&(r, c));
                    }
                }
            }
            recompute_sheet_extents(sheet);
            rules.put(wb, sheet_idx);
            entries.put(wb, sheet_idx);
        })?;
        report.rules_left = rules_left;
        report.entries_left = entries_left;
        report.rules_kept = rules_kept;
        Ok(report)
    }

    /// Clear several areas in one step, and work out the formulas once.
    pub fn clear_areas(&mut self, sheet_idx: usize, areas: &[MergedRange]) -> Result<()> {
        if let [a] = areas {
            let cleared =
                self.clear_range(sheet_idx, a.start_row, a.start_col, a.end_row, a.end_col);
            return cleared.map(drop);
        }
        self.ensure_editable()?;
        for area in areas {
            self.check_coords(sheet_idx, area.end_row, area.end_col)?;
        }
        self.check_content_edits(sheet_idx, areas)?;
        let old_results = self.results_of_cleared(sheet_idx, areas)?;
        self.edit_cells(ArrayBudgetProjection::None, |wb| {
            old_results.take_away(wb);
            clear_cells(wb, sheet_idx, areas)
        })
        .map(drop)
    }

    /// Clear values and formulas across an inclusive rectangular range while preserving cell styles.
    pub fn clear_range(
        &mut self,
        sheet_idx: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, r1, c1)?;
        self.check_coords(sheet_idx, r2, c2)?;
        let (r_lo, r_hi) = (r1.min(r2), r1.max(r2));
        let (c_lo, c_hi) = (c1.min(c2), c1.max(c2));

        self.check_content_edit(sheet_idx, MergedRange::clamped(r_lo, c_lo, r_hi, c_hi))?;
        let proj = ArrayBudgetProjection::ClearRange {
            sheet: sheet_idx,
            r_lo,
            r_hi,
            c_lo,
            c_hi,
        };
        let area = MergedRange::clamped(r_lo, c_lo, r_hi, c_hi);
        let old_results = self.results_of_cleared(sheet_idx, &[area])?;
        self.run_recalc_transaction(proj, |wb| {
            old_results.take_away(wb);
            clear_cells(wb, sheet_idx, &[area])
        })
    }

    /// Insert checkboxes on empty or boolean cells, or remove just their formatting.
    pub fn set_checkboxes(&mut self, sheet: usize, area: MergedRange, enabled: bool) -> Result<()> {
        self.check_style_range(sheet, area)?;
        self.check_content_edit(sheet, area)?;
        self.within_formats(|edit| {
            edit.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
                let mut ids = BTreeMap::new();
                for r in area.start_row..=area.end_row {
                    if wb.sheets[sheet].filtered_out(r) {
                        continue;
                    }
                    for c in area.start_col..=area.end_col {
                        let old = format::base_style(wb, &wb.sheets[sheet], r, c);
                        if !enabled && !wb.style(old).checkbox {
                            continue;
                        }
                        let mut cell = wb.sheets[sheet].get_cell(r, c).cloned().unwrap_or_default();
                        if enabled && !matches!(cell.value, CellValue::Bool(_) | CellValue::Empty) {
                            continue;
                        }
                        if enabled && cell.value.is_empty() && cell.formula.is_none() {
                            cell.value = CellValue::Bool(false);
                        }
                        cell.style_id = *ids.entry(old).or_insert_with(|| {
                            let mut style = wb.style(old).clone();
                            style.checkbox = enabled;
                            intern_style_in(wb, style)
                        });
                        wb.sheets[sheet].set_cell(r, c, cell);
                    }
                }
            })?;
            Ok(())
        })
    }

    pub fn activate_control(&mut self, sheet: usize, r: u32, c: u32, reverse: bool) -> Result<()> {
        self.check_coords(sheet, r, c)?;
        let Some(state) = self.wb.sheets[sheet].control(&self.wb, r, c, reverse) else {
            return Ok(());
        };
        self.apply_control(state)
    }

    pub fn pick_control(&mut self, sheet: usize, r: u32, c: u32, index: usize) -> Result<()> {
        self.check_coords(sheet, r, c)?;
        let Some(mut state) = self.wb.sheets[sheet].control(&self.wb, r, c, false) else {
            return Ok(());
        };
        if state.source.is_some_and(|source| index < source.count) {
            state.input = CellValue::Number((index + 1) as f64);
            self.apply_control(state)?;
        }
        Ok(())
    }

    fn apply_control(&mut self, state: crate::controls::State) -> Result<()> {
        let (s, row, col) = state.target;
        if self.wb.sheets[s]
            .get_cell(row, col)
            .is_some_and(|cell| cell.formula.is_some())
        {
            return Ok(());
        }
        // A control supplies a typed value, even if the target uses a text or percent format.
        let area = MergedRange::clamped(row, col, row, col);
        self.check_style_range(s, area)?;
        self.check_content_edit(s, area)?;
        let style_id = format::base_style(&self.wb, &self.wb.sheets[s], row, col);
        let adds_cell = self.wb.sheets[s].get_cell(row, col).is_none();
        self.run_recalc_transaction(
            ArrayBudgetProjection::SetCell {
                sheet: s,
                row,
                col,
                adds_cell,
                removes_cell: false,
            },
            |wb| {
                wb.sheets[s].set_cell(
                    row,
                    col,
                    Cell {
                        style_id,
                        value: state.input,
                        ..Default::default()
                    },
                );
            },
        )?;
        Ok(())
    }

    /// Apply a [`StylePatch`] to every cell in an inclusive rectangular range (deduplicating styles).
    pub fn set_range_style(
        &mut self,
        sheet_idx: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
        patch: &StylePatch,
    ) -> Result<()> {
        self.check_coords(sheet_idx, r1, c1)?;
        self.check_coords(sheet_idx, r2, c2)?;
        let range = MergedRange::clamped(r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2));
        let range = size::over_hidden_edges(&self.wb.sheets[sheet_idx], range);
        self.within_formats(|edit| edit.style_range(sheet_idx, range, patch))
    }

    fn style_range(
        &mut self,
        sheet_idx: usize,
        range: MergedRange,
        patch: &StylePatch,
    ) -> Result<()> {
        self.check_permission(sheet_idx, SheetPermission::FormatCells)?;
        if self.wb.sheets[sheet_idx].protected
            && (patch.unlocked.is_some() || patch.hidden_formula.is_some())
        {
            return Err(protection::denied());
        }
        let whole = size::is_all_rows(&(range.start_row..=range.end_row))
            || size::is_all_cols(&(range.start_col..=range.end_col));
        if !whole {
            self.check_style_range(sheet_idx, range)?;
        }
        if let Some(Some(code)) = &patch.num_fmt_code {
            if !number_format_is_valid(code) {
                return Err(JadawelError::MalformedContent(
                    NUMBER_FORMAT_MESSAGE.to_string(),
                ));
            }
        }

        let points = patch.font_size_pt.filter(|p| p.is_finite());
        let resizes = patch.named.is_some()
            || points.is_some()
            || patch.wrap_text.is_some()
            || patch.text_rotation.is_some()
            || patch.font_family.is_some()
            || patch.indent.is_some()
            || patch.num_fmt_code.is_some();
        let rows = range.start_row..=range.end_row;
        if whole {
            self.set_axis_style(sheet_idx, range, patch)?;
            self.wb.register_preset(patch);
            if resizes {
                self.refit_rows(sheet_idx, rows);
            }
            return Ok(());
        }
        self.push_undo_checkpoint();
        self.wb.register_preset(patch);
        let mut style_cache: BTreeMap<(usize, Option<bool>), usize> = BTreeMap::new();
        let mut larger = false;
        for r in range.start_row..=range.end_row {
            if self.wb.sheets[sheet_idx].filtered_out(r) {
                continue;
            }
            for c in range.start_col..=range.end_col {
                let old_id = format::base_style(&self.wb, &self.wb.sheets[sheet_idx], r, c);
                // Cells with the same style may start at opposite edges.
                let start = ((patch.indent.is_some_and(|n| n > 0)
                    || (patch.reading_order.is_some()
                        && patch.indent.is_none()
                        && self.wb.style(old_id).alignment.indent > 0))
                    && patch.horizontal_align.is_none())
                .then(|| {
                    let sheet = &self.wb.sheets[sheet_idx];
                    match patch
                        .reading_order
                        .unwrap_or(self.wb.style(old_id).alignment.reading_order)
                    {
                        1 => false,
                        2 => true,
                        _ => {
                            sheet.right_to_left
                                || sheet.get_cell(r, c).is_some_and(|cell| {
                                    crate::text::is_rtl_text(&cell.value.to_plain_string())
                                })
                        }
                    }
                });
                let key = (old_id, start);
                let new_id = if let Some(&cached) = style_cache.get(&key) {
                    cached
                } else {
                    let mut next = self.wb.style(old_id).clone();
                    larger |= points.is_some_and(|p| p > next.font.size_pt);
                    patch.apply_to(&mut next);
                    if let Some(rtl) = start {
                        next.alignment.horizontal = if rtl {
                            HorizontalAlign::Right
                        } else {
                            HorizontalAlign::Left
                        };
                    }
                    let id = self.intern_style(next);
                    style_cache.insert(key, id);
                    id
                };
                self.set_style_id(sheet_idx, r, c, new_id);
            }
        }
        if let Some(points) = points.filter(|_| larger) {
            format::grow_rows(&mut self.wb.sheets[sheet_idx], rows.clone(), points);
        }
        if resizes {
            self.refit_rows(sheet_idx, rows);
        }
        Ok(())
    }

    fn intern_style(&mut self, style: CellStyle) -> usize {
        let same = |s: &CellStyle| s == &style && s.origin.is(style.origin);
        if let Some(pos) = self.wb.styles.iter().position(same) {
            pos
        } else {
            self.wb.add_style(style)
        }
    }

    /// Insert `count` empty rows at `at_row`, shifting cells, row specs, merges, and A1 formula refs.
    pub fn insert_rows(
        &mut self,
        sheet_idx: usize,
        at_row: u32,
        count: u32,
    ) -> Result<RecalcReport> {
        self.check_permission(sheet_idx, SheetPermission::InsertRows)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, at_row, 0)?;
        if count == 0 {
            self.note_inputs();
            self.recalc = self.recalculate()?;
            return Ok(self.recalc.clone());
        }
        if self.wb.sheets[sheet_idx].filtered_out(at_row) {
            return Err(JadawelError::MalformedContent(
                "Select a visible row.".into(),
            ));
        }
        let max_row_used = sheet_max_row_extent(&self.wb.sheets[sheet_idx]);
        if max_row_used.saturating_add(count) >= MAX_EXCEL_ROWS {
            return Err(JadawelError::SecurityLimit(
                "inserting rows would exceed Excel row limit".to_string(),
            ));
        }
        check_opaque_table_collision(&self.wb.sheets[sheet_idx], |op| {
            op.range_hint.is_none_or(|r| at_row <= r.end_row)
        })?;
        let pass = self.filter_pass(Pass::AFTER_EDIT);
        self.run_recalc_transaction(
            ArrayBudgetProjection::InsertRows {
                sheet: sheet_idx,
                at: at_row,
                count,
            },
            |wb| {
                let before = drawing_shift::axis_before(&wb.sheets[sheet_idx], true);
                let target_sheet_name = wb.sheets[sheet_idx].name.clone();
                {
                    let sheet = &mut wb.sheets[sheet_idx];
                    sort_filter::shift_filter(sheet, at_row, count, true, false);
                    sheet.page_parts.shift(at_row, count, true, false);
                    sheet.shift_comments(at_row, count, true, false);
                    sheet.shift_scenarios(at_row, count, true, false);
                    spill::mend_ranges(sheet);
                    let known = results::known_results(sheet);
                    let old_cells = std::mem::take(&mut sheet.cells);
                    let mut new_max_row = 0u32;
                    for ((r, c), mut cell) in old_cells {
                        let nr = if r >= at_row { r + count } else { r };
                        if let Some(ref mut ar) = cell.array_range {
                            if ar.start_row >= at_row {
                                ar.start_row += count;
                            }
                            if ar.end_row >= at_row {
                                ar.end_row += count;
                            }
                        }
                        new_max_row = new_max_row.max(nr);
                        sheet.cells.insert((nr, c), cell);
                    }
                    sheet.max_row = new_max_row;
                    let moved = |n: u32| if n >= at_row { n + count } else { n };
                    let known = known.into_iter().map(|(r, c)| (moved(r), c));
                    results::keep_known_results(sheet, known);

                    let old_rows = std::mem::take(&mut sheet.rows);
                    for (r, spec) in old_rows {
                        let nr = if r >= at_row { r + count } else { r };
                        sheet.rows.insert(nr, spec);
                    }
                    for (start, end) in &mut sheet.hidden_row_ranges {
                        if *start >= at_row {
                            *start += count;
                        }
                        if *end >= at_row {
                            *end = (*end + count).min(MAX_EXCEL_ROWS - 1);
                        }
                    }
                    for m in &mut sheet.merged_cells {
                        if m.start_row >= at_row {
                            m.start_row += count;
                        }
                        if m.end_row >= at_row {
                            m.end_row += count;
                        }
                    }
                    for tbl in &mut sheet.tables {
                        if at_row <= tbl.range.start_row {
                            tbl.range.start_row += count;
                            tbl.range.end_row += count;
                            tbl.dirty = true;
                            let ns = tbl
                                .autofilter
                                .as_ref()
                                .map(|a| a.inherited_namespaces.clone())
                                .unwrap_or_default();
                            if let Some(ref mut af) = tbl.autofilter {
                                af.range.start_row += count;
                                af.range.end_row += count;
                                remap_autofilter_xml(af, None, Some((at_row, count as i64)));
                            }
                            if let Some(sort_xml) = tbl.sort_state_xml.take() {
                                tbl.sort_state_xml = shift_sort_state_xml(
                                    &sort_xml,
                                    &ns,
                                    ShiftAxis::Row,
                                    at_row,
                                    count as i64,
                                );
                            }
                        } else if at_row <= tbl.range.end_row {
                            tbl.range.end_row += count;
                            tbl.dirty = true;
                            let ns = tbl
                                .autofilter
                                .as_ref()
                                .map(|a| a.inherited_namespaces.clone())
                                .unwrap_or_default();
                            if let Some(ref mut af) = tbl.autofilter {
                                if tbl.total_row {
                                    af.range.end_row =
                                        tbl.range.end_row.saturating_sub(1).max(af.range.start_row);
                                } else if at_row <= af.range.end_row {
                                    af.range.end_row += count;
                                }
                                remap_autofilter_xml(af, None, Some((at_row, count as i64)));
                            }
                            if let Some(sort_xml) = tbl.sort_state_xml.take() {
                                tbl.sort_state_xml = shift_sort_state_xml(
                                    &sort_xml,
                                    &ns,
                                    ShiftAxis::Row,
                                    at_row,
                                    count as i64,
                                );
                            }
                        }
                    }
                }
                rewrite_all_sheet_formulas(wb, &target_sheet_name, at_row, count as i64, true);
                sort_filter::refresh_visibility(wb, sheet_idx, pass);
                drawing_shift::shift(
                    &mut wb.sheets[sheet_idx],
                    before,
                    drawing_shift::Shift {
                        at: at_row,
                        count,
                        rows: true,
                        delete: false,
                    },
                );
                let new = at_row..at_row + count;
                tables::repaint(wb, sheet_idx, |row, _| new.contains(&row));
            },
        )
    }

    /// Delete `count` rows starting at `at_row`, shifting cells and rewriting deleted refs to `#REF!`.
    pub fn delete_rows(
        &mut self,
        sheet_idx: usize,
        at_row: u32,
        count: u32,
    ) -> Result<RecalcReport> {
        self.check_permission(sheet_idx, SheetPermission::DeleteRows)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, at_row, 0)?;
        if count == 0 {
            self.note_inputs();
            self.recalc = self.recalculate()?;
            return Ok(self.recalc.clone());
        }
        let del_end = at_row.saturating_add(count);
        if self.wb.sheets[sheet_idx].protected {
            self.check_unlocked(
                &self.wb.sheets[sheet_idx],
                MergedRange::clamped(
                    at_row,
                    0,
                    del_end.min(MAX_EXCEL_ROWS) - 1,
                    MAX_EXCEL_COLS - 1,
                ),
            )?;
        }
        let sheet = &self.wb.sheets[sheet_idx];
        if (at_row..del_end.min(MAX_EXCEL_ROWS)).any(|r| sheet.filtered_out(r)) {
            let end = del_end.min(MAX_EXCEL_ROWS);
            let mut runs = Vec::new();
            let mut start = None;
            for row in at_row..=end {
                if row == end || sheet.filtered_out(row) {
                    if let Some(first) = start.take() {
                        runs.push((first, row - first));
                    }
                } else {
                    start.get_or_insert(row);
                }
            }
            if runs.is_empty() {
                return Ok(self.recalc.clone());
            }
            if runs.as_slice() != [(at_row, count)] {
                // Apply disjoint visible blocks from the bottom in a private
                // session. Commit them as a single undoable edit.
                let mut staged = Self::from_workbook(self.wb.clone());
                staged.eval_limits = self.eval_limits.clone();
                staged.clock = self.clock.clone();
                staged.eval_time = self.eval_time;
                staged.civil_date = self.civil_date;
                for (first, n) in runs.into_iter().rev() {
                    staged.delete_rows(sheet_idx, first, n)?;
                    staged.undo_stack.clear();
                    staged.history_bytes = 0;
                }
                return self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
                    *wb = std::sync::Arc::unwrap_or_clone(staged.wb.0)
                });
            }
        }
        check_opaque_table_collision(&self.wb.sheets[sheet_idx], |op| {
            op.range_hint.is_none_or(|r| at_row <= r.end_row)
        })?;
        let pass = self.filter_pass(Pass::AFTER_EDIT);
        self.run_recalc_transaction(
            ArrayBudgetProjection::DeleteRows {
                sheet: sheet_idx,
                at: at_row,
                del_end,
                count,
            },
            |wb| {
                let before = drawing_shift::axis_before(&wb.sheets[sheet_idx], true);
                let target_sheet_name = wb.sheets[sheet_idx].name.clone();
                let deleted_tables = {
                    let sheet = &mut wb.sheets[sheet_idx];
                    sort_filter::shift_filter(sheet, at_row, count, true, true);
                    sheet.page_parts.shift(at_row, count, true, true);
                    sheet.shift_comments(at_row, count, true, true);
                    sheet.shift_scenarios(at_row, count, true, true);
                    spill::mend_ranges(sheet);
                    let known = results::known_results(sheet);
                    let old_cells = std::mem::take(&mut sheet.cells);
                    for ((r, c), mut cell) in old_cells {
                        if r >= at_row && r < del_end {
                            continue;
                        }
                        let nr = if r >= del_end { r - count } else { r };
                        if let Some(ar) = cell.array_range {
                            cell.array_range =
                                shift_merged_range_delete(ar, at_row, del_end, count, true);
                        }
                        sheet.cells.insert((nr, c), cell);
                    }
                    recompute_sheet_extents(sheet);
                    let moved = |n: u32| if n >= del_end { n - count } else { n };
                    let mut known = known;
                    known.retain(|(r, _)| !(at_row..del_end).contains(r));
                    let known = known.into_iter().map(|(r, c)| (moved(r), c));
                    results::keep_known_results(sheet, known);

                    let old_rows = std::mem::take(&mut sheet.rows);
                    for (r, spec) in old_rows {
                        if r >= at_row && r < del_end {
                            continue;
                        }
                        let nr = if r >= del_end { r - count } else { r };
                        sheet.rows.insert(nr, spec);
                    }
                    sheet.hidden_row_ranges.retain_mut(|(start, end)| {
                        let rows = MergedRange::clamped(*start, 0, *end, 0);
                        let Some(range) =
                            shift_merged_range_delete(rows, at_row, del_end, count, true)
                        else {
                            return false;
                        };
                        // A run to the end of the sheet stays one.
                        let to_end = *end >= MAX_EXCEL_ROWS - 1;
                        *start = range.start_row;
                        *end = if to_end { *end } else { range.end_row };
                        true
                    });
                    shrink_merges(&mut sheet.merged_cells, at_row, del_end, count, true);
                    let mut deleted_tables: Vec<(String, String)> = Vec::new();
                    sheet.tables.retain_mut(|tbl| {
                        if at_row > tbl.range.end_row {
                            return true;
                        }
                        let header_deleted = tbl.header_row
                            && tbl.range.start_row >= at_row
                            && tbl.range.start_row < del_end;
                        let total_deleted = tbl.total_row
                            && tbl.range.end_row >= at_row
                            && tbl.range.end_row < del_end;
                        let Some(new_range) =
                            shift_merged_range_delete(tbl.range, at_row, del_end, count, true)
                        else {
                            deleted_tables.push((tbl.display_name.clone(), tbl.name.clone()));
                            return false;
                        };
                        tbl.range = new_range;
                        tbl.dirty = true;
                        let ns = tbl
                            .autofilter
                            .as_ref()
                            .map(|a| a.inherited_namespaces.clone())
                            .unwrap_or_default();
                        if header_deleted {
                            tbl.header_row = false;
                            tbl.autofilter = None;
                        }
                        if total_deleted {
                            tbl.total_row = false;
                            tbl.totals_row_shown = false;
                        }
                        if tbl.header_row
                            && tbl.total_row
                            && tbl.range.start_row == tbl.range.end_row
                        {
                            tbl.total_row = false;
                            tbl.totals_row_shown = false;
                        }
                        if let Some(mut af) = tbl.autofilter.take() {
                            tbl.autofilter =
                                shift_merged_range_delete(af.range, at_row, del_end, count, true)
                                    .map(|range| {
                                        af.range = range;
                                        remap_autofilter_xml(
                                            &mut af,
                                            None,
                                            Some((at_row, -(count as i64))),
                                        );
                                        af
                                    });
                        }
                        if let Some(sort_xml) = tbl.sort_state_xml.take() {
                            tbl.sort_state_xml = shift_sort_state_xml(
                                &sort_xml,
                                &ns,
                                ShiftAxis::Row,
                                at_row,
                                -(count as i64),
                            );
                        }
                        true
                    });
                    deleted_tables
                };
                for (disp, internal) in deleted_tables {
                    rewrite_workbook_structured_refs(
                        wb,
                        None,
                        &StructuredRefRewrite::DeleteTable {
                            deleted_table: &disp,
                        },
                    );
                    if !internal.eq_ignore_ascii_case(&disp) {
                        rewrite_workbook_structured_refs(
                            wb,
                            None,
                            &StructuredRefRewrite::DeleteTable {
                                deleted_table: &internal,
                            },
                        );
                    }
                }
                rewrite_all_sheet_formulas(wb, &target_sheet_name, at_row, -(count as i64), true);
                sort_filter::refresh_visibility(wb, sheet_idx, pass);
                drawing_shift::shift(
                    &mut wb.sheets[sheet_idx],
                    before,
                    drawing_shift::Shift {
                        at: at_row,
                        count,
                        rows: true,
                        delete: true,
                    },
                );
            },
        )
    }

    /// Insert `count` empty columns at `at_col`, shifting cells, col specs, merges, and formula refs.
    pub fn insert_cols(
        &mut self,
        sheet_idx: usize,
        at_col: u32,
        count: u32,
    ) -> Result<RecalcReport> {
        self.check_permission(sheet_idx, SheetPermission::InsertColumns)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, 0, at_col)?;
        if count == 0 {
            self.note_inputs();
            self.recalc = self.recalculate()?;
            return Ok(self.recalc.clone());
        }
        let max_col_used = sheet_max_col_extent(&self.wb.sheets[sheet_idx]);
        if max_col_used.saturating_add(count) >= MAX_EXCEL_COLS {
            return Err(JadawelError::SecurityLimit(
                "inserting columns would exceed Excel column limit".to_string(),
            ));
        }
        let mut new_table_header_cells = 0usize;
        for tbl in &self.wb.sheets[sheet_idx].tables {
            if at_col > tbl.range.start_col && at_col <= tbl.range.end_col {
                if tbl.columns.len().saturating_add(count as usize) > MAX_TABLE_COLUMNS {
                    return Err(JadawelError::SecurityLimit(
                        "inserting columns would exceed table column limit".to_string(),
                    ));
                }
                if tbl.header_row {
                    new_table_header_cells = new_table_header_cells.saturating_add(count as usize);
                }
            }
        }
        if self.total_cells().saturating_add(new_table_header_cells) > self.wb.max_cells() {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".to_string(),
            ));
        }
        check_opaque_table_collision(&self.wb.sheets[sheet_idx], |op| {
            op.range_hint.is_none_or(|r| at_col <= r.end_col)
        })?;
        let pass = self.filter_pass(Pass::AFTER_EDIT);
        self.run_recalc_transaction(
            ArrayBudgetProjection::InsertCols {
                sheet: sheet_idx,
                at: at_col,
                count,
            },
            |wb| {
                let before = drawing_shift::axis_before(&wb.sheets[sheet_idx], false);
                let target_sheet_name = wb.sheets[sheet_idx].name.clone();
                {
                    let sheet = &mut wb.sheets[sheet_idx];
                    sort_filter::shift_filter(sheet, at_col, count, false, false);
                    sheet.page_parts.shift(at_col, count, false, false);
                    sheet.shift_comments(at_col, count, false, false);
                    sheet.shift_scenarios(at_col, count, false, false);
                    spill::mend_ranges(sheet);
                    let known = results::known_results(sheet);
                    let old_cells = std::mem::take(&mut sheet.cells);
                    let mut new_max_col = 0u32;
                    for ((r, c), mut cell) in old_cells {
                        let nc = if c >= at_col { c + count } else { c };
                        if let Some(ref mut ar) = cell.array_range {
                            if ar.start_col >= at_col {
                                ar.start_col += count;
                            }
                            if ar.end_col >= at_col {
                                ar.end_col += count;
                            }
                        }
                        new_max_col = new_max_col.max(nc);
                        sheet.cells.insert((r, nc), cell);
                    }
                    sheet.max_col = new_max_col;
                    let moved = |n: u32| if n >= at_col { n + count } else { n };
                    let known = known.into_iter().map(|(r, c)| (r, moved(c)));
                    results::keep_known_results(sheet, known);

                    let old_cols = std::mem::take(&mut sheet.columns);
                    for (c, spec) in old_cols {
                        let nc = if c >= at_col { c + count } else { c };
                        if nc < MAX_EXCEL_COLS {
                            sheet.columns.insert(nc, spec);
                        }
                    }
                    for m in &mut sheet.merged_cells {
                        if m.start_col >= at_col {
                            m.start_col += count;
                        }
                        if m.end_col >= at_col {
                            m.end_col += count;
                        }
                    }
                    let mut new_headers: Vec<(u32, u32, String)> = Vec::new();
                    for tbl in &mut sheet.tables {
                        if at_col <= tbl.range.start_col {
                            tbl.range.start_col += count;
                            tbl.range.end_col += count;
                            tbl.dirty = true;
                            let ns = tbl
                                .autofilter
                                .as_ref()
                                .map(|a| a.inherited_namespaces.clone())
                                .unwrap_or_default();
                            if let Some(ref mut af) = tbl.autofilter {
                                af.range.start_col += count;
                                af.range.end_col += count;
                                remap_autofilter_xml(af, None, None);
                                shift_autofilter_nested_sort(
                                    af,
                                    ShiftAxis::Col,
                                    at_col,
                                    count as i64,
                                );
                            }
                            if let Some(sort_xml) = tbl.sort_state_xml.take() {
                                tbl.sort_state_xml = shift_sort_state_xml(
                                    &sort_xml,
                                    &ns,
                                    ShiftAxis::Col,
                                    at_col,
                                    count as i64,
                                );
                            }
                        } else if at_col <= tbl.range.end_col {
                            let insert_idx = (at_col - tbl.range.start_col) as usize;
                            let rel_col = at_col - tbl.range.start_col;
                            tbl.range.end_col += count;
                            tbl.dirty = true;
                            for k in 0..count {
                                let cid = tbl.next_column_id();
                                let cname = tbl.unique_column_name(None, None);
                                let pos = (insert_idx + k as usize).min(tbl.columns.len());
                                tbl.columns
                                    .insert(pos, TableColumn::new(cid, cname.clone()));
                                if tbl.header_row {
                                    new_headers.push((tbl.range.start_row, at_col + k, cname));
                                }
                            }
                            let ns = tbl
                                .autofilter
                                .as_ref()
                                .map(|a| a.inherited_namespaces.clone())
                                .unwrap_or_default();
                            if let Some(ref mut af) = tbl.autofilter {
                                if at_col <= af.range.end_col {
                                    af.range.end_col += count;
                                }
                                remap_autofilter_xml(
                                    af,
                                    Some(FilterColOp::Insert { rel_col, count }),
                                    None,
                                );
                                shift_autofilter_nested_sort(
                                    af,
                                    ShiftAxis::Col,
                                    at_col,
                                    count as i64,
                                );
                            }
                            if let Some(sort_xml) = tbl.sort_state_xml.take() {
                                tbl.sort_state_xml = shift_sort_state_xml(
                                    &sort_xml,
                                    &ns,
                                    ShiftAxis::Col,
                                    at_col,
                                    count as i64,
                                );
                            }
                        }
                    }
                    for (hr, hc, name) in new_headers {
                        sheet.set_cell(
                            hr,
                            hc,
                            Cell {
                                value: CellValue::text(name),
                                ..Cell::default()
                            },
                        );
                    }
                }
                rewrite_all_sheet_formulas(wb, &target_sheet_name, at_col, count as i64, false);
                sort_filter::refresh_visibility(wb, sheet_idx, pass);
                drawing_shift::shift(
                    &mut wb.sheets[sheet_idx],
                    before,
                    drawing_shift::Shift {
                        at: at_col,
                        count,
                        rows: false,
                        delete: false,
                    },
                );
                let new = at_col..at_col + count;
                tables::repaint(wb, sheet_idx, |_, col| new.contains(&col));
            },
        )
    }

    /// Delete `count` columns starting at `at_col`, shifting cells and rewriting deleted refs to `#REF!`.
    pub fn delete_cols(
        &mut self,
        sheet_idx: usize,
        at_col: u32,
        count: u32,
    ) -> Result<RecalcReport> {
        self.check_permission(sheet_idx, SheetPermission::DeleteColumns)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, 0, at_col)?;
        if count == 0 {
            self.note_inputs();
            self.recalc = self.recalculate()?;
            return Ok(self.recalc.clone());
        }
        let del_end = at_col.saturating_add(count);
        if self.wb.sheets[sheet_idx].protected {
            self.check_unlocked(
                &self.wb.sheets[sheet_idx],
                MergedRange::clamped(
                    0,
                    at_col,
                    MAX_EXCEL_ROWS - 1,
                    del_end.min(MAX_EXCEL_COLS) - 1,
                ),
            )?;
        }
        check_opaque_table_collision(&self.wb.sheets[sheet_idx], |op| {
            op.range_hint.is_none_or(|r| at_col <= r.end_col)
        })?;
        let pass = self.filter_pass(Pass::AFTER_EDIT);
        self.run_recalc_transaction(
            ArrayBudgetProjection::DeleteCols {
                sheet: sheet_idx,
                at: at_col,
                del_end,
                count,
            },
            |wb| {
                let before = drawing_shift::axis_before(&wb.sheets[sheet_idx], false);
                let target_sheet_name = wb.sheets[sheet_idx].name.clone();
                let (deleted_tables, deleted_cols) = {
                    let sheet = &mut wb.sheets[sheet_idx];
                    sort_filter::shift_filter(sheet, at_col, count, false, true);
                    sheet.page_parts.shift(at_col, count, false, true);
                    sheet.shift_comments(at_col, count, false, true);
                    sheet.shift_scenarios(at_col, count, false, true);
                    spill::mend_ranges(sheet);
                    let known = results::known_results(sheet);
                    let old_cells = std::mem::take(&mut sheet.cells);
                    for ((r, c), mut cell) in old_cells {
                        if c >= at_col && c < del_end {
                            continue;
                        }
                        let nc = if c >= del_end { c - count } else { c };
                        if let Some(ar) = cell.array_range {
                            cell.array_range =
                                shift_merged_range_delete(ar, at_col, del_end, count, false);
                        }
                        sheet.cells.insert((r, nc), cell);
                    }
                    recompute_sheet_extents(sheet);
                    let moved = |n: u32| if n >= del_end { n - count } else { n };
                    let mut known = known;
                    known.retain(|(_, c)| !(at_col..del_end).contains(c));
                    let known = known.into_iter().map(|(r, c)| (r, moved(c)));
                    results::keep_known_results(sheet, known);

                    let last_col = sheet.columns.get(&(MAX_EXCEL_COLS - 1)).cloned();
                    let old_cols = std::mem::take(&mut sheet.columns);
                    for (c, spec) in old_cols {
                        if c >= at_col && c < del_end {
                            continue;
                        }
                        let nc = if c >= del_end { c - count } else { c };
                        sheet.columns.insert(nc, spec);
                    }
                    if let Some(spec) = last_col {
                        // Columns that are alike to the end of the sheet stay so.
                        for c in MAX_EXCEL_COLS - count.min(MAX_EXCEL_COLS)..MAX_EXCEL_COLS {
                            sheet.columns.insert(c, spec);
                        }
                    }
                    shrink_merges(&mut sheet.merged_cells, at_col, del_end, count, false);
                    let mut deleted_tables: Vec<(String, String)> = Vec::new();
                    let mut deleted_cols: Vec<(String, String, MergedRange, String)> = Vec::new();
                    sheet.tables.retain_mut(|tbl| {
                        if at_col > tbl.range.end_col {
                            return true;
                        }
                        let old_start_col = tbl.range.start_col;
                        let old_end_col = tbl.range.end_col;
                        let Some(new_range) =
                            shift_merged_range_delete(tbl.range, at_col, del_end, count, false)
                        else {
                            deleted_tables.push((tbl.display_name.clone(), tbl.name.clone()));
                            return false;
                        };
                        let mut col_op = None;
                        if del_end > old_start_col && at_col <= old_end_col {
                            let rel_start = at_col.saturating_sub(old_start_col);
                            let rel_end = (del_end - 1).min(old_end_col) - old_start_col;
                            col_op = Some(FilterColOp::Delete { rel_start, rel_end });
                            let disp = tbl.display_name.clone();
                            let internal = tbl.name.clone();
                            let mut idx = 0u32;
                            tbl.columns.retain(|tc| {
                                let c = old_start_col.saturating_add(idx);
                                idx = idx.saturating_add(1);
                                if c >= at_col && c < del_end {
                                    deleted_cols.push((
                                        disp.clone(),
                                        internal.clone(),
                                        new_range,
                                        tc.name.clone(),
                                    ));
                                    false
                                } else {
                                    true
                                }
                            });
                        }
                        tbl.range = new_range;
                        tbl.dirty = true;
                        let ns = tbl
                            .autofilter
                            .as_ref()
                            .map(|a| a.inherited_namespaces.clone())
                            .unwrap_or_default();
                        if let Some(mut af) = tbl.autofilter.take() {
                            tbl.autofilter =
                                shift_merged_range_delete(af.range, at_col, del_end, count, false)
                                    .map(|range| {
                                        af.range = range;
                                        remap_autofilter_xml(&mut af, col_op, None);
                                        shift_autofilter_nested_sort(
                                            &mut af,
                                            ShiftAxis::Col,
                                            at_col,
                                            -(count as i64),
                                        );
                                        af
                                    });
                        }
                        if let Some(sort_xml) = tbl.sort_state_xml.take() {
                            tbl.sort_state_xml = shift_sort_state_xml(
                                &sort_xml,
                                &ns,
                                ShiftAxis::Col,
                                at_col,
                                -(count as i64),
                            );
                        }
                        if tbl.columns.is_empty() {
                            deleted_tables.push((tbl.display_name.clone(), tbl.name.clone()));
                            false
                        } else {
                            true
                        }
                    });
                    (deleted_tables, deleted_cols)
                };
                for (disp, internal) in deleted_tables {
                    rewrite_workbook_structured_refs(
                        wb,
                        None,
                        &StructuredRefRewrite::DeleteTable {
                            deleted_table: &disp,
                        },
                    );
                    if !internal.eq_ignore_ascii_case(&disp) {
                        rewrite_workbook_structured_refs(
                            wb,
                            None,
                            &StructuredRefRewrite::DeleteTable {
                                deleted_table: &internal,
                            },
                        );
                    }
                }
                for (disp, internal, rng, col_name) in deleted_cols {
                    rewrite_workbook_structured_refs(
                        wb,
                        Some((sheet_idx, rng)),
                        &StructuredRefRewrite::DeleteColumn {
                            table_name: &disp,
                            deleted_col: &col_name,
                            rewrite_unqualified: true,
                        },
                    );
                    if !internal.eq_ignore_ascii_case(&disp) {
                        rewrite_workbook_structured_refs(
                            wb,
                            None,
                            &StructuredRefRewrite::DeleteColumn {
                                table_name: &internal,
                                deleted_col: &col_name,
                                rewrite_unqualified: false,
                            },
                        );
                    }
                }
                rewrite_all_sheet_formulas(wb, &target_sheet_name, at_col, -(count as i64), false);
                sort_filter::refresh_visibility(wb, sheet_idx, pass);
                drawing_shift::shift(
                    &mut wb.sheets[sheet_idx],
                    before,
                    drawing_shift::Shift {
                        at: at_col,
                        count,
                        rows: false,
                        delete: true,
                    },
                );
            },
        )
    }

    /// Set row height in logical pixels (`<= 0.0` hides the row; positive values clamp to `MIN_CELL_SIZE_PX`).
    pub fn set_row_height(&mut self, sheet_idx: usize, row: u32, height_px: f32) -> Result<()> {
        self.check_permission(sheet_idx, SheetPermission::FormatRows)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, row, 0)?;
        if !height_px.is_finite() {
            return Err(JadawelError::MalformedContent(
                "row height must be finite".to_string(),
            ));
        }
        self.push_undo_checkpoint();
        let entry = self.wb.sheets[sheet_idx].rows.entry(row).or_default();
        if height_px <= 0.0 {
            entry.hidden = true;
            entry.height_px = Some(0.0);
        } else {
            entry.hidden = false;
            entry.height_px = Some(height_px.clamp(MIN_CELL_SIZE_PX, 2000.0));
        }
        entry.fitted = false;
        Ok(())
    }

    /// Set column width in logical pixels (`<= 0.0` hides the column; positive values clamp to `MIN_CELL_SIZE_PX`).
    pub fn set_col_width(&mut self, sheet_idx: usize, col: u32, width_px: f32) -> Result<()> {
        self.check_permission(sheet_idx, SheetPermission::FormatColumns)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, 0, col)?;
        if !width_px.is_finite() {
            return Err(JadawelError::MalformedContent(
                "column width must be finite".to_string(),
            ));
        }
        self.push_undo_checkpoint();
        let entry = self.wb.sheets[sheet_idx].columns.entry(col).or_default();
        if width_px <= 0.0 {
            entry.hidden = true;
            entry.width_px = Some(0.0);
        } else {
            entry.hidden = false;
            // Excel max column width is 255 characters = 255 * 7 + 5 = 1790 logical px.
            entry.excel_width = None;
            entry.width_px = Some(width_px.clamp(MIN_CELL_SIZE_PX, 1790.0));
            entry.fitted = false;
        }
        Ok(())
    }

    /// Merge an inclusive rectangular range if it does not overlap an existing merged range.
    pub fn merge_cells(
        &mut self,
        sheet_idx: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
    ) -> Result<()> {
        self.merge_selection(
            sheet_idx,
            MergedRange {
                start_row: r1.min(r2),
                start_col: c1.min(c2),
                end_row: r1.max(r2),
                end_col: c1.max(c2),
            },
            false,
        )
    }

    /// Merge each row separately after validating the entire selection once.
    pub fn merge_across(&mut self, sheet_idx: usize, range: MergedRange) -> Result<()> {
        self.merge_selection(sheet_idx, range, true)
    }

    fn merge_selection(&mut self, sheet_idx: usize, mr: MergedRange, across: bool) -> Result<()> {
        self.check_permission(sheet_idx, SheetPermission::FormatCells)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, mr.start_row, mr.start_col)?;
        self.check_coords(sheet_idx, mr.end_row, mr.end_col)?;
        if across && mr.start_col == mr.end_col {
            return Ok(());
        }
        let sh = &self.wb.sheets[sheet_idx];
        self.check_pivot(sh, mr)?;
        if (mr.start_row..=mr.end_row).any(|r| sh.filtered_out(r)) {
            return Err(JadawelError::MalformedContent(
                "Select a visible row.".into(),
            ));
        }
        if mr.start_row == mr.end_row && mr.start_col == mr.end_col {
            return Ok(());
        }
        check_opaque_table_collision(&self.wb.sheets[sheet_idx], |op| {
            op.range_hint.is_none_or(|r| ranges_intersect(r, mr))
        })?;
        let overlaps = self.wb.sheets[sheet_idx]
            .merged_cells
            .iter()
            .any(|existing| {
                existing.start_row <= mr.end_row
                    && existing.end_row >= mr.start_row
                    && existing.start_col <= mr.end_col
                    && existing.end_col >= mr.start_col
            });
        if overlaps {
            return Err(JadawelError::MalformedContent(
                "merged range overlaps an existing merge".to_string(),
            ));
        }
        let touches_table = self.wb.sheets[sheet_idx]
            .tables
            .iter()
            .any(|t| ranges_intersect(t.range, mr));
        if touches_table {
            return Err(JadawelError::MalformedContent(
                MERGE_IN_TABLE_MESSAGE.to_string(),
            ));
        }
        self.push_undo_checkpoint();
        let merges = &mut self.wb.sheets[sheet_idx].merged_cells;
        if across {
            merges.extend((mr.start_row..=mr.end_row).map(|r| MergedRange {
                start_row: r,
                end_row: r,
                ..mr
            }));
        } else {
            merges.push(mr);
        }
        Ok(())
    }

    /// Unmerge any merged ranges intersecting `(r1, c1)..=(r2, c2)`.
    pub fn unmerge_cells(
        &mut self,
        sheet_idx: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
    ) -> Result<()> {
        self.check_permission(sheet_idx, SheetPermission::FormatCells)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, r1, c1)?;
        self.check_coords(sheet_idx, r2, c2)?;
        let (r_lo, r_hi) = (r1.min(r2), r1.max(r2));
        let (c_lo, c_hi) = (c1.min(c2), c1.max(c2));
        let sh = &self.wb.sheets[sheet_idx];
        if sh.merged_cells.iter().any(|m| {
            m.start_row <= r_hi
                && m.end_row >= r_lo
                && m.start_col <= c_hi
                && m.end_col >= c_lo
                && (m.start_row..=m.end_row).any(|r| sh.filtered_out(r))
        }) {
            return Err(JadawelError::MalformedContent(
                "Select a visible row.".into(),
            ));
        }
        self.push_undo_checkpoint();
        self.wb.sheets[sheet_idx].merged_cells.retain(|m| {
            !(m.start_row <= r_hi && m.end_row >= r_lo && m.start_col <= c_hi && m.end_col >= c_lo)
        });
        Ok(())
    }

    /// Add a new sheet with validated Excel sheet name rules (1..=31 chars, unique case-insensitively).
    pub fn add_sheet(&mut self, name: &str, rtl: bool) -> Result<usize> {
        self.check_structure()?;
        self.ensure_editable()?;
        if self.wb.sheets.len() >= MAX_SHEETS {
            return Err(JadawelError::SecurityLimit(
                "workbook sheet limit exceeded".to_string(),
            ));
        }
        let clean = validate_sheet_name(name, &self.wb.sheets, None)?;
        self.push_undo_checkpoint();
        let mut sheet = Sheet::new(clean);
        sheet.right_to_left = rtl;
        let idx = self.wb.sheets.len();
        self.wb.sheets.push(sheet);
        Ok(idx)
    }

    /// Reveal an ordinarily hidden sheet. Very hidden sheets remain private.
    pub fn show_sheet(&mut self, index: usize) -> Result<()> {
        self.check_structure()?;
        self.ensure_editable()?;
        if !self.wb.sheets.get(index).is_some_and(|s| s.can_unhide()) {
            return Err(JadawelError::MalformedContent("Invalid sheet".into()));
        }
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            wb.sheets[index].visibility = None;
        })?;
        Ok(())
    }

    /// Delete a sheet while keeping at least one visible sheet.
    pub fn delete_sheet(&mut self, sheet_idx: usize) -> Result<()> {
        self.check_structure()?;
        self.ensure_editable()?;
        if sheet_idx >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            ));
        }
        if self.wb.sheets.len() <= 1 {
            return Err(JadawelError::MalformedContent(
                "cannot delete the only remaining sheet".to_string(),
            ));
        }
        if !self
            .wb
            .sheets
            .iter()
            .enumerate()
            .any(|(i, s)| i != sheet_idx && s.is_visible())
        {
            return Err(JadawelError::MalformedContent(
                "Keep at least one sheet visible. Show another sheet before deleting this one."
                    .into(),
            ));
        }
        check_opaque_table_collision(&self.wb.sheets[sheet_idx], |_| true)?;
        self.run_recalc_transaction(ArrayBudgetProjection::DeleteSheet(sheet_idx), |wb| {
            let removed = wb.sheets.remove(sheet_idx);
            tracing::debug!(
                custom_views = wb.custom_views.len(),
                states = removed.views.states.len(),
                "a deleted sheet leaves the named views"
            );
            // What its slicers chose stays as a filter of the pivot tables.
            for slicer in &removed.slicers {
                let pivots = wb.sheets.iter_mut().flat_map(|s| s.summaries.values_mut());
                for pivot in pivots.filter(|pivot| pivot.slicers.contains(&slicer.id)) {
                    pivot.slicers.retain(|id| *id != slicer.id);
                    if pivot.filters.get(slicer.field).is_some_and(Vec::is_empty) {
                        pivot.filters.remove(slicer.field);
                    }
                }
            }
            let removed_name = removed.name;
            let removed_tables: Vec<(String, String)> = removed
                .tables
                .iter()
                .map(|t| (t.display_name.clone(), t.name.clone()))
                .collect();
            if sheet_idx == 0 {
                // Invalidate unqualified references in workbook-scoped defined names that targeted sheet 0.
                for expr in wb.defined_names.values_mut() {
                    // All rows go, and then the columns, for names of whole ones.
                    let mut updated = expr.clone();
                    for (count, is_row) in [(MAX_EXCEL_ROWS, true), (MAX_EXCEL_COLS, false)] {
                        let count = -i64::from(count);
                        updated = shift_formula_refs_scoped(
                            &updated,
                            &removed_name,
                            &removed_name,
                            0,
                            count,
                            is_row,
                        );
                    }
                    if updated != *expr {
                        *expr = updated;
                    }
                }
            }
            rewrite_sheet_name_in_formulas(wb, &removed_name, SheetChange::Deleted(sheet_idx));
            for (disp, internal) in removed_tables {
                rewrite_workbook_structured_refs(
                    wb,
                    None,
                    &StructuredRefRewrite::DeleteTable {
                        deleted_table: &disp,
                    },
                );
                if !internal.eq_ignore_ascii_case(&disp) {
                    rewrite_workbook_structured_refs(
                        wb,
                        None,
                        &StructuredRefRewrite::DeleteTable {
                            deleted_table: &internal,
                        },
                    );
                }
            }
        })?;
        Ok(())
    }

    /// Copy `sheet_idx` to a new sheet (assigning unique table IDs and names and rewriting
    /// formulas on the copied sheet to target the copied tables' new names), undoably.
    pub fn copy_sheet(&mut self, sheet_idx: usize, new_name: Option<&str>) -> Result<usize> {
        self.copy_from(None, sheet_idx, new_name)
    }

    fn copy_from(
        &mut self,
        foreign: Option<&Workbook>,
        sheet_idx: usize,
        new_name: Option<&str>,
    ) -> Result<usize> {
        self.check_structure()?;
        self.ensure_editable()?;
        let source = foreign
            .unwrap_or(&self.wb)
            .sheets
            .get(sheet_idx)
            .ok_or_else(|| JadawelError::MalformedContent("sheet index out of bounds".into()))?;
        if self.wb.sheets.len() >= MAX_SHEETS {
            return Err(JadawelError::SecurityLimit(
                "workbook sheet limit exceeded".to_string(),
            ));
        }
        // The copy would not have it, and nobody would know.
        check_opaque_table_collision(source, |_| true)?;
        if !crate::chart_parts::can_copy(source) {
            return Err(JadawelError::MalformedContent(
                "This sheet has a styled chart or diagram that cannot be copied.".to_string(),
            ));
        }
        let added_cells = source.cells.len();
        if self.total_cells().saturating_add(added_cells) > self.wb.max_cells() {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".to_string(),
            ));
        }
        let target_name = match new_name {
            Some(raw) => validate_sheet_name(raw, &self.wb.sheets, None)?,
            None => {
                let base = &source.name;
                let mut n = 2u32;
                loop {
                    let suffix = format!(" ({n})");
                    let max_base_chars = 31usize.saturating_sub(suffix.chars().count());
                    let stem: String = base.chars().take(max_base_chars).collect();
                    let cand = format!("{stem}{suffix}");
                    if validate_sheet_name(&cand, &self.wb.sheets, None).is_ok() {
                        break cand;
                    }
                    n = n.saturating_add(1);
                }
            }
        };

        let mut new_idx = 0usize;
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            let mut dup = foreign.unwrap_or(wb).sheets[sheet_idx].clone();
            // A copy does not inherit the source sheet's VML relationships.
            dup.page_parts.pictures.clear();
            dup.excel_view.view.remove("tabSelected");
            // The named views know the original only.
            for view in &foreign.unwrap_or(wb).custom_views {
                dup.forget_view(view);
            }
            dup.views = Default::default();
            dup.slicers.clear();
            for pivot in dup.summaries.values_mut() {
                pivot.slicers.clear();
            }
            if foreign.is_some() {
                dup.threads.clear();
            }
            if let Some(other) = foreign {
                sheets::detach(&mut dup, other, wb);
            }
            crate::chart_parts::copy_targets(&mut dup, wb);
            let source_name = dup.name.clone();
            let mut drawings = crate::chart_parts::Rewriter::for_a_copy();
            dup.rewrite_sparks(
                |f| replace_sheet_refs_in_formula(f, &source_name, Some(&target_name)),
                false,
            );
            drawings.sheet(&mut dup, |f| {
                replace_sheet_refs_in_formula(f, &source_name, Some(&target_name))
            });
            drawings.finish(wb);
            // The copy is saved next to the original.
            if wb.drawing_change == DrawingChange::None {
                wb.drawing_change = DrawingChange::Rewritten;
            }
            dup.name = target_name.clone();
            if foreign.is_none() {
                let copied = crate::keep::Copied::of(wb, &wb.sheets[sheet_idx], &target_name);
                dup.copied = Some(Arc::new(copied));
            }
            for formula in dup
                .cells
                .busy_mut()
                .filter_map(|(_, cell)| cell.formula.as_mut())
            {
                let new = replace_sheet_refs_in_formula(formula, &source_name, Some(&target_name));
                if new != formula.as_ref() {
                    *formula = Arc::from(new);
                }
            }
            for column in dup.tables.iter_mut().flat_map(|table| &mut table.columns) {
                for expr in [
                    &mut column.calculated_column_formula,
                    &mut column.totals_row_formula,
                ]
                .into_iter()
                .flatten()
                {
                    *expr = replace_sheet_refs_in_formula(expr, &source_name, Some(&target_name));
                }
            }
            // Its print area, for example, is on the copy.
            for expr in dup.local_names.values_mut() {
                *expr = replace_sheet_refs_in_formula(expr, &source_name, Some(&target_name));
            }
            let own = |family| match foreign {
                Some(other) => crate::keep::for_transfer(
                    other,
                    sheet_idx,
                    &target_name,
                    family,
                    wb.steps.len(),
                ),
                None => crate::keep::rules_for_copy(wb, sheet_idx, &target_name, family),
            };
            dup.rules = own(crate::keep::Family::Formats);
            dup.entry_rules = own(crate::keep::Family::Entries);

            let mut next_id = wb.next_table_id();
            // Also the names of the workbook that the sheet comes from. Its formulas use them, and
            // some come along. A table with one of them would take its formulas, or lose its own.
            let mut used_names = HashSet::new();
            for book in [Some(&*wb), foreign].into_iter().flatten() {
                used_names.extend(book.defined_names.keys().map(|k| k.to_lowercase()));
                for sheet in &book.sheets {
                    used_names.extend(sheet.local_names.keys().map(|k| k.to_lowercase()));
                    for table in &sheet.tables {
                        used_names.insert(table.name.to_lowercase());
                        used_names.insert(table.display_name.to_lowercase());
                    }
                }
            }
            let mut renames: Vec<(String, String, String)> = Vec::new();
            for tbl in &mut dup.tables {
                let old_disp = tbl.display_name.clone();
                let old_internal = tbl.name.clone();
                tbl.id = next_id;
                next_id = next_id.saturating_add(1);
                let new_tname = allocate_excel_table_copy_name(&old_disp, &used_names);
                used_names.insert(new_tname.to_lowercase());
                tbl.name = new_tname.clone();
                tbl.display_name = new_tname.clone();
                tbl.dirty = true;
                // Give the copy its own identity. Relationships inside the table are
                // scoped to its part and still point at the shared metadata.
                if let Some(mut rp) = tbl.raw_part.take() {
                    rp.part_path = None;
                    rp.rel_id = None;
                    rp.rel_target = None;
                    if let Some(patched) = crate::table_xml::patch_table_xml(
                        &rp.xml,
                        tbl,
                        tbl.id,
                        &tbl.name,
                        &tbl.display_name,
                        &tbl.columns,
                        usize::MAX,
                        true,
                        &wb.own_functions,
                    ) {
                        rp.xml = patched;
                        tbl.raw_part = Some(rp);
                    }
                }
                renames.push((old_disp, old_internal, new_tname));
            }
            // A defined name goes before a table, where the formulas were written.
            let shadowed: HashSet<_> = foreign
                .unwrap_or(wb)
                .defined_names
                .keys()
                .chain(dup.local_names.keys())
                .map(|k| k.to_lowercase())
                .collect();
            let rewrite_copy = |expr: &str, act: &StructuredRefRewrite<'_>| {
                crate::table_xml::rewrite_references(expr, Some(act), |id| {
                    !shadowed.contains(&id.to_lowercase())
                })
            };
            // Rewrite formulas on the copied sheet to target the copied tables' new names.
            for (old_disp, old_internal, new_tname) in &renames {
                let act1 = StructuredRefRewrite::RenameTable {
                    old_table: old_disp,
                    new_table: new_tname,
                };
                for (_, cell) in dup.cells.busy_mut() {
                    if let Some(ref f) = cell.formula {
                        let mut updated = rewrite_copy(f, &act1);
                        if !old_internal.eq_ignore_ascii_case(old_disp) {
                            updated = rewrite_copy(
                                &updated,
                                &StructuredRefRewrite::RenameTable {
                                    old_table: old_internal,
                                    new_table: new_tname,
                                },
                            );
                        }
                        if updated != f.as_ref() {
                            cell.formula = Some(Arc::from(updated));
                        }
                    }
                }
                for expr in dup.local_names.values_mut() {
                    let mut updated = rewrite_copy(expr, &act1);
                    if !old_internal.eq_ignore_ascii_case(old_disp) {
                        updated = rewrite_copy(
                            &updated,
                            &StructuredRefRewrite::RenameTable {
                                old_table: old_internal,
                                new_table: new_tname,
                            },
                        );
                    }
                    if updated != *expr {
                        *expr = updated;
                    }
                }
                for tbl in &mut dup.tables {
                    for col in &mut tbl.columns {
                        if let Some(ref f) = col.calculated_column_formula {
                            let mut updated = rewrite_copy(f, &act1);
                            if !old_internal.eq_ignore_ascii_case(old_disp) {
                                updated = rewrite_copy(
                                    &updated,
                                    &StructuredRefRewrite::RenameTable {
                                        old_table: old_internal,
                                        new_table: new_tname,
                                    },
                                );
                            }
                            if updated != *f {
                                col.calculated_column_formula = Some(updated);
                            }
                        }
                        if let Some(ref f) = col.totals_row_formula {
                            let mut updated = rewrite_copy(f, &act1);
                            if !old_internal.eq_ignore_ascii_case(old_disp) {
                                updated = rewrite_copy(
                                    &updated,
                                    &StructuredRefRewrite::RenameTable {
                                        old_table: old_internal,
                                        new_table: new_tname,
                                    },
                                );
                            }
                            if updated != *f {
                                col.totals_row_formula = Some(updated);
                            }
                        }
                    }
                }
                let mut drawings = crate::chart_parts::Rewriter::default();
                drawings.sheet(&mut dup, |f| {
                    let updated = rewrite_copy(f, &act1);
                    if old_internal.eq_ignore_ascii_case(old_disp) {
                        updated
                    } else {
                        rewrite_copy(
                            &updated,
                            &StructuredRefRewrite::RenameTable {
                                old_table: old_internal,
                                new_table: new_tname,
                            },
                        )
                    }
                });
                drawings.finish(wb);
            }
            let names = sheets::names_for_copy(
                foreign.unwrap_or(wb),
                sheet_idx,
                &dup.local_names,
                |expr| {
                    let mut new =
                        replace_sheet_refs_in_formula(expr, &source_name, Some(&target_name));
                    for (old_disp, old_internal, new_table) in &renames {
                        for old_table in [old_disp, old_internal] {
                            let act = StructuredRefRewrite::RenameTable {
                                old_table,
                                new_table,
                            };
                            new = rewrite_copy(&new, &act);
                        }
                    }
                    new
                },
            );
            for (name, expr) in names {
                if foreign
                    .unwrap_or(wb)
                    .hidden_names
                    .contains(&name.to_lowercase())
                {
                    dup.hidden_names.insert(name.to_lowercase());
                }
                if let Some(attrs) = foreign.unwrap_or(wb).name_attributes.get(&name) {
                    dup.name_attributes.insert(name.clone(), attrs.clone());
                }
                dup.local_names.insert(name, expr);
            }
            if let Some(other) = foreign {
                // When the name stays the same the rewrite above cannot detect a self reference.
                let local = sheets::names_for_copy(other, sheet_idx, &dup.local_names, |expr| {
                    replace_sheet_refs_in_formula(expr, &source_name, None)
                });
                for (name, _) in local {
                    if let Some(expr) = other.defined_names.get(&name) {
                        if other.hidden_names.contains(&name.to_lowercase()) {
                            dup.hidden_names.insert(name.to_lowercase());
                        }
                        if let Some(attrs) = other.name_attributes.get(&name) {
                            dup.name_attributes.insert(name.clone(), attrs.clone());
                        }
                        dup.local_names.insert(name, expr.clone());
                    }
                }
            }
            new_idx = wb.sheets.len();
            wb.sheets.push(dup);
        })?;
        Ok(new_idx)
    }

    /// Rename sheet `sheet_idx`, updating cross-sheet formula references and recalculating caches.
    pub fn rename_sheet(&mut self, sheet_idx: usize, new_name: &str) -> Result<()> {
        self.check_structure()?;
        self.ensure_editable()?;
        if sheet_idx >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            ));
        }
        let clean = validate_sheet_name(new_name, &self.wb.sheets, Some(sheet_idx))?;
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            let old_name = std::mem::replace(&mut wb.sheets[sheet_idx].name, clean.clone());
            rewrite_sheet_name_in_formulas(wb, &old_name, SheetChange::Renamed(&clean));
        })?;
        Ok(())
    }

    /// Toggle right-to-left sheet layout direction.
    pub fn set_sheet_rtl(&mut self, sheet_idx: usize, rtl: bool) -> Result<()> {
        self.ensure_editable()?;
        if sheet_idx >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            ));
        }
        self.push_undo_checkpoint();
        self.wb.sheets[sheet_idx].right_to_left = rtl;
        Ok(())
    }

    pub fn change_view(&mut self, sheet_idx: usize, change: crate::ViewChange) -> Result<()> {
        self.ensure_editable()?;
        let (row, col) = if let crate::ViewChange::Split(s) = change {
            s.leading
        } else {
            (0, 0)
        };
        self.check_coords(sheet_idx, row, col)?;
        self.push_undo_checkpoint();
        self.wb.sheets[sheet_idx].change_view(change);
        Ok(())
    }

    /// Configure frozen header rows and columns on `sheet_idx`.
    pub fn set_freeze_panes(
        &mut self,
        sheet_idx: usize,
        frozen_rows: u32,
        frozen_cols: u32,
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, frozen_rows, frozen_cols)?;
        let sheet = &self.wb.sheets[sheet_idx];
        if sheet.freeze_panes.frozen_rows == frozen_rows
            && sheet.freeze_panes.frozen_cols == frozen_cols
            && (frozen_rows > 0 || frozen_cols > 0)
        {
            return Ok(());
        }
        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[sheet_idx];
        // A split window must not return when a new freeze is later removed.
        sheet.excel_view.pane = None;
        sheet.excel_view.selections = sheet
            .excel_view
            .selections
            .iter()
            .filter(|s| !s.contains_key("pane"))
            .cloned()
            .collect();
        sheet.freeze_panes = FreezePanes {
            frozen_rows,
            frozen_cols,
        };
        Ok(())
    }

    /// Apply all page settings as a single undoable change.
    pub fn set_page_settings(
        &mut self,
        index: usize,
        settings: &crate::page_setup::PageSettings,
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(index, 0, 0)?;
        let old = self.wb.sheets[index].page_settings();
        let (areas, titles) = settings
            .validate(&old)
            .ok_or_else(|| crate::JadawelError::MalformedContent("Invalid page settings".into()))?;
        self.push_undo_checkpoint();
        settings.apply(&mut self.wb.sheets[index], &old, &areas, titles);
        Ok(())
    }

    /// Choose the ranges of `sheet_idx` that are printed. None of them means all of it.
    pub fn set_print_area(
        &mut self,
        sheet_idx: usize,
        areas: &[crate::model::MergedRange],
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, 0, 0)?;
        self.push_undo_checkpoint();
        self.wb.sheets[sheet_idx].name_print_area(areas);
        Ok(())
    }

    /// Format an inclusive rectangular range as a worksheet [`Table`], returning its
    /// workbook-unique positive table ID.
    ///
    /// Refuses ranges that overlap an existing table or any merged cell.
    pub fn create_table(
        &mut self,
        sheet_idx: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
        opts: TableCreateOptions,
    ) -> Result<u32> {
        self.require_unprotected(sheet_idx)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, r1, c1)?;
        self.check_coords(sheet_idx, r2, c2)?;
        let range = MergedRange::clamped(r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2));
        self.create_table_since(None, sheet_idx, range, opts)
    }

    /// The same as a part of an edit that began with the workbook in `start`. Formulas are
    /// compared with what they were then.
    fn create_table_since(
        &mut self,
        start: Option<&Workbook>,
        sheet_idx: usize,
        range: MergedRange,
        opts: TableCreateOptions,
    ) -> Result<u32> {
        if opts.header_row && opts.total_row && range.start_row == range.end_row {
            return Err(JadawelError::MalformedContent(
                "A table with both a header row and a total row needs at least two rows."
                    .to_string(),
            ));
        }
        let width = range
            .end_col
            .saturating_sub(range.start_col)
            .saturating_add(1) as usize;
        self.check_pivot(&self.wb.sheets[sheet_idx], range)?;
        if width > MAX_TABLE_COLUMNS {
            return Err(JadawelError::SecurityLimit(format!(
                "table column count {width} exceeds limit {MAX_TABLE_COLUMNS}"
            )));
        }
        if self.wb.sheets[sheet_idx].tables.len() >= MAX_TABLES_PER_SHEET {
            return Err(JadawelError::SecurityLimit(format!(
                "worksheet table count exceeds limit {MAX_TABLES_PER_SHEET}"
            )));
        }
        if self.wb.sheets[sheet_idx]
            .tables
            .iter()
            .any(|t| ranges_intersect(t.range, range))
        {
            return Err(JadawelError::MalformedContent(
                TABLE_OVERLAP_MESSAGE.to_string(),
            ));
        }
        check_opaque_table_collision(&self.wb.sheets[sheet_idx], |op| {
            op.range_hint.is_none_or(|r| ranges_intersect(r, range))
        })?;
        if self.wb.sheets[sheet_idx]
            .merged_cells
            .iter()
            .any(|&m| ranges_intersect(m, range))
        {
            return Err(JadawelError::MalformedContent(
                TABLE_MERGE_MESSAGE.to_string(),
            ));
        }
        if opts.header_row {
            self.check_content_edit(
                sheet_idx,
                MergedRange::clamped(
                    range.start_row,
                    range.start_col,
                    range.start_row,
                    range.end_col,
                ),
            )?;
            let missing_headers = (range.start_col..=range.end_col)
                .filter(|&c| {
                    self.wb.sheets[sheet_idx]
                        .get_cell(range.start_row, c)
                        .is_none()
                })
                .count();
            if self.total_cells().saturating_add(missing_headers) > self.wb.max_cells() {
                return Err(JadawelError::SecurityLimit(
                    "workbook cell budget exceeded".to_string(),
                ));
            }
        }

        let table_name = match opts.name.as_deref() {
            Some(raw) => {
                let valid = validate_table_name(raw)?;
                if self.wb.table_name_in_use(&valid, None) {
                    return Err(JadawelError::MalformedContent(
                        "Table name already exists.".to_string(),
                    ));
                }
                valid
            }
            None => self.wb.next_table_name(),
        };
        let table_id = self.wb.next_table_id();

        let mut columns = Vec::with_capacity(width);
        let mut used_col_names = HashSet::new();
        for (i, c) in (range.start_col..=range.end_col).enumerate() {
            let preferred = if opts.header_row {
                let txt = shown_text(&self.wb, sheet_idx, range.start_row, c);
                (!txt.trim().is_empty()).then(|| to_column(&txt).into_owned())
            } else {
                None
            };
            let cname = unique_column_name_against(preferred.as_deref(), &used_col_names);
            used_col_names.insert(cname.to_lowercase());
            columns.push(TableColumn::new((i as u32) + 1, cname));
        }

        let autofilter = opts.header_row.then(|| {
            let af_end_row = if opts.total_row {
                range.end_row.saturating_sub(1).max(range.start_row)
            } else {
                range.end_row
            };
            TableAutoFilter::simple(MergedRange {
                end_row: af_end_row,
                ..range
            })
        });

        let table = Table {
            id: table_id,
            name: table_name.clone(),
            display_name: table_name,
            range,
            header_row: opts.header_row,
            total_row: opts.total_row,
            totals_row_shown: opts.total_row,
            banded_rows: opts.banded_rows,
            banded_columns: opts.banded_columns,
            first_column: opts.first_column,
            last_column: opts.last_column,
            style_id: opts.style_id,
            columns,
            autofilter,
            sort_state_xml: None,
            header_row_dxf_id: None,
            data_dxf_id: None,
            totals_row_dxf_id: None,
            table_border_dxf_id: None,
            header_row_border_dxf_id: None,
            totals_row_border_dxf_id: None,
            raw_part: None,
            dirty: true,
        };

        if table.total_row {
            let line = MergedRange {
                start_row: range.end_row,
                ..range
            };
            let header = MergedRange {
                end_row: range.start_row,
                ..range
            };
            // The header takes the place of a formula, and its results go with it.
            let goes = |(row, col)| table.header_row && header.contains(row, col);
            results::check_no_results(&self.wb.sheets[sheet_idx], line, goes)?;
        }
        let old_results = if table.header_row {
            let cols = range.start_col..=range.end_col;
            self.check_results(sheet_idx, || {
                cols.map(|col| (range.start_row, col)).collect()
            })?
        } else {
            results::OldResults::default()
        };
        let change = |wb: &mut Workbook| {
            if !old_results.is_empty() {
                old_results.take_away(wb);
            }
            if table.header_row {
                for (i, col) in table.columns.iter().enumerate() {
                    let c = table.range.start_col.saturating_add(i as u32);
                    let existing_style = wb.sheets[sheet_idx]
                        .get_cell(table.range.start_row, c)
                        .map_or(0, |cell| cell.style_id);
                    wb.sheets[sheet_idx].set_cell(
                        table.range.start_row,
                        c,
                        Cell {
                            value: CellValue::text(column_text(&col.name)),
                            formula: None,
                            style_id: existing_style,
                            ..Cell::default()
                        },
                    );
                }
            }
            wb.sheets[sheet_idx].tables.push(table);
        };
        let check = |edit: &Self, before: &Workbook, report: &RecalcReport| {
            let before = start.unwrap_or(before);
            // Somebody who selects results makes a table of them, and the formula says so.
            let mut selected = spill::claims(&before.sheets[sheet_idx]);
            selected.retain(|(_, area)| ranges_intersect(*area, range));
            let selected = selected.into_iter().map(|(at, _)| at).collect();
            edit.check_room(sheet_idx, before, report, &selected, |at| at)
        };
        self.run_checked_transaction(ArrayBudgetProjection::None, change, check)?;
        Ok(table_id)
    }

    /// Remove a worksheet table ("Convert to Range") while keeping all cell values intact.
    pub fn remove_table(&mut self, sheet_idx: usize, table_id: u32) -> Result<()> {
        self.require_unprotected(sheet_idx)?;
        self.ensure_editable()?;
        if sheet_idx >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            ));
        }
        let pos = self.wb.sheets[sheet_idx]
            .tables
            .iter()
            .position(|t| t.id == table_id)
            .ok_or_else(|| JadawelError::MalformedContent("Table not found.".to_string()))?;
        let pass = self.filter_pass(Pass::AFTER_EDIT);
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            let old = wb.sheets[sheet_idx].tables.remove(pos);
            let mut drawings = crate::chart_parts::Rewriter::default();
            for sheet in &mut wb.sheets {
                drawings.sheet(sheet, |f| {
                    crate::table_xml::rewrite_structured_refs_in_formula(
                        f,
                        &crate::table_xml::StructuredRefRewrite::DeleteTable {
                            deleted_table: &old.name,
                        },
                    )
                });
            }
            drawings.finish(wb);
            sort_filter::refresh_visibility(wb, sheet_idx, pass);
        })?;
        Ok(())
    }

    /// Change a table's style identifier (built-in Excel name or custom style name).
    pub fn set_table_style(
        &mut self,
        sheet_idx: usize,
        table_id: u32,
        style_id: Option<String>,
    ) -> Result<()> {
        self.update_table_options(
            sheet_idx,
            table_id,
            &TableOptionsPatch {
                style_id: Some(style_id),
                ..Default::default()
            },
        )
    }

    /// Update table display options (header/total row, banding, first/last column, style).
    /// A new header or total row is refused if it leaves no room for the results of a formula.
    pub fn update_table_options(
        &mut self,
        sheet_idx: usize,
        table_id: u32,
        patch: &TableOptionsPatch,
    ) -> Result<()> {
        self.set_table_options(sheet_idx, table_id, patch, true)
    }

    /// With `checks` off, the caller looks at the room for results when its step is done.
    fn set_table_options(
        &mut self,
        sheet_idx: usize,
        table_id: u32,
        patch: &TableOptionsPatch,
        checks: bool,
    ) -> Result<()> {
        self.require_unprotected(sheet_idx)?;
        self.ensure_editable()?;
        if sheet_idx >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            ));
        }
        let pos = self.wb.sheets[sheet_idx]
            .tables
            .iter()
            .position(|t| t.id == table_id)
            .ok_or_else(|| JadawelError::MalformedContent("Table not found.".to_string()))?;

        let mut next = self.wb.sheets[sheet_idx].tables[pos].clone();
        let had_total = next.total_row;
        if let Some(b) = patch.banded_rows {
            next.banded_rows = b;
        }
        if let Some(b) = patch.banded_columns {
            next.banded_columns = b;
        }
        if let Some(b) = patch.first_column {
            next.first_column = b;
        }
        if let Some(b) = patch.last_column {
            next.last_column = b;
        }
        if let Some(ref sid) = patch.style_id {
            next.style_id = sid.clone();
        }

        if let Some(want_total) = patch.total_row {
            if want_total && !next.total_row {
                let new_end_row = next.range.end_row.checked_add(1).ok_or_else(|| {
                    JadawelError::SecurityLimit("table cannot extend past Excel row limit".into())
                })?;
                if new_end_row >= MAX_EXCEL_ROWS {
                    return Err(JadawelError::SecurityLimit(
                        "table cannot extend past Excel row limit".to_string(),
                    ));
                }
                let added_row = MergedRange::clamped(
                    new_end_row,
                    next.range.start_col,
                    new_end_row,
                    next.range.end_col,
                );
                if self.wb.sheets[sheet_idx]
                    .tables
                    .iter()
                    .enumerate()
                    .any(|(i, t)| i != pos && ranges_intersect(t.range, added_row))
                {
                    return Err(JadawelError::MalformedContent(
                        TABLE_OVERLAP_MESSAGE.to_string(),
                    ));
                }
                if self.wb.sheets[sheet_idx]
                    .merged_cells
                    .iter()
                    .any(|&m| ranges_intersect(m, added_row))
                {
                    return Err(JadawelError::MalformedContent(
                        TABLE_MERGE_MESSAGE.to_string(),
                    ));
                }
                results::check_no_results(&self.wb.sheets[sheet_idx], added_row, |_| false)?;
                next.range.end_row = new_end_row;
                next.total_row = true;
                next.totals_row_shown = true;
            } else if !want_total && next.total_row {
                if next.range.end_row > next.range.start_row {
                    next.range.end_row -= 1;
                }
                next.total_row = false;
                next.totals_row_shown = false;
            }
        }

        let sync_headers = if let Some(want_header) = patch.header_row {
            if want_header && !next.header_row {
                if next.total_row && next.range.start_row == next.range.end_row {
                    return Err(JadawelError::MalformedContent(
                        "A table with both a header row and a total row needs at least two rows."
                            .to_string(),
                    ));
                }
                next.header_row = true;
                if next.autofilter.is_none() {
                    let af_end = if next.total_row {
                        next.range
                            .end_row
                            .saturating_sub(1)
                            .max(next.range.start_row)
                    } else {
                        next.range.end_row
                    };
                    next.autofilter = Some(TableAutoFilter::simple(MergedRange {
                        end_row: af_end,
                        ..next.range
                    }));
                }
                true
            } else if !want_header && next.header_row {
                next.header_row = false;
                next.autofilter = None;
                false
            } else {
                false
            }
        } else {
            false
        };
        next.dirty = true;
        if let Some(ref mut af) = next.autofilter {
            let af_end = if next.total_row {
                next.range
                    .end_row
                    .saturating_sub(1)
                    .max(next.range.start_row)
            } else {
                next.range.end_row
            };
            if af.range.end_row != af_end {
                af.range.end_row = af_end;
                remap_autofilter_xml(af, None, None);
            }
        }

        if sync_headers {
            self.check_content_edit(
                sheet_idx,
                MergedRange::clamped(
                    next.range.start_row,
                    next.range.start_col,
                    next.range.start_row,
                    next.range.end_col,
                ),
            )?;
            let missing_headers = (next.range.start_col..=next.range.end_col)
                .filter(|&c| {
                    self.wb.sheets[sheet_idx]
                        .get_cell(next.range.start_row, c)
                        .is_none()
                })
                .count();
            if self.total_cells().saturating_add(missing_headers) > self.wb.max_cells() {
                return Err(JadawelError::SecurityLimit(
                    "workbook cell budget exceeded".to_string(),
                ));
            }
            let cols = next.range.start_col..=next.range.end_col;
            let header = next.range.start_row;
            let old_results =
                self.check_results(sheet_idx, || cols.map(|col| (header, col)).collect())?;
            let pass = self.filter_pass(Pass::AFTER_EDIT);
            let change = |wb: &mut Workbook| {
                if !old_results.is_empty() {
                    old_results.take_away(wb);
                }
                let mut used = HashSet::new();
                for (i, col) in next.columns.iter_mut().enumerate() {
                    let c = next.range.start_col.saturating_add(i as u32);
                    let txt = shown_text(wb, sheet_idx, next.range.start_row, c);
                    let pref = (!txt.trim().is_empty())
                        .then(|| to_column(&txt))
                        .or_else(|| (!col.name.trim().is_empty()).then(|| (&*col.name).into()));
                    let cname = unique_column_name_against(pref.as_deref(), &used);
                    used.insert(cname.to_lowercase());
                    col.name = cname.clone();
                    let style_id = wb.sheets[sheet_idx]
                        .get_cell(next.range.start_row, c)
                        .map_or(0, |cell| cell.style_id);
                    wb.sheets[sheet_idx].set_cell(
                        next.range.start_row,
                        c,
                        Cell {
                            value: CellValue::text(column_text(&cname)),
                            formula: None,
                            style_id,
                            ..Cell::default()
                        },
                    );
                }
                wb.sheets[sheet_idx].tables[pos] = next;
                sort_filter::refresh_visibility(wb, sheet_idx, pass);
            };
            let check = |edit: &Self, before: &Workbook, report: &RecalcReport| {
                if !checks {
                    return Ok(());
                }
                edit.check_room(sheet_idx, before, report, &HashSet::new(), |at| at)
            };
            self.run_checked_transaction(ArrayBudgetProjection::None, change, check)?;
            return Ok(());
        }
        let checks = checks && next.total_row && !had_total;
        let change = |edit: &mut Self| -> Result<()> {
            edit.note_inputs();
            edit.push_undo_checkpoint();
            let totals = totals::Totals::of(&edit.wb);
            edit.wb.sheets[sheet_idx].tables[pos] = next;
            totals.follow(&mut edit.wb);
            let pass = edit.filter_pass(Pass::AFTER_EDIT);
            sort_filter::refresh_visibility(&mut edit.wb, sheet_idx, pass);
            edit.recalc = edit.recalculate()?;
            Ok(())
        };
        if !checks {
            return change(self);
        }
        let before = self.snapshot();
        self.as_one_step(|edit| {
            change(edit)?;
            edit.check_room(sheet_idx, &before, &edit.recalc, &HashSet::new(), |at| at)
        })
    }

    /// Rename a worksheet table with Excel name validation and workbook-wide uniqueness check,
    /// rewriting all structured references across all sheets, tables, and defined names in the
    /// same undo step.
    pub fn rename_table(&mut self, sheet_idx: usize, table_id: u32, new_name: &str) -> Result<()> {
        self.require_unprotected(sheet_idx)?;
        self.ensure_editable()?;
        if sheet_idx >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            ));
        }
        let pos = self.wb.sheets[sheet_idx]
            .tables
            .iter()
            .position(|t| t.id == table_id)
            .ok_or_else(|| JadawelError::MalformedContent("Table not found.".to_string()))?;
        let valid = validate_table_name(new_name)?;
        if self.wb.table_name_in_use(&valid, Some(table_id)) {
            return Err(JadawelError::MalformedContent(
                "Table name already exists.".to_string(),
            ));
        }
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            let tbl = &mut wb.sheets[sheet_idx].tables[pos];
            let old_disp = tbl.display_name.clone();
            let old_internal = tbl.name.clone();
            tbl.name = valid.clone();
            tbl.display_name = valid.clone();
            tbl.dirty = true;
            rewrite_workbook_structured_refs(
                wb,
                None,
                &StructuredRefRewrite::RenameTable {
                    old_table: &old_disp,
                    new_table: &valid,
                },
            );
            if !old_internal.eq_ignore_ascii_case(&old_disp) {
                rewrite_workbook_structured_refs(
                    wb,
                    None,
                    &StructuredRefRewrite::RenameTable {
                        old_table: &old_internal,
                        new_table: &valid,
                    },
                );
            }
        })?;
        Ok(())
    }
}

/// A name for the copy of a table, as Excel gives it: `Sales2` for `Sales`. A long name gives up
/// its end for the number, so that the new one has at most [`MAX_TABLE_NAME_CHARS`] units of
/// UTF-16. Those are never fewer than its characters, which [`validate_table_name`] counts.
fn allocate_excel_table_copy_name(base: &str, used_lower: &HashSet<String>) -> String {
    // A file can have a table with a name that no table may have.
    let base = validate_table_name(base).unwrap_or_else(|_| "Table".into());
    let with_end = |end: String| {
        let mut room = MAX_TABLE_NAME_CHARS - end.len();
        let fits = base.chars().take_while(|ch| {
            let left = room.checked_sub(ch.len_utf16());
            room = left.unwrap_or(0);
            left.is_some()
        });
        fits.collect::<String>() + &end
    };
    // Numbers of the same length give different names, and only so many names are in use. So one
    // is free long before the numbers end.
    let mut n = 2u64;
    loop {
        // With a number at its end, a name such as `AB` would be a cell. This one never is.
        let plain = with_end(n.to_string());
        let name = match validate_table_name(&plain) {
            Ok(name) => name,
            Err(_) => with_end(format!("_{n}")),
        };
        if !used_lower.contains(&name.to_lowercase()) {
            return name;
        }
        n += 1;
    }
}

fn check_opaque_table_collision(
    sheet: &Sheet,
    collides: impl Fn(&OpaqueTablePart) -> bool,
) -> Result<()> {
    if let Some(op) = sheet.opaque_tables.iter().find(|op| collides(op)) {
        let label = op
            .name_hint
            .as_deref()
            .or_else(|| op.part_path.as_deref().and_then(|p| p.rsplit('/').next()))
            .unwrap_or("table");
        return Err(JadawelError::MalformedContent(format!(
            "{OPAQUE_TABLE_COLLISION_PREFIX} (\u{2068}{label}\u{2069}) that cannot be safely updated."
        )));
    }
    Ok(())
}

fn rewrite_workbook_structured_refs(
    wb: &mut Workbook,
    owning_table: Option<(usize, MergedRange)>,
    action: &StructuredRefRewrite<'_>,
) {
    wb.references.1 = new_reference_state();
    // Formulas name a column by its text.
    let (old, new);
    let action = &match action {
        StructuredRefRewrite::RenameColumn {
            table_name,
            old_col,
            new_col,
            rewrite_unqualified,
        } => {
            (old, new) = (column_text(old_col), column_text(new_col));
            StructuredRefRewrite::RenameColumn {
                table_name,
                old_col: &old,
                new_col: &new,
                rewrite_unqualified: *rewrite_unqualified,
            }
        }
        StructuredRefRewrite::DeleteColumn {
            table_name,
            deleted_col,
            rewrite_unqualified,
        } => {
            old = column_text(deleted_col);
            StructuredRefRewrite::DeleteColumn {
                table_name,
                deleted_col: &old,
                rewrite_unqualified: *rewrite_unqualified,
            }
        }
        other => other.clone(),
    };
    let qualified_only = match action {
        StructuredRefRewrite::RenameColumn {
            table_name,
            old_col,
            new_col,
            ..
        } => StructuredRefRewrite::RenameColumn {
            table_name,
            old_col,
            new_col,
            rewrite_unqualified: false,
        },
        StructuredRefRewrite::DeleteColumn {
            table_name,
            deleted_col,
            ..
        } => StructuredRefRewrite::DeleteColumn {
            table_name,
            deleted_col,
            rewrite_unqualified: false,
        },
        other => other.clone(),
    };

    let shadowed = match action {
        StructuredRefRewrite::RenameTable { old_table, .. } => Some(old_table.to_lowercase()),
        StructuredRefRewrite::DeleteTable { deleted_table } => Some(deleted_table.to_lowercase()),
        _ => None,
    };
    let global_shadow = shadowed
        .as_ref()
        .is_some_and(|name| wb.defined_names.keys().any(|k| k.to_lowercase() == *name));
    let rewrite = |expr: &str, act: &StructuredRefRewrite<'_>| {
        crate::table_xml::rewrite_references(expr, Some(act), |_| !global_shadow)
    };
    for expr in wb.defined_names.values_mut() {
        let updated = rewrite(expr, &qualified_only);
        if updated != *expr {
            *expr = updated;
        }
    }

    let mut drawings = crate::chart_parts::Rewriter::default();
    for (s_idx, sheet) in wb.sheets.iter_mut().enumerate() {
        let local_shadow = shadowed
            .as_ref()
            .is_some_and(|name| sheet.local_names.keys().any(|k| k.to_lowercase() == *name));
        let rewrite = |expr: &str, act: &StructuredRefRewrite<'_>| {
            crate::table_xml::rewrite_references(expr, Some(act), |_| {
                !global_shadow && !local_shadow
            })
        };
        for expr in sheet.local_names.values_mut() {
            let updated = rewrite(expr, &qualified_only);
            if updated != *expr {
                *expr = updated;
            }
        }
        for (&(r, c), cell) in sheet.cells.busy_mut() {
            if let Some(ref f) = cell.formula {
                // Only brackets name a column.
                if matches!(action, StructuredRefRewrite::RenameColumn { .. }) && !f.contains('[') {
                    continue;
                }
                let in_owner =
                    owning_table.is_some_and(|(os, rng)| os == s_idx && rng.contains(r, c));
                let eff = if in_owner { action } else { &qualified_only };
                let updated = rewrite(f, eff);
                if updated != f.as_ref() {
                    cell.formula = Some(Arc::from(updated));
                }
            }
        }
        for tbl in &mut sheet.tables {
            let is_owner = owning_table.is_some_and(|(os, rng)| os == s_idx && tbl.range == rng);
            let eff = if is_owner { action } else { &qualified_only };
            for col in &mut tbl.columns {
                if let Some(ref f) = col.calculated_column_formula {
                    let updated = rewrite(f, eff);
                    if updated != *f {
                        col.calculated_column_formula = Some(updated);
                        tbl.dirty = true;
                    }
                }
                if let Some(ref f) = col.totals_row_formula {
                    let updated = rewrite(f, eff);
                    if updated != *f {
                        col.totals_row_formula = Some(updated);
                        tbl.dirty = true;
                    }
                }
            }
        }
        drawings.sheet(sheet, |f| rewrite(f, &qualified_only));
    }
    drawings.finish(wb);
}

fn check_pivot(wb: &Workbook, sheet: &Sheet, area: MergedRange) -> Result<()> {
    if wb
        .pivot_ranges(sheet)
        .any(|pivot| ranges_intersect(pivot, area))
    {
        tracing::debug!("refused pivot table edit");
        return Err(JadawelError::MalformedContent(PIVOT_MESSAGE.into()));
    }
    Ok(())
}

/// Whether all of an area may change, also by an edit that only reaches it indirectly.
fn check_unlocked(wb: &Workbook, sheet: &Sheet, area: MergedRange) -> Result<()> {
    check_pivot(wb, sheet, area)?;
    if !sheet.protected {
        return Ok(());
    }
    let locked = |id| !wb.style(id).unlocked;
    let cols = area.start_col..=area.end_col;
    let rows = area.start_row..=area.end_row;
    if cols.is_empty() || rows.is_empty() {
        return Ok(());
    }
    // Count inherited locks by column and row, then account for explicit cells.
    // A selection of whole columns must never visit every grid coordinate.
    let width = u64::from(area.end_col - area.start_col + 1);
    let mut inherited_rows = u64::from(area.end_row - area.start_row + 1);
    let mut count = 0;
    for (_, spec) in sheet.rows.range(rows) {
        if let Some(id) = spec.default_style_id {
            inherited_rows -= 1;
            if locked(id) {
                count += width;
            }
        }
    }
    for col in cols {
        if locked(
            sheet
                .columns
                .get(&col)
                .and_then(|spec| spec.default_style_id)
                .unwrap_or(0),
        ) {
            count += inherited_rows;
        }
    }
    let start = (area.start_row, area.start_col);
    let end = (area.end_row, area.end_col);
    for (&(row, col), cell) in sheet.cells.scan_range(start..=end) {
        if !area.contains(row, col) {
            continue;
        }
        if locked(cell.style_id) {
            count += 1;
            break;
        }
        if locked(sheet.empty_style(row, col).unwrap_or(0)) {
            count -= 1;
        }
    }
    if count > 0 {
        tracing::debug!("refused locked cell edit");
        return Err(JadawelError::MalformedContent(
            "This cell is locked on a protected sheet.".into(),
        ));
    }
    Ok(())
}

/// The table that gets this row when something is typed in the cell.
fn table_to_extend(sheet: &Sheet, row: u32, col: u32) -> Option<usize> {
    table_to_extend_unless(sheet, row, col, |area| touches_array(sheet, area))
}

/// The same for a caller that knows what else is in the way of a new row.
fn table_to_extend_unless(
    sheet: &Sheet,
    row: u32,
    col: u32,
    is_blocked: impl Fn(MergedRange) -> bool,
) -> Option<usize> {
    let t_idx = sheet.tables.iter().position(|t| {
        !t.total_row
            && t.range.end_row.checked_add(1) == Some(row)
            && col >= t.range.start_col
            && col <= t.range.end_col
    })?;
    let candidate = MergedRange::clamped(
        row,
        sheet.tables[t_idx].range.start_col,
        row,
        sheet.tables[t_idx].range.end_col,
    );
    let overlaps_other_table = sheet
        .tables
        .iter()
        .enumerate()
        .any(|(i, other)| i != t_idx && ranges_intersect(other.range, candidate));
    let overlaps_merge = sheet
        .merged_cells
        .iter()
        .any(|&m| ranges_intersect(m, candidate));
    let is_free = !overlaps_other_table && !overlaps_merge && !is_blocked(candidate);
    is_free.then_some(t_idx)
}

/// Whether an array formula of several cells is in a range. Excel refuses a file that has
/// one in a table.
fn touches_array(sheet: &Sheet, range: MergedRange) -> bool {
    let mut arrays = sheet.cells.busy().filter_map(|(_, cell)| cell.array_range);
    arrays
        .any(|a| (a.start_row, a.start_col) != (a.end_row, a.end_col) && ranges_intersect(a, range))
}

/// Excel counts text in units of UTF-16, and refuses a file with a longer one in a cell.
fn check_text_length(text: &str) -> Result<()> {
    if text.len() > MAX_CELL_TEXT_CHARS && text.encode_utf16().count() > MAX_CELL_TEXT_CHARS {
        return Err(JadawelError::SecurityLimit(
            "cell text exceeds maximum character limit".to_string(),
        ));
    }
    Ok(())
}

/// The longest formula in a file that Excel opens, with the prefixes that functions have
/// there.
const MAX_FORMULA_CHARS: usize = 8_192;
/// Shown when a formula is longer than that.
pub const FORMULA_LENGTH_MESSAGE: &str = "This formula is too long. Excel allows 8,192 characters.";

pub(crate) fn check_formula_length(formula: &str) -> Result<()> {
    let long = |text: &str| text.encode_utf16().count() > MAX_FORMULA_CHARS;
    // Prefixes make a function name less than ten times as long.
    if long(formula)
        || formula.len() > MAX_FORMULA_CHARS / 10
            && long(&crate::formula::excel_names::to_file(
                formula,
                &Default::default(),
            ))
    {
        return Err(JadawelError::MalformedContent(
            FORMULA_LENGTH_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

fn check_length(cell: &Cell) -> Result<()> {
    match (&cell.formula, &cell.value) {
        (Some(formula), _) => check_formula_length(formula),
        (None, CellValue::Text(text)) => check_text_length(text),
        _ => Ok(()),
    }
}

/// Make a table and its filter end at `row`.
fn extend_table(tbl: &mut Table, row: u32) {
    if stretch_table(tbl, row) {
        write_filter_range(tbl);
    }
}

/// The same without the XML of the filter. `true` if that has another range now, and needs
/// [`write_filter_range`] once the table has its size.
fn stretch_table(tbl: &mut Table, row: u32) -> bool {
    let old_end = std::mem::replace(&mut tbl.range.end_row, row);
    tbl.dirty = true;
    let filter = tbl.autofilter.as_mut();
    let Some(af) = filter.filter(|af| af.range.end_row == old_end) else {
        return false;
    };
    af.range.end_row = row;
    true
}

fn write_filter_range(tbl: &mut Table) {
    if let Some(af) = &mut tbl.autofilter {
        remap_autofilter_xml(af, None, None);
    }
}

enum ArrayBudgetProjection {
    None,
    SetCell {
        sheet: usize,
        row: u32,
        col: u32,
        removes_cell: bool,
        adds_cell: bool,
    },
    ClearRange {
        sheet: usize,
        r_lo: u32,
        r_hi: u32,
        c_lo: u32,
        c_hi: u32,
    },
    FillRange {
        sheet: usize,
        r_lo: u32,
        r_hi: u32,
        c_lo: u32,
        c_hi: u32,
        net_added: isize,
    },
    InsertRows {
        sheet: usize,
        at: u32,
        count: u32,
    },
    InsertCols {
        sheet: usize,
        at: u32,
        count: u32,
    },
    DeleteRows {
        sheet: usize,
        at: u32,
        del_end: u32,
        count: u32,
    },
    DeleteCols {
        sheet: usize,
        at: u32,
        del_end: u32,
        count: u32,
    },
    DeleteSheet(usize),
}

fn preflight_projected_array_budget(
    wb: &Workbook,
    limits: &EvalLimits,
    clock: &dyn CalcClock,
    proj: ArrayBudgetProjection,
) -> Result<()> {
    let mut deadline = MonotonicDeadline::start(clock, limits.max_duration)?;
    if deadline.check_expired()? {
        return Err(JadawelError::SecurityLimit(
            "projected array preflight exceeded evaluation deadline".to_string(),
        ));
    }
    let mut existing_total = 0usize;
    for (s_idx, sheet) in wb.sheets.iter().enumerate() {
        match proj {
            ArrayBudgetProjection::DeleteSheet(del_s) if s_idx == del_s => continue,
            ArrayBudgetProjection::ClearRange {
                sheet: cs,
                r_lo,
                r_hi,
                c_lo,
                c_hi,
            } if s_idx == cs => {
                let removed = sheet
                    .cells
                    .scan_range((r_lo, c_lo)..=(r_hi, c_hi))
                    .filter(|(&(r, c), cell)| {
                        r >= r_lo && r <= r_hi && c >= c_lo && c <= c_hi && cell.style_id == 0
                    })
                    .count();
                existing_total =
                    existing_total.saturating_add(sheet.cells.len().saturating_sub(removed));
            }
            ArrayBudgetProjection::DeleteRows {
                sheet: ds,
                at,
                del_end,
                ..
            } if s_idx == ds => {
                let removed = sheet
                    .cells
                    .keys()
                    .filter(|&&(r, _)| r >= at && r < del_end)
                    .count();
                existing_total =
                    existing_total.saturating_add(sheet.cells.len().saturating_sub(removed));
            }
            ArrayBudgetProjection::DeleteCols {
                sheet: ds,
                at,
                del_end,
                ..
            } if s_idx == ds => {
                let removed = sheet
                    .cells
                    .keys()
                    .filter(|&&(_, c)| c >= at && c < del_end)
                    .count();
                existing_total =
                    existing_total.saturating_add(sheet.cells.len().saturating_sub(removed));
            }
            ArrayBudgetProjection::SetCell {
                sheet: ss,
                removes_cell,
                adds_cell,
                ..
            } if s_idx == ss => {
                let mut count = sheet.cells.len();
                if adds_cell {
                    count = count.saturating_add(1);
                } else if removes_cell {
                    count = count.saturating_sub(1);
                }
                existing_total = existing_total.saturating_add(count);
            }
            ArrayBudgetProjection::FillRange {
                sheet: fs,
                net_added,
                ..
            } if s_idx == fs => {
                let count = if net_added >= 0 {
                    sheet.cells.len().saturating_add(net_added as usize)
                } else {
                    sheet.cells.len().saturating_sub((-net_added) as usize)
                };
                existing_total = existing_total.saturating_add(count);
            }
            _ => {
                existing_total = existing_total.saturating_add(sheet.cells.len());
            }
        }
    }

    let mut steps = 0usize;
    let mut new_coords: HashSet<(usize, u32, u32)> = HashSet::new();
    for (s_idx, sheet) in wb.sheets.iter().enumerate() {
        if matches!(proj, ArrayBudgetProjection::DeleteSheet(del_s) if s_idx == del_s) {
            continue;
        }
        for (&(r, c), cell) in sheet.cells.busy() {
            if cell.formula.is_none() {
                continue;
            }
            // A result that spills has its cells already.
            let Some(orig_ar) = cell.fixed_array() else {
                continue;
            };
            steps = steps.saturating_add(1);
            if steps > limits.max_steps || deadline.check_expired()? {
                return Err(JadawelError::SecurityLimit(
                    "projected array preflight exceeded evaluation budget".to_string(),
                ));
            }
            let (anchor_r, anchor_c, range) = match proj {
                ArrayBudgetProjection::SetCell {
                    sheet: ss,
                    row,
                    col,
                    ..
                } if s_idx == ss && r == row && c == col => continue,
                ArrayBudgetProjection::ClearRange {
                    sheet: cs,
                    r_lo,
                    r_hi,
                    c_lo,
                    c_hi,
                } if s_idx == cs && r >= r_lo && r <= r_hi && c >= c_lo && c <= c_hi => continue,
                ArrayBudgetProjection::FillRange {
                    sheet: fs,
                    r_lo,
                    r_hi,
                    c_lo,
                    c_hi,
                    ..
                } if s_idx == fs && r >= r_lo && r <= r_hi && c >= c_lo && c <= c_hi => continue,
                ArrayBudgetProjection::InsertRows {
                    sheet: is,
                    at,
                    count,
                } if s_idx == is => {
                    let mut shifted = orig_ar;
                    if shifted.start_row >= at {
                        shifted.start_row = shifted.start_row.saturating_add(count);
                    }
                    if shifted.end_row >= at {
                        shifted.end_row = shifted.end_row.saturating_add(count);
                    }
                    let nr = if r >= at { r.saturating_add(count) } else { r };
                    (nr, c, shifted)
                }
                ArrayBudgetProjection::InsertCols {
                    sheet: is,
                    at,
                    count,
                } if s_idx == is => {
                    let mut shifted = orig_ar;
                    if shifted.start_col >= at {
                        shifted.start_col = shifted.start_col.saturating_add(count);
                    }
                    if shifted.end_col >= at {
                        shifted.end_col = shifted.end_col.saturating_add(count);
                    }
                    let nc = if c >= at { c.saturating_add(count) } else { c };
                    (r, nc, shifted)
                }
                ArrayBudgetProjection::DeleteRows {
                    sheet: ds,
                    at,
                    del_end,
                    count,
                } if s_idx == ds => {
                    if r >= at && r < del_end {
                        continue;
                    }
                    let Some(shifted) =
                        shift_merged_range_delete(orig_ar, at, del_end, count, true)
                    else {
                        continue;
                    };
                    let nr = if r >= del_end { r - count } else { r };
                    (nr, c, shifted)
                }
                ArrayBudgetProjection::DeleteCols {
                    sheet: ds,
                    at,
                    del_end,
                    count,
                } if s_idx == ds => {
                    if c >= at && c < del_end {
                        continue;
                    }
                    let Some(shifted) =
                        shift_merged_range_delete(orig_ar, at, del_end, count, false)
                    else {
                        continue;
                    };
                    let nc = if c >= del_end { c - count } else { c };
                    (r, nc, shifted)
                }
                _ => (r, c, orig_ar),
            };
            if !(range.end_row > range.start_row || range.end_col > range.start_col) {
                continue;
            }
            let rows = range
                .end_row
                .saturating_sub(range.start_row)
                .saturating_add(1) as usize;
            let cols = range
                .end_col
                .saturating_sub(range.start_col)
                .saturating_add(1) as usize;
            if rows.saturating_mul(cols) > 4096 {
                continue;
            }
            for fr in range.start_row..=range.end_row {
                for fc in range.start_col..=range.end_col {
                    steps = steps.saturating_add(1);
                    if steps > limits.max_steps
                        || (steps & 0xFF == 0 && deadline.check_expired()?)
                    {
                        return Err(JadawelError::SecurityLimit(
                            "projected array preflight exceeded evaluation budget".to_string(),
                        ));
                    }
                    if fr == anchor_r && fc == anchor_c {
                        continue;
                    }
                    let missing_after = match proj {
                        ArrayBudgetProjection::SetCell {
                            sheet: ss,
                            row,
                            col,
                            removes_cell,
                            adds_cell,
                        } if s_idx == ss && fr == row && fc == col => {
                            removes_cell || (!adds_cell && sheet.get_cell(fr, fc).is_none())
                        }
                        ArrayBudgetProjection::ClearRange {
                            sheet: cs,
                            r_lo,
                            r_hi,
                            c_lo,
                            c_hi,
                        } if s_idx == cs
                            && fr >= r_lo
                            && fr <= r_hi
                            && fc >= c_lo
                            && fc <= c_hi =>
                        {
                            sheet.get_cell(fr, fc).is_none_or(|cell| cell.style_id == 0)
                        }
                        ArrayBudgetProjection::InsertRows {
                            sheet: is,
                            at,
                            count,
                        } if s_idx == is => {
                            let ins_end = at.saturating_add(count);
                            if fr >= at && fr < ins_end {
                                true
                            } else {
                                let orig_r = if fr >= ins_end { fr - count } else { fr };
                                sheet.get_cell(orig_r, fc).is_none()
                            }
                        }
                        ArrayBudgetProjection::InsertCols {
                            sheet: is,
                            at,
                            count,
                        } if s_idx == is => {
                            let ins_end = at.saturating_add(count);
                            if fc >= at && fc < ins_end {
                                true
                            } else {
                                let orig_c = if fc >= ins_end { fc - count } else { fc };
                                sheet.get_cell(fr, orig_c).is_none()
                            }
                        }
                        ArrayBudgetProjection::DeleteRows {
                            sheet: ds,
                            at,
                            count,
                            ..
                        } if s_idx == ds => {
                            let orig_r = if fr >= at { fr + count } else { fr };
                            sheet.get_cell(orig_r, fc).is_none()
                        }
                        ArrayBudgetProjection::DeleteCols {
                            sheet: ds,
                            at,
                            count,
                            ..
                        } if s_idx == ds => {
                            let orig_c = if fc >= at { fc + count } else { fc };
                            sheet.get_cell(fr, orig_c).is_none()
                        }
                        _ => sheet.get_cell(fr, fc).is_none(),
                    };
                    if missing_after {
                        new_coords.insert((s_idx, fr, fc));
                        if existing_total.saturating_add(new_coords.len()) > wb.max_cells() {
                            return Err(JadawelError::SecurityLimit(
                                "array formula materialization exceeded session cell budget"
                                    .to_string(),
                            ));
                        }
                    }
                }
            }
        }
    }
    if deadline.check_expired()? {
        return Err(JadawelError::SecurityLimit(
            "projected array preflight exceeded evaluation deadline".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_sheet_name(
    raw: &str,
    existing: &[Sheet],
    skip_idx: Option<usize>,
) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 31 {
        return Err(JadawelError::MalformedContent(
            "sheet name must be 1..=31 characters".to_string(),
        ));
    }
    if trimmed.starts_with('\'') || trimmed.ends_with('\'') {
        return Err(JadawelError::MalformedContent(
            "sheet name cannot start or end with an apostrophe".to_string(),
        ));
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':') || c.is_control())
    {
        return Err(JadawelError::MalformedContent(
            "sheet name contains forbidden characters".to_string(),
        ));
    }
    let lowered = trimmed.to_lowercase();
    let dup = existing
        .iter()
        .enumerate()
        .any(|(i, s)| skip_idx != Some(i) && s.name.to_lowercase() == lowered);
    if dup {
        return Err(JadawelError::MalformedContent(
            "sheet name already exists".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Type in the header cell of a table column, which renames the column in every formula.
fn rename_table_header(
    wb: &mut Workbook,
    sheet_idx: usize,
    t_idx: usize,
    row: u32,
    col: u32,
    raw: &str,
) {
    let existing_style = format::base_style(wb, &wb.sheets[sheet_idx], row, col);
    let target_style = if wb.style(existing_style).quote_prefix {
        let mut next = wb.style(existing_style).clone();
        next.quote_prefix = false;
        intern_style_in(wb, next)
    } else {
        existing_style
    };
    let raw_text = raw.strip_prefix('\'').unwrap_or(raw);
    let tbl = &mut wb.sheets[sheet_idx].tables[t_idx];
    let col_idx = tbl
        .column_index_for_col(col)
        .expect("header_table_idx checked column bounds");
    let old_col_name = tbl
        .columns
        .get(col_idx)
        .map(|c| c.name.clone())
        .unwrap_or_default();
    let tbl_display_name = tbl.display_name.clone();
    let tbl_internal_name = tbl.name.clone();
    let tbl_range = tbl.range;
    let preferred = (!raw_text.trim().is_empty()).then(|| to_column(raw_text));
    let unique_name = tbl.unique_column_name(preferred.as_deref(), Some(col_idx));
    if let Some(tc) = tbl.columns.get_mut(col_idx) {
        if tc.name != unique_name {
            tc.name = unique_name.clone();
            tbl.dirty = true;
        }
    }
    wb.sheets[sheet_idx].set_cell(
        row,
        col,
        Cell {
            value: CellValue::text(column_text(&unique_name)),
            formula: None,
            style_id: target_style,
            ..Cell::default()
        },
    );
    if !old_col_name.is_empty() && old_col_name != unique_name {
        rewrite_workbook_structured_refs(
            wb,
            Some((sheet_idx, tbl_range)),
            &StructuredRefRewrite::RenameColumn {
                table_name: &tbl_display_name,
                old_col: &old_col_name,
                new_col: &unique_name,
                rewrite_unqualified: true,
            },
        );
        if !tbl_internal_name.eq_ignore_ascii_case(&tbl_display_name) {
            rewrite_workbook_structured_refs(
                wb,
                None,
                &StructuredRefRewrite::RenameColumn {
                    table_name: &tbl_internal_name,
                    old_col: &old_col_name,
                    new_col: &unique_name,
                    rewrite_unqualified: false,
                },
            );
        }
    }
}

/// Of whole columns and rows, the part up to the last cell of the sheet that has something
/// in it. Other ranges stay as they are.
pub fn used_part(sheet: &Sheet, mut range: MergedRange) -> MergedRange {
    let all_rows = size::is_all_rows(&(range.start_row..=range.end_row));
    let all_cols = size::is_all_cols(&(range.start_col..=range.end_col));
    if !all_rows && !all_cols {
        return range;
    }
    let used = sheet
        .cells
        .scan()
        .filter(|(_, cell)| !cell.value.is_empty() || cell.formula.is_some())
        .fold((0, 0), |(r, c), (at, _)| (r.max(at.0), c.max(at.1)));
    if all_rows {
        range.end_row = used.0;
    }
    if all_cols {
        range.end_col = used.1;
    }
    range
}

/// The cells in these areas that clearing them empties. Those that a filter hides stay.
fn cleared(sheet: &Sheet, areas: &[MergedRange]) -> BTreeSet<(u32, u32)> {
    // Each cell once, also if it is in two areas.
    areas
        .iter()
        .flat_map(|area| {
            let cells = sheet
                .cells
                .scan_range((area.start_row, area.start_col)..=(area.end_row, area.end_col));
            let keys = cells.map(|(&key, _)| key);
            keys.filter(move |&(r, c)| area.contains(r, c) && !sheet.filtered_out(r))
        })
        .collect()
}

/// Clear the values and formulas of these cells. Those that a filter hides stay.
fn clear_cells(wb: &mut Workbook, sheet_idx: usize, areas: &[MergedRange]) {
    let sheet = &mut wb.sheets[sheet_idx];
    let keys = cleared(sheet, areas);
    let mut renamed_cols: Vec<(String, String, MergedRange, String, String)> = Vec::new();
    for key in keys {
        if let Some(t_idx) = sheet
            .tables
            .iter()
            .position(|t| t.is_header_row(key.0) && t.column_index_for_col(key.1).is_some())
        {
            let col_idx = sheet.tables[t_idx].column_index_for_col(key.1).unwrap();
            let unique_name = sheet.tables[t_idx].unique_column_name(None, Some(col_idx));
            let disp = sheet.tables[t_idx].display_name.clone();
            let internal = sheet.tables[t_idx].name.clone();
            let rng = sheet.tables[t_idx].range;
            if let Some(tc) = sheet.tables[t_idx].columns.get_mut(col_idx) {
                if tc.name != unique_name {
                    renamed_cols.push((disp, internal, rng, tc.name.clone(), unique_name.clone()));
                    tc.name = unique_name.clone();
                    sheet.tables[t_idx].dirty = true;
                }
            }
            if let Some(cell) = sheet.cells.get_mut(&key) {
                cell.value = CellValue::text(unique_name);
                cell.formula = None;
                cell.array_range = None;
                cell.spill = None;
            }
            continue;
        }
        let inherits = sheet.empty_style(key.0, key.1).is_some();
        if let Some(cell) = sheet.cells.get_mut(&key) {
            if cell.style_id == 0 && !inherits && cell.hyperlink.is_none() {
                sheet.cells.remove(&key);
            } else {
                cell.value = CellValue::Empty;
                cell.formula = None;
                cell.array_range = None;
                cell.spill = None;
            }
        }
    }
    recompute_sheet_extents(sheet);
    for (disp, internal, rng, old_c, new_c) in renamed_cols {
        rewrite_workbook_structured_refs(
            wb,
            Some((sheet_idx, rng)),
            &StructuredRefRewrite::RenameColumn {
                table_name: &disp,
                old_col: &old_c,
                new_col: &new_c,
                rewrite_unqualified: true,
            },
        );
        if !internal.eq_ignore_ascii_case(&disp) {
            rewrite_workbook_structured_refs(
                wb,
                None,
                &StructuredRefRewrite::RenameColumn {
                    table_name: &internal,
                    old_col: &old_c,
                    new_col: &new_c,
                    rewrite_unqualified: false,
                },
            );
        }
    }
}

/// What a cell shows here, which becomes the name of a column.
fn shown_text(wb: &Workbook, sheet: usize, row: u32, col: u32) -> String {
    let cell = wb.sheets[sheet].get_cell(row, col);
    cell.map_or_else(String::new, |cell| {
        wb.format_cell_value(&cell.value, cell.style_id)
    })
}

/// This style with another format for numbers.
pub(crate) fn with_format(wb: &mut Workbook, style_id: usize, format: &str) -> usize {
    let mut style = wb.style(style_id).clone();
    style.format_source = crate::model::FormatSource::inferred(format);
    style.num_fmt_code = Some(format.into());
    intern_style_in(wb, style)
}

pub(crate) fn parse_literal_input(raw: &str) -> CellValue {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("TRUE") {
        return CellValue::Bool(true);
    }
    if trimmed.eq_ignore_ascii_case("FALSE") {
        return CellValue::Bool(false);
    }
    if let Some(err) = CellError::from_code(trimmed) {
        return CellValue::Error(err);
    }
    // Preserve leading-zero identifiers (`"00123"`, `"+012"`) and >15-digit integer IDs as text.
    let unsigned = trimmed
        .strip_prefix('+')
        .or_else(|| trimmed.strip_prefix('-'))
        .unwrap_or(trimmed);
    let has_leading_zero_id = unsigned.len() > 1
        && unsigned.starts_with('0')
        && !unsigned.starts_with("0.")
        && unsigned.bytes().all(|b| b.is_ascii_digit());
    let is_long_int_id = unsigned.len() > 15 && unsigned.bytes().all(|b| b.is_ascii_digit());
    if !has_leading_zero_id && !is_long_int_id {
        if let Ok(n) = trimmed.parse::<f64>() {
            if n.is_finite() {
                return CellValue::Number(n);
            }
        }
    }
    CellValue::text(raw)
}

pub(crate) fn drawings_too_large() -> JadawelError {
    JadawelError::SecurityLimit("the charts and drawings would become too large to save".into())
}

/// Add the drawing parts of `wb` that are not in `seen` yet, and return their size.
///
/// Picture bytes shared with the current workbook cost nothing here. Undoing an insertion
/// can leave its media owned only by the redo stack.
fn count_drawing_parts(wb: &Workbook, seen: &mut HashSet<*const u8>) -> usize {
    let mut total = 0usize;
    for sheet in &wb.sheets {
        for part in &sheet.chart_parts {
            if seen.insert(part.as_ptr()) {
                total += part.len();
            }
        }
        for frame in sheet
            .images
            .iter()
            .filter_map(|image| image.ods_frame.as_ref())
        {
            if seen.insert(frame.as_ptr()) {
                total += frame.len();
            }
        }
        let Some(drawing) = &sheet.drawing_parts else {
            continue;
        };
        // Most steps share the whole drawing, so there is no need to look inside.
        if !seen.insert(Arc::as_ptr(drawing).cast()) {
            continue;
        }
        let names = drawing.files.keys().chain(drawing.types.keys());
        total += names.map(|name| name.len() + 64).sum::<usize>();
        let parts = drawing
            .files
            .values()
            .map(|bytes| (bytes.as_ptr(), bytes.len()));
        let own = [&drawing.xml, &drawing.rels].map(|part| (part.as_ptr(), part.len()));
        for (address, len) in parts.chain(own) {
            if seen.insert(address) {
                total += len;
            }
        }
    }
    total
}

/// Size of a workbook without the drawing parts and columns it shares with other undo steps.
fn approx_workbook_bytes(wb: &Workbook) -> usize {
    let mut total = 1024usize.saturating_add(wb.title.len());
    for st in &wb.styles {
        total = total
            .saturating_add(192)
            .saturating_add(st.font.family.len())
            .saturating_add(st.num_fmt_code.as_ref().map_or(0, |s| s.len()));
    }
    for st in &wb.dxfs {
        total = total
            .saturating_add(192)
            .saturating_add(st.font.family.len())
            .saturating_add(st.num_fmt_code.as_ref().map_or(0, |s| s.len()));
    }
    for sheet in &wb.sheets {
        for scenario in &sheet.scenarios {
            total = total.saturating_add(scenario.name.len() + scenario.comment.len() + 96);
            for (_, value) in &scenario.inputs {
                total = total.saturating_add(value.len() + 32);
            }
        }
        for rules in [&sheet.rules, &sheet.entry_rules].into_iter().flatten() {
            total = total.saturating_add(rules.len());
        }
    }
    for d in &wb.dxf_styles {
        total = total
            .saturating_add(128)
            .saturating_add(d.font_family.as_ref().map_or(0, |s| s.len()))
            .saturating_add(d.num_fmt_code.as_ref().map_or(0, |s| s.len()));
    }
    for ts in &wb.custom_table_styles {
        total = total
            .saturating_add(64)
            .saturating_add(ts.name.len())
            .saturating_add(ts.elements.len().saturating_mul(144));
    }
    for named in &wb.named_styles {
        total = total
            .saturating_add(std::mem::size_of_val(named))
            .saturating_add(named.name.len());
    }
    for v in wb.number_formats.values() {
        total = total.saturating_add(32).saturating_add(v.len());
    }
    total = total
        .saturating_add(wb.theme_colors.len().saturating_mul(4))
        .saturating_add(wb.indexed_colors.len().saturating_mul(4));
    for link in &wb.links {
        total = total
            .saturating_add(link.xml.len())
            .saturating_add(link.rels.len())
            .saturating_add(link.cells.len().saturating_mul(96));
    }
    for er in &wb.external_references {
        total = total
            .saturating_add(64)
            .saturating_add(er.kind.len())
            .saturating_add(er.target.len());
    }
    for (_, props) in &wb.properties {
        total = total.saturating_add(props.len());
    }
    for attrs in
        std::iter::once(&wb.name_attributes).chain(wb.sheets.iter().map(|s| &s.name_attributes))
    {
        for (name, fields) in attrs {
            total = total.saturating_add(64 + name.len());
            for (key, value) in fields {
                total = total.saturating_add(64 + key.len() + value.len());
            }
        }
    }
    for (k, v) in &wb.defined_names {
        total = total
            .saturating_add(48)
            .saturating_add(k.len())
            .saturating_add(v.len());
    }
    for s in &wb.ignored_active_parts {
        total = total.saturating_add(24).saturating_add(s.len());
    }
    for s in &wb.truncation_warnings {
        total = total.saturating_add(24).saturating_add(s.len());
    }
    for s in &wb.sheets {
        total = total
            .saturating_add(512)
            .saturating_add(s.name.len())
            .saturating_add(s.rows.len().saturating_mul(32))
            .saturating_add(s.filter_parts.size())
            .saturating_add(s.named_views.len().saturating_mul(512))
            .saturating_add(s.filter_hidden_rows.len().saturating_mul(32))
            .saturating_add(s.auto_filter.as_ref().map_or(0, |f| f.approx_bytes()))
            .saturating_add(s.merged_cells.len().saturating_mul(24))
            .saturating_add(s.hidden_row_ranges.len().saturating_mul(8));
        for (key, value) in &s.local_names {
            total = total
                .saturating_add(64)
                .saturating_add(key.len())
                .saturating_add(value.len());
        }
        for (key, value) in s.protection.iter().flatten() {
            total = total
                .saturating_add(48)
                .saturating_add(key.len())
                .saturating_add(value.len());
        }
        for img in &s.images {
            total = total
                .saturating_add(96)
                .saturating_add(img.name.len())
                .saturating_add(img.description.as_ref().map_or(0, String::len))
                .saturating_add(img.target_part.as_ref().map_or(0, String::len));
        }
        // All steps share the baselines, which no edit changes.
        for path in &s.chart_paths {
            total = total.saturating_add(24).saturating_add(path.len());
        }
        for colors in &s.chart_colors {
            let size = colors.len() * std::mem::size_of::<Option<Color>>();
            total = total.saturating_add(24).saturating_add(size);
        }
        for chart in &s.charts {
            total = total
                .saturating_add(128)
                .saturating_add(chart.title.as_ref().map_or(0, String::len));
            for ser in &chart.series {
                total = total
                    .saturating_add(96)
                    .saturating_add(ser.name.as_ref().map_or(0, String::len))
                    .saturating_add(ser.name_formula.as_ref().map_or(0, String::len))
                    .saturating_add(ser.missing.len().saturating_mul(24))
                    .saturating_add(ser.categories_formula.as_ref().map_or(0, String::len))
                    .saturating_add(ser.values_formula.as_ref().map_or(0, String::len))
                    .saturating_add(ser.size_formula.as_ref().map_or(0, String::len))
                    .saturating_add(ser.sizes.len().saturating_mul(8))
                    .saturating_add(ser.cached_values.len().saturating_mul(8));
                if let Some(crate::model::Errors::Custom { plus, minus }) = &ser.errors {
                    total = total
                        .saturating_add(plus.len().saturating_add(minus.len()).saturating_mul(8));
                }
                for cat in ser
                    .cached_categories
                    .iter()
                    .chain(ser.modern.parents.iter().flatten())
                    .chain(ser.modern.map_classes.iter().flatten())
                {
                    total = total.saturating_add(24).saturating_add(cat.len());
                }
            }
        }
        for part in &s.opaque_tables {
            total = total
                .saturating_add(part.raw_bytes.len())
                .saturating_add(part.rels_xml.as_ref().map_or(0, String::len))
                .saturating_add(part.related_parts.iter().map(|(_, b)| b.len()).sum());
        }
        for tbl in &s.tables {
            // Every step has its own copy of what the file said about the table.
            if let Some(part) = &tbl.raw_part {
                total = total
                    .saturating_add(part.xml.len())
                    .saturating_add(part.rels_xml.as_ref().map_or(0, String::len))
                    .saturating_add(part.related_parts.iter().map(|(_, b)| b.len()).sum());
            }
            let filter = tbl.autofilter.as_ref();
            total = total
                .saturating_add(tbl.sort_state_xml.as_ref().map_or(0, String::len))
                .saturating_add(
                    filter
                        .and_then(|a| a.raw_element_xml.as_ref())
                        .map_or(0, String::len),
                )
                .saturating_add(160)
                .saturating_add(tbl.name.len())
                .saturating_add(tbl.display_name.len())
                .saturating_add(tbl.style_id.as_ref().map_or(0, String::len))
                .saturating_add(
                    tbl.autofilter
                        .as_ref()
                        .and_then(|a| a.raw_inner_xml.as_ref())
                        .map_or(0, String::len),
                );
            for col in &tbl.columns {
                total = total
                    .saturating_add(64)
                    .saturating_add(col.name.len())
                    .saturating_add(col.totals_row_label.as_ref().map_or(0, String::len))
                    .saturating_add(col.totals_row_function.as_ref().map_or(0, String::len))
                    .saturating_add(
                        col.calculated_column_formula
                            .as_ref()
                            .map_or(0, String::len),
                    )
                    .saturating_add(col.totals_row_formula.as_ref().map_or(0, String::len));
            }
        }
        total = total.saturating_add(s.cells.approx_bytes());
    }
    total
}

fn recompute_sheet_extents(sheet: &mut Sheet) {
    (sheet.max_row, sheet.max_col) = sheet.cells.extent();
}

fn sheet_max_row_extent(sheet: &Sheet) -> u32 {
    let mut m = sheet.max_row;
    for &(start, end) in &sheet.hidden_row_ranges {
        // The hidden rest of a sheet has nothing to lose.
        m = m.max(if end >= MAX_EXCEL_ROWS - 1 {
            start
        } else {
            end
        });
    }
    if let Some(&r) = sheet.rows.keys().next_back() {
        m = m.max(r);
    }
    for mr in &sheet.merged_cells {
        m = m.max(mr.end_row);
    }
    for tbl in &sheet.tables {
        m = m.max(tbl.range.end_row);
    }
    for (_, cell) in sheet.cells.busy() {
        if let Some(ar) = cell.array_range {
            m = m.max(ar.end_row);
        }
    }
    m
}

fn sheet_max_col_extent(sheet: &Sheet) -> u32 {
    let mut m = sheet.max_col;
    // Columns that are hidden or formatted to the end of the sheet have nothing to lose.
    let mut tail = MAX_EXCEL_COLS;
    while tail > 0 && sheet.columns.contains_key(&(tail - 1)) {
        tail -= 1;
    }
    if let Some((&c, _)) = sheet.columns.range(..tail).next_back() {
        m = m.max(c);
    }
    for mr in &sheet.merged_cells {
        m = m.max(mr.end_col);
    }
    for tbl in &sheet.tables {
        m = m.max(tbl.range.end_col);
    }
    for (_, cell) in sheet.cells.busy() {
        if let Some(ar) = cell.array_range {
            m = m.max(ar.end_col);
        }
    }
    m
}

fn shrink_merges(merges: &mut Vec<MergedRange>, at: u32, del_end: u32, count: u32, is_row: bool) {
    merges.retain_mut(|m| {
        let Some(range) = shift_merged_range_delete(*m, at, del_end, count, is_row) else {
            return false;
        };
        *m = range;
        m.start_row != m.end_row || m.start_col != m.end_col
    });
}

fn shift_merged_range_delete(
    mut mr: MergedRange,
    at: u32,
    del_end: u32,
    count: u32,
    is_row: bool,
) -> Option<MergedRange> {
    let (s, e) = if is_row {
        (&mut mr.start_row, &mut mr.end_row)
    } else {
        (&mut mr.start_col, &mut mr.end_col)
    };
    if *s >= at && *e < del_end {
        return None;
    }
    if *e < at {
        return Some(mr);
    }
    if *s >= del_end {
        *s -= count;
        *e -= count;
        return Some(mr);
    }
    let ns = if *s < at { *s } else { at };
    let ne = if *e >= del_end { *e - count } else { at - 1 };
    if ns <= ne {
        *s = ns;
        *e = ne;
        Some(mr)
    } else {
        None
    }
}

fn rewrite_all_sheet_formulas(
    wb: &mut Workbook,
    target_sheet: &str,
    at: u32,
    delta: i64,
    is_row: bool,
) {
    for sheet in &mut wb.sheets {
        sheet.moved |= sheet.name == target_sheet;
    }
    wb.record(Step::Shift {
        sheet: target_sheet.to_owned(),
        at,
        delta,
        rows: is_row,
    });
    rewrite_every_formula(wb, |f, home| {
        shift_formula_refs_scoped(f, home, target_sheet, at, delta, is_row)
    });
}

/// Whether this names cells and nothing else, as the place a link leads to.
pub(crate) fn is_place(text: &str) -> bool {
    let text = text.strip_prefix('#').unwrap_or(text);
    let cells = parse_sheet_prefix(text).map_or(text, |(len, _)| &text[len..]);
    parse_a1_cell_or_range(cells).is_some_and(|(len, _)| len == cells.len())
}

/// Bring a link to a place in this workbook up to date.
fn rewrite_link(cell: &mut Cell, rewrite: impl Fn(&str) -> String) {
    let Some(link) = cell.hyperlink.as_ref().filter(|link| !link.is_external) else {
        return;
    };
    if is_place(&link.target) {
        let target = rewrite(&link.target);
        if *target != *link.target {
            let mut link = (**link).clone();
            link.target = target.into();
            cell.hyperlink = Some(Arc::new(link));
        }
    }
}

/// Rewrite the formulas of all cells, names and charts, and the links to cells. `rewrite`
/// gets each formula and the sheet that its references without a sheet name are on.
fn rewrite_every_formula(wb: &mut Workbook, rewrite: impl Fn(&str, &str) -> String) {
    wb.references.0 = new_reference_state();
    let mut drawings = crate::chart_parts::Rewriter::default();
    for sheet in wb.sheets.iter_mut() {
        let current_name = sheet.name.clone();
        drawings.sheet(sheet, |f| rewrite(f, &current_name));
        sheet.rewrite_sparks(|f| rewrite(f, &current_name), true);
        for (_, cell) in sheet.cells.busy_mut() {
            rewrite_link(cell, |place| rewrite(place, &current_name));
            if let Some(ref f) = cell.formula {
                let updated = rewrite(f, &current_name);
                if updated != f.as_ref() {
                    cell.formula = Some(Arc::from(updated));
                }
            }
        }
    }
    drawings.finish(wb);
    for sheet in &mut wb.sheets {
        for expr in sheet.local_names.values_mut() {
            *expr = rewrite(expr, &sheet.name);
        }
    }
    let default_sheet = wb
        .sheets
        .first()
        .map(|s| s.name.clone())
        .unwrap_or_default();
    for expr in wb.defined_names.values_mut() {
        let updated = rewrite(expr, &default_sheet);
        if updated != *expr {
            *expr = updated;
        }
    }
}

/// Whether Excel would take the name of a sheet for a cell or a value: `Q1`, `R1C1`, `TRUE`.
pub(crate) fn looks_like_a_cell(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let letters = name.bytes().take_while(u8::is_ascii_uppercase).count();
    let is_a1 = (1..=3).contains(&letters)
        && letters < name.len()
        && letters + digits(&name[letters..]) == name.len();
    // A row, a column, or both: `R`, `C2`, `R1C1`, and whatever starts like the last.
    let rest = name.strip_prefix('R').map(|rest| &rest[digits(rest)..]);
    let is_r1c1 = rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('C'));
    is_a1 || is_r1c1 || matches!(&*name, "C" | "TRUE" | "FALSE")
}

/// A formula in which names of sheets that look like cells are in quotes. Excel does not
/// read them otherwise.
pub(crate) fn quote_sheet_names(formula: &str) -> std::borrow::Cow<'_, str> {
    if !formula.contains('!') {
        return formula.into();
    }
    let mut out = String::new();
    // What is in `out`. Nothing is copied until something changes.
    let mut done = 0;
    let mut i = 0;
    while let Some(ch) = formula[i..].chars().next() {
        let skipped = cut::quoted_len(&formula[i..])
            .or_else(|| external_ref_len(formula, i))
            .or_else(|| skip_structured_ref_brackets(formula, i).map(|end| end - i));
        if let Some(len) = skipped {
            i += len;
            continue;
        }
        let before = formula[..i].chars().next_back();
        // In `Jan:Q1!A1` both names are in the same quotes.
        let starts = before
            .is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '_' | '!' | '.' | '$' | ':')));
        if let Some((len, name)) = parse_sheet_prefix(&formula[i..]).filter(|_| starts) {
            if ch != '\'' && name.split(':').any(looks_like_a_cell) {
                out.push_str(&formula[done..i]);
                out.push_str(&format_sheet_qualifier(&name));
                done = i + len;
            }
            i += len;
            continue;
        }
        i += ch.len_utf8();
    }
    if done == 0 {
        return formula.into();
    }
    out.push_str(&formula[done..]);
    out.into()
}

/// `Data!` or `'2026'!`, as it stands before a cell.
pub(crate) fn format_sheet_qualifier(name: &str) -> String {
    let simple = !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !name.as_bytes()[0].is_ascii_digit()
        && !looks_like_a_cell(name);
    if simple {
        format!("{name}!")
    } else {
        format!("'{}'!", name.replace('\'', "''"))
    }
}

/// Follow a sheet that has another name now, or that was deleted.
fn rewrite_sheet_name_in_formulas(wb: &mut Workbook, old_name: &str, change: SheetChange<'_>) {
    let new_name = match change {
        SheetChange::Renamed(new) => Some(new),
        SheetChange::Deleted(_) => None,
        SheetChange::Moved { .. } => Some(old_name),
    };
    let names: Vec<String> = wb.sheets.iter().map(|sheet| sheet.name.clone()).collect();
    let rewrite = |formula: &str| {
        replace_sheet_names(formula, old_name, new_name, &|first, last| {
            sheet_ranges::follow(&names, old_name, change, first, last)
        })
    };
    match change {
        SheetChange::Renamed(new) => wb.record(Step::Rename {
            old: old_name.to_owned(),
            new: new.to_owned(),
        }),
        SheetChange::Deleted(_) => wb.record(Step::Delete(old_name.to_owned())),
        // Its cells keep their names.
        SheetChange::Moved { .. } => {}
    }
    wb.references.0 = new_reference_state();
    let mut drawings = crate::chart_parts::Rewriter::default();
    for sheet in wb.sheets.iter_mut() {
        drawings.sheet(sheet, rewrite);
        sheet.rewrite_sparks(rewrite, false);
        for (_, cell) in sheet.cells.busy_mut() {
            rewrite_link(cell, rewrite);
            if let Some(ref f) = cell.formula {
                let updated = rewrite(f);
                if updated != f.as_ref() {
                    cell.formula = Some(Arc::from(updated));
                }
            }
        }
    }
    drawings.finish(wb);
    for sheet in &mut wb.sheets {
        for expr in sheet.local_names.values_mut() {
            *expr = rewrite(expr);
        }
    }
    for expr in wb.defined_names.values_mut() {
        let updated = rewrite(expr);
        if updated != *expr {
            *expr = updated;
        }
    }
}

fn parse_sheet_prefix(slice: &str) -> Option<(usize, String)> {
    let bytes = slice.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == b'\'' {
        let mut i = 1usize;
        let mut name = String::new();
        while i < bytes.len() {
            if bytes[i] == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    name.push('\'');
                    i += 2;
                    continue;
                }
                if i + 1 < bytes.len() && bytes[i + 1] == b'!' {
                    return Some((i + 2, name));
                }
                return None;
            }
            let ch = slice[i..].chars().next()?;
            name.push(ch);
            i += ch.len_utf8();
        }
        None
    } else {
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'!' {
                if i == 0 || slice[..i].ends_with(':') {
                    return None;
                }
                return Some((i + 1, slice[..i].to_string()));
            }
            // `Jan:Mar!` is several sheets.
            let is_second = b == b':' && i > 0 && !slice[..i].contains(':');
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || !b.is_ascii() || is_second {
                let ch = slice[i..].chars().next()?;
                i += ch.len_utf8();
            } else {
                return None;
            }
        }
        None
    }
}

/// If `bytes[start]` is `[` and begins a structured table reference (not an external
/// workbook prefix like `[1]Sheet1!A1`), returns the byte index right after the matching `]`.
fn skip_structured_ref_brackets(formula: &str, start: usize) -> Option<usize> {
    let bytes = formula.as_bytes();
    let n = bytes.len();
    let j = crate::table_xml::scan_balanced_brackets(formula, start)?;
    let mut k = j;
    while k < n
        && !matches!(
            bytes[k],
            b'+' | b'-'
                | b'*'
                | b'/'
                | b'^'
                | b'&'
                | b'='
                | b'<'
                | b'>'
                | b','
                | b';'
                | b')'
                | b' '
        )
    {
        if bytes[k] == b'!' {
            return None;
        }
        k += 1;
    }
    Some(j)
}

/// Length of a reference to another workbook such as `[1]Data!$B$2:$B$4` at `start`,
/// which edits to this workbook must leave alone. A quoted one, `'[1]My data'!A1`,
/// reads as a sheet name that no local sheet can have.
fn external_ref_len(formula: &str, start: usize) -> Option<usize> {
    let follows_name = formula[..start]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ']' | '\\'));
    if follows_name {
        return None;
    }
    let name = crate::table_xml::scan_balanced_brackets(formula, start)?;
    let len = formula[name..].find(|c: char| {
        // `[1]Jan:Mar!A1` spans several sheets.
        !(c.is_alphanumeric() || matches!(c, '_' | '.' | ':'))
    })?;
    let end = name + len;
    if formula[name..].starts_with(':') || !formula[end..].starts_with('!') {
        return None;
    }
    let cells = axis::reference_len(&formula[end + 1..]).unwrap_or(0);
    Some(end + 1 + cells - start)
}

/// References to one sheet get another name, or `#REF!` without one. Those to several
/// sheets stay.
pub(crate) fn replace_sheet_refs_in_formula(
    formula: &str,
    old_name: &str,
    new_name: Option<&str>,
) -> String {
    replace_sheet_names(formula, old_name, new_name, &|_, _| Ends::Same)
}

fn replace_sheet_names(
    formula: &str,
    old_name: &str,
    new_name: Option<&str>,
    ends: &dyn Fn(&str, &str) -> Ends,
) -> String {
    let bytes = formula.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n + 8);
    let mut i = 0usize;
    while i < n {
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < n {
                if bytes[i] == b'"' {
                    i += 1;
                    if i < n && bytes[i] == b'"' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            out.push_str(&formula[start..i]);
            continue;
        }
        if let Some(len) = external_ref_len(formula, i) {
            out.push_str(&formula[i..i + len]);
            i += len;
            continue;
        }
        if let Some(end) = skip_structured_ref_brackets(formula, i) {
            out.push_str(&formula[i..end]);
            i = end;
            continue;
        }
        let prev_ok = match formula[..i].chars().next_back() {
            None => true,
            Some(prev) => !(prev.is_alphanumeric() || matches!(prev, '_' | '!' | '.' | '$')),
        };
        if prev_ok {
            if let Some((prefix_len, ref_sheet)) = parse_sheet_prefix(&formula[i..]) {
                let mut is_gone = false;
                if let Some((first, last)) = ref_sheet.split_once(':') {
                    match ends(first, last) {
                        Ends::Same => {}
                        Ends::Now(prefix) => {
                            out.push_str(&prefix);
                            i += prefix_len;
                            continue;
                        }
                        Ends::Gone => is_gone = true,
                    }
                }
                if is_gone || ref_sheet.to_lowercase() == old_name.to_lowercase() {
                    if let Some(nn) = new_name {
                        // The same name stays as it was written.
                        match nn == old_name {
                            true => out.push_str(&formula[i..i + prefix_len]),
                            false => out.push_str(&format_sheet_qualifier(nn)),
                        }
                        i += prefix_len;
                        continue;
                    } else {
                        // Deleted sheet: invalidate the entire qualified ref/range to `#REF!`.
                        let rest = &formula[i + prefix_len..];
                        if let Some(ref_len) = axis::reference_len(rest) {
                            out.push_str("#REF!");
                            i += prefix_len + ref_len;
                            continue;
                        }
                    }
                } else {
                    // Skip the whole name, which may end in the name looked for.
                    out.push_str(&formula[i..i + prefix_len]);
                    i += prefix_len;
                    continue;
                }
            }
        }
        let ch = formula[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[derive(Clone, Copy)]
struct ParsedA1 {
    abs_col: bool,
    col: u32,
    abs_row: bool,
    row: u32,
}

impl ParsedA1 {
    fn format(self) -> String {
        let mut s = String::with_capacity(10);
        if self.abs_col {
            s.push('$');
        }
        s.push_str(&crate::write::col_index_to_letters(self.col));
        if self.abs_row {
            s.push('$');
        }
        s.push_str(&(self.row + 1).to_string());
        s
    }
}

fn parse_single_a1(slice: &str) -> Option<(usize, ParsedA1)> {
    let bytes = slice.as_bytes();
    let mut i = 0usize;
    let abs_col = if bytes.get(i) == Some(&b'$') {
        i += 1;
        true
    } else {
        false
    };
    let col_start = i;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        i += 1;
    }
    let col_len = i - col_start;
    if col_len == 0 || col_len > 3 {
        return None;
    }
    let abs_row = if bytes.get(i) == Some(&b'$') {
        i += 1;
        true
    } else {
        false
    };
    let row_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == row_start {
        return None;
    }
    if let Some(next) = slice[i..].chars().next() {
        if next == '('
            || next == '!'
            || next == '['
            || next.is_alphanumeric()
            || matches!(next, '_' | '.' | '$' | '\\')
        {
            return None;
        }
    }
    let col = parse_col_letters(&slice[col_start..col_start + col_len])?;
    let row_one: u32 = slice[row_start..i].parse().ok()?;
    if row_one == 0 || row_one > MAX_EXCEL_ROWS {
        return None;
    }
    Some((
        i,
        ParsedA1 {
            abs_col,
            col,
            abs_row,
            row: row_one - 1,
        },
    ))
}

fn parse_a1_cell_or_range(slice: &str) -> Option<(usize, (ParsedA1, Option<ParsedA1>))> {
    let (len1, a) = parse_single_a1(slice)?;
    let bytes = slice.as_bytes();
    let mut p = len1;
    while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
        p += 1;
    }
    if bytes.get(p) == Some(&b':') {
        p += 1;
        while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
            p += 1;
        }
        if let Some((len2, b)) = parse_single_a1(&slice[p..]) {
            return Some((p + len2, (a, Some(b))));
        }
    }
    Some((len1, (a, None)))
}

fn shift_a1_or_range(
    a: ParsedA1,
    b_opt: Option<ParsedA1>,
    at: u32,
    delta: i64,
    is_row: bool,
) -> Option<String> {
    let limit = if is_row {
        MAX_EXCEL_ROWS
    } else {
        MAX_EXCEL_COLS
    };
    let shift_single = |idx: u32| -> Option<u32> {
        if delta > 0 {
            if idx >= at {
                let s = i64::from(idx) + delta;
                (s < i64::from(limit)).then_some(s as u32)
            } else {
                Some(idx)
            }
        } else {
            let del = (-delta) as u32;
            let del_end = at.saturating_add(del);
            if idx >= at && idx < del_end {
                None
            } else if idx >= del_end {
                Some(idx - del)
            } else {
                Some(idx)
            }
        }
    };

    if let Some(b) = b_opt {
        let (c1, c2) = if is_row {
            (a.row, b.row)
        } else {
            (a.col, b.col)
        };
        let (lo, hi) = (c1.min(c2), c1.max(c2));
        let (new_lo, new_hi) = axis::shift_span(lo, hi, at, delta, limit)?;
        let (mut na, mut nb) = (a, b);
        if is_row {
            if a.row <= b.row {
                na.row = new_lo;
                nb.row = new_hi;
            } else {
                na.row = new_hi;
                nb.row = new_lo;
            }
        } else if a.col <= b.col {
            na.col = new_lo;
            nb.col = new_hi;
        } else {
            na.col = new_hi;
            nb.col = new_lo;
        }
        Some(format!("{}:{}", na.format(), nb.format()))
    } else {
        let mut na = a;
        if is_row {
            na.row = shift_single(a.row)?;
        } else {
            na.col = shift_single(a.col)?;
        }
        Some(na.format())
    }
}

/// Shift A1 cell and range references targeting `target_sheet` (whether unqualified on `target_sheet`
/// or cross-sheet qualified as `TargetSheet!A1:B3` / `'Target Sheet'!A1:B3`).
fn shift_formula_refs_scoped(
    formula: &str,
    current_sheet: &str,
    target_sheet: &str,
    at: u32,
    delta: i64,
    is_row: bool,
) -> String {
    let same_sheet = current_sheet.to_lowercase() == target_sheet.to_lowercase();
    let bytes = formula.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n + 8);
    let mut i = 0usize;

    while i < n {
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < n {
                if bytes[i] == b'"' {
                    i += 1;
                    if i < n && bytes[i] == b'"' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            out.push_str(&formula[start..i]);
            continue;
        }
        if let Some(len) = external_ref_len(formula, i) {
            out.push_str(&formula[i..i + len]);
            i += len;
            continue;
        }
        if let Some(end) = skip_structured_ref_brackets(formula, i) {
            out.push_str(&formula[i..end]);
            i = end;
            continue;
        }

        let prev_ok = match formula[..i].chars().next_back() {
            None => true,
            Some(prev) => !(prev.is_alphanumeric() || matches!(prev, '_' | '!' | '.' | '$')),
        };
        if prev_ok {
            // Check sheet-qualified ref/range first (`Sheet2!A1:B3` or `'My Sheet'!A1`).
            if let Some((prefix_len, qual_sheet)) = parse_sheet_prefix(&formula[i..]) {
                let rest = &formula[i + prefix_len..];
                if let Some((ref_len, (a, b_opt))) = parse_a1_cell_or_range(rest) {
                    if qual_sheet.to_lowercase() == target_sheet.to_lowercase() {
                        match shift_a1_or_range(a, b_opt, at, delta, is_row) {
                            Some(shifted) => {
                                out.push_str(&formula[i..i + prefix_len]);
                                out.push_str(&shifted);
                            }
                            None => out.push_str("#REF!"),
                        }
                    } else {
                        out.push_str(&formula[i..i + prefix_len + ref_len]);
                    }
                    i += prefix_len + ref_len;
                    continue;
                }
                if let Some((ref_len, shifted)) = axis::shift_whole_axis(rest, at, delta, is_row) {
                    if qual_sheet.to_lowercase() != target_sheet.to_lowercase() {
                        out.push_str(&formula[i..i + prefix_len + ref_len]);
                    } else if let Some(shifted) = shifted {
                        out.push_str(&formula[i..i + prefix_len]);
                        out.push_str(&shifted);
                    } else {
                        out.push_str("#REF!");
                    }
                    i += prefix_len + ref_len;
                    continue;
                }
            }
            if same_sheet {
                if let Some((ref_len, shifted)) =
                    axis::shift_whole_axis(&formula[i..], at, delta, is_row)
                {
                    out.push_str(shifted.as_deref().unwrap_or("#REF!"));
                    i += ref_len;
                    continue;
                }
            }
            // Unqualified ref/range on the edited sheet itself.
            if same_sheet && (bytes[i] == b'$' || bytes[i].is_ascii_alphabetic()) {
                if let Some((ref_len, (a, b_opt))) = parse_a1_cell_or_range(&formula[i..]) {
                    match shift_a1_or_range(a, b_opt, at, delta, is_row) {
                        Some(shifted) => out.push_str(&shifted),
                        None => out.push_str("#REF!"),
                    }
                    i += ref_len;
                    continue;
                }
            }
        }

        let ch = formula[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Copying a formula can leave the sheet. Relative coordinates in a defined name
/// instead encode signed offsets modulo the sheet dimensions, measured from A1.
#[derive(Clone, Copy)]
struct ReferenceShift {
    rows: i64,
    cols: i64,
    wrap: bool,
}

impl ReferenceShift {
    fn index(self, value: u32, fixed: bool, rows: bool) -> Option<u32> {
        if fixed {
            return Some(value);
        }
        let (delta, limit) = if rows {
            (self.rows, MAX_EXCEL_ROWS)
        } else {
            (self.cols, MAX_EXCEL_COLS)
        };
        let shifted = i64::from(value).checked_add(delta)?;
        if self.wrap {
            Some(shifted.rem_euclid(i64::from(limit)) as u32)
        } else {
            (0..i64::from(limit))
                .contains(&shifted)
                .then_some(shifted as u32)
        }
    }

    fn cell(self, a: ParsedA1) -> Option<ParsedA1> {
        Some(ParsedA1 {
            row: self.index(a.row, a.abs_row, true)?,
            col: self.index(a.col, a.abs_col, false)?,
            ..a
        })
    }
}

pub(crate) fn shift_formula_relative(formula: &str, rows: i64, cols: i64) -> String {
    shift_references(
        formula,
        ReferenceShift {
            rows,
            cols,
            wrap: false,
        },
    )
}

/// Positive offsets resolve an A1-based name at its caller. Negative offsets
/// normalize an OpenDocument name from its base cell back to A1.
pub(crate) fn shift_defined_name(formula: &str, rows: i64, cols: i64) -> String {
    shift_references(
        formula,
        ReferenceShift {
            rows,
            cols,
            wrap: true,
        },
    )
}

fn shift_references(formula: &str, shift: ReferenceShift) -> String {
    if shift.rows == 0 && shift.cols == 0 {
        return formula.to_string();
    }
    remap_formula(formula, shift, |a| shift.cell(a))
}

// Keep sheet qualifiers and defined names intact when transposing a copied formula.
fn remap_formula(
    formula: &str,
    shift: ReferenceShift,
    cell: impl Fn(ParsedA1) -> Option<ParsedA1>,
) -> String {
    let range = |a, b: Option<ParsedA1>| {
        let first = cell(a)?.format();
        match b {
            Some(b) => Some(format!("{first}:{}", cell(b)?.format())),
            None => Some(first),
        }
    };
    let bytes = formula.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n + 8);
    let mut i = 0usize;

    while i < n {
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < n {
                if bytes[i] == b'"' {
                    i += 1;
                    if i < n && bytes[i] == b'"' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            out.push_str(&formula[start..i]);
            continue;
        }
        if let Some(end) = skip_structured_ref_brackets(formula, i) {
            out.push_str(&formula[i..end]);
            i = end;
            continue;
        }

        let prev_ok = match formula[..i].chars().next_back() {
            None => true,
            Some(prev) => !(prev.is_alphanumeric() || matches!(prev, '_' | '!' | '.' | '$' | '\\')),
        };
        if prev_ok {
            // A quoted sheet qualifier can itself contain text like A1. Leave
            // the whole qualifier alone even when it precedes a local name.
            let prefix = parse_sheet_prefix(&formula[i..]).map_or(0, |(len, _)| len);
            let rest = &formula[i + prefix..];
            let reference = parse_a1_cell_or_range(rest)
                .map(|(len, (a, b))| (len, range(a, b)))
                .or_else(|| shift_whole_axis(rest, shift));
            if let Some((len, shifted)) = reference {
                out.push_str(&formula[i..i + prefix]);
                out.push_str(shifted.as_deref().unwrap_or("#REF!"));
                i += prefix + len;
                continue;
            }
            if prefix != 0 {
                out.push_str(&formula[i..i + prefix]);
                i += prefix;
                continue;
            }
        }

        let ch = formula[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_col_letters(s: &str) -> Option<u32> {
    let mut val = 0u32;
    for b in s.bytes() {
        let u = b.to_ascii_uppercase();
        if !u.is_ascii_uppercase() {
            return None;
        }
        val = val.checked_mul(26)?.checked_add(u32::from(u - b'A') + 1)?;
    }
    let idx = val.checked_sub(1)?;
    (idx < MAX_EXCEL_COLS).then_some(idx)
}

fn intern_style_in(wb: &mut Workbook, style: CellStyle) -> usize {
    let same = |s: &CellStyle| s == &style && s.origin.is(style.origin);
    if let Some(pos) = wb.styles.iter().position(same) {
        pos
    } else {
        wb.add_style(style)
    }
}

pub(crate) fn ranges_intersect(a: MergedRange, b: MergedRange) -> bool {
    a.start_row <= b.end_row
        && a.end_row >= b.start_row
        && a.start_col <= b.end_col
        && a.end_col >= b.start_col
}

fn merge_size_error() -> JadawelError {
    JadawelError::MalformedContent(MERGE_SIZE_MESSAGE.to_string())
}

/// How a fill repeats its source block, including the block's merged cells.
struct FillMergePlan {
    /// Rows or columns, along the fill axis, of one repetition.
    period: u32,
    direction: FillDirection,
    /// First source line along the fill axis.
    src_axis: u32,
    /// Cells to fill. Starts right after the source block.
    target: MergedRange,
    /// Source merges, clipped to the filled span, with each merge's real top-left cell.
    source: Vec<(MergedRange, (u32, u32))>,
    /// Source merge index for every source cell inside a merge.
    covered: BTreeMap<(u32, u32), usize>,
}

impl FillMergePlan {
    fn writes(&self, row: u32, col: u32) -> bool {
        self.target.contains(row, col)
    }

    /// The rules of the source, those for formats and those for what may be typed, and where
    /// they land.
    fn rules(&self, wb: &Workbook, sheet: usize) -> (CopiedRules, CopiedEntries, Landing) {
        let target = self.target;
        let last = self.src_axis + self.period - 1;
        let source = match self.direction {
            FillDirection::Down => MergedRange {
                start_row: self.src_axis,
                end_row: last,
                ..target
            },
            FillDirection::Right => MergedRange {
                start_col: self.src_axis,
                end_col: last,
                ..target
            },
        };
        let first = source.start_row;
        let rules = CopiedRules::of(wb, sheet, source, |a, b| Some((a - first, b - first)));
        let entries = CopiedEntries::placed(wb, sheet, |area| {
            ranges_intersect(*area, source).then(|| MergedRange {
                start_row: area.start_row.max(source.start_row) - first,
                end_row: area.end_row.min(source.end_row) - first,
                start_col: area.start_col.max(source.start_col) - source.start_col,
                end_col: area.end_col.min(source.end_col) - source.start_col,
            })
        });
        let page = &wb.sheets[sheet];
        let rows = (target.start_row..=target.end_row).filter(|&row| !page.filtered_out(row));
        let landing = Landing {
            skipped: Vec::new(),
            rows: rows.map(|row| (row - target.start_row, row)).collect(),
            cols: (target.start_col..=target.end_col)
                .map(|col| (col - target.start_col, col))
                .collect(),
            height: source.end_row - source.start_row + 1,
            width: source.end_col - source.start_col + 1,
        };
        (rules, entries, landing)
    }

    /// Source cell for a target, and whether a merge will hide that target.
    fn source_of(&self, row: u32, col: u32) -> (u32, u32, bool) {
        let (r, c) = match self.direction {
            FillDirection::Down => (
                self.src_axis + (row - self.target.start_row) % self.period,
                col,
            ),
            FillDirection::Right => (
                row,
                self.src_axis + (col - self.target.start_col) % self.period,
            ),
        };
        match self.covered.get(&(r, c)).map(|&i| self.source[i]) {
            Some((clipped, (ar, ac))) if clipped.is_anchor(r, c) => (ar, ac, false),
            Some(_) => (r, c, true),
            None => (r, c, false),
        }
    }

    /// Replace the merges inside the target with repetitions of the source merges.
    fn apply(&self, merged_cells: &mut Vec<MergedRange>) {
        merged_cells.retain(|&m| !ranges_intersect(m, self.target));
        let (start, end) = match self.direction {
            FillDirection::Down => (self.target.start_row, self.target.end_row),
            FillDirection::Right => (self.target.start_col, self.target.end_col),
        };
        for line in (start..=end).step_by(self.period as usize) {
            let shift = line - self.src_axis;
            merged_cells.extend(
                self.source
                    .iter()
                    .filter(|(m, _)| m.start_row != m.end_row || m.start_col != m.end_col)
                    .map(|(m, _)| match self.direction {
                        FillDirection::Down => MergedRange::clamped(
                            m.start_row + shift,
                            m.start_col,
                            m.end_row + shift,
                            m.end_col,
                        ),
                        FillDirection::Right => MergedRange::clamped(
                            m.start_row,
                            m.start_col + shift,
                            m.end_row,
                            m.end_col + shift,
                        ),
                    }),
            );
        }
    }
}

/// Plan a fill over merged cells, or refuse it with Excel's error. `None` means the source
/// block takes up the whole selection. `single_line` fills from the line before the selection,
/// where Excel clips a wider source merge to the selected span.
fn plan_fill_merges(
    sheet: &Sheet,
    direction: FillDirection,
    src_axis: u32,
    target: MergedRange,
    single_line: bool,
) -> Result<Option<FillMergePlan>> {
    let down = matches!(direction, FillDirection::Down);
    // First and last line of a range along the fill axis.
    let lines = |m: &MergedRange| {
        if down {
            (m.start_row, m.end_row)
        } else {
            (m.start_col, m.end_col)
        }
    };
    let region = if down {
        MergedRange {
            start_row: src_axis,
            ..target
        }
    } else {
        MergedRange {
            start_col: src_axis,
            ..target
        }
    };
    let mut hits: Vec<MergedRange> = sheet
        .merged_cells
        .iter()
        .copied()
        .filter(|&m| ranges_intersect(m, region))
        .collect();
    let inside = |m: &MergedRange, outer: &MergedRange| {
        outer.contains(m.start_row, m.start_col) && outer.contains(m.end_row, m.end_col)
    };

    // Grow the source block until no merge crosses its far edge.
    hits.sort_unstable_by_key(|m| lines(m).0);
    let mut src_end = src_axis;
    for m in &hits {
        let (first, last) = lines(m);
        if first <= src_end {
            src_end = src_end.max(last);
        }
    }
    if hits.iter().any(|m| {
        if single_line && lines(m) == (src_axis, src_axis) {
            return false;
        }
        !inside(m, &region)
    }) || (single_line && src_end != src_axis)
    {
        return Err(merge_size_error());
    }

    let period = src_end - src_axis + 1;
    let (_, target_end) = lines(&target);
    if src_end == target_end {
        return Ok(None);
    }
    let target = if down {
        MergedRange {
            start_row: src_end + 1,
            ..target
        }
    } else {
        MergedRange {
            start_col: src_end + 1,
            ..target
        }
    };
    if !(target_end - src_end).is_multiple_of(period) {
        return Err(merge_size_error());
    }

    // Merges already in the target must be one size and leave no gaps.
    let size = |m: &MergedRange| (m.end_row - m.start_row + 1, m.end_col - m.start_col + 1);
    let area = |(rows, cols): (u32, u32)| u64::from(rows) * u64::from(cols);
    let mut in_target = hits.iter().filter(|m| lines(m).0 > src_end);
    if let Some(first) = in_target.next() {
        let mut filled = area(size(first));
        for m in in_target {
            if size(m) != size(first) {
                return Err(merge_size_error());
            }
            filled += area(size(m));
        }
        if filled != area(size(&target)) {
            return Err(merge_size_error());
        }
    }

    let mut source = Vec::new();
    let mut covered = BTreeMap::new();
    for m in hits.iter().filter(|m| lines(m).0 <= src_end) {
        let clipped = MergedRange {
            start_row: m.start_row.max(region.start_row),
            start_col: m.start_col.max(region.start_col),
            end_row: m.end_row.min(region.end_row),
            end_col: m.end_col.min(region.end_col),
        };
        for r in clipped.start_row..=clipped.end_row {
            for c in clipped.start_col..=clipped.end_col {
                covered.insert((r, c), source.len());
            }
        }
        source.push((clipped, (m.start_row, m.start_col)));
    }
    Ok(Some(FillMergePlan {
        period,
        direction,
        src_axis,
        target,
        source,
        covered,
    }))
}

#[derive(Clone, Copy)]
struct AxisEndpoint {
    abs: bool,
    index: u32,
}

/// Parse and shift whole-column (`A:A`, `$A:B`) or whole-row (`1:1`, `$1:5`) range references.
/// Returns `Some((consumed_len, Some(shifted)))` on valid shift, `Some((consumed_len, None))`
/// when shifted out of Excel bounds (`#REF!`), or `None` if `slice` does not start with one.
pub(crate) fn parse_and_shift_whole_axis_range(
    slice: &str,
    d_row: i64,
    d_col: i64,
) -> Option<(usize, Option<String>)> {
    shift_whole_axis(
        slice,
        ReferenceShift {
            rows: d_row,
            cols: d_col,
            wrap: false,
        },
    )
}

fn shift_whole_axis(slice: &str, shift: ReferenceShift) -> Option<(usize, Option<String>)> {
    if let Some((len, c1, c2)) = parse_whole_col_range(slice) {
        let shift_col = |ep: AxisEndpoint| -> Option<String> {
            let nc = shift.index(ep.index, ep.abs, false)?;
            let mut out = String::new();
            if ep.abs {
                out.push('$');
            }
            out.push_str(&crate::write::col_index_to_letters(nc));
            Some(out)
        };
        let shifted = shift_col(c1)
            .zip(shift_col(c2))
            .map(|(a, b)| format!("{a}:{b}"));
        return Some((len, shifted));
    }
    if let Some((len, r1, r2)) = parse_whole_row_range(slice) {
        let shift_row = |ep: AxisEndpoint| -> Option<String> {
            let nr = shift.index(ep.index, ep.abs, true)?;
            let mut out = String::new();
            if ep.abs {
                out.push('$');
            }
            out.push_str(&(nr + 1).to_string());
            Some(out)
        };
        let shifted = shift_row(r1)
            .zip(shift_row(r2))
            .map(|(a, b)| format!("{a}:{b}"));
        return Some((len, shifted));
    }
    None
}

fn parse_col_endpoint(slice: &str) -> Option<(usize, AxisEndpoint)> {
    let bytes = slice.as_bytes();
    let mut i = 0usize;
    let abs = if bytes.get(i) == Some(&b'$') {
        i += 1;
        true
    } else {
        false
    };
    let start = i;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        i += 1;
    }
    let len = i - start;
    if len == 0 || len > 3 {
        return None;
    }
    let index = parse_col_letters(&slice[start..i])?;
    Some((i, AxisEndpoint { abs, index }))
}

fn parse_whole_col_range(slice: &str) -> Option<(usize, AxisEndpoint, AxisEndpoint)> {
    let (len1, c1) = parse_col_endpoint(slice)?;
    let bytes = slice.as_bytes();
    let mut p = len1;
    while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
        p += 1;
    }
    if bytes.get(p) != Some(&b':') {
        return None;
    }
    p += 1;
    while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
        p += 1;
    }
    let (len2, c2) = parse_col_endpoint(&slice[p..])?;
    let end = p + len2;
    if let Some(next) = slice[end..].chars().next() {
        if next == '('
            || next == '!'
            || next.is_alphanumeric()
            || matches!(next, '_' | '.' | '$' | '\\')
        {
            return None;
        }
    }
    Some((end, c1, c2))
}

fn parse_row_endpoint(slice: &str) -> Option<(usize, AxisEndpoint)> {
    let bytes = slice.as_bytes();
    let mut i = 0usize;
    let abs = if bytes.get(i) == Some(&b'$') {
        i += 1;
        true
    } else {
        false
    };
    let start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let len = i - start;
    if len == 0 || len > 7 {
        return None;
    }
    let row_one: u32 = slice[start..i].parse().ok()?;
    if row_one == 0 || row_one > MAX_EXCEL_ROWS {
        return None;
    }
    Some((
        i,
        AxisEndpoint {
            abs,
            index: row_one - 1,
        },
    ))
}

fn parse_whole_row_range(slice: &str) -> Option<(usize, AxisEndpoint, AxisEndpoint)> {
    let (len1, r1) = parse_row_endpoint(slice)?;
    let bytes = slice.as_bytes();
    let mut p = len1;
    while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
        p += 1;
    }
    if bytes.get(p) != Some(&b':') {
        return None;
    }
    p += 1;
    while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
        p += 1;
    }
    let (len2, r2) = parse_row_endpoint(&slice[p..])?;
    let end = p + len2;
    if let Some(next) = slice[end..].chars().next() {
        if next == '('
            || next == '!'
            || next.is_alphanumeric()
            || matches!(next, '_' | '.' | '$' | '\\')
        {
            return None;
        }
    }
    Some((end, r1, r2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_array_edits_are_atomic_even_for_missing_followers() {
        let mut wb = EditSession::new_blank(false).workbook().clone();
        wb.sheets[0].set_cell(
            0,
            0,
            Cell {
                formula: Some(Arc::from("B1:B3")),
                array_range: Some(MergedRange::clamped(0, 0, 2, 0)),
                ..Default::default()
            },
        );
        wb.sheets[0].set_cell(
            1,
            0,
            Cell {
                value: CellValue::Number(7.),
                ..Default::default()
            },
        );
        let mut s = EditSession::from_workbook(wb);
        s.set_sheet_rtl(0, true).unwrap();
        assert!(s.undo());
        let before = s.wb.sheets[0].cells.clone();
        for (row, input) in [(1, "99"), (2, "=1"), (1, ""), (0, "replace")] {
            assert!(s.set_cell_input(0, row, 0, input).is_err());
        }
        assert!(s.clear_range(0, 1, 0, 2, 3).is_err());
        assert!(s.clear_range(0, 0, 0, 1, 0).is_err());
        assert_eq!(s.wb.sheets[0].cells, before);
        assert_eq!(s.revision(), 0);
        assert!(!s.can_undo() && s.can_redo());
        s.clear_range(0, 2, 0, 0, 0).unwrap();
        assert!(s.wb.sheets[0].cells.is_empty());
        assert!(s.undo());
        assert_eq!(s.wb.sheets[0].cells, before);
    }

    #[test]
    fn deletion_shrinks_merges_until_only_one_cell_remains() {
        for rows in [true, false] {
            let mut s = EditSession::new_blank(false);
            let range = |end| {
                if rows {
                    MergedRange::clamped(0, 0, end, 0)
                } else {
                    MergedRange::clamped(0, 0, 0, end)
                }
            };
            let original = range(2);
            s.merge_cells(0, 0, 0, original.end_row, original.end_col)
                .unwrap();
            let delete = if rows {
                EditSession::delete_rows
            } else {
                EditSession::delete_cols
            };
            delete(&mut s, 0, 1, 1).unwrap();
            assert_eq!(s.wb.sheets[0].merged_cells, [range(1)]);
            delete(&mut s, 0, 0, 1).unwrap();
            assert!(s.wb.sheets[0].merged_cells.is_empty());
            assert!(s.undo());
            assert_eq!(s.wb.sheets[0].merged_cells, [range(1)]);
            assert!(s.undo());
            assert_eq!(s.wb.sheets[0].merged_cells, [original]);
        }
    }

    #[test]
    fn live_formula_recalculation_circular_detection_and_undo_redo() {
        let mut s = EditSession::new_blank(true);
        assert!(!s.is_dirty());
        assert!(s.workbook().sheets[0].right_to_left);

        // Chained formulas: A1 = 10, A2 = 20, A3 = SUM(A1:A2), B1 = A3 * 2
        s.set_cell_input(0, 0, 0, "10").unwrap();
        s.set_cell_input(0, 1, 0, "20").unwrap();
        s.set_cell_input(0, 2, 0, "=SUM(A1:A2)").unwrap();
        s.set_cell_input(0, 0, 1, "=A3*2").unwrap();
        assert_eq!(
            s.workbook().sheets[0].get_cell(2, 0).unwrap().value,
            CellValue::Number(30.0)
        );
        assert_eq!(
            s.workbook().sheets[0].get_cell(0, 1).unwrap().value,
            CellValue::Number(60.0)
        );

        // Update A1 -> live cascade updates A3 and B1!
        s.set_cell_input(0, 0, 0, "25").unwrap();
        assert_eq!(
            s.workbook().sheets[0].get_cell(2, 0).unwrap().value,
            CellValue::Number(45.0)
        );
        assert_eq!(
            s.workbook().sheets[0].get_cell(0, 1).unwrap().value,
            CellValue::Number(90.0)
        );

        // Circular reference detected cleanly without panic.
        let rep = s.set_cell_input(0, 0, 0, "=B1+1").unwrap();
        assert!(rep.circular_cells > 0);
        assert!(matches!(
            s.workbook().sheets[0].get_cell(0, 0).unwrap().value,
            CellValue::Error(CellError::Circular)
        ));

        // Undo restores non-circular value and cached dependents!
        assert!(s.undo());
        assert_eq!(
            s.workbook().sheets[0].get_cell(0, 0).unwrap().value,
            CellValue::Number(25.0)
        );
        assert_eq!(
            s.workbook().sheets[0].get_cell(0, 1).unwrap().value,
            CellValue::Number(90.0)
        );
        assert!(s.redo());
        assert!(matches!(
            s.workbook().sheets[0].get_cell(0, 0).unwrap().value,
            CellValue::Error(CellError::Circular)
        ));
    }

    #[test]
    fn row_and_col_insert_delete_shift_formulas_and_invalidate_deleted_targets() {
        let mut s = EditSession::new_blank(false);
        s.set_cell_input(0, 0, 0, "5").unwrap(); // A1
        s.set_cell_input(0, 1, 0, "7").unwrap(); // A2
        s.set_cell_input(0, 2, 0, "=A1+A2").unwrap(); // A3 = 12
        assert_eq!(
            s.workbook().sheets[0].get_cell(2, 0).unwrap().value,
            CellValue::Number(12.0)
        );

        // Insert 2 rows before row 1 -> A2 moves to A4, A3 moves to A5 with formula `=A1+A4`!
        s.insert_rows(0, 1, 2).unwrap();
        let moved = s.workbook().sheets[0].get_cell(4, 0).unwrap();
        assert_eq!(moved.formula.as_deref(), Some("A1+A4"));
        assert_eq!(moved.value, CellValue::Number(12.0));

        // Delete row 3 (which holds A4 = 7) -> A5 moves to A4 with formula `=A1+#REF!`!
        s.delete_rows(0, 3, 1).unwrap();
        let broken = s.workbook().sheets[0].get_cell(3, 0).unwrap();
        assert_eq!(broken.formula.as_deref(), Some("A1+#REF!"));
        assert_eq!(broken.value, CellValue::Error(CellError::Ref));
    }

    #[test]
    fn truncated_workbook_refuses_all_mutations() {
        let mut wb = Workbook::new("Trunc", SourceFormat::Xlsx);
        let mut sh = Sheet::new("S1");
        sh.truncated = true;
        wb.sheets.push(sh);
        let mut s = EditSession::from_workbook(wb);
        assert!(s.set_cell_input(0, 0, 0, "1").is_err());
        assert!(s.add_sheet("S2", false).is_err());
        assert!(!s.is_dirty());
        assert_eq!(s.revision(), 0);
    }

    #[test]
    fn removing_a_table_checks_the_drawings_and_is_one_step() {
        let book = |filler: usize| {
            let mut session = EditSession::new_blank(false);
            session.set_cell_input(0, 0, 0, "x").unwrap();
            session.set_cell_input(0, 1, 0, "1").unwrap();
            let options = TableCreateOptions {
                name: Some("T_".into()),
                ..Default::default()
            };
            let id = session.create_table(0, 0, 0, 1, 0, options).unwrap();
            let mut wb = session.workbook().clone();
            let mut drawing = crate::model::DrawingParts::default();
            let chart = r#"<c:f xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart">T_[]</c:f>"#;
            drawing
                .files
                .insert("xl/charts/c.xml".into(), chart.as_bytes().into());
            let ty = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
            drawing.types.insert("/xl/charts/c.xml".into(), ty.into());
            let size = filler.saturating_sub(chart.len());
            drawing
                .files
                .insert("xl/media/a.png".into(), vec![0u8; size].into());
            wb.sheets[0].drawing_parts = Some(drawing.into());
            (EditSession::from_workbook(wb), id)
        };
        let part = |s: &EditSession| {
            let drawing = s.workbook().sheets[0].drawing_parts.clone().unwrap();
            String::from_utf8(drawing.files["xl/charts/c.xml"].to_vec()).unwrap()
        };
        let (mut session, id) = book(0);
        session.remove_table(0, id).unwrap();
        assert!(part(&session).contains(">#REF!<"));
        assert!(session.undo());
        assert!(part(&session).contains(">T_[]<"));
        assert_eq!(session.workbook().sheets[0].tables.len(), 1);

        // The new reference is one character longer, and there is no room for it.
        let (mut session, id) = book(crate::chart_parts::MAX_STORED_BYTES);
        let revision = session.revision();
        assert!(session.remove_table(0, id).is_err());
        assert!(part(&session).contains(">T_[]<"));
        assert_eq!(session.workbook().sheets[0].tables.len(), 1);
        assert_eq!(session.revision(), revision);
        assert!(!session.can_undo());
    }
}
