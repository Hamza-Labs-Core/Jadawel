// SPDX-License-Identifier: MPL-2.0
//! Printing and "Save as PDF": a sheet cut into pages, drawn as text and
//! shapes in the real colours of the workbook.
mod headers;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use jadawel_core::layout::{DisplayCommand, GridLayout, LongText, Rect, Viewport};
use jadawel_core::model::{
    col_index_to_name, CellStyle, CellValue, Color, FreezePanes, MergedRange, Sheet, Workbook,
    MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use jadawel_core::rules::SheetRules;
use jadawel_core::text::{is_rtl_text, TextMeasurer, TextStyleSpec};
use jadawel_core::{CalcClock, SystemClock};
use jadawel_render::{Ink, RenderTheme, Renderer};
use maktab_kit::print::{
    compose,
    pdf::{Bookmark, Canvas, Clusters, Glyph, LineCap, LineJoin, Paint, Stroke},
    session::{Config, Extra, Outcome, Printers, System},
    setup::{Orientation, Paper as Sized, Scale},
    tiny_skia_path::{Path as Shape, PathBuilder, Transform},
    Cancel, Error, Info, Pages, Printout, Result, Setup, Source,
};
use slint::ComponentHandle;

/// Points in one pixel of a sheet at 100%.
const POINTS: f64 = 0.75;
/// Drawings become pixels of this many to an inch.
const DOTS: f64 = 300.;
/// As small as a sheet is made to fit, like Excel.
const SMALLEST: f64 = 0.1;
/// More pages than this come from a forgotten cell far away.
const PAGES: usize = 20_000;

/// What the desktop does for the print window. Tests bring their own, so that
/// nothing reaches a real printer.
#[derive(Clone, Copy)]
pub struct Desktop {
    pub printers: fn() -> Arc<dyn Printers>,
}

impl Default for Desktop {
    fn default() -> Self {
        Self {
            printers: || Arc::new(System),
        }
    }
}

/// What part of the workbook is printed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    /// The print areas saved in the file.
    Area,
    Sheet,
    Selection,
    Workbook,
}

/// The workbook as it was when the print window opened.
pub struct Paper {
    /// Without frozen panes, and with gridlines on every sheet.
    book: Workbook,
    frozen: Vec<FreezePanes>,
    sheet: usize,
    title: String,
    source: Option<PathBuf>,
    selection: Vec<MergedRange>,
    what: Vec<What>,
    /// The scale shown when the dialog opened, before any override.
    initial_scale: OnceLock<Scale>,
    /// The formatting rules of every sheet, once they are needed.
    rules: Vec<OnceLock<Option<Arc<SheetRules>>>>,
    /// The cells with something in them of every sheet, once they are needed.
    used: Vec<OnceLock<Option<MergedRange>>>,
    notes: Arc<Mutex<Notes>>,
}

/// What the user should know about the pages before they are printed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Notes {
    /// How many printed cells have a result that may be out of date.
    pub old: usize,
    /// How many printed numbers do not fit, so that `####` is printed.
    pub cut: usize,
    /// The file has headers or footers.
    pub headers: bool,
    /// A printed margin contains an unsupported picture.
    pub header_pictures: bool,
    /// The file has a print area that is not a list of cells.
    pub other_area: bool,
    /// All the cells to print are hidden, so there is only an empty page.
    pub hidden: bool,
}

impl Notes {
    pub fn words(&self, arabic: bool) -> Vec<String> {
        let mut out = Vec::new();
        // Arabic counts 3 to 10 with another form of the word than 11 to 99.
        let few = |n: usize| matches!(n % 100, 3..=10);
        match (self.old, arabic) {
            (0, _) => {}
            (1, false) => out.push("1 printed result may be out of date.".into()),
            (n, false) => out.push(format!("{n} printed results may be out of date.")),
            (1, true) => out.push("قد تكون نتيجة مطبوعة واحدة قديمة.".into()),
            (2, true) => out.push("قد تكون نتيجتان مطبوعتان قديمتين.".into()),
            (n, true) if few(n) => out.push(format!("قد تكون {n} نتائج مطبوعة قديمة.")),
            (n, true) => out.push(format!("قد تكون {n} نتيجة مطبوعة قديمة.")),
        }
        match (self.cut, arabic) {
            (0, _) => {}
            (1, false) => out.push("1 number does not fit its column.".into()),
            (n, false) => out.push(format!("{n} numbers do not fit their columns.")),
            (1, true) => out.push("رقم واحد لا يتسع له عموده.".into()),
            (2, true) => out.push("رقمان لا يتسع لهما العمود.".into()),
            (n, true) if few(n) => out.push(format!("{n} أرقام لا تتسع لها أعمدتها.")),
            (n, true) => out.push(format!("{n} رقمًا لا تتسع لها أعمدتها.")),
        }
        if self.header_pictures {
            out.push(match arabic {
                false => "Some header or footer pictures could not be printed.".into(),
                true => "تعذّرت طباعة بعض الصور في رؤوس الصفحات أو تذييلاتها.".into(),
            });
        }
        if self.other_area {
            out.push(match arabic {
                false => "The print area in this file is a formula and is not used.".into(),
                true => "ناحية الطباعة في هذا الملف صيغة، فلم تُستخدم.".into(),
            });
        }
        if self.hidden {
            out.push(match arabic {
                false => "All of these cells are hidden, so the page is empty.".into(),
                true => "كل هذه الخلايا مخفية، فالصفحة فارغة.".into(),
            });
        }
        out
    }
}

impl Paper {
    /// For the sheet at this place in the workbook, and what is selected in it.
    pub fn new(
        mut book: Workbook,
        sheet: usize,
        selection: Vec<MergedRange>,
        title: impl Into<String>,
    ) -> Self {
        // So that no build has to copy a sheet to change it.
        let frozen = book.sheets.iter_mut().map(|sheet| {
            sheet.show_gridlines = true;
            std::mem::take(&mut sheet.freeze_panes)
        });
        let frozen = frozen.collect();
        let mut what = vec![What::Sheet];
        if !book.sheets[sheet].print_areas().is_empty() {
            what.insert(0, What::Area);
        }
        if !selection.is_empty() {
            what.push(What::Selection);
        }
        if book.sheets.iter().filter(|s| s.is_visible()).count() > 1 {
            what.push(What::Workbook);
        }
        Self {
            rules: vec![OnceLock::new(); book.sheets.len()],
            used: vec![OnceLock::new(); book.sheets.len()],
            notes: Arc::default(),
            frozen,
            book,
            sheet,
            title: title.into(),
            source: None,
            selection,
            what,
            initial_scale: OnceLock::new(),
        }
    }

    /// Use the workbook path for explicit file and directory fields only.
    pub fn with_source(mut self, source: Option<&Path>) -> Self {
        self.source = source.map(|p| std::path::absolute(p).unwrap_or_else(|_| p.to_owned()));
        self
    }

    /// What colors, bars and icons the rules of a sheet give its cells.
    fn rules(&self, index: usize) -> Option<Arc<SheetRules>> {
        let find = || {
            let now = SystemClock.local_datetime().ok();
            SheetRules::for_sheet(&self.book, index, now, None)
        };
        self.rules[index].get_or_init(find).clone()
    }

    /// What to know about the pages that were made last.
    pub fn notes(&self) -> Notes {
        self.notes.lock().map(|n| n.clone()).unwrap_or_default()
    }

    /// Logical sheet rectangles in print order, using the same cuts as the print dialog.
    pub(crate) fn preview_pages(&self) -> Result<Vec<[f64; 4]>> {
        let Some(areas) = self.areas(self.what[0], self.sheet, Some(&Cancel::default()))? else {
            return Ok(Vec::new());
        };
        let setup = self.config(false).setup;
        let part = self.part(self.sheet, &areas, &setup);
        let mut leaves = Vec::new();
        for (i, area) in areas.iter().enumerate() {
            if part.shows(area) {
                part.cut(area, i, 0, &mut leaves)?;
            }
        }
        Ok(leaves
            .into_iter()
            .map(|p| [p.cols.0, p.rows.0, p.cols.1 - p.cols.0, p.rows.1 - p.rows.0])
            .collect())
    }

    /// What the print window offers, starting as the file asks for.
    pub fn config(&self, arabic: bool) -> Config {
        let sheet = &self.book.sheets[self.sheet];
        let file = sheet.page_setup();
        let mut config = Config::new(arabic, self.title.clone());
        config.scales = vec![Scale::Width, Scale::Fit, Scale::Actual, Scale::Percent(100)];
        let switch = |id, label| Extra {
            id,
            label,
            choices: Vec::new(),
        };
        let words = |what: &What| match what {
            What::Area => ("Print area", "ناحية الطباعة"),
            What::Sheet => ("This sheet", "هذه الورقة"),
            What::Selection => ("Selection", "التحديد"),
            What::Workbook => ("All sheets", "كل الأوراق"),
        };
        if self.what.len() > 1 {
            config.extras.push(Extra {
                id: "what",
                label: ("Print", "المطبوع"),
                choices: self.what.iter().map(words).collect(),
            });
        }
        if self.what.contains(&What::Workbook) {
            // Also allow applying the initially selected scale to every sheet.
            config.extras.push(switch(
                "uniform-scale",
                (
                    "Use this scale for all sheets",
                    "استخدم هذا التحجيم لكل الأوراق",
                ),
            ));
        }
        config.extras.extend([
            switch("repeat", ("Repeat headings", "تكرار العناوين")),
            switch("gridlines", ("Gridlines", "خطوط الشبكة")),
            switch("names", ("Row and column names", "أسماء الصفوف والأعمدة")),
        ]);
        if self.book.sheets.iter().any(Sheet::has_headers) {
            config.extras.push(switch(
                "headers",
                ("Headers and footers", "رؤوس الصفحات وتذييلاتها"),
            ));
            config.setup.options.insert("headers", 1);
        }
        let options = &mut config.setup.options;
        options.insert("gridlines", file.gridlines.into());
        options.insert("names", file.headings.into());
        let areas = self.areas(self.what[0], self.sheet, None);
        let areas = areas.ok().flatten();
        let known = areas
            .as_deref()
            .is_some_and(|a| self.part(self.sheet, a, &config.setup).known_titles);
        config.setup.options.insert("repeat", known.into());
        config.setup.scale = *self
            .initial_scale
            .get_or_init(|| self.sheet_scale(self.sheet, areas.as_deref(), &config.setup));
        config
    }

    fn sheet_scale(&self, index: usize, areas: Option<&[MergedRange]>, setup: &Setup) -> Scale {
        let file = self.book.sheets[index].page_setup();
        let mut trial = setup.clone();
        let mut part = |scale| {
            trial.scale = scale;
            Some(self.part(index, areas?, &trial))
        };
        match (file.fit, file.scale) {
            (Some((0, 0)), _) => Scale::Actual,
            (Some((1, 0)), _) => Scale::Width,
            (Some((1, 1)), _) => Scale::Fit,
            (Some(most), _) => {
                // Not smaller than it takes for so many pages.
                let fits = |scale: Scale| {
                    part(scale).is_none_or(|part| {
                        let (across, down) = part.most_pages(areas.into_iter().flatten());
                        let within = |n: usize, most: u32| most == 0 || n <= most as usize;
                        within(across, most.0) && within(down, most.1)
                    })
                };
                scale_that(most.0 == 1, fits)
            }
            (None, Some(100)) => Scale::Actual,
            (None, Some(percent)) => Scale::Percent(percent),
            // One page as wide as the sheet would have no place for the breaks.
            (None, None) if !file.col_breaks.is_empty() => Scale::Actual,
            (None, None) => {
                // All columns side by side, unless nobody could read them.
                match part(Scale::Width) {
                    Some(part) if part.scale < 0.45 => Scale::Actual,
                    _ => Scale::Width,
                }
            }
        }
    }

    fn part(&self, index: usize, areas: &[MergedRange], setup: &Setup) -> Part<'_> {
        Part::new(&self.book.sheets[index], self.frozen[index], areas, setup)
    }

    /// Before opening the dialog use a quick bound. Only cache measured extents.
    fn used(&self, index: usize, cancel: Option<&Cancel>) -> Result<Option<MergedRange>> {
        if let Some(known) = self.used[index].get() {
            return Ok(*known);
        }
        let renderer = Renderer::new();
        let sheet = &self.book.sheets[index];
        let mut grid = GridLayout::for_editor(sheet);
        grid.set_rules(self.rules(index));
        let found = used(&self.book, sheet, &grid, renderer.shaper(), cancel)?;
        if cancel.is_some() {
            let _ = self.used[index].set(found);
        }
        Ok(found)
    }

    /// The ranges to print of a sheet. `None` when it has nothing to show.
    fn areas(
        &self,
        what: What,
        index: usize,
        cancel: Option<&Cancel>,
    ) -> Result<Option<Vec<MergedRange>>> {
        let sheet = &self.book.sheets[index];
        let mut areas = match what {
            What::Selection => self.selection.clone(),
            What::Sheet => vec![],
            What::Area | What::Workbook => sheet.print_areas(),
        };
        let open =
            |r: &MergedRange| r.end_row == MAX_EXCEL_ROWS - 1 || r.end_col == MAX_EXCEL_COLS - 1;
        if areas.is_empty() || areas.iter().any(open) {
            let used = self.used(index, cancel)?;
            // Whole rows and columns end where the sheet does.
            for area in &mut areas {
                let used = used.unwrap_or(MergedRange::clamped(0, 0, 0, 0));
                if area.end_row == MAX_EXCEL_ROWS - 1 {
                    area.end_row = used.end_row.max(area.start_row);
                }
                if area.end_col == MAX_EXCEL_COLS - 1 {
                    area.end_col = used.end_col.max(area.start_col);
                }
            }
            if areas.is_empty() {
                areas.extend(used);
            }
        }
        Ok((!areas.is_empty()).then_some(areas))
    }
}

impl Source for Paper {
    fn build(&self, setup: &Setup, cancel: &Cancel) -> Result<Printout> {
        crate::register_document_font();
        let renderer = Renderer::new();
        let what = self.what[setup.option("what").min(self.what.len() - 1)];
        let sheets: Vec<usize> = match what {
            What::Workbook => (0..self.book.sheets.len())
                .filter(|&i| self.book.sheets[i].is_visible())
                .collect(),
            _ => vec![self.sheet],
        };
        // The dialog sends the current scale, including its initial value.
        // A changed choice overrides the file. The switch also lets someone
        // deliberately apply that initial value to all sheets.
        let use_file_scale = (what == self.what[0]
            || (what == What::Workbook && setup.option("uniform-scale") == 0))
            && self
                .initial_scale
                .get()
                .is_some_and(|&scale| scale == setup.scale);
        let (mut parts, mut leaves) = (Vec::new(), Vec::new());
        let mut notes = Notes::default();
        for index in sheets {
            cancel.check()?;
            let Some(areas) = self.areas(what, index, Some(cancel))? else {
                continue;
            };
            let mut local = setup.clone();
            if use_file_scale {
                // Refit using measured text extents and the selected paper.
                local.scale = self.sheet_scale(index, Some(&areas), setup);
            }
            let mut part = self.part(index, &areas, &local);
            part.find_links();
            part.grid.set_rules(self.rules(index));
            part.grid.set_old_results(index, self.book.old_results());
            notes.headers |= part.sheet.has_headers();
            notes.other_area |= what != What::Selection && part.sheet.has_other_print_area();
            notes.hidden = true;
            let before = leaves.len();
            for (i, area) in areas.iter().enumerate() {
                if part.shows(area) {
                    part.cut(area, i, parts.len(), &mut leaves)?;
                }
            }
            if leaves.len() > before {
                parts.push(part);
            }
        }
        let blank = parts.is_empty() && notes.hidden;
        notes.hidden = blank;
        if parts.is_empty() {
            // An empty sheet is an empty page.
            let nothing = [MergedRange::clamped(0, 0, 0, 0)];
            let part = self.part(self.sheet, &nothing, setup);
            notes.headers |= part.sheet.has_headers();
            part.cut(&nothing[0], 0, 0, &mut leaves)?;
            parts.push(part);
        }
        let rtl = self.book.sheets[self.sheet].right_to_left;
        let info = Info {
            title: self.title.clone(),
            // Latin letters are the letters of many languages.
            language: rtl.then(|| "ar".into()),
            app: "Jadawel".into(),
        };
        let cut =
            Leaves {
                fields: (setup.options.get("headers").copied().unwrap_or(1) != 0 && notes.headers)
                    .then(|| headers::Fields::new(self.source.as_deref(), &self.title)),
                pictures: Cell::new(false),
                book: &self.book,
                renderer: &renderer,
                theme: theme(),
                partial: Cell::new(parts.iter().any(|p| {
                    p.sheet.truncated || p.sheet.loses_drawings() || p.sheet.has_undrawn()
                })),
                old: RefCell::default(),
                cut: RefCell::default(),
                parts,
                leaves,
                blank,
            };
        // The pages are laid out for their paper already.
        let whole = Setup {
            pages: setup.pages.clone(),
            ..Setup::default()
        };
        let mut printout = compose(&info, &cut, &whole, cancel)?;
        printout.partial |= cut.partial.get();
        notes.header_pictures = cut.pictures.get();
        tracing::debug!(
            enabled = cut.fields.is_some(),
            pictures_skipped = notes.header_pictures,
            pages = cut.count(),
            "Printed workbook headers and footers"
        );
        notes.old = cut.old.borrow().len();
        notes.cut = cut.cut.borrow().len();
        if let Ok(mut told) = self.notes.lock() {
            *told = notes;
        }
        Ok(printout)
    }
}

/// The light page, with ink that a printer has.
fn theme() -> RenderTheme {
    RenderTheme {
        ink: Color::rgb(0, 0, 0),
        gridline: Color::rgb(150, 150, 150),
        ..RenderTheme::light()
    }
}

/// From the first cell to the last one that shows something, and to the end of
/// a text that goes on over empty cells. Only the dialog estimate skips shaping.
fn used(
    book: &Workbook,
    sheet: &Sheet,
    grid: &GridLayout,
    measurer: &dyn TextMeasurer,
    cancel: Option<&Cancel>,
) -> Result<Option<MergedRange>> {
    let estimate = cancel.is_none();
    let quick = Cancel::default();
    let cancel = cancel.unwrap_or(&quick);
    let mut end: Option<(u32, u32)> = None;
    let mut include = |row: u32, col: u32| {
        let (r, c) = end.unwrap_or_default();
        end = Some((r.max(row), c.max(col)));
    };
    let shows =
        |style: &CellStyle| style.fill.background.is_some() || style.borders != Default::default();
    for (i, (&(row, col), cell)) in sheet.cells.scan().enumerate() {
        if i.is_multiple_of(4096) {
            cancel.check()?;
        }
        if !cell.value.is_empty() || shows(book.style(cell.style_id)) {
            include(row, col);
        }
    }
    for m in &sheet.merged_cells {
        let shown = |c: &jadawel_core::Cell| !c.value.is_empty() || shows(book.style(c.style_id));
        if sheet.get_cell(m.start_row, m.start_col).is_some_and(shown) {
            include(m.end_row, m.end_col);
        }
    }
    for table in &sheet.tables {
        include(table.range.end_row, table.range.end_col);
    }
    let images = sheet.images.iter().filter(|i| !i.is_hidden);
    let anchors = images.map(|i| &i.anchor);
    for a in anchors.chain(sheet.charts.iter().map(|c| &c.anchor)) {
        let [x, y, w, h] = grid.place_of(a);
        if w > 0. && h > 0. {
            include(grid.row_at_y(y + h - 0.5), grid.col_at_x(x + w - 0.5));
        }
    }
    let Some((last_row, last_col)) = end else {
        return Ok(None);
    };
    let edge = grid.col_offset(last_col + 1);
    let mut wide = edge;
    let long = LongText::new(grid, book, sheet);
    // Where the last text of each row can end.
    let mut ends: Vec<(f64, u32, u32)> = Vec::new();
    // An empty cell with a format does not stop a text.
    let cells = sheet.cells.scan().filter(|(_, c)| !c.value.is_empty());
    let mut cells = cells.peekable();
    while let Some((&(row, col), cell)) = cells.next() {
        let last = cells.peek().is_none_or(|(&(next, _), _)| next != row);
        if !last || sheet.is_row_hidden(row) || sheet.is_col_hidden(col) {
            continue;
        }
        let style = book.style(cell.style_id);
        let Some(longest) = long.most(book, &cell) else {
            continue;
        };
        let indent = f64::from(style.alignment.indent) * 9.;
        if grid.col_offset(col) + indent + longest <= wide {
            continue;
        }
        let text = book.format_cell_styled(&cell.value, cell.style_id).text;
        if let Some(end) = grid.text_end(col, &cell, style, &text, longest) {
            if estimate {
                wide = wide.max(end);
            } else {
                ends.push((end, row, col));
            }
        }
    }
    // The longest first, so that few are left to measure.
    ends.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    for (end, row, col) in ends {
        cancel.check()?;
        if end <= wide {
            break;
        }
        let Some(cell) = sheet.get_cell(row, col) else {
            continue;
        };
        // In the font of its table and rules, with the words of its format.
        let Some((style, text)) = grid.drawn(book, sheet, row, col) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let font = &style.font;
        let mut spec = TextStyleSpec {
            font_family: font.family.to_string(),
            font_size_pt: font.size_pt,
            bold: font.bold,
            italic: font.italic,
            rtl: false,
        };
        if let CellValue::RichText(runs) = &cell.value {
            for own in runs.iter().filter_map(|run| run.font.as_ref()) {
                spec.font_size_pt = spec.font_size_pt.max(own.size_pt);
                spec.bold |= own.bold;
            }
        }
        spec.rtl = is_rtl_text(&text);
        let width = f64::from(measurer.measure(&text, &spec, None).width);
        let Some(end) = grid.text_end(col, cell, &style, &text, width) else {
            continue;
        };
        // Merged cells stop it, also empty ones.
        let mut after = col..=grid.col_at_x(end);
        let stop = after.find(|&c| grid.merged_range_at(row, c).is_some());
        wide = wide.max(stop.map_or(end, |c| end.min(grid.col_offset(c))));
    }
    let last_col = if wide > edge {
        grid.col_at_x(wide).max(last_col)
    } else {
        last_col
    };
    Ok(Some(MergedRange::clamped(0, 0, last_row, last_col)))
}

/// The largest scale that gives no more pages than the file asks for, never
/// above 100% as in Excel.
fn scale_that(one_across: bool, mut fits: impl FnMut(Scale) -> bool) -> Scale {
    if one_across && fits(Scale::Width) {
        return Scale::Width;
    }
    if fits(Scale::Actual) {
        return Scale::Actual;
    }
    let (mut small, mut large) = (*Scale::RANGE.start(), 100);
    while large - small > 1 {
        let middle = (small + large) / 2;
        if fits(Scale::Percent(middle)) {
            small = middle;
        } else {
            large = middle;
        }
    }
    Scale::Percent(small)
}

type Span = (f64, f64);

fn length(span: Option<Span>) -> f64 {
    span.map_or(0., |(from, to)| to - from)
}

/// One sheet on its paper. Lengths on the sheet are in its pixels.
struct Part<'a> {
    sheet: &'a Sheet,
    grid: GridLayout,
    /// The paper and its margins, in points.
    size: (f32, f32),
    margins: [f32; 4],
    scale: f64,
    centered: bool,
    centered_down: bool,
    across_first: bool,
    /// The strips with the names of the columns and of the rows.
    names: (f64, f64),
    /// The headings that go with each range.
    titles: Vec<Titles>,
    /// The file or the frozen rows tell what the headings are.
    known_titles: bool,
    gridlines: bool,
    row_breaks: Vec<f64>,
    col_breaks: Vec<f64>,
    links: BTreeSet<u32>,
}

/// Rows and columns that are on every page after the one they are on.
#[derive(Clone, Copy, Default)]
struct Titles {
    rows: Option<Span>,
    cols: Option<Span>,
}

/// One page: what it shows of the sheet.
struct Leaf {
    part: usize,
    rows: Span,
    cols: Span,
    titles: Titles,
}

impl<'a> Part<'a> {
    fn new(sheet: &'a Sheet, frozen: FreezePanes, areas: &[MergedRange], setup: &Setup) -> Self {
        let file = sheet.page_setup();
        let grid = GridLayout::for_editor(sheet);
        let rows = |(from, to): (u32, u32)| (grid.row_offset(from), grid.row_offset(to + 1));
        let cols = |(from, to): (u32, u32)| (grid.col_offset(from), grid.col_offset(to + 1));

        // The file can name headings that are not in the range. Frozen rows and
        // columns and the heading of a table are only repeated if they are.
        let named = sheet.print_titles();
        let titles = areas.iter().map(|a| {
            let (mut rows, mut cols) = named;
            if named == (None, None) {
                let inside = |frozen: u32, from: u32, to: u32| {
                    (from < frozen).then(|| (from, to.min(frozen - 1)))
                };
                rows = inside(frozen.frozen_rows, a.start_row, a.end_row);
                cols = inside(frozen.frozen_cols, a.start_col, a.end_col);
            }
            // A table that goes on to the end has its headings.
            let rows = rows.or_else(|| {
                let mut tables = sheet.tables.iter().filter(|t| t.header_row);
                let table = tables.find(|t| {
                    (a.start_row..=a.end_row).contains(&t.range.start_row)
                        && t.range.end_row >= a.end_row
                        && t.range.start_col <= a.end_col
                        && t.range.end_col >= a.start_col
                })?;
                Some((table.range.start_row, table.range.start_row))
            });
            (rows, cols)
        });
        let mut titles: Vec<_> = titles.collect();
        let known_titles = titles.iter().any(|t| *t != (None, None));
        if setup.option("repeat") == 0 {
            titles.fill((None, None));
        } else if !known_titles {
            for (title, area) in titles.iter_mut().zip(areas) {
                title.0 = Some((area.start_row, area.start_row));
            }
        }
        let long = |span: &Span| span.1 > span.0;
        let titles = titles.into_iter().map(|(r, c)| Titles {
            rows: r.map(rows).filter(long),
            cols: c.map(cols).filter(long),
        });
        let titles: Vec<Titles> = titles.collect();

        // The paper.
        const A4: (f32, f32) = (595.276, 841.89);
        let upright = match setup.paper {
            Sized::Document => file.paper.unwrap_or(A4),
            chosen => chosen.size().unwrap_or(A4),
        };
        let wide = areas
            .iter()
            .map(|a| length(Some(cols((a.start_col, a.end_col)))));
        let wide = wide.fold(0., f64::max);
        let high = areas
            .iter()
            .map(|a| length(Some(rows((a.start_row, a.end_row)))));
        let high = high.fold(0., f64::max);
        let margins = setup.margins.points().or(file.margins);
        let mut margins = margins.unwrap_or([54., 50.4, 54., 50.4]);
        let landscape = match setup.orientation {
            Orientation::Portrait => false,
            Orientation::Landscape => true,
            // A wide sheet lies on its side, unless the file says otherwise.
            Orientation::Document => file.landscape.unwrap_or_else(|| {
                wide > high && wide * POINTS > f64::from(upright.0 - margins[1] - margins[3])
            }),
        };
        let size = if landscape {
            (upright.0.max(upright.1), upright.0.min(upright.1))
        } else {
            (upright.0.min(upright.1), upright.0.max(upright.1))
        };
        // Margins that leave no room are those of another paper.
        if margins[1] + margins[3] >= size.0 || margins[0] + margins[2] >= size.1 {
            margins = [18.; 4];
        }

        let names = if setup.option("names") == 1 {
            let last = areas.iter().map(|a| a.end_row + 1).max().unwrap_or(1);
            let digits = last.to_string().len().max(2) as f64;
            (digits * 7.5 + 14., 22.)
        } else {
            (0., 0.)
        };
        // Named headings that are not in the range take room beside it.
        let aside = |title: Option<Span>, start: f64| length(title.filter(|t| start >= t.1));
        let with_titles = areas.iter().zip(&titles);
        let (full_wide, full_high) = with_titles.fold((0f64, 0f64), |(w, h), (a, t)| {
            let (across, down) = (
                cols((a.start_col, a.end_col)),
                rows((a.start_row, a.end_row)),
            );
            (
                w.max(length(Some(across)) + aside(t.cols, across.0)),
                h.max(length(Some(down)) + aside(t.rows, down.0)),
            )
        });
        let (full_wide, full_high) = (full_wide + names.0, full_high + names.1);
        let mut part = Self {
            size,
            margins,
            scale: 1.,
            centered: file.centered,
            centered_down: file.centered_down,
            across_first: file.across_first,
            names,
            titles,
            known_titles,
            gridlines: setup.option("gridlines") == 1,
            row_breaks: file
                .row_breaks
                .iter()
                .map(|&r| grid.row_offset(r))
                .collect(),
            col_breaks: file
                .col_breaks
                .iter()
                .map(|&c| grid.col_offset(c))
                .collect(),
            links: BTreeSet::new(),
            grid,
            sheet,
        };
        let (paper_w, paper_h) = part.paper();
        let (to_width, to_height) = (paper_w / full_wide.max(1.), paper_h / full_high.max(1.));
        part.scale = match setup.scale {
            Scale::Fit => to_width.min(to_height).clamp(SMALLEST, 1.),
            Scale::Width => to_width.clamp(SMALLEST, 1.),
            Scale::Actual => 1.,
            Scale::Percent(p) => (f64::from(p) / 100.).clamp(SMALLEST, 4.),
        };
        if setup.scale == Scale::Fit && part.scale > SMALLEST {
            (part.row_breaks, part.col_breaks) = Default::default();
        }
        if setup.scale == Scale::Width && part.scale > SMALLEST {
            part.col_breaks.clear();
        }
        // A sheet that the file fits to pages has no other breaks.
        if file.fit.is_some() && setup.scale != Scale::Actual {
            (part.row_breaks, part.col_breaks) = Default::default();
        }
        // Headings that leave no room for the rest are not repeated.
        let (room_w, room_h) = (paper_w / part.scale, paper_h / part.scale);
        for title in &mut part.titles {
            title.rows = title.rows.filter(|t| t.1 - t.0 < room_h * 0.6);
            title.cols = title.cols.filter(|t| t.1 - t.0 < room_w * 0.6);
        }
        part
    }

    /// Finds the rows with links, which the pages look through.
    fn find_links(&mut self) {
        let linked = self.sheet.cells.busy().filter(|c| c.1.hyperlink.is_some());
        self.links = linked.map(|(&(row, _), _)| row).collect();
    }

    /// The most pages across and down that one of the ranges takes.
    fn most_pages<'r>(&self, areas: impl Iterator<Item = &'r MergedRange>) -> (usize, usize) {
        let pages = areas.enumerate().map(|(i, area)| self.spans(area, i));
        pages.fold((0, 0), |(across, down), (rows, cols)| {
            (across.max(cols.len()), down.max(rows.len()))
        })
    }

    /// What the margins leave of the paper, in pixels at 100%.
    fn paper(&self) -> (f64, f64) {
        let [top, right, bottom, left] = self.margins;
        (
            f64::from(self.size.0 - left - right) / POINTS,
            f64::from(self.size.1 - top - bottom) / POINTS,
        )
    }

    /// Whether any row and column of a range is not hidden.
    fn shows(&self, area: &MergedRange) -> bool {
        let grid = &self.grid;
        grid.row_offset(area.end_row + 1) > grid.row_offset(area.start_row)
            && grid.col_offset(area.end_col + 1) > grid.col_offset(area.start_col)
    }

    /// The rows and the columns of the pages of a range, which is the one at
    /// `index`.
    fn spans(&self, area: &MergedRange, index: usize) -> (Vec<Span>, Vec<Span>) {
        let grid = &self.grid;
        let titles = self.titles[index];
        let (w, h) = self.paper();
        let rows = cut(
            (
                grid.row_offset(area.start_row),
                grid.row_offset(area.end_row + 1),
            ),
            h / self.scale - self.names.1,
            titles.rows,
            |y| grid.row_offset(grid.row_at_y(y)),
            &self.row_breaks,
        );
        let cols = cut(
            (
                grid.col_offset(area.start_col),
                grid.col_offset(area.end_col + 1),
            ),
            w / self.scale - self.names.0,
            titles.cols,
            |x| grid.col_offset(grid.col_at_x(x)),
            &self.col_breaks,
        );
        (rows, cols)
    }

    /// The pages of a range.
    fn cut(
        &self,
        area: &MergedRange,
        index: usize,
        part: usize,
        leaves: &mut Vec<Leaf>,
    ) -> Result<()> {
        let (rows, cols) = self.spans(area, index);
        if leaves.len() + rows.len().saturating_mul(cols.len()) > PAGES {
            return Err(Error::TooManyPages);
        }
        let leaf = |rows: &Span, cols: &Span| Leaf {
            part,
            rows: *rows,
            cols: *cols,
            titles: self.titles[index],
        };
        if self.across_first {
            leaves.extend(
                rows.iter()
                    .flat_map(|r| cols.iter().map(move |c| leaf(r, c))),
            );
        } else {
            leaves.extend(
                cols.iter()
                    .flat_map(|c| rows.iter().map(move |r| leaf(r, c))),
            );
        }
        Ok(())
    }
}

/// Cuts a length into pages between the rows or columns. One that is longer
/// than a page goes on over the next. It stops when there are too many.
fn cut(
    (from, to): Span,
    room: f64,
    title: Option<Span>,
    edge: impl Fn(f64) -> f64,
    breaks: &[f64],
) -> Vec<Span> {
    let mut out = Vec::new();
    let mut at = from;
    loop {
        let title = title.filter(|t| at >= t.1 - 0.01);
        let room = (room - length(title)).max(1.);
        let mut end = to;
        // Half a pixel is lost in the scale, not on a page of its own.
        if at + room + 0.5 < to {
            end = at + room;
            let before = edge(end + 0.5);
            if before > at + 0.01 {
                end = before;
            }
        }
        if let Some(&b) = breaks.iter().find(|&&b| b > at + 0.01 && b < end - 0.01) {
            end = b;
        }
        out.push((at, end));
        at = end;
        if at >= to - 0.01 || out.len() > PAGES {
            return out;
        }
    }
}

struct Leaves<'a> {
    fields: Option<headers::Fields>,
    pictures: Cell<bool>,
    book: &'a Workbook,
    renderer: &'a Renderer,
    theme: RenderTheme,
    parts: Vec<Part<'a>>,
    leaves: Vec<Leaf>,
    /// What there is to print is hidden: the one page has nothing on it.
    blank: bool,
    partial: Cell<bool>,
    /// The printed cells whose result may be out of date, and those whose
    /// number does not fit: the part, the row and the column.
    old: RefCell<BTreeSet<(usize, u32, u32)>>,
    cut: RefCell<BTreeSet<(usize, u32, u32)>>,
}

impl Pages for Leaves<'_> {
    fn count(&self) -> usize {
        self.leaves.len()
    }

    fn size(&self, page: usize) -> (f32, f32) {
        self.parts[self.leaves[page].part].size
    }

    fn draw(&self, page: usize, canvas: &mut Canvas<'_>, cancel: &Cancel) -> Result<()> {
        if self.blank {
            return Ok(());
        }
        let leaf = &self.leaves[page];
        let part = &self.parts[leaf.part];
        if let Some(fields) = &self.fields {
            // First/even variants restart on each sheet. Page fields keep
            // their original job numbers even when printing a page range.
            let first = self.leaves.partition_point(|item| item.part < leaf.part);
            let sheet_page = page - first + 1;
            let markup = part.sheet.page_text(sheet_page);
            let [scaled, aligned] = part.sheet.page_text_layout();
            let [top, right, bottom, left] = part.margins;
            let (left, right) = if aligned { (left, right) } else { (54., 54.) };
            let scale = if scaled { part.scale as f32 } else { 1. };
            for (i, offset) in part.sheet.page_text_offsets().into_iter().enumerate() {
                if markup[i].is_empty() {
                    continue;
                }
                let footer = i == 1;
                let (y, height) = if footer {
                    (part.size.1 - bottom, bottom - offset)
                } else {
                    (offset, top - offset)
                };
                let bounds = Rect::new(left, y, part.size.0 - left - right, height);
                let (sections, picture) = fields.expand(
                    markup[i],
                    &part.sheet.name,
                    (page + 1, self.count(), part.sheet.eastern_page_digits()),
                    scale,
                    &self.book.theme_colors,
                );
                if bounds.w > 0. && bounds.h > 0. {
                    let mut text_bounds = [bounds; 3];
                    for (section, requested) in picture.into_iter().enumerate() {
                        if !requested {
                            continue;
                        }
                        let Some(image) = part.sheet.page_picture(sheet_page, footer, section)
                        else {
                            self.pictures.set(true);
                            continue;
                        };
                        // Keep the aspect ratio and stay inside the printable margin.
                        let factor = scale
                            .min(bounds.w / image.width)
                            .min(bounds.h / image.height);
                        let w = image.width * factor;
                        let h = image.height * factor;
                        let x = bounds.x + (bounds.w - w) * section as f32 / 2.;
                        let y = if footer {
                            bounds.y + bounds.h - h
                        } else {
                            bounds.y
                        };
                        if !self.renderer.draw_margin_picture(
                            &mut self.page(part, canvas, cancel),
                            Rect::new(x, y, w, h),
                            &image.picture,
                        ) {
                            self.pictures.set(true);
                            continue;
                        }
                        // Leave room for text in the same section as a logo.
                        let area = &mut text_bounds[section];
                        if section == 1 {
                            area.h -= h;
                            if !footer {
                                area.y += h;
                            }
                        } else {
                            area.w -= w;
                            if section == 0 {
                                area.x += w;
                            }
                        }
                    }
                    self.renderer.draw_margin_text(
                        &sections,
                        text_bounds,
                        footer,
                        part.sheet.right_to_left,
                        &mut self.page(part, canvas, cancel),
                    );
                }
            }
        }
        let rtl = part.sheet.right_to_left;
        let beside = |title: Option<Span>, body: Span| {
            let title = title.filter(|t| body.0 >= t.1 - 0.01);
            title.into_iter().chain([body]).collect::<Vec<_>>()
        };
        let rows = beside(leaf.titles.rows, leaf.rows);
        let cols = beside(leaf.titles.cols, leaf.cols);
        let total = |spans: &[Span]| spans.iter().map(|s| s.1 - s.0).sum::<f64>();
        let width = part.names.0 + total(&cols);
        let points = POINTS * part.scale;
        let [top, right, bottom, left] = part.margins;
        let height = part.names.1 + total(&rows);
        let below = f64::from(part.size.1 - top - bottom) - height * points;
        let down = if part.centered_down {
            below.max(0.) / 2.
        } else {
            0.
        };
        let spare = f64::from(part.size.0 - left - right) - width * points;
        let start = f64::from(left)
            + match (part.centered, rtl) {
                (true, _) => spare / 2.,
                // A sheet from right to left starts on the right.
                (false, true) => spare,
                (false, false) => 0.,
            };
        let k = points as f32;
        canvas.push_transform([k, 0., 0., k, start as f32, top + down as f32]);
        // Places on the page from the start of the sheet's reading direction.
        let place = |from: f64, w: f64| if rtl { width - from - w } else { from };
        if part.names.0 > 0. {
            self.names(part, &rows, &cols, &place, canvas, cancel);
        }
        let mut y = part.names.1;
        for &row in &rows {
            let mut x = part.names.0;
            for &col in &cols {
                cancel.check()?;
                let w = col.1 - col.0;
                canvas.push_transform([1., 0., 0., 1., place(x, w) as f32, y as f32]);
                self.tile(leaf.part, row, col, canvas, cancel);
                // What it left out because of that is no page.
                cancel.check()?;
                canvas.pop();
                x += w;
            }
            y += row.1 - row.0;
        }
        canvas.pop();
        Ok(())
    }

    /// The names of the sheets, when there is more than one.
    fn bookmarks(&self) -> Vec<Bookmark> {
        if self.parts.len() < 2 {
            return Vec::new();
        }
        let first = |part| self.leaves.iter().position(|l| l.part == part);
        (0..self.parts.len())
            .filter_map(|i| {
                Some(Bookmark {
                    title: self.parts[i].sheet.name.clone(),
                    level: 1,
                    page: first(i)?,
                    top: 0.,
                })
            })
            .collect()
    }
}

impl Leaves<'_> {
    /// Part of the sheet, from the top left corner.
    fn tile(&self, index: usize, rows: Span, cols: Span, canvas: &mut Canvas<'_>, cancel: &Cancel) {
        let part = &self.parts[index];
        let (w, h) = (cols.1 - cols.0, rows.1 - rows.0);
        let view = Viewport {
            width: w as f32,
            height: h as f32,
            scroll_x: cols.0,
            scroll_y: rows.0,
            zoom: 1.,
            show_headers: false,
            selection: None,
            on_paper: true,
            ..Viewport::default()
        };
        let shaper = self.renderer.shaper();
        let mut list = (part.grid).build_display_list(self.book, part.sheet, &view, shaper);
        if !part.gridlines {
            let is_line = |c: &DisplayCommand| matches!(c, DisplayCommand::DrawGridLine { .. });
            list.commands.retain(|c| !is_line(c));
        }
        // The list has the row and the column after the last ones too.
        for (cells, into) in [(&list.old_cells, &self.old), (&list.cut_numbers, &self.cut)] {
            let here = cells.iter().filter(|&&(row, col)| {
                let range = part.grid.merged_range_at(row, col);
                let r = range.unwrap_or(MergedRange::clamped(row, col, row, col));
                part.grid.row_offset(r.start_row) < rows.1 - 0.01
                    && part.grid.row_offset(r.end_row + 1) > rows.0 + 0.01
                    && part.grid.col_offset(r.start_col) < cols.1 - 0.01
                    && part.grid.col_offset(r.end_col + 1) > cols.0 + 0.01
            });
            into.borrow_mut()
                .extend(here.map(|&(row, col)| (index, row, col)));
        }
        let is_frame =
            |c: &DisplayCommand| matches!(c, DisplayCommand::DrawImagePlaceholder { .. });
        if list.cells_truncated || list.commands.iter().any(is_frame) {
            self.partial.set(true);
        }
        let mut page = self.page(part, canvas, cancel);
        self.renderer.draw(&list, &self.theme, &mut page);

        let first = part.grid.row_at_y(rows.0 + 0.01);
        let last = part.grid.row_at_y(rows.1 - 0.01);
        for &row in part.links.range(first..=last) {
            for (&(row, col), cell) in part.sheet.cells.range((row, 0)..=(row, u32::MAX)) {
                let Some(link) = &cell.hyperlink else {
                    continue;
                };
                let range = part.grid.merged_range_at(row, col);
                let range = range.unwrap_or(MergedRange::clamped(row, col, row, col));
                let x0 = part.grid.col_offset(range.start_col).max(cols.0);
                let x1 = part.grid.col_offset(range.end_col + 1).min(cols.1);
                let y0 = part.grid.row_offset(range.start_row).max(rows.0);
                let y1 = part.grid.row_offset(range.end_row + 1).min(rows.1);
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let x = if part.sheet.right_to_left {
                    cols.1 - x1
                } else {
                    x0 - cols.0
                };
                canvas.link(
                    x as f32,
                    (y0 - rows.0) as f32,
                    (x1 - x0) as f32,
                    (y1 - y0) as f32,
                    &link.target,
                );
            }
        }
    }

    fn page<'a, 'b>(
        &'a self,
        part: &Part,
        canvas: &'a mut Canvas<'b>,
        cancel: &'a Cancel,
    ) -> OnCanvas<'a, 'b> {
        OnCanvas {
            canvas,
            sharpness: (POINTS * part.scale / 72. * DOTS) as f32,
            partial: &self.partial,
            cancel,
        }
    }

    /// The names of the columns above the cells and of the rows beside them.
    fn names(
        &self,
        part: &Part,
        rows: &[Span],
        cols: &[Span],
        place: &dyn Fn(f64, f64) -> f64,
        canvas: &mut Canvas<'_>,
        cancel: &Cancel,
    ) {
        let (side, top) = part.names;
        let grid = &part.grid;
        let mut cell = |name: &str, x: f64, y: f64, w: f64, h: f64| {
            let rect = Rect::new(place(x, w) as f32, y as f32, w as f32, h as f32);
            canvas.fill_rect(rect.x, rect.y, rect.w, rect.h, &solid(self.theme.header_bg));
            let border = PathBuilder::from_rect(
                match maktab_kit::print::tiny_skia_path::Rect::from_xywh(
                    rect.x, rect.y, rect.w, rect.h,
                ) {
                    Some(rect) => rect,
                    None => return,
                },
            );
            canvas.stroke(&border, &solid(self.theme.header_border), &Stroke::new(0.5));
            let ink = self.theme.header_ink;
            let mut page = self.page(part, canvas, cancel);
            self.renderer.draw_label(name, rect, 9.5, ink, &mut page);
        };
        cell("", 0., 0., side, top);
        let mut x = side;
        for &(from, to) in cols {
            let mut at = from;
            while at < to - 0.01 {
                let index = grid.col_at_x(at + 0.01);
                let end = grid.col_offset(index + 1).min(to).max(at + 0.02);
                cell(&col_index_to_name(index), x + at - from, 0., end - at, top);
                at = end;
            }
            x += to - from;
        }
        let mut y = top;
        for &(from, to) in rows {
            let mut at = from;
            while at < to - 0.01 {
                let index = grid.row_at_y(at + 0.01);
                let end = grid.row_offset(index + 1).min(to).max(at + 0.02);
                cell(&(index + 1).to_string(), 0., y + at - from, side, end - at);
                at = end;
            }
            y += to - from;
        }
    }
}

fn solid(c: Color) -> Paint {
    Paint::Solid([c.r, c.g, c.b, c.a])
}

/// Whether the text of each glyph is on this part of the sheet, from its
/// cluster, its place and its width. A letter on the edge is drawn on both
/// pages, and its text is on the one with the middle of it. Dots, marks and
/// joined shapes go with their letter, wherever they lie themselves.
fn letters_within(glyphs: &[(usize, f32, f32)], left: f32, right: f32) -> Vec<bool> {
    let mut within = Vec::with_capacity(glyphs.len());
    for letter in glyphs.chunk_by(|a, b| a.0 == b.0) {
        let wide = |g: &&(usize, f32, f32)| g.2 != 0.;
        let flat = !letter.iter().any(|g| wide(&g));
        let (from, to) = letter.iter().filter(|g| flat || wide(g)).fold(
            (f32::MAX, f32::MIN),
            |(from, to), &(_, x, advance)| {
                (from.min(x).min(x + advance), to.max(x).max(x + advance))
            },
        );
        let middle = (from + to) / 2.;
        let is_here = middle >= left && middle < right;
        within.extend(letter.iter().map(|_| is_here));
    }
    within
}

/// The drawing of the grid on a page of the PDF.
struct OnCanvas<'a, 'b> {
    canvas: &'a mut Canvas<'b>,
    sharpness: f32,
    partial: &'a Cell<bool>,
    cancel: &'a Cancel,
}

impl jadawel_render::Page for OnCanvas<'_, '_> {
    fn fill(&mut self, path: &Shape, color: Color) {
        self.canvas.fill(path, &solid(color), false);
    }

    fn stroke(&mut self, path: &Shape, color: Color, width: f32, round: bool, dashed: bool) {
        let stroke = Stroke {
            cap: if round {
                LineCap::Round
            } else {
                LineCap::Square
            },
            join: if round {
                LineJoin::Round
            } else {
                LineJoin::Miter
            },
            dash: if dashed { vec![4., 3.] } else { Vec::new() },
            ..Stroke::new(width)
        };
        self.canvas.stroke(path, &solid(color), &stroke);
    }

    fn fade(&mut self, path: &Shape, top: f32, bottom: f32, stops: &[(f32, Color)]) {
        let stops = stops.iter().map(|&(at, c)| (at, [c.r, c.g, c.b, c.a]));
        let paint = Paint::Linear {
            start: (0., top),
            end: (0., bottom),
            stops: stops.collect(),
        };
        self.canvas.fill(path, &paint, false);
    }

    fn text(
        &mut self,
        text: &str,
        line: &jadawel_render::Line,
        x: f32,
        y: f32,
        (left, right): (f32, f32),
        ink: Ink<'_>,
    ) {
        let clusters = Clusters::new(line.glyphs.iter().map(|g| g.byte), line.range.end);
        let places = line.glyphs.iter().map(|g| (g.byte, x + g.x, g.advance));
        let mut here = letters_within(&places.collect::<Vec<_>>(), left, right).into_iter();
        for run in line.glyphs.chunk_by(|a, b| ink(a) == ink(b)) {
            let glyphs: Vec<Glyph> = run
                .iter()
                .zip(here.by_ref())
                .filter(|(g, _)| {
                    let at = x + g.x;
                    at + g.advance + g.size > left && at - g.size < right
                })
                .filter_map(|(g, is_here)| {
                    Some(Glyph {
                        face: g.font.try_face()?,
                        id: g.id,
                        size: g.size,
                        x: x + g.x,
                        y: y + g.y,
                        advance: g.advance,
                        start: if is_here { g.byte } else { usize::MAX },
                    })
                })
                .collect();
            self.canvas
                .text(text, &glyphs, &clusters, &solid(ink(&run[0])));
        }
    }

    fn push_clip(&mut self, r: Rect) {
        self.canvas.push_clip_rect(r.x, r.y, r.w, r.h);
    }

    fn push_opacity(&mut self, opacity: f32) {
        self.canvas.push_opacity(opacity);
    }

    fn picture(&mut self, file: &Arc<[u8]>, r: Rect) -> bool {
        self.canvas.picture(file, r.x, r.y, r.w, r.h)
    }

    fn pixels(&mut self, data: &Arc<[u8]>, size: (u32, u32), r: Rect) -> bool {
        self.canvas.pixels(data, size, true, r.x, r.y, r.w, r.h)
    }

    fn sharpness(&self) -> f32 {
        self.sharpness
    }

    fn missing(&mut self) {
        self.partial.set(true);
    }

    fn is_stopped(&self) -> bool {
        self.cancel.is_cancelled()
    }

    fn push_transform(&mut self, t: Transform) {
        self.canvas
            .push_transform([t.sx, t.ky, t.kx, t.sy, t.tx, t.ty]);
    }

    fn pop(&mut self) {
        self.canvas.pop();
    }
}

/// A sheet, or with `None` the whole workbook, as a PDF.
pub fn to_pdf(book: Workbook, sheet: Option<usize>, title: &str) -> Result<Printout> {
    export(book, sheet, title).map(|(printout, _)| printout)
}

/// The same with what the user should know, for the command line.
pub fn export(book: Workbook, sheet: Option<usize>, title: &str) -> Result<(Printout, Notes)> {
    export_from(book, sheet, title, None)
}

/// Command-line export with the original path for file and directory fields.
pub fn export_from(
    book: Workbook,
    sheet: Option<usize>,
    title: &str,
    source: Option<&Path>,
) -> Result<(Printout, Notes)> {
    let first = book.sheets.iter().position(|s| s.is_visible()).unwrap_or(0);
    let paper = Paper::new(book, sheet.unwrap_or(first), Vec::new(), title).with_source(source);
    let mut setup = paper.config(false).setup;
    if sheet.is_none() {
        let all = paper.what.iter().position(|w| *w == What::Workbook);
        setup.options.insert("what", all.unwrap_or(0));
    }
    let printout = paper.build(&setup, &Cancel::default())?;
    let notes = paper.notes();
    Ok((printout, notes))
}

/// A job is on its way to the printer or a PDF to its file, or the user is
/// choosing that file. The window must stay until it is done.
pub(crate) fn busy(ui: &crate::JadawelEditor) -> bool {
    let state = ui.global::<crate::PrintState>();
    state.get_open() && (state.get_printing() || state.get_saving() || maktab_kit::files::asking())
}

/// Closes the print window, so that a question does not come up under it.
pub(crate) fn dismiss(ui: &crate::JadawelEditor) {
    let state = ui.global::<crate::PrintState>();
    if state.get_open() && !busy(ui) {
        state.invoke_close();
    }
}

/// Opens the print window over the workbook. `closed` gets what it did.
pub(crate) fn open(
    ui: &crate::JadawelEditor,
    paper: Paper,
    suggested: PathBuf,
    desktop: Desktop,
    closed: impl Fn(&crate::JadawelEditor, Outcome) + 'static,
) {
    let config = paper.config(ui.get_ui_rtl());
    let (weak, notes) = (ui.as_weak(), paper.notes.clone());
    ui.set_print_notes(Default::default());
    ui.on_print_notes_wanted(move || {
        let Some(ui) = weak.upgrade() else { return };
        let notes = notes.lock().map(|n| n.clone()).unwrap_or_default();
        ui.set_print_notes(notes.words(ui.get_ui_rtl()).join(" ").into());
    });
    let hooks = crate::print_window::Hooks {
        suggest: Box::new(move |_| suggested.clone()),
        closed: Box::new(closed),
        printers: (desktop.printers)(),
    };
    crate::print_window::open(ui, config, Arc::new(paper), hooks);
}

/// What to tell when the print window closed.
pub(crate) fn told(outcome: &Outcome, arabic: bool) -> Option<String> {
    let name = |path: &Path| {
        let name = path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    };
    Some(match (outcome, arabic) {
        (Outcome::None, _) => return None,
        (Outcome::Printed, false) => "Sent to the printer.".into(),
        (Outcome::Printed, true) => "أُرسل المصنف إلى الطابعة.".into(),
        (Outcome::Stopped, false) => {
            "Printing stopped. Some pages may already have been printed.".into()
        }
        (Outcome::Stopped, true) => "توقفت الطباعة. ربما طُبعت بعض الصفحات.".into(),
        (Outcome::Saved(path), false) => format!("Saved as {}", name(path)),
        (Outcome::Saved(path), true) => format!("حُفظ باسم \u{2068}{}\u{2069}", name(path)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dots of a letter on the edge lie on the next page, and a letter of
    /// two joined shapes is as long as both.
    #[test]
    fn a_letter_on_the_edge_is_on_one_page_with_all_its_parts() {
        let glyphs = [
            (4, 96.5, 0.),
            (4, 88., 10.),
            (2, 98., 3.),
            (2, 101., 7.),
            (0, 108., 5.),
            (6, 100., 0.),
        ];
        let here = [true, true, false, false, false, false];
        let next = here.map(|is_here| !is_here);
        assert_eq!(letters_within(&glyphs, 0., 95.), here);
        assert_eq!(letters_within(&glyphs, 95., 200.), next);
        assert!(letters_within(&[], 0., 95.).is_empty());
    }

    #[test]
    fn pages_end_between_rows() {
        let edge = |v: f64| (v / 20.).floor() * 20.;
        let plain = |room, breaks: &[f64]| cut((0., 100.), room, None, edge, breaks);
        assert_eq!(plain(50., &[]), [(0., 40.), (40., 80.), (80., 100.)]);
        assert_eq!(plain(99.8, &[]), [(0., 100.)]);
        assert_eq!(plain(50., &[60.]), [(0., 40.), (40., 60.), (60., 100.)]);
        // A heading of 20 takes its room from every page after the first.
        assert_eq!(
            cut((0., 100.), 60., Some((0., 20.)), edge, &[]),
            [(0., 60.), (60., 100.)]
        );
        // One row higher than the page goes on.
        assert_eq!(
            cut((0., 100.), 40., None, |_| 0., &[]),
            [(0., 40.), (40., 80.), (80., 100.)]
        );
    }
}
