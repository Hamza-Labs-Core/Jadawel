// SPDX-License-Identifier: MPL-2.0
//! What a workbook would lose when it is saved.
//!
//! [`crate::write_xlsx`] builds a new file from the model, so everything the model does
//! not hold is gone. While a file is read, this module goes through every part, element
//! and attribute of it. The tables below say what is written back, what means nothing to
//! people, and what a loss is called. Whatever they do not mention is reported as
//! [`LossKind::Other`], so that something new can never disappear without a word.
use std::collections::{BTreeMap, HashMap, HashSet};

use roxmltree::Node;

use crate::excel_kind::ExcelKind;
use crate::model::{
    CellValue, MergedRange, Sheet, SourceFormat, Workbook, DEFAULT_COL_WIDTH_PX, MAX_FONT_SIZE_PT,
    MIN_FONT_SIZE_PT,
};

macro_rules! kinds {
    ($($(#[$doc:meta])* $name:ident,)*) => {
        /// A kind of content that a save leaves out. The order is that of a message.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum LossKind { $($(#[$doc])* $name,)* }
        impl LossKind {
            pub const ALL: &'static [Self] = &[$(Self::$name,)*];
        }
    };
}
kinds! {
    Macros,
    Signature,
    /// Notes and threaded comments.
    Comments,
    ConditionalFormatting,
    DataValidation,
    Links,
    PivotTables,
    /// Slicers and timelines.
    Slicers,
    Sparklines,
    /// Buttons, check boxes and other form controls.
    Controls,
    EmbeddedObjects,
    /// Pictures, charts and shapes that could not be read.
    Drawings,
    ExternalLinks,
    DataConnections,
    WhatIfTables,
    /// Formulas whose results spill into other cells.
    SpilledFormulas,
    /// Pictures in cells and linked data types.
    RichValues,
    Scenarios,
    Consolidation,
    /// Chart sheets, dialog sheets and the like.
    OtherSheets,
    /// What only one printer understands. The page setup itself is kept.
    PrinterSettings,
    /// Pictures in headers and footers. Their texts are kept.
    HeaderPictures,
    Background,
    /// Unlocked cells and hidden formulas.
    CellProtection,
    /// Ranges of a protected sheet that some people may edit.
    ProtectedRanges,
    /// The password of a sheet from an OpenDocument file. The sheet stays protected.
    SheetPassword,
    WorkbookProtection,
    /// Outline groups of rows and columns.
    Groups,
    TabColours,
    /// Zoom, split windows, page view, hidden headings and zeros.
    View,
    CustomViews,
    /// The default width of columns, in characters.
    RowsColumns,
    Theme,
    NamedStyles,
    /// Double underlines, superscript, sizes the editor cannot use.
    TextEffects,
    Fills,
    Borders,
    Alignment,
    /// Check boxes that are a cell format.
    CellCheckboxes,
    CalcSettings,
    /// Names that have a note, or point nowhere.
    Names,
    IgnoredErrors,
    Watches,
    /// Reading aids above East Asian text.
    Phonetic,
    CustomXml,
    ChangeHistory,
    /// Something that no rule in this module names.
    Other,
}

/// A set of [`LossKind`]s.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct KindSet(u64);

// Every kind has a bit of its own.
const _: () = assert!(LossKind::ALL.len() <= 64);

impl KindSet {
    pub(crate) fn insert(&mut self, kind: LossKind) {
        self.0 |= 1 << kind as u32;
    }
    pub(crate) fn remove(&mut self, kind: LossKind) {
        self.0 &= !(1 << kind as u32);
    }
    pub(crate) fn is_empty(self) -> bool {
        self.0 == 0
    }
    pub(crate) fn contains(self, kind: LossKind) -> bool {
        self.0 & (1 << kind as u32) != 0
    }
    pub(crate) fn add(&mut self, other: Self) {
        self.0 |= other.0;
    }
    pub(crate) fn iter(self) -> impl Iterator<Item = LossKind> {
        LossKind::ALL
            .iter()
            .copied()
            .filter(move |k| self.contains(*k))
    }
}

impl std::fmt::Debug for KindSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

/// What the file had on one sheet, or outside all sheets, that the model does not hold.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Unkept {
    kinds: KindSet,
    /// Found in the extensions of the sheet, which are kept in one case.
    extensions: KindSet,
    /// What rows and cells lose when they are written again.
    pub(crate) rows: KindSet,
}

/// The ODS writer cannot reuse the Excel package or its sheet rules. See also [`ods_gaps`].
pub fn ods_omissions(wb: &Workbook) -> Vec<LossKind> {
    let mut lost = wb.unkept.kinds;
    let of_sheets = wb
        .sheets
        .iter()
        .map(|sheet| (&sheet.hidden_names, &sheet.name_attributes));
    if wb.omitted_names
        || std::iter::once((&wb.hidden_names, &wb.name_attributes))
            .chain(of_sheets)
            .any(|(hidden, attributes)| has_details(hidden, attributes))
    {
        lost.insert(LossKind::Names);
    }
    if wb.has_excel_protection() {
        lost.insert(LossKind::WorkbookProtection);
    }
    if !wb.connections.is_empty() {
        lost.insert(LossKind::DataConnections);
    }
    let (_, entries) = crate::validation::write_ods(wb);
    for (sheet, entries) in wb.sheets.iter().zip(entries) {
        if !sheet.summaries.is_empty() {
            lost.insert(LossKind::PivotTables);
        }
        if !sheet.slicers.is_empty() {
            lost.insert(LossKind::Slicers);
        }
        if !sheet.controls.is_empty() {
            lost.insert(LossKind::Controls);
        }
        if sheet.tab_color.is_some() {
            lost.insert(LossKind::TabColours);
        }
        if sheet.protected_ranges.is_some() {
            lost.insert(LossKind::ProtectedRanges);
        }
        let own_lock = |id: usize| {
            let style = wb.style(id);
            style.unlocked || style.hidden_formula
        };
        let of_lines = sheet.columns.values().map(|line| line.default_style_id);
        let of_lines = of_lines.chain(sheet.rows.values().map(|line| line.default_style_id));
        // Cells keep theirs, but whole rows and columns have no format in the file.
        if sheet.protected && of_lines.flatten().any(own_lock) {
            lost.insert(LossKind::CellProtection);
        }
        if sheet
            .cells
            .scan()
            .any(|(_, cell)| wb.style(cell.style_id).checkbox)
        {
            lost.insert(LossKind::CellCheckboxes);
        }
        let mut kinds = sheet.unkept.kinds;
        kinds.add(sheet.unkept.extensions);
        kinds.add(sheet.unkept.rows);
        // The rules and the small charts are written in another form.
        if !entries.lost && (sheet.kept.is_some() || sheet.entry_rules.is_some()) {
            kinds.remove(LossKind::DataValidation);
        }
        if entries.lost {
            kinds.insert(LossKind::DataValidation);
        }
        if sheet.sparks_changed || !sheet.sparklines.is_empty() {
            kinds.remove(LossKind::Sparklines);
        }
        if crate::sparkline::ods_loses(sheet) {
            kinds.insert(LossKind::Sparklines);
        }
        lost.add(kinds);
        if sheet.loses_ods_drawings() {
            lost.insert(LossKind::Drawings);
        }
        if !sheet.scenarios.is_empty() {
            lost.insert(LossKind::Scenarios);
        }
        if sheet.has_conditional_formats || sheet.rules.is_some() {
            lost.insert(LossKind::ConditionalFormatting);
        }
        let covered = Covered::of(wb, sheet);
        if covered.links {
            lost.insert(LossKind::Links);
        }
        // Another program sees the comment, and none of its replies.
        if covered.notes || sheet.threads.values().any(|posts| posts.len() > 1) {
            lost.insert(LossKind::Comments);
        }
    }
    // The views are in the settings of the file, if all of what they say has a place there.
    match crate::ods_views::write(wb).1 {
        true => lost.insert(LossKind::CustomViews),
        false => lost.remove(LossKind::CustomViews),
    }
    let lost: Vec<_> = lost.iter().collect();
    tracing::debug!(
        sheets = wb.sheets.len(),
        kinds = lost.len(),
        "checked what an open document leaves out"
    );
    lost
}

/// Whether names have more than what they stand for: a comment, for example, or that lists
/// leave them out.
fn has_details(
    hidden: &HashSet<String>,
    attributes: &BTreeMap<String, BTreeMap<String, String>>,
) -> bool {
    // Excel hides the name of a filter, and Jadawel that of the digits of page numbers. The
    // filter and the page setup are in `OdsGaps`.
    let is_own = |name: &String| {
        matches!(
            name.to_ascii_lowercase().as_str(),
            "_xlnm._filterdatabase" | "_jadawel_easternpagedigits"
        ) || crate::custom_view::is_place(name)
    };
    // Some programs write all of these for every name.
    let is_off = |key: &str, value: &str| {
        let is_flag = matches!(
            key,
            "function" | "vbProcedure" | "xlm" | "publishToServer" | "workbookParameter"
        );
        value.is_empty() || (is_flag && OFF.contains(&value))
    };
    !hidden.iter().all(is_own)
        || attributes
            .values()
            .flatten()
            .any(|(key, value)| !is_off(key, value))
}

/// How many cells, notes and rows of merged cells are looked at on one sheet.
const MAX_COVERED_VISITS: usize = 5_000_000;

/// What is under merged cells. The OpenDocument writer only writes their first cell.
#[derive(Default)]
struct Covered {
    /// Values and formulas.
    values: bool,
    links: bool,
    notes: bool,
    pictures: bool,
    /// Other formats than that of the first cell.
    formats: bool,
    /// More rows than the writer goes through, or than were looked at.
    too_many: bool,
}

impl Covered {
    fn of(wb: &Workbook, sheet: &Sheet) -> Self {
        let mut found = Self::default();
        let is_merged = |m: &&MergedRange| (m.start_row, m.start_col) != (m.end_row, m.end_col);
        let merges: Vec<_> = sheet.merged_cells.iter().filter(is_merged).collect();
        if merges.is_empty() {
            return found;
        }
        let notes = wb.annotations(sheet);
        // A picture is in the first cell that it touches.
        let pictures: BTreeMap<(u32, u32), ()> = sheet
            .images
            .iter()
            .filter(|image| !image.anchor.is_absolute)
            .map(|image| ((image.anchor.from_row, image.anchor.from_col), ()))
            .collect();
        let mut rows = 0_usize;
        let mut left = MAX_COVERED_VISITS;
        for merge in &merges {
            rows = rows.saturating_add(merge.end_row.saturating_sub(merge.start_row) as usize);
            let first = sheet.cells.get(&(merge.start_row, merge.start_col));
            let style = first.map_or(0, |cell| cell.style_id);
            let all_seen = each_covered(
                |area| sheet.cells.range(area).next(),
                merge,
                &mut left,
                |cell| {
                    found.values |= !cell.value.is_empty() || cell.formula.is_some();
                    found.links |= cell.hyperlink.is_some();
                    found.pictures |= cell.picture.is_some();
                    found.formats |= cell.style_id != 0 && cell.style_id != style;
                },
            ) && each_covered(
                |area| notes.range(area).next(),
                merge,
                &mut left,
                |_| found.notes = true,
            ) && each_covered(
                |area| pictures.range(area).next(),
                merge,
                &mut left,
                |_| found.pictures = true,
            );
            if !all_seen {
                found.too_many = true;
                break;
            }
        }
        found.too_many |= rows > crate::write_ods::MAX_COVERED_MERGE_ROWS;
        tracing::debug!(
            merges = merges.len(),
            rows,
            visited = MAX_COVERED_VISITS - left,
            too_many = found.too_many,
            "looked under merged cells"
        );
        found
    }
}

/// Go through what is there under merged cells, without the empty places. `find` gives the
/// first one of an area in the order of rows and then columns. `false` if there
/// is more than `left`.
fn each_covered<'a, T: 'a>(
    find: impl Fn(std::ops::RangeInclusive<(u32, u32)>) -> Option<(&'a (u32, u32), &'a T)>,
    merge: &MergedRange,
    left: &mut usize,
    mut see: impl FnMut(&T),
) -> bool {
    let first = (merge.start_row, merge.start_col);
    let last = (merge.end_row, merge.end_col);
    let mut next = first;
    while next <= last {
        let Some((&(row, col), value)) = find(next..=last) else {
            break;
        };
        let Some(less) = left.checked_sub(1) else {
            return false;
        };
        *left = less;
        next = if col < first.1 {
            (row, first.1)
        } else if col > last.1 {
            (row + 1, first.1)
        } else {
            if (row, col) != first {
                see(value);
            }
            (row, col + 1)
        };
    }
    true
}

/// What the OpenDocument writer leaves out and an Excel file keeps, so that no [`LossKind`]
/// is about it. Everything else in the model is in the file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OdsGaps {
    /// Some of the formatting of cells, or of parts of their texts.
    pub formats: bool,
    /// Formats and hidden parts of whole rows and columns, and default sizes.
    pub layout: bool,
    pub hidden_sheets: bool,
    /// Charts, and pictures in cells.
    pub charts: bool,
    pub tables: bool,
    /// The password of a sheet, if it is one of an Excel file.
    pub protection: bool,
    /// Functions that only Excel has, and array formulas in one cell.
    pub formulas: bool,
    /// Formulas that fill several cells, or can do so. The file has the formula in the first one,
    /// and the results in the others as if somebody had typed them.
    pub filled_cells: bool,
    /// Values and formulas under merged cells.
    pub covered_cells: bool,
    /// Paper, margins, headers, breaks, print areas and titles, if somebody chose them.
    pub page_setup: bool,
}

/// See [`OdsGaps`].
pub fn ods_gaps(wb: &Workbook) -> OdsGaps {
    let mut gaps = OdsGaps::default();
    // Many cells share a few formats.
    let kept: Vec<bool> = (0..wb.styles.len())
        .map(|id| id == 0 || crate::write_ods::keeps_style(wb, id))
        .collect();
    let has_format = |id: Option<usize>| id.is_some_and(|id| id != 0);
    for sheet in &wb.sheets {
        gaps.layout |= !sheet.hidden_row_ranges.is_empty()
            || sheet.custom_default_height
            || sheet.default_col_width_px != DEFAULT_COL_WIDTH_PX
            || sheet
                .columns
                .values()
                .any(|line| has_format(line.default_style_id))
            || sheet
                .rows
                .values()
                .any(|line| has_format(line.default_style_id));
        gaps.hidden_sheets |= !sheet.is_visible();
        gaps.charts |= !sheet.charts.is_empty();
        gaps.tables |= !sheet.tables.is_empty()
            || !sheet.opaque_tables.is_empty()
            || sheet.auto_filter.is_some();
        gaps.protection |= sheet.has_excel_password();
        gaps.page_setup |= sheet.has_page_setup();
        let covered = Covered::of(wb, sheet);
        gaps.covered_cells |= covered.values;
        gaps.charts |= covered.pictures;
        gaps.formats |= covered.formats;
        gaps.layout |= covered.too_many;
        for (_, cell) in sheet.cells.scan() {
            gaps.formats |= matches!(cell.value, CellValue::RichText(_))
                || kept.get(cell.style_id) == Some(&false);
            gaps.charts |= cell.picture.is_some();
            let has_more = |area: MergedRange| {
                (area.start_row, area.start_col) != (area.end_row, area.end_col)
            };
            let fills = cell.spill.is_some() || cell.array_range.is_some_and(has_more);
            gaps.filled_cells |= fills;
            gaps.formulas |= (cell.array_range.is_some() && !fills)
                || cell
                    .formula
                    .as_deref()
                    .is_some_and(|f| f.contains("_xlfn.") || f.contains('['));
        }
    }
    tracing::debug!(
        sheets = wb.sheets.len(),
        formats = gaps.formats,
        layout = gaps.layout,
        tables = gaps.tables,
        protection = gaps.protection,
        formulas = gaps.formulas,
        filled_cells = gaps.filled_cells,
        covered_cells = gaps.covered_cells,
        page_setup = gaps.page_setup,
        "checked what an open document keeps in part"
    );
    gaps
}

/// One kind of content that a save leaves out, and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loss {
    pub kind: LossKind,
    /// Indexes of the sheets that have it. Empty if it belongs to the whole workbook.
    pub sheets: Vec<usize>,
}

/// The names of sheets that macros may look for in vain: those that were renamed or deleted
/// since the file was opened. Empty if the saved file has no macros.
pub fn sheets_macros_may_miss(wb: &Workbook, kind: ExcelKind) -> Vec<String> {
    if !kind.has_macros() {
        return Vec::new();
    }
    crate::keep::sheets_macros_may_miss(wb, kind)
}

/// Everything that saving `wb` as `.xlsx` leaves out. See [`losses_on_save_as`].
pub fn losses_on_save(wb: &Workbook) -> Vec<Loss> {
    losses_on_save_as(wb, ExcelKind::Xlsx)
}

/// Everything that saving `wb` as this kind of file leaves out, in the order of a message.
/// Call it when saving: it leaves out what was on a sheet that has been deleted since.
pub fn losses_on_save_as(wb: &Workbook, kind: ExcelKind) -> Vec<Loss> {
    let mut found: Vec<Loss> = LossKind::ALL
        .iter()
        .map(|&kind| Loss {
            kind,
            sheets: Vec::new(),
        })
        .collect();
    if let Some((sheets, book)) = crate::keep::losses(wb, kind) {
        for (index, kinds) in sheets.iter().enumerate() {
            for kind in kinds.iter() {
                found[kind as usize].sheets.push(index);
            }
        }
        found.retain(|loss| !loss.sheets.is_empty() || book.contains(loss.kind));
        return found;
    }
    for (index, sheet) in wb.sheets.iter().enumerate() {
        let mut kinds = sheet.unkept.kinds;
        if sheet.filter_parts.extensions.is_none() {
            kinds.add(sheet.unkept.extensions);
        }
        if crate::keep::Family::Entries.own(sheet).is_some() {
            kinds.remove(LossKind::DataValidation);
            if crate::keep::has_lost_rules(wb, index, crate::keep::Family::Entries) {
                kinds.insert(LossKind::DataValidation);
            }
        }
        let mut also = |present: bool, kind| {
            if present {
                kinds.insert(kind);
            }
        };
        also(
            sheet.has_comments && sheet.comments.is_empty(),
            LossKind::Comments,
        );
        also(
            // Those that somebody made here are written.
            match sheet.rules {
                Some(_) => crate::keep::has_lost_rules(wb, index, crate::keep::Family::Formats),
                None => sheet.has_conditional_formats,
            },
            LossKind::ConditionalFormatting,
        );
        // Excel has no way to check the password of an OpenDocument file.
        also(
            sheet.protected && !sheet.ods_keys.is_empty(),
            LossKind::SheetPassword,
        );
        also(
            sheet.loses_drawings() || (!sheet.images.is_empty() && !sheet.keeps_pictures()),
            LossKind::Drawings,
        );
        for kind in kinds.iter() {
            found[kind as usize].sheets.push(index);
        }
    }
    let mut book = wb.unkept.kinds;
    if !wb.ods_keys.is_empty() {
        // The password of the structure has the same problem.
        book.insert(LossKind::WorkbookProtection);
    }
    if wb.omitted_names && wb.source_format == SourceFormat::Xlsx {
        book.insert(LossKind::Names);
    }
    found.retain(|loss| !loss.sheets.is_empty() || book.contains(loss.kind));
    found
}

// ---------------------------------------------------------------------------
// Rules for elements
// ---------------------------------------------------------------------------

/// Attributes that may have a value which means the same as leaving them out.
type LostAttribute = (&'static str, LossKind, &'static [&'static str]);

/// An element that is written back, at least in part.
struct Known {
    /// Written back, or of no consequence.
    attributes: &'static [&'static str],
    lost: &'static [LostAttribute],
    children: &'static [(&'static str, Child)],
}

#[derive(Clone, Copy)]
enum Child {
    Known(&'static Known),
    /// Written back as it is, or reported somewhere else in this module.
    Fine,
    Lost(LossKind),
}
use Child::{Fine, Lost};
use LossKind as K;

const OFF: &[&str] = &["0", "false"];
const ON: &[&str] = &["1", "true"];
const NO_ATTRIBUTES: &[LostAttribute] = &[];

const SHEET: Known = Known {
    attributes: &[],
    lost: NO_ATTRIBUTES,
    children: &[
        ("sheetPr", Child::Known(&SHEET_PR)),
        // The used area. It is found again from the cells.
        ("dimension", Fine),
        ("sheetViews", Child::Known(&SHEET_VIEWS)),
        ("sheetFormatPr", Child::Known(&SHEET_FORMAT)),
        ("cols", Child::Known(&COLS)),
        ("sheetData", Fine),
        ("sheetCalcPr", Child::Known(&SHEET_CALC)),
        ("sheetProtection", Fine),
        ("protectedRanges", Fine),
        // Checked against the scenarios that were actually imported.
        ("scenarios", Fine),
        ("autoFilter", Fine),
        ("sortState", Fine),
        ("dataConsolidate", Lost(K::Consolidation)),
        ("customSheetViews", Lost(K::CustomViews)),
        ("mergeCells", Fine),
        // The font of phonetic text, which is reported with the text itself.
        ("phoneticPr", Fine),
        ("conditionalFormatting", Lost(K::ConditionalFormatting)),
        ("dataValidations", Lost(K::DataValidation)),
        // See `losses_on_save`.
        ("hyperlinks", Fine),
        ("printOptions", Fine),
        ("pageMargins", Fine),
        ("pageSetup", Fine),
        ("headerFooter", Fine),
        ("rowBreaks", Fine),
        ("colBreaks", Fine),
        ("customProperties", Lost(K::CustomXml)),
        ("cellWatches", Lost(K::Watches)),
        ("ignoredErrors", Lost(K::IgnoredErrors)),
        ("drawing", Fine),
        // The old drawing of notes and controls. Its part is looked at below.
        ("legacyDrawing", Fine),
        ("legacyDrawingHF", Lost(K::HeaderPictures)),
        ("drawingHF", Lost(K::HeaderPictures)),
        ("picture", Lost(K::Background)),
        ("oleObjects", Lost(K::EmbeddedObjects)),
        ("controls", Lost(K::Controls)),
        ("tableParts", Fine),
        // Handled by `sheet`, because some of it can be kept.
        ("extLst", Fine),
    ],
};
const SHEET_PR: Known = Known {
    // Macros use the code name. The filter is applied again when the file is opened.
    attributes: &["codeName", "filterMode", "published"],
    lost: &[
        (
            "enableFormatConditionsCalculation",
            K::ConditionalFormatting,
            ON,
        ),
        ("syncHorizontal", K::View, OFF),
        ("syncVertical", K::View, OFF),
        ("syncRef", K::View, &[]),
        ("transitionEvaluation", K::CalcSettings, OFF),
        ("transitionEntry", K::CalcSettings, OFF),
    ],
    children: &[
        ("tabColor", Fine),
        ("outlinePr", Child::Known(&OUTLINE)),
        ("pageSetUpPr", Child::Known(&FIT_TO_PAGE)),
    ],
};
const OUTLINE: Known = Known {
    attributes: crate::sheet_view::OUTLINE,
    lost: NO_ATTRIBUTES,
    children: &[],
};
const FIT_TO_PAGE: Known = Known {
    attributes: &["fitToPage", "autoPageBreaks"],
    lost: NO_ATTRIBUTES,
    children: &[],
};
const SHEET_VIEWS: Known = Known {
    attributes: &[],
    lost: NO_ATTRIBUTES,
    children: &[("sheetView", Child::Known(&SHEET_VIEW))],
};
const SHEET_VIEW: Known = Known {
    attributes: crate::sheet_view::VIEW,
    lost: &[("windowProtection", K::WorkbookProtection, OFF)],
    children: &[
        ("pane", Child::Known(&PANE)),
        ("selection", Fine),
        ("pivotSelection", Fine),
    ],
};
const PANE: Known = Known {
    attributes: crate::sheet_view::PANE,
    lost: NO_ATTRIBUTES,
    children: &[],
};
const SHEET_FORMAT: Known = Known {
    attributes: &[
        "defaultRowHeight",
        "defaultColWidth",
        "customHeight",
        "zeroHeight",
        "thickTop",
        "thickBottom",
        "outlineLevelRow",
        "outlineLevelCol",
    ],
    lost: &[("baseColWidth", K::RowsColumns, &["8"])],
    children: &[],
};
const COLS: Known = Known {
    attributes: &[],
    lost: NO_ATTRIBUTES,
    children: &[("col", Child::Known(&COL))],
};
const COL: Known = Known {
    attributes: &[
        "min",
        "max",
        "width",
        "hidden",
        "style",
        "customWidth",
        "bestFit",
        "outlineLevel",
        "collapsed",
    ],
    lost: &[("phonetic", K::Phonetic, OFF)],
    children: &[],
};
const SHEET_CALC: Known = Known {
    // Jadawel and Excel both calculate a saved file again.
    attributes: &["fullCalcOnLoad"],
    lost: NO_ATTRIBUTES,
    children: &[],
};
const ROW: Known = Known {
    attributes: &[
        "r",
        "ht",
        "hidden",
        "s",
        "customFormat",
        "customHeight",
        "spans",
        "thickTop",
        "thickBot",
        "outlineLevel",
        "collapsed",
    ],
    lost: &[("ph", K::Phonetic, OFF)],
    children: &[("c", Fine)],
};
const CELL: Known = Known {
    // `CellContent::cell` looks at `cm`.
    attributes: &["r", "s", "t", "cm"],
    lost: &[("vm", K::RichValues, &["0"]), ("ph", K::Phonetic, OFF)],
    children: &[
        ("v", Fine),
        ("f", Child::Known(&FORMULA)),
        // `CellContent::cell` looks inside.
        ("is", Fine),
    ],
};
const FORMULA: Known = Known {
    // Shared formulas are written one by one. The others only say when to calculate.
    attributes: &["ref", "si", "ca", "aca", "bx", "t", "space"],
    lost: &[
        ("dt2D", K::WhatIfTables, OFF),
        ("dtr", K::WhatIfTables, OFF),
        ("del1", K::WhatIfTables, OFF),
        ("del2", K::WhatIfTables, OFF),
        ("r1", K::WhatIfTables, &[]),
        ("r2", K::WhatIfTables, &[]),
    ],
    children: &[],
};
const STRING: Known = Known {
    attributes: &[],
    lost: NO_ATTRIBUTES,
    children: &[
        ("t", Fine),
        ("r", Child::Known(&RUN)),
        ("rPh", Lost(K::Phonetic)),
        ("phoneticPr", Fine),
    ],
};
const RUN: Known = Known {
    attributes: &[],
    lost: NO_ATTRIBUTES,
    children: &[("t", Fine), ("rPr", Child::Known(&FONT))],
};
const FONT: Known = Known {
    attributes: &[],
    lost: NO_ATTRIBUTES,
    children: &[
        ("b", Fine),
        ("i", Fine),
        ("strike", Fine),
        ("name", Fine),
        ("rFont", Fine),
        ("color", Fine),
        ("u", Child::Known(&UNDERLINE)),
        // `font` looks at the size.
        ("sz", Fine),
        ("vertAlign", Child::Known(&RAISED)),
        ("outline", Child::Known(&FONT_SWITCH)),
        ("shadow", Child::Known(&FONT_SWITCH)),
        ("condense", Child::Known(&FONT_SWITCH)),
        ("extend", Child::Known(&FONT_SWITCH)),
        // Hints for finding a font of that name.
        ("family", Fine),
        ("charset", Fine),
        // Reported as the theme.
        ("scheme", Fine),
    ],
};
const UNDERLINE: Known = Known {
    attributes: &[],
    lost: &[(
        "val",
        K::TextEffects,
        &[
            "single",
            "none",
            "double",
            "singleAccounting",
            "doubleAccounting",
        ],
    )],
    children: &[],
};
const RAISED: Known = Known {
    attributes: &[],
    lost: &[(
        "val",
        K::TextEffects,
        &["baseline", "superscript", "subscript"],
    )],
    children: &[],
};
/// On without a value, so `font` looks at it.
const FONT_SWITCH: Known = Known {
    attributes: &["val"],
    lost: NO_ATTRIBUTES,
    children: &[],
};

const STYLES: Known = Known {
    attributes: &[],
    lost: NO_ATTRIBUTES,
    children: &[
        ("numFmts", Fine),
        // Reported for the cells that use them.
        ("fonts", Fine),
        ("fills", Fine),
        ("borders", Fine),
        ("cellXfs", Fine),
        ("dxfs", Fine),
        // Named styles have formats of their own. `styles` looks at the names.
        ("cellStyleXfs", Fine),
        ("cellStyles", Fine),
        ("tableStyles", Fine),
        // The palette is used to work out the colours of cells.
        ("colors", Fine),
        ("extLst", Fine),
    ],
};
const XF: Known = Known {
    attributes: &[
        "numFmtId",
        "fontId",
        "fillId",
        "borderId",
        "xfId",
        "quotePrefix",
        "pivotButton",
        "applyNumberFormat",
        "applyFont",
        "applyFill",
        "applyBorder",
        "applyAlignment",
        "applyProtection",
    ],
    lost: NO_ATTRIBUTES,
    children: &[
        ("alignment", Child::Known(&ALIGNMENT)),
        ("protection", Child::Known(&PROTECTION)),
        // `styles` looks inside.
        ("extLst", Fine),
    ],
};
const ALIGNMENT: Known = Known {
    attributes: &[
        "wrapText",
        "textRotation",
        "readingOrder",
        "indent",
        "shrinkToFit",
        "justifyLastLine",
        "relativeIndent",
        "mergeCell",
    ],
    lost: &[
        (
            "horizontal",
            K::Alignment,
            &[
                "general",
                "left",
                "center",
                "right",
                "justify",
                "fill",
                "distributed",
                "centerContinuous",
            ],
        ),
        (
            "vertical",
            K::Alignment,
            &["top", "center", "bottom", "justify", "distributed"],
        ),
    ],
    children: &[],
};
const PROTECTION: Known = Known {
    attributes: &["locked", "hidden"],
    lost: NO_ATTRIBUTES,
    children: &[],
};

const WORKBOOK: Known = Known {
    attributes: &["conformance"],
    lost: NO_ATTRIBUTES,
    children: &[
        // Which program and version wrote the file last.
        ("fileVersion", Fine),
        ("fileSharing", Lost(K::WorkbookProtection)),
        ("workbookPr", Child::Known(&WORKBOOK_PR)),
        ("workbookProtection", Fine),
        ("bookViews", Child::Known(&BOOK_VIEWS)),
        ("sheets", Child::Known(&SHEETS)),
        ("externalReferences", Lost(K::ExternalLinks)),
        ("definedNames", Child::Known(&NAMES)),
        ("calcPr", Child::Known(&CALC)),
        ("customWorkbookViews", Lost(K::CustomViews)),
        ("pivotCaches", Lost(K::PivotTables)),
        // Advice for repairing a damaged file.
        ("fileRecoveryPr", Fine),
        ("extLst", Fine),
    ],
};
const WORKBOOK_PR: Known = Known {
    attributes: &[
        "date1904",
        "dateCompatibility",
        "codeName",
        "defaultThemeVersion",
        "filterPrivacy",
        "autoCompressPictures",
        "saveExternalLinkValues",
        "showInkAnnotation",
        "showBorderUnselectedTables",
        "promptedSolutions",
        "publishItems",
        "checkCompatibility",
        "backupFile",
        "allowRefreshQuery",
        "showPivotChartFilter",
        "hidePivotFieldList",
        "refreshAllConnections",
        "updateLinks",
        "chartTrackingRefBase",
    ],
    lost: &[("showObjects", K::View, &["all"])],
    children: &[],
};
const BOOK_VIEWS: Known = Known {
    attributes: &[],
    lost: NO_ATTRIBUTES,
    children: &[("workbookView", Child::Known(&BOOK_VIEW))],
};
const BOOK_VIEW: Known = Known {
    // Where the window was and which sheet was open.
    attributes: &[
        "xWindow",
        "yWindow",
        "windowWidth",
        "windowHeight",
        "activeTab",
        "firstSheet",
        "tabRatio",
        "minimized",
        "autoFilterDateGrouping",
    ],
    lost: &[
        ("visibility", K::View, &["visible"]),
        ("showHorizontalScroll", K::View, ON),
        ("showVerticalScroll", K::View, ON),
        ("showSheetTabs", K::View, ON),
    ],
    children: &[],
};
const SHEETS: Known = Known {
    attributes: &[],
    lost: NO_ATTRIBUTES,
    children: &[("sheet", Child::Known(&SHEET_ENTRY))],
};
const SHEET_ENTRY: Known = Known {
    attributes: &["name", "sheetId", "state", "id"],
    lost: NO_ATTRIBUTES,
    children: &[],
};
const NAMES: Known = Known {
    attributes: &[],
    lost: NO_ATTRIBUTES,
    children: &[("definedName", Child::Known(&NAME))],
};
const NAME: Known = Known {
    attributes: &[
        "name",
        "localSheetId",
        "hidden",
        "space",
        "comment",
        "customMenu",
        "description",
        "help",
        "statusBar",
        "publishToServer",
        "workbookParameter",
    ],
    lost: &[
        ("function", K::Macros, OFF),
        ("vbProcedure", K::Macros, OFF),
        ("xlm", K::Macros, OFF),
        ("functionGroupId", K::Macros, &[]),
        ("shortcutKey", K::Macros, &[]),
    ],
    children: &[],
};
const CALC: Known = Known {
    attributes: &[
        "calcId",
        "fullCalcOnLoad",
        "calcCompleted",
        "concurrentCalc",
        "calcMode",
        "iterate",
        "iterateCount",
        "iterateDelta",
        "fullPrecision",
        "concurrentManualCount",
        "forceFullCalc",
    ],
    lost: &[
        ("refMode", K::CalcSettings, &["A1"]),
        ("calcOnSave", K::CalcSettings, ON),
    ],
    children: &[],
};

/// Extensions that Excel puts in ordinary files and that change nothing a person sees.
const IDLE_EXTENSIONS: &[&str] = &[
    // The newest calculation features the file was made with.
    "calcFeatures",
    // How charts follow their cells.
    "workbookPr",
];
const EXTENSIONS: &[(&str, LossKind)] = &[
    ("conditionalFormattings", K::ConditionalFormatting),
    ("conditionalFormatting", K::ConditionalFormatting),
    ("dataValidations", K::DataValidation),
    ("sparklineGroups", K::Sparklines),
    ("slicerList", K::Slicers),
    ("slicerCaches", K::Slicers),
    ("slicerStyles", K::Slicers),
    ("timelineRefs", K::Slicers),
    ("timelineCacheRefs", K::Slicers),
    ("timelineStyles", K::Slicers),
    ("protectedRanges", K::ProtectedRanges),
    ("ignoredErrors", K::IgnoredErrors),
    ("dataModel", K::DataConnections),
    ("connection", K::DataConnections),
    ("pivotCaches", K::PivotTables),
    ("pivotTableReferences", K::PivotTables),
    ("definedNames", K::Names),
    // Styles of slicers.
    ("dxfs", K::Slicers),
];

const MARKUP: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const MAIN: [&str; 2] = [
    "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
    "http://purl.oclc.org/ooxml/spreadsheetml/main",
];

fn is_markup(node: Node<'_, '_>) -> bool {
    node.tag_name().namespace() == Some(MARKUP)
}

/// Whether the element is in the namespace of workbooks. Some programs leave it out.
fn is_main(node: Node<'_, '_>) -> bool {
    node.tag_name()
        .namespace()
        .is_none_or(|ns| MAIN.contains(&ns))
}

/// Attributes of other namespaces that only programs need: identities for editing
/// together, the distance of a baseline, and which prefixes may be ignored.
fn is_idle_attribute(namespace: &str, name: &str) -> bool {
    namespace == MARKUP
        || namespace == "http://www.w3.org/XML/1998/namespace"
        || name == "dyDescent"
        || name == "knownFonts"
        || (namespace.starts_with("http://schemas.microsoft.com/office/spreadsheetml/")
            && namespace.contains("/revision"))
        || (name == "id" && namespace.ends_with("/relationships"))
}

fn elements<'a, 'i>(node: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children().filter(|n| n.is_element())
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    elements(node).find(|n| n.tag_name().name() == name)
}

fn is_on(value: Option<&str>) -> bool {
    value.is_none_or(|v| !OFF.contains(&v))
}

fn attributes(node: Node<'_, '_>, known: &Known, found: &mut KindSet) {
    for attribute in node.attributes() {
        let name = attribute.name();
        if attribute
            .namespace()
            .is_some_and(|ns| !MAIN.contains(&ns) && is_idle_attribute(ns, name))
        {
            continue;
        }
        if attribute.namespace().is_some() {
            found.insert(K::Other);
        } else if let Some((_, kind, same)) = known.lost.iter().find(|(n, ..)| *n == name) {
            if !same.contains(&attribute.value()) {
                found.insert(*kind);
            }
        } else if !known.attributes.contains(&name) {
            found.insert(K::Other);
        }
    }
}

/// Go through an element that is written back, and note what of it is not.
fn walk(node: Node<'_, '_>, known: &Known, found: &mut KindSet) {
    attributes(node, known, found);
    for element in elements(node) {
        let name = element.tag_name().name();
        if is_markup(element) {
            alternatives(element, known, found);
            continue;
        }
        let rule = known.children.iter().find(|(n, _)| *n == name);
        match rule.map(|(_, rule)| *rule) {
            _ if !is_main(element) => found.insert(K::Other),
            Some(Fine) => {}
            Some(Child::Known(known)) => walk(element, known, found),
            Some(Lost(kind)) => found.insert(kind),
            None => found.insert(K::Other),
        }
    }
}

/// Content for newer programs, with a replacement for older ones. None of it is read.
fn alternatives(node: Node<'_, '_>, known: &Known, found: &mut KindSet) {
    for choice in elements(node) {
        if is_markup(choice) {
            alternatives(choice, known, found);
            continue;
        }
        let name = choice.tag_name().name();
        // Where the file was saved the last time.
        if name == "absPath" {
            continue;
        }
        let rule = known.children.iter().find(|(n, _)| *n == name);
        found.insert(match rule {
            Some((_, Lost(kind))) => *kind,
            _ => K::Other,
        });
    }
}

fn extensions(list: Node<'_, '_>, found: &mut KindSet) {
    elements(list).for_each(|ext| extension(ext, found));
}

fn extension(ext: Node<'_, '_>, found: &mut KindSet) {
    let mut empty = true;
    for content in elements(ext) {
        empty = false;
        let name = content.tag_name().name();
        if IDLE_EXTENSIONS.contains(&name) {
            continue;
        }
        // Excel names its default styles in every file.
        if name.ends_with("Styles") && elements(content).next().is_none() {
            continue;
        }
        let kind = EXTENSIONS.iter().find(|(n, _)| *n == name);
        found.insert(kind.map_or(K::Other, |(_, kind)| *kind));
    }
    if empty {
        found.insert(K::Other);
    }
}

// ---------------------------------------------------------------------------
// Parts
// ---------------------------------------------------------------------------

/// What cells lose by the style or the shared string they use.
#[derive(Default)]
pub(crate) struct CellContent {
    /// Indexes of formats and strings that lose something. Most lose nothing.
    styles: HashMap<usize, KindSet>,
    strings: HashMap<usize, KindSet>,
    /// For each `cm` from 1 on, whether the formula fills as many cells as it needs.
    spilling: Vec<bool>,
    /// The metadata of the file has no other use.
    pub(crate) only_spills: bool,
}

fn font(node: Node<'_, '_>) -> KindSet {
    let mut found = KindSet::default();
    walk(node, &FONT, &mut found);
    let differential = node.parent_element().is_some_and(|n| n.has_tag_name("dxf"));
    for part in elements(node) {
        let value = part.attribute("val");
        let lost = match part.tag_name().name() {
            "outline" | "shadow" | "condense" | "extend" => differential && is_on(value),
            "u" => differential && !matches!(value, None | Some("none" | "single")),
            "vertAlign" => differential && value != Some("baseline"),
            // The range `parse_font_node` accepts.
            "sz" => value
                .and_then(|v| v.parse::<f32>().ok())
                .is_some_and(|v| !(MIN_FONT_SIZE_PT..=MAX_FONT_SIZE_PT).contains(&v)),
            _ => false,
        };
        if lost {
            found.insert(K::TextEffects);
        }
    }
    found
}

fn fill(node: Node<'_, '_>) -> KindSet {
    let mut found = KindSet::default();
    for part in elements(node) {
        let plain = part.tag_name().name() == "patternFill"
            && matches!(part.attribute("patternType"), None | Some("none" | "solid"));
        if !plain
            && (node.parent_element().is_some_and(|n| n.has_tag_name("dxf"))
                || !matches!(part.tag_name().name(), "patternFill" | "gradientFill"))
        {
            found.insert(K::Fills);
        }
    }
    found
}

fn border(node: Node<'_, '_>) -> KindSet {
    let mut found = KindSet::default();
    let diagonal = node.parent_element().is_some_and(|n| n.has_tag_name("dxf"))
        && ["diagonalUp", "diagonalDown"]
            .iter()
            .any(|name| node.attribute(*name).is_some_and(|v| !OFF.contains(&v)));
    for edge in elements(node) {
        let style = edge.attribute("style").unwrap_or("none");
        let kept = match edge.tag_name().name() {
            "diagonal" if diagonal => style == "none",
            "diagonal" | "left" | "right" | "start" | "end" | "top" | "bottom" | "vertical"
            | "horizontal" => {
                matches!(
                    style,
                    "none"
                        | "hair"
                        | "thin"
                        | "medium"
                        | "thick"
                        | "dashed"
                        | "dotted"
                        | "double"
                        | "mediumDashed"
                        | "dashDot"
                        | "dashDotDot"
                        | "mediumDashDot"
                        | "mediumDashDotDot"
                        | "slantDashDot"
                )
            }
            _ => false,
        };
        if !kept {
            found.insert(K::Borders);
        }
    }
    found
}

impl Unkept {
    /// Note that the sheet could not be read. The file does not have it, or it has macros,
    /// which nobody opens.
    pub(crate) fn missing(&mut self, path: &str) {
        let kind = part_kind(&path.to_ascii_lowercase());
        self.kinds.insert(kind.unwrap_or(K::Other));
    }

    /// Note something else that is missing.
    pub(crate) fn insert(&mut self, kind: LossKind) {
        self.kinds.insert(kind);
    }

    /// What was on the sheet that the model does not have.
    pub(crate) fn kinds(&self) -> KindSet {
        self.kinds
    }

    /// Go through `xl/styles.xml`.
    pub(crate) fn styles(
        &mut self,
        root: Node<'_, '_>,
        cells: &mut CellContent,
        kept_names: usize,
    ) {
        let book = &mut self.kinds;
        walk(root, &STYLES, book);
        let list = |name: &str, item: fn(Node<'_, '_>) -> KindSet| -> Vec<KindSet> {
            child(root, name)
                .into_iter()
                .flat_map(elements)
                .map(item)
                .collect()
        };
        let (fonts, fills, borders) = (
            list("fonts", font),
            list("fills", fill),
            list("borders", border),
        );
        for (index, xf) in child(root, "cellXfs")
            .into_iter()
            .flat_map(elements)
            .enumerate()
        {
            let mut found = KindSet::default();
            walk(xf, &XF, &mut found);
            for ext in child(xf, "extLst").into_iter().flat_map(elements) {
                if !ext
                    .children()
                    .any(|n| n.has_tag_name((crate::controls::NS, "xfComplement")))
                {
                    found.insert(K::Other);
                }
            }
            for (attribute, list) in [
                ("fontId", &fonts),
                ("fillId", &fills),
                ("borderId", &borders),
            ] {
                let id = xf.attribute(attribute).and_then(|v| v.parse().ok());
                let part = list.get(id.unwrap_or(0usize)).copied();
                found.add(part.unwrap_or_default());
            }
            if found != KindSet::default() {
                cells.styles.insert(index, found);
            }
        }
        for dxf in child(root, "dxfs").into_iter().flat_map(elements) {
            for part in elements(dxf) {
                book.add(match part.tag_name().name() {
                    "font" => font(part),
                    "fill" => fill(part),
                    "border" => border(part),
                    "numFmt" => KindSet::default(),
                    name => {
                        let mut found = KindSet::default();
                        found.insert(match name {
                            "alignment" => K::Alignment,
                            "protection" => K::CellProtection,
                            _ => K::Other,
                        });
                        found
                    }
                });
            }
        }
        // Entries with missing names or unresolved xfId references cannot be rebuilt.
        if child(root, "cellStyles")
            .into_iter()
            .flat_map(elements)
            .filter(|style| style.has_tag_name("cellStyle"))
            .count()
            > kept_names
        {
            book.insert(K::NamedStyles);
        }
        for style in child(root, "tableStyles").into_iter().flat_map(elements) {
            if elements(style).any(|part| {
                part.attribute("type")
                    .and_then(crate::table::TableStyleElementType::from_ooxml)
                    .is_none()
            }) {
                book.insert(K::NamedStyles);
            }
        }
        if let Some(list) = child(root, "extLst") {
            extensions(list, book);
        }
    }

    /// Go through `xl/workbook.xml`.
    pub(crate) fn workbook(&mut self, root: Node<'_, '_>) {
        walk(root, &WORKBOOK, &mut self.kinds);
        for name in child(root, "definedNames").into_iter().flat_map(elements) {
            if name.text().is_none() {
                self.kinds.insert(K::Names);
            }
        }
        if let Some(list) = child(root, "extLst") {
            extensions(list, &mut self.kinds);
        }
    }

    /// Go through a sheet and the types of its relationships.
    pub(crate) fn sheet<'t>(
        root: Node<'_, '_>,
        rows: &crate::parser::pieces::Pieces<'_>,
        links: impl Iterator<Item = &'t str>,
        cells: &CellContent,
        sheet: &Sheet,
    ) -> crate::error::Result<Self> {
        let mut unkept = Self::default();
        for link in links {
            unkept.kinds.add(relationship(link));
        }
        let found = &mut unkept.kinds;
        if root.tag_name().name() != "worksheet" {
            found.insert(K::OtherSheets);
            return Ok(unkept);
        }
        walk(root, &SHEET, found);
        for list in elements(root).filter(|n| n.has_tag_name("scenarios")) {
            if loses_scenarios(list, sheet.scenarios.len()) {
                found.insert(K::Scenarios);
            }
        }
        let mut views = child(root, "sheetViews").into_iter().flat_map(elements);
        if views.nth(1).is_some() {
            found.insert(K::View);
        }
        for col in child(root, "cols").into_iter().flat_map(elements) {
            cells.style(col.attribute("style"), found);
        }
        let mut see = |row: Node<'_, '_>| {
            walk(row, &ROW, found);
            walk(row, &ROW, &mut unkept.rows);
            cells.style(row.attribute("s"), found);
            for cell in elements(row) {
                // `keep::SpecialCell` holds the rest.
                let mut lost = KindSet::default();
                walk(cell, &CELL, &mut lost);
                if lost.contains(K::Other) {
                    unkept.rows.insert(K::Other);
                }
                cells.cell(cell, sheet, &mut lost);
                found.add(lost);
            }
            Ok(())
        };
        if let Some(data) = child(root, "sheetData") {
            rows.each(data, &mut see)?;
        }
        if let Some(list) = child(root, "extLst") {
            extensions(list, &mut unkept.extensions);
        }
        Ok(unkept)
    }

    /// Whether the extensions of the sheet can be written as they are. Those with a link
    /// to a part cannot, because the part is not written.
    pub(crate) fn can_copy_extensions(list: Node<'_, '_>) -> bool {
        !list.descendants().any(|n| {
            n.attributes().any(|a| {
                a.namespace()
                    .is_some_and(|ns| ns.ends_with("/relationships"))
            })
        })
    }
}

/// A rebuild writes the names, comments and input values. The original package
/// can also carry display settings, author names and input number formats.
fn loses_scenarios(list: Node<'_, '_>, imported: usize) -> bool {
    let extra = |node: Node<'_, '_>, known: &[&str]| {
        !is_main(node)
            || node
                .attributes()
                .any(|a| a.namespace().is_some() || !known.contains(&a.name()))
    };
    imported == 0
        || extra(list, &[])
        || elements(list).count() != imported
        || elements(list).any(|s| {
            !s.has_tag_name("scenario")
                || extra(s, &["name", "count", "comment"])
                || elements(s).any(|input| {
                    !input.has_tag_name("inputCells")
                        || extra(input, &["r", "val"])
                        || elements(input).next().is_some()
                })
        })
}

impl CellContent {
    /// Go through `xl/metadata.xml`, which says what the `cm` of a cell means. The one
    /// meaning that is known is that its formula fills as many cells as it needs.
    pub(crate) fn metadata(&mut self, root: Node<'_, '_>) {
        let types: Vec<bool> = child(root, "metadataTypes")
            .into_iter()
            .flat_map(elements)
            .map(|n| n.attribute("name") == Some("XLDAPR"))
            .collect();
        let of_cells = child(root, "cellMetadata").into_iter().flat_map(elements);
        self.spilling = of_cells
            .map(|block| {
                let mut records = elements(block).map(|record| {
                    let kind = record.attribute("t").and_then(|t| t.parse::<usize>().ok());
                    let kind = kind.and_then(|t| types.get(t.checked_sub(1)?));
                    kind.copied().unwrap_or(false)
                });
                records.next() == Some(true) && records.next().is_none()
            })
            .collect();
        self.only_spills = !types.is_empty() && types.iter().all(|spills| *spills);
    }

    pub(crate) fn spills(&self, cell: Node<'_, '_>) -> bool {
        let index = cell.attribute("cm").and_then(|cm| cm.parse::<usize>().ok());
        let index = index.and_then(|index| index.checked_sub(1));
        index.is_some_and(|index| self.spilling.get(index) == Some(&true))
    }

    /// Look at one of the texts in `xl/sharedStrings.xml`.
    pub(crate) fn string(&mut self, index: usize, item: Node<'_, '_>) {
        let found = string(item);
        if found != KindSet::default() {
            self.strings.insert(index, found);
        }
    }

    fn style(&self, id: Option<&str>, found: &mut KindSet) {
        if self.styles.is_empty() {
            return;
        }
        // A cell without a format uses the first one.
        let id = id.and_then(|v| v.parse().ok()).unwrap_or(0);
        if let Some(lost) = self.styles.get(&id) {
            found.add(*lost);
        }
    }

    fn cell(&self, cell: Node<'_, '_>, sheet: &Sheet, found: &mut KindSet) {
        let is_array = |f: Node<'_, '_>| f.attribute("t") == Some("array");
        let kept = self.spills(cell) && child(cell, "f").is_some_and(is_array);
        if !kept && cell.attribute("cm").is_some_and(|cm| cm != "0") {
            found.insert(K::SpilledFormulas);
        }
        self.style(cell.attribute("s"), found);
        let shared = cell.attribute("t") == Some("s") && !self.strings.is_empty();
        for part in elements(cell) {
            match part.tag_name().name() {
                "f" if part.attribute("t") == Some("dataTable") => {
                    use crate::what_if::DataTable;
                    let modeled = cell
                        .attribute("r")
                        .and_then(crate::model::parse_cell_ref)
                        .is_some_and(|at| {
                            let table = sheet.cells.get(&at).and_then(DataTable::of);
                            table.is_some() && table == DataTable::read(part, at)
                        });
                    if modeled {
                        found.remove(K::WhatIfTables);
                    } else {
                        found.insert(K::WhatIfTables);
                    }
                }
                "is" => found.add(string(part)),
                "v" if shared => {
                    let index = part.text().and_then(|v| v.trim().parse::<usize>().ok());
                    if let Some(lost) = index.and_then(|i| self.strings.get(&i)) {
                        found.add(*lost);
                    }
                }
                _ => {}
            }
        }
    }
}

fn string(node: Node<'_, '_>) -> KindSet {
    let mut found = KindSet::default();
    walk(node, &STRING, &mut found);
    for run in elements(node).filter(|n| n.tag_name().name() == "r") {
        if let Some(format) = child(run, "rPr") {
            found.add(font(format));
        }
    }
    found
}

/// What a sheet loses by a link of this type.
pub(crate) fn relationship(kind: &str) -> KindSet {
    let mut found = KindSet::default();
    let kind = kind.rsplit('/').next().unwrap_or_default();
    found.insert(match kind.to_ascii_lowercase().as_str() {
        "drawing" | "table" | "hyperlink" | "vmldrawing" | "namedsheetview" => return found,
        "comments" | "threadedcomment" => K::Comments,
        "printersettings" => K::PrinterSettings,
        "pivottable" => K::PivotTables,
        "slicer" | "timeline" | "timelines" => K::Slicers,
        "oleobject" | "package" => K::EmbeddedObjects,
        "control" | "ctrlprop" | "activexcontrolbinary" => K::Controls,
        "customproperty" => K::CustomXml,
        "image" => K::Background,
        "querytable" => K::DataConnections,
        _ => K::Other,
    });
    found
}

enum Part {
    Fine,
    Lost(LossKind),
    /// Belongs to something else, and is reported alone only if none of that was found.
    With(&'static [LossKind], LossKind),
}

fn part(path: &str) -> Part {
    let path = path.to_ascii_lowercase();
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| path.starts_with(p));
    if path == "[content_types].xml"
        || path.ends_with(".rels")
        // The order of calculation, which is made again.
        || path == "xl/calcchain.xml"
        // A small picture of the first page, for lists of files.
        || starts(&["docprops/thumbnail"])
        // They are written again.
        || starts(&["xl/namedsheetviews/"])
    {
        return Part::Fine;
    }
    if starts(&["xl/drawings/vmldrawing"]) {
        return Part::With(
            &[
                K::Comments,
                K::Controls,
                K::HeaderPictures,
                K::EmbeddedObjects,
            ],
            K::Drawings,
        );
    }
    if starts(&[
        "xl/media/",
        "xl/drawings/",
        "xl/charts/",
        "xl/diagrams/",
        "xl/ink/",
    ]) {
        return Part::With(
            &[
                K::Drawings,
                K::HeaderPictures,
                K::Background,
                K::OtherSheets,
                K::EmbeddedObjects,
                K::Controls,
                K::RichValues,
                K::Theme,
            ],
            K::Drawings,
        );
    }
    if path == "xl/metadata.xml" {
        return Part::With(&[K::SpilledFormulas, K::RichValues], K::Other);
    }
    let rules: &[(&[&str], LossKind)] = &[
        (&["_xmlsignatures/"], K::Signature),
        (&["customxml/"], K::CustomXml),
        (&["xl/theme/"], K::Theme),
        (
            &["xl/comments", "xl/threadedcomments", "xl/persons/"],
            K::Comments,
        ),
        (&["xl/pivottables/", "xl/pivotcache/"], K::PivotTables),
        (&["xl/slicer", "xl/timeline"], K::Slicers),
        (&["xl/externallinks/"], K::ExternalLinks),
        (
            &[
                "xl/connections",
                "xl/querytables/",
                "xl/model/",
                "xl/xmlmaps",
                "xl/volatiledependencies",
                "xl/customdata/",
            ],
            K::DataConnections,
        ),
        (&["xl/printersettings/"], K::PrinterSettings),
        (
            &[
                "xl/vba",
                "xl/macrosheets/",
                "xl/intlmacrosheets/",
                "xl/macros/",
                "customui/",
            ],
            K::Macros,
        ),
        (&["xl/activex/", "xl/ctrlprops/"], K::Controls),
        (&["xl/embeddings/"], K::EmbeddedObjects),
        (&["xl/richdata/"], K::RichValues),
        (&["xl/featurepropertybag/"], K::CellCheckboxes),
        (&["xl/chartsheets/", "xl/dialogsheets/"], K::OtherSheets),
        (&["xl/revisions/", "xl/usernames"], K::ChangeHistory),
    ];
    let rule = rules.iter().find(|(prefixes, _)| starts(prefixes));
    // Macros may be anywhere in the file.
    let macros = path.contains("vbaproject") || path.ends_with(".vba");
    Part::Lost(match rule {
        _ if macros => K::Macros,
        Some((_, kind)) => *kind,
        None => K::Other,
    })
}

/// What a file loses without this part.
pub(crate) fn part_kind(path: &str) -> Option<LossKind> {
    match part(path) {
        Part::Fine => None,
        Part::Lost(kind) | Part::With(_, kind) => Some(kind),
    }
}

/// What a sheet loses without this element.
pub(crate) fn element(node: Node<'_, '_>) -> KindSet {
    let mut found = KindSet::default();
    let name = node.tag_name().name();
    if is_markup(node) {
        alternatives(node, &SHEET, &mut found);
    } else if name == "ext" {
        extension(node, &mut found);
    } else {
        let rule = SHEET.children.iter().find(|(n, _)| *n == name);
        match rule.map(|(_, rule)| *rule) {
            _ if !is_main(node) => found.insert(K::Other),
            Some(Lost(kind)) => found.insert(kind),
            // Ordinary saves keep these permissions. A sort can drop a range
            // that covers only some of the rows being rearranged.
            _ if name == "protectedRanges" => found.insert(K::ProtectedRanges),
            _ if name == "scenarios" => found.insert(K::Scenarios),
            // They are written back, unless they no longer have a place.
            _ if matches!(name, "rowBreaks" | "colBreaks") => found.insert(K::Other),
            Some(_) => {}
            None => found.insert(K::Other),
        }
    }
    found
}

/// What the phonetic text and the runs of an inline string lose.
pub(crate) fn inline(node: Node<'_, '_>) -> KindSet {
    string(node)
}

/// Add what `wb` loses with the parts in `names`, which are all parts of the file that
/// `written` does not accept. Call it once all sheets were read.
pub(crate) fn parts<'n>(wb: &mut Workbook, names: impl Iterator<Item = &'n str>) {
    let mut lost = wb.unkept.kinds;
    if !wb.links.is_empty() {
        lost.remove(K::ExternalLinks);
    }
    let mut on_sheets = KindSet::default();
    for sheet in &wb.sheets {
        on_sheets.add(sheet.unkept.kinds);
        if sheet.loses_drawings() {
            on_sheets.insert(K::Drawings);
        }
    }
    let mut dependent = Vec::new();
    for name in names {
        match part(name) {
            Part::Fine => {}
            // A sheet that is named says more than the workbook alone.
            Part::Lost(kind) if on_sheets.contains(kind) => {}
            Part::Lost(kind) => lost.insert(kind),
            Part::With(owners, kind) => dependent.push((owners, kind)),
        }
    }
    for (owners, kind) in dependent {
        if !owners
            .iter()
            .any(|k| lost.contains(*k) || on_sheets.contains(*k))
        {
            lost.insert(kind);
        }
    }
    wb.unkept.kinds = lost;
}
