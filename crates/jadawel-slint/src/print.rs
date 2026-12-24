// SPDX-License-Identifier: MPL-2.0
//! Printing and "Save as PDF": a sheet cut into pages, drawn as text and
//! shapes in the real colours of the workbook.
use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use jadawel_core::layout::{GridLayout, Rect, Viewport};
use jadawel_core::model::{
    col_index_to_name, CellStyle, CellValue, Color, HorizontalAlign, MergedRange, Sheet, Workbook,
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

/// Points in one pixel of a sheet at 100%.
const POINTS: f64 = 0.75;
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
    book: Workbook,
    sheet: usize,
    title: String,
    selection: Vec<MergedRange>,
    what: Vec<What>,
    /// The formatting rules of every sheet, once they are needed.
    rules: Vec<OnceLock<Option<Arc<SheetRules>>>>,
}

impl Paper {
    /// For the sheet at this place in the workbook, and what is selected in it.
    pub fn new(
        book: Workbook,
        sheet: usize,
        selection: Vec<MergedRange>,
        title: impl Into<String>,
    ) -> Self {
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
            book,
            sheet,
            title: title.into(),
            selection,
            what,
        }
    }

    /// What colors, bars and icons the rules of a sheet give its cells.
    fn rules(&self, index: usize) -> Option<Arc<SheetRules>> {
        let find = || {
            let now = SystemClock.local_datetime().ok();
            SheetRules::for_sheet(&self.book, index, now, None)
        };
        self.rules[index].get_or_init(find).clone()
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
        config.extras.extend([
            switch("repeat", ("Repeat headings", "تكرار العناوين")),
            switch("gridlines", ("Gridlines", "خطوط الشبكة")),
            switch("names", ("Row and column names", "أسماء الصفوف والأعمدة")),
        ]);
        let options = &mut config.setup.options;
        options.insert("gridlines", file.gridlines.into());
        options.insert("names", file.headings.into());
        let renderer = Renderer::new();
        let part = |setup: &Setup| {
            let area = self.areas(self.what[0], self.sheet, &renderer)?;
            Some(Part::new(&self.book, self.sheet, &area, setup))
        };
        let known = part(&config.setup).is_some_and(|p| p.known_rows);
        config.setup.options.insert("repeat", known.into());
        config.setup.scale = match (file.fit, file.scale) {
            (Some((_, 0) | (1, 2..)), _) => Scale::Width,
            (Some((1, 1) | (0, 1)), _) => Scale::Fit,
            (Some(_), _) | (None, Some(100)) => Scale::Actual,
            (None, Some(percent)) => Scale::Percent(percent),
            (None, None) => {
                // All columns side by side, unless nobody could read them.
                config.setup.scale = Scale::Width;
                match part(&config.setup) {
                    Some(part) if part.scale < 0.45 => Scale::Actual,
                    _ => Scale::Width,
                }
            }
        };
        config
    }

    /// The ranges to print of a sheet. `None` when it has nothing to show.
    fn areas(&self, what: What, index: usize, renderer: &Renderer) -> Option<Vec<MergedRange>> {
        let sheet = &self.book.sheets[index];
        let mut areas = match what {
            What::Selection => self.selection.clone(),
            What::Sheet => vec![],
            What::Area | What::Workbook => sheet.print_areas(),
        };
        let open =
            |r: &MergedRange| r.end_row == MAX_EXCEL_ROWS - 1 || r.end_col == MAX_EXCEL_COLS - 1;
        if areas.is_empty() || areas.iter().any(open) {
            let used = used(&self.book, sheet, renderer.shaper());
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
        (!areas.is_empty()).then_some(areas)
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
        let (mut parts, mut leaves) = (Vec::new(), Vec::new());
        for index in sheets {
            cancel.check()?;
            let Some(areas) = self.areas(what, index, &renderer) else {
                continue;
            };
            let mut part = Part::new(&self.book, index, &areas, setup);
            part.grid.set_rules(self.rules(index));
            let before = leaves.len();
            for area in areas.iter().filter(|area| part.shows(area)) {
                part.cut(area, parts.len(), &mut leaves)?;
            }
            if leaves.len() > before {
                parts.push(part);
            }
        }
        if parts.is_empty() {
            // An empty sheet is an empty page.
            let nothing = [MergedRange::clamped(0, 0, 0, 0)];
            let part = Part::new(&self.book, self.sheet, &nothing, setup);
            part.cut(&nothing[0], 0, &mut leaves)?;
            parts.push(part);
        }
        let rtl = self.book.sheets[self.sheet].right_to_left;
        let info = Info {
            title: self.title.clone(),
            // Latin letters are the letters of many languages.
            language: rtl.then(|| "ar".into()),
            app: "Jadawel".into(),
        };
        let cut = Leaves {
            book: &self.book,
            renderer: &renderer,
            theme: theme(),
            partial: Cell::new(parts.iter().any(|p| p.sheet.truncated)),
            parts,
            leaves,
        };
        // The pages are laid out for their paper already.
        let whole = Setup {
            pages: setup.pages.clone(),
            ..Setup::default()
        };
        let mut printout = compose(&info, &cut, &whole, cancel)?;
        printout.partial |= cut.partial.get();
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
/// a text that goes on over empty cells.
fn used(book: &Workbook, sheet: &Sheet, measurer: &dyn TextMeasurer) -> Option<MergedRange> {
    let grid = GridLayout::for_editor(sheet);
    let mut end: Option<(u32, u32)> = None;
    let mut include = |row: u32, col: u32| {
        let (r, c) = end.unwrap_or_default();
        end = Some((r.max(row), c.max(col)));
    };
    let shows =
        |style: &CellStyle| style.fill.background.is_some() || style.borders != Default::default();
    for (&(row, col), cell) in &sheet.cells {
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
    let anchors = sheet.images.iter().map(|i| &i.anchor);
    for a in anchors.chain(sheet.charts.iter().map(|c| &c.anchor)) {
        let after = |start: f64, size: Option<f32>| size.map(|s| start + f64::from(s) - 0.5);
        let row = after(grid.row_offset(a.from_row), a.height_px).map(|y| grid.row_at_y(y));
        let col = after(grid.col_offset(a.from_col), a.width_px).map(|x| grid.col_at_x(x));
        include(row.unwrap_or(a.to_row), col.unwrap_or(a.to_col));
    }
    let (last_row, last_col) = end?;
    let edge = grid.col_offset(last_col + 1);
    let mut wide = edge;
    let mut cells = sheet.cells.iter().peekable();
    while let Some((&(row, col), cell)) = cells.next() {
        let last = cells.peek().is_none_or(|(&(next, _), _)| next != row);
        if !last || sheet.is_row_hidden(row) || sheet.is_col_hidden(col) {
            continue;
        }
        let CellValue::Text(text) = &cell.value else {
            continue;
        };
        let style = book.style(cell.style_id);
        let align = &style.alignment;
        let towards_end = match align.horizontal {
            HorizontalAlign::General => is_rtl_text(text) == sheet.right_to_left,
            HorizontalAlign::Left => !sheet.right_to_left,
            HorizontalAlign::Right => sheet.right_to_left,
            _ => false,
        };
        let start = grid.col_offset(col);
        let size = f64::from(style.font.size_pt) / POINTS;
        let most = start + 10. + text.chars().count() as f64 * size * 1.2;
        if !towards_end || align.wrap_text || align.text_rotation != 0 || most <= wide {
            continue;
        }
        let spec = TextStyleSpec {
            font_family: style.font.family.to_string(),
            font_size_pt: style.font.size_pt,
            bold: style.font.bold,
            italic: style.font.italic,
            rtl: is_rtl_text(text),
        };
        let width = measurer.measure(text, &spec, None).width;
        wide = wide.max(start + 8. + f64::from(width));
    }
    let last_col = if wide > edge {
        grid.col_at_x(wide).max(last_col)
    } else {
        last_col
    };
    Some(MergedRange::clamped(0, 0, last_row, last_col))
}

type Span = (f64, f64);

fn length(span: Option<Span>) -> f64 {
    span.map_or(0., |(from, to)| to - from)
}

/// One sheet on its paper. Lengths on the sheet are in its pixels.
struct Part {
    sheet: Sheet,
    grid: GridLayout,
    /// The paper and its margins, in points.
    size: (f32, f32),
    margins: [f32; 4],
    scale: f64,
    centered: bool,
    across_first: bool,
    /// The strips with the names of the columns and of the rows.
    names: (f64, f64),
    title_rows: Option<Span>,
    title_cols: Option<Span>,
    /// The file or the frozen rows tell which rows are headings.
    known_rows: bool,
    row_breaks: Vec<f64>,
    col_breaks: Vec<f64>,
    links: BTreeSet<u32>,
}

/// One page: what it shows of the sheet.
struct Leaf {
    part: usize,
    rows: Span,
    cols: Span,
}

impl Part {
    fn new(book: &Workbook, index: usize, areas: &[MergedRange], setup: &Setup) -> Self {
        let mut sheet = book.sheets[index].clone();
        let file = sheet.page_setup();
        let frozen = std::mem::take(&mut sheet.freeze_panes);
        sheet.show_gridlines = setup.option("gridlines") == 1;
        let grid = GridLayout::for_editor(&sheet);
        let rows = |(from, to): (u32, u32)| (grid.row_offset(from), grid.row_offset(to + 1));
        let cols = |(from, to): (u32, u32)| (grid.col_offset(from), grid.col_offset(to + 1));

        let (mut title_rows, mut title_cols) = sheet.print_titles();
        if title_rows.is_none() && title_cols.is_none() {
            title_rows = frozen.frozen_rows.checked_sub(1).map(|last| (0, last));
            title_cols = frozen.frozen_cols.checked_sub(1).map(|last| (0, last));
        }
        // A table that goes on to the end has its headings.
        title_rows = title_rows.or_else(|| {
            let end = areas.iter().map(|a| a.end_row).max()?;
            let mut tables = sheet.tables.iter();
            let table = tables.find(|t| t.header_row && t.range.end_row >= end)?;
            Some((table.range.start_row, table.range.start_row))
        });
        let known_rows = title_rows.is_some() || title_cols.is_some();
        if setup.option("repeat") == 0 {
            (title_rows, title_cols) = (None, None);
        } else if !known_rows {
            title_rows = areas.first().map(|a| (a.start_row, a.start_row));
        }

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
        if margins[1] + margins[3] > size.0 * 0.8 || margins[0] + margins[2] > size.1 * 0.8 {
            margins = [18.; 4];
        }

        let names = if setup.option("names") == 1 {
            let last = areas.iter().map(|a| a.end_row + 1).max().unwrap_or(1);
            let digits = last.to_string().len().max(2) as f64;
            (digits * 7.5 + 14., 22.)
        } else {
            (0., 0.)
        };
        let title_rows = title_rows.map(rows).filter(|r| length(Some(*r)) > 0.);
        let title_cols = title_cols.map(cols).filter(|c| length(Some(*c)) > 0.);
        let mut part = Self {
            size,
            margins,
            scale: 1.,
            centered: file.centered,
            across_first: file.across_first,
            names,
            title_rows,
            title_cols,
            known_rows,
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
            links: sheet
                .cells
                .iter()
                .filter(|(_, cell)| cell.hyperlink.is_some())
                .map(|(&(row, _), _)| row)
                .collect(),
            grid,
            sheet,
        };
        let (paper_w, paper_h) = part.paper();
        let aside = |title: Option<Span>, starts: Option<f64>| match (title, starts) {
            (Some(title), Some(start)) if start >= title.1 => title.1 - title.0,
            _ => 0.,
        };
        let first_col = areas.iter().map(|a| a.start_col).max();
        let first_row = areas.iter().map(|a| a.start_row).max();
        let wide =
            wide + part.names.0 + aside(title_cols, first_col.map(|c| part.grid.col_offset(c)));
        let high =
            high + part.names.1 + aside(title_rows, first_row.map(|r| part.grid.row_offset(r)));
        let (to_width, to_height) = (paper_w / wide.max(1.), paper_h / high.max(1.));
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
        // Headings that leave no room for the rest are not repeated.
        let (room_w, room_h) = (paper_w / part.scale, paper_h / part.scale);
        part.title_rows = part.title_rows.filter(|t| t.1 - t.0 < room_h * 0.6);
        part.title_cols = part.title_cols.filter(|t| t.1 - t.0 < room_w * 0.6);
        part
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

    /// The pages of a range.
    fn cut(&self, area: &MergedRange, part: usize, leaves: &mut Vec<Leaf>) -> Result<()> {
        let grid = &self.grid;
        let (w, h) = self.paper();
        let rows = cut(
            (
                grid.row_offset(area.start_row),
                grid.row_offset(area.end_row + 1),
            ),
            h / self.scale - self.names.1,
            self.title_rows,
            |y| grid.row_offset(grid.row_at_y(y)),
            &self.row_breaks,
        );
        let cols = cut(
            (
                grid.col_offset(area.start_col),
                grid.col_offset(area.end_col + 1),
            ),
            w / self.scale - self.names.0,
            self.title_cols,
            |x| grid.col_offset(grid.col_at_x(x)),
            &self.col_breaks,
        );
        if leaves.len() + rows.len().saturating_mul(cols.len()) > PAGES {
            return Err(Error::TooManyPages);
        }
        let leaf = |rows: &Span, cols: &Span| Leaf {
            part,
            rows: *rows,
            cols: *cols,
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
    book: &'a Workbook,
    renderer: &'a Renderer,
    theme: RenderTheme,
    parts: Vec<Part>,
    leaves: Vec<Leaf>,
    partial: Cell<bool>,
}

impl Pages for Leaves<'_> {
    fn count(&self) -> usize {
        self.leaves.len()
    }

    fn size(&self, page: usize) -> (f32, f32) {
        self.parts[self.leaves[page].part].size
    }

    fn draw(&self, page: usize, canvas: &mut Canvas<'_>, cancel: &Cancel) -> Result<()> {
        let leaf = &self.leaves[page];
        let part = &self.parts[leaf.part];
        let rtl = part.sheet.right_to_left;
        let beside = |title: Option<Span>, body: Span| {
            let title = title.filter(|t| body.0 >= t.1 - 0.01);
            title.into_iter().chain([body]).collect::<Vec<_>>()
        };
        let rows = beside(part.title_rows, leaf.rows);
        let cols = beside(part.title_cols, leaf.cols);
        let total = |spans: &[Span]| spans.iter().map(|s| s.1 - s.0).sum::<f64>();
        let width = part.names.0 + total(&cols);
        let points = POINTS * part.scale;
        let [top, right, _, left] = part.margins;
        let spare = f64::from(part.size.0 - left - right) - width * points;
        let start = f64::from(left)
            + match (part.centered, rtl) {
                (true, _) => spare / 2.,
                // A sheet from right to left starts on the right.
                (false, true) => spare,
                (false, false) => 0.,
            };
        let k = points as f32;
        canvas.push_transform([k, 0., 0., k, start as f32, top]);
        // Places on the page from the start of the sheet's reading direction.
        let place = |from: f64, w: f64| if rtl { width - from - w } else { from };
        if part.names.0 > 0. {
            self.names(part, &rows, &cols, &place, canvas);
        }
        let mut y = part.names.1;
        for &row in &rows {
            let mut x = part.names.0;
            for &col in &cols {
                cancel.check()?;
                let w = col.1 - col.0;
                canvas.push_transform([1., 0., 0., 1., place(x, w) as f32, y as f32]);
                self.tile(part, row, col, canvas);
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
    fn tile(&self, part: &Part, rows: Span, cols: Span, canvas: &mut Canvas<'_>) {
        let (w, h) = (cols.1 - cols.0, rows.1 - rows.0);
        let view = Viewport {
            width: w as f32,
            height: h as f32,
            scroll_x: cols.0,
            scroll_y: rows.0,
            zoom: 1.,
            show_headers: false,
            selection: None,
            ..Viewport::default()
        };
        let list =
            part.grid
                .build_display_list(self.book, &part.sheet, &view, self.renderer.shaper());
        let missing = |a: &jadawel_core::model::DrawingAnchor| {
            let y = part.grid.row_offset(a.from_row);
            y < rows.1 && part.grid.row_offset(a.to_row + 1) > rows.0
        };
        if list.cells_truncated || part.sheet.images.iter().any(|i| missing(&i.anchor)) {
            self.partial.set(true);
        }
        self.renderer
            .draw(&list, &self.theme, &mut OnCanvas(canvas));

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

    /// The names of the columns above the cells and of the rows beside them.
    fn names(
        &self,
        part: &Part,
        rows: &[Span],
        cols: &[Span],
        place: &dyn Fn(f64, f64) -> f64,
        canvas: &mut Canvas<'_>,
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
            self.renderer
                .draw_label(name, rect, 9.5, ink, &mut OnCanvas(canvas));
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

/// The drawing of the grid on a page of the PDF.
struct OnCanvas<'a, 'b>(&'a mut Canvas<'b>);

impl jadawel_render::Page for OnCanvas<'_, '_> {
    fn fill(&mut self, path: &Shape, color: Color) {
        self.0.fill(path, &solid(color), false);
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
        self.0.stroke(path, &solid(color), &stroke);
    }

    fn fade(&mut self, path: &Shape, top: f32, bottom: f32, stops: &[(f32, Color)]) {
        let stops = stops.iter().map(|&(at, c)| (at, [c.r, c.g, c.b, c.a]));
        let paint = Paint::Linear {
            start: (0., top),
            end: (0., bottom),
            stops: stops.collect(),
        };
        self.0.fill(path, &paint, false);
    }

    fn text(&mut self, text: &str, line: &jadawel_render::Line, x: f32, y: f32, ink: Ink<'_>) {
        let clusters = Clusters::new(line.glyphs.iter().map(|g| g.byte), line.range.end);
        for run in line.glyphs.chunk_by(|a, b| ink(a) == ink(b)) {
            let glyphs: Vec<Glyph> = run
                .iter()
                .filter_map(|g| {
                    Some(Glyph {
                        face: g.font.try_face()?,
                        id: g.id,
                        size: g.size,
                        x: x + g.x,
                        y: y + g.y,
                        advance: g.advance,
                        start: g.byte,
                    })
                })
                .collect();
            self.0.text(text, &glyphs, &clusters, &solid(ink(&run[0])));
        }
    }

    fn push_clip(&mut self, r: Rect) {
        self.0.push_clip_rect(r.x, r.y, r.w, r.h);
    }

    fn push_transform(&mut self, t: Transform) {
        self.0.push_transform([t.sx, t.ky, t.kx, t.sy, t.tx, t.ty]);
    }

    fn pop(&mut self) {
        self.0.pop();
    }
}

/// A sheet, or with `None` the whole workbook, as a PDF for the command line.
pub fn to_pdf(book: Workbook, sheet: Option<usize>, title: &str) -> Result<Printout> {
    let first = book.sheets.iter().position(|s| s.is_visible()).unwrap_or(0);
    let paper = Paper::new(book, sheet.unwrap_or(first), Vec::new(), title);
    let mut setup = paper.config(false).setup;
    if sheet.is_none() {
        let all = paper.what.iter().position(|w| *w == What::Workbook);
        setup.options.insert("what", all.unwrap_or(0));
    }
    paper.build(&setup, &Cancel::default())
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
