// SPDX-License-Identifier: MPL-2.0
//! Cells as a table: what its dialog holds, and the pictures of the styles and the preview.
use super::*;
use crate::{TableForm, TableTile};
use jadawel_core::edit::TableSetup;
use jadawel_core::model::{ColumnSpec, MergedRange};
use jadawel_core::table::{effective_cell_style_for_table, TableAutoFilter, TableStyleDef};
use jadawel_core::table_looks::{on_dark, parts_cells, Look, HUES, LAYOUTS};
use jadawel_core::{SourceFormat, Workbook};

pub(super) const NO_TABLE_MESSAGE: &str = "Select a cell in a table.";

/// The sizes of the pictures in `ui/table-dialog.slint`.
const LAYOUT_TILE: (f32, f32) = (86., 46.);
const STYLE_TILE: (f32, f32) = (51., 32.);
const PREVIEW: (f32, f32) = (518., 146.);
/// Rows and columns that the preview shows at most.
const PREVIEW_ROWS: usize = 5;
const PREVIEW_COLS: usize = 8;
/// Styles that a file brought and that the gallery lists at most.
const FILE_STYLES: usize = 120;
/// Rows that are looked at for some that can be seen.
const LOOK_AHEAD: usize = 20_000;

/// What the open dialog is about.
struct Target {
    /// The table that is there already.
    id: Option<u32>,
    range: MergedRange,
    /// The style it came with.
    style: Option<String>,
    /// The styles in the gallery. The first one is none.
    styles: Vec<Option<String>>,
}

fn tiles(items: Vec<TableTile>) -> ModelRc<TableTile> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

/// The styles that are not Jadawel's own: none, the ones in the file, then Excel's.
fn style_names(book: &Workbook) -> Vec<Option<String>> {
    let own = book
        .custom_table_styles
        .iter()
        .map(|def| def.name.clone())
        .filter(|name| Look::from_name(name).is_none())
        .take(FILE_STYLES);
    let excel = [("Light", 21), ("Medium", 28), ("Dark", 11)]
        .into_iter()
        .flat_map(|(family, count)| (1..=count).map(move |n| format!("TableStyle{family}{n}")));
    std::iter::once(None)
        .chain(own.chain(excel).map(Some))
        .collect()
}

/// What a style is called in the gallery.
fn style_label(name: Option<&str>, arabic: bool) -> String {
    let Some(name) = name else {
        return if arabic { "بلا نمط" } else { "No style" }.into();
    };
    for (family, translated) in [("Light", "فاتح"), ("Medium", "متوسط"), ("Dark", "داكن")]
    {
        let number = name
            .strip_prefix("TableStyle")
            .and_then(|rest| rest.strip_prefix(family));
        if let Some(number) = number.filter(|n| n.bytes().all(|b| b.is_ascii_digit())) {
            return format!("{} {number}", if arabic { translated } else { family });
        }
    }
    name.into()
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn read(form: &TableForm, target: &Target, arabic: bool) -> TableSetup {
    let style = if form.get_excel() {
        let index = usize::try_from(form.get_style()).ok();
        index
            .and_then(|i| target.styles.get(i))
            .map_or_else(|| target.style.clone(), Clone::clone)
    } else {
        let hue = usize::try_from(form.get_hue()).ok();
        let layout = usize::try_from(form.get_layout())
            .ok()
            .and_then(|i| LAYOUTS.get(i));
        match (hue.filter(|h| *h < HUES.len()), layout) {
            (Some(hue), Some(&(_, layout))) => Some(Look { hue, layout }.style_name()),
            _ => target.style.clone(),
        }
    };
    TableSetup {
        name: form.get_name().trim().into(),
        header_row: form.get_header(),
        total_row: form.get_total(),
        banded_rows: form.get_row_bands(),
        banded_columns: form.get_column_bands(),
        first_column: form.get_first_column(),
        last_column: form.get_last_column(),
        style,
        total_label: if arabic { "الإجمالي" } else { "Total" }.into(),
    }
}

/// A table of a few empty cells, to show styles with.
fn little_table(book: &Workbook, setup: &TableSetup) -> Result<(EditSession, u32)> {
    let mut wb = Workbook::new("", SourceFormat::Xlsx);
    wb.theme_colors = book.theme_colors.clone();
    wb.sheets.push(Sheet::new("Sheet1"));
    let mut session = EditSession::from_workbook(wb);
    let last = if setup.total_row { 3 } else { 4 };
    let id = session.format_as_table(
        0,
        MergedRange::clamped(0, 0, last, 4),
        &TableSetup {
            name: String::new(),
            style: None,
            ..setup.clone()
        },
    )?;
    Ok((session, id))
}

/// A picture of a little table: the fills, the lines, and a stroke for each text.
struct Sketch {
    size: (f32, f32),
    scale: f32,
    dark: bool,
    shade: i32,
    rtl: bool,
}

impl Sketch {
    fn draw(&self, wb: &Workbook, def: Option<&TableStyleDef>) -> Image {
        let width = (self.size.0 * self.scale).round().max(1.) as u32;
        let height = (self.size.1 * self.scale).round().max(1.) as u32;
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
        let theme = editor_theme(self.dark, self.shade);
        let pixels = buffer.make_mut_slice();
        let mut fill = |x1: u32, y1: u32, x2: u32, y2: u32, c: Color| {
            for y in y1..y2.min(height) {
                let row = (y * width) as usize;
                let line = &mut pixels[row + x1.min(width) as usize..row + x2.min(width) as usize];
                line.fill(Rgba8Pixel::new(c.r, c.g, c.b, 255));
            }
        };
        fill(0, 0, width, height, theme.paper);
        let sheet = &wb.sheets[0];
        let table = &sheet.tables[0];
        let rows = table.range.end_row + 1;
        let cols = table.range.end_col + 1;
        let screen = |c: Color| self.dark.then(|| on_dark(c)).flatten().unwrap_or(c);
        let line = self.scale.round().max(1.) as u32;
        let top = |row: u32| row * (height - line) / rows;
        let left = |place: u32| place * (width - line) / cols;
        let mut lines = Vec::new();
        for row in 0..rows {
            for col in 0..cols {
                let style = effective_cell_style_for_table(wb, sheet, table, def, row, col);
                let place = if self.rtl { cols - 1 - col } else { col };
                let (x1, x2) = (left(place), left(place + 1));
                let (y1, y2) = (top(row), top(row + 1));
                let back = style.fill.background.map(screen);
                if let Some(back) = back {
                    fill(x1, y1, x2, y2, back);
                }
                let ink = style.font.color.filter(|_| !style.font.theme_text);
                let ink = match (ink, back) {
                    (Some(ink), _) => screen(ink),
                    (None, Some(back)) => {
                        let light = u16::from(back.r) + u16::from(back.g) + u16::from(back.b);
                        if light > 3 * 110 {
                            Color::rgb(8, 8, 8)
                        } else {
                            Color::rgb(240, 240, 240)
                        }
                    }
                    (None, None) => theme.ink,
                };
                // Lighter than text, as text looks from afar.
                let paper = back.unwrap_or(theme.paper);
                let share = if style.font.bold { 0.9 } else { 0.5 };
                let mix =
                    |a: u8, b: u8| (f32::from(b) + (f32::from(a) - f32::from(b)) * share) as u8;
                let ink = Color::rgb(
                    mix(ink.r, paper.r),
                    mix(ink.g, paper.g),
                    mix(ink.b, paper.b),
                );
                let long = (x2 - x1) * if style.font.bold { 6 } else { 5 } / 10;
                let pad = (x2 - x1) / 5;
                let start = if self.rtl { x2 - pad - long } else { x1 + pad };
                let thick = ((y2 - y1) / 5).max(1);
                let y = y1 + (y2 - y1 - thick) / 2 + line / 2;
                fill(start, y, start + long, y + thick, ink);
                let b = &style.borders;
                let (at_left, at_right) = if self.rtl {
                    (b.right, b.left)
                } else {
                    (b.left, b.right)
                };
                for (edge, area) in [
                    (b.top, (x1, y1, x2 + line, y1 + line)),
                    (b.bottom, (x1, y2, x2 + line, y2 + line)),
                    (at_left, (x1, y1, x1 + line, y2 + line)),
                    (at_right, (x2, y1, x2 + line, y2 + line)),
                ] {
                    if edge.style.width_px() > 0. {
                        let parts = |c| self.dark && parts_cells(c, style.fill.background);
                        let color = match edge.color {
                            Some(c) if parts(c) => theme.paper,
                            color => color.map_or(theme.ink, screen),
                        };
                        lines.push((area, color));
                    }
                }
            }
        }
        for ((x1, y1, x2, y2), color) in lines {
            fill(x1, y1, x2, y2, color);
        }
        Image::from_rgba8(buffer)
    }
}

/// The total of the numbers that a new total row will count.
fn total(
    sheet: &Sheet,
    rows: std::ops::RangeInclusive<u32>,
    col: u32,
    function: &str,
) -> CellValue {
    let mut filled = 0_u32;
    let mut numbers = Vec::new();
    for row in rows.filter(|&row| !sheet.is_row_hidden(row)) {
        match sheet.get_cell(row, col).map(|cell| &cell.value) {
            None | Some(CellValue::Empty) => {}
            Some(CellValue::Number(n)) => {
                numbers.push(*n);
                filled += 1;
            }
            Some(_) => filled += 1,
        }
    }
    let count = numbers.len() as f64;
    let sum: f64 = numbers.iter().sum();
    CellValue::Number(match function {
        "sum" => sum,
        "count" => f64::from(filled),
        "countNums" => count,
        "average" if count > 0. => sum / count,
        "max" if count > 0. => numbers.iter().copied().fold(f64::MIN, f64::max),
        "min" if count > 0. => numbers.iter().copied().fold(f64::MAX, f64::min),
        _ => return CellValue::Empty,
    })
}

/// The block of filled cells around one, as Excel finds it.
pub(super) fn block(sheet: &Sheet, row: u32, col: u32) -> MergedRange {
    let filled = |r1: u32, c1: u32, r2: u32, c2: u32| {
        (r1..=r2).any(|r| {
            sheet
                .cells
                .range((r, c1)..=(r, c2))
                .any(|(_, cell)| !cell.value.is_empty() || cell.formula.is_some())
        })
    };
    let (mut r1, mut c1, mut r2, mut c2) = (row, col, row, col);
    loop {
        let before = (r1, c1, r2, c2);
        // One further on every side, for cells that touch at a corner.
        let around = |a: u32, b: u32, most: u32| (a.saturating_sub(1), (b + 1).min(most - 1));
        let (left, right) = around(c1, c2, MAX_EXCEL_COLS);
        while r1 > 0 && filled(r1 - 1, left, r1 - 1, right) {
            r1 -= 1;
        }
        while r2 + 1 < MAX_EXCEL_ROWS && filled(r2 + 1, left, r2 + 1, right) {
            r2 += 1;
        }
        let (above, below) = around(r1, r2, MAX_EXCEL_ROWS);
        while c1 > 0 && filled(above, c1 - 1, below, c1 - 1) {
            c1 -= 1;
        }
        while c2 + 1 < MAX_EXCEL_COLS && filled(above, c2 + 1, below, c2 + 1) {
            c2 += 1;
        }
        if before == (r1, c1, r2, c2) {
            break;
        }
    }
    // The cell itself may be empty beside the block.
    let empty = |r1, c1, r2, c2| !filled(r1, c1, r2, c2);
    if r1 < r2 && empty(r1, c1, r1, c2) {
        r1 += 1;
    }
    if r1 < r2 && empty(r2, c1, r2, c2) {
        r2 -= 1;
    }
    if c1 < c2 && empty(r1, c1, r2, c1) {
        c1 += 1;
    }
    if c1 < c2 && empty(r1, c2, r2, c2) {
        c2 -= 1;
    }
    MergedRange::clamped(r1, c1, r2, c2)
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let form = win.global::<TableForm>();
    let hues: Vec<slint::Color> = HUES
        .iter()
        .map(|(_, c)| slint::Color::from_rgb_u8(c.r, c.g, c.b))
        .collect();
    form.set_hues(ModelRc::from(Rc::new(VecModel::from(hues))));
    let target: Rc<RefCell<Option<Target>>> = Rc::default();
    let weak = win.as_weak();
    let model = editor.clone();
    let open = target.clone();
    form.on_open(move || {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e
            .commit_here(&w)
            .and_then(|()| e.table_target(&w))
            .map(|t| {
                *open.borrow_mut() = Some(t);
            });
        e.finish(&w, result)
    });
    let weak = win.as_weak();
    let model = editor.clone();
    let open = target.clone();
    form.on_refresh(move |styles| {
        if let (Some(w), Some(target)) = (weak.upgrade(), open.borrow().as_ref()) {
            model.borrow().show_table(&w, target, styles);
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    form.on_apply(move || {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let open = target.borrow();
        let Some(target) = open.as_ref() else {
            return false;
        };
        let mut e = model.borrow_mut();
        let setup = read(&w.global::<TableForm>(), target, e.current().right_to_left);
        let before = e.place();
        let sheet = e.sheet;
        let result = match target.id {
            Some(id) => e.session.change_table(sheet, id, &setup),
            None => e
                .session
                .format_as_table(sheet, target.range, &setup)
                .map(|_| ()),
        };
        e.lay_out();
        e.remember_place(before);
        e.finish(&w, result)
    });
    let weak = win.as_weak();
    let model = editor.clone();
    form.on_convert(move || {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e.commit_here(&w).and_then(|()| {
            let (row, col) = e.active();
            let table = e.current().table_at(row, col);
            let id = table.ok_or_else(|| invalid(NO_TABLE_MESSAGE))?.id;
            let before = e.place();
            let sheet = e.sheet;
            e.session.table_to_range(sheet, id)?;
            e.lay_out();
            e.remember_place(before);
            Ok(())
        });
        e.finish(&w, result)
    });
}

impl Editor {
    pub(super) fn sync_table(&self, w: &Window) {
        let (row, col) = self.active();
        let inside =
            self.viewport.selection.is_some() && self.current().table_at(row, col).is_some();
        w.global::<TableForm>().set_inside(inside);
    }

    /// The table of the active cell, or the cells that are to be one, with the form filled in.
    fn table_target(&mut self, w: &Window) -> Result<Target> {
        self.session.ensure_editable()?;
        if self.viewport.selection.is_none() {
            return Err(invalid("No visible cells"));
        }
        self.one_area()?;
        let form = w.global::<TableForm>();
        let (row, col) = self.active();
        let used = self.used_cells();
        let sheet = self.current();
        let book = self.session.workbook();
        let styles = style_names(book);
        let known = sheet.table_at(row, col);
        let (setup, id, range) = if let Some(table) = known {
            (TableSetup::of(table), Some(table.id), table.range)
        } else {
            let range = self.cells_for_table(used);
            let text = |c| {
                sheet.get_cell(range.start_row, c).is_some_and(|cell| {
                    matches!(cell.value, CellValue::Text(_) | CellValue::RichText(_))
                })
            };
            let free = (1..).map(|n| format!("Table{n}"));
            let mut free = free.filter(|name| !book.table_name_in_use(name, None));
            // Only numbers in the first row are no names for columns.
            let blank = |c| {
                let cell = sheet.get_cell(range.start_row, c);
                cell.is_none_or(|cell| cell.value.is_empty())
            };
            let mut cols = range.start_col..=range.end_col;
            let header = cols.clone().any(text) || cols.all(blank);
            let setup = TableSetup {
                name: free.next().unwrap_or_default(),
                header_row: header,
                total_row: false,
                banded_rows: true,
                banded_columns: false,
                first_column: false,
                last_column: false,
                style: Some(
                    Look {
                        hue: 3,
                        layout: LAYOUTS[1].1,
                    }
                    .style_name(),
                ),
                total_label: String::new(),
            };
            // A header alone is no table, so the row under it comes along.
            let one = range.start_row == range.end_row && range.end_row + 1 < MAX_EXCEL_ROWS;
            let end = range.end_row + u32::from(one);
            let range = MergedRange::clamped(range.start_row, range.start_col, end, range.end_col);
            (setup, None, range)
        };
        let look = setup.style.as_deref().and_then(Look::from_name);
        form.set_existing(id.is_some());
        form.set_cells(
            format!(
                "{}:{}",
                format_cell_ref(range.start_row, range.start_col),
                format_cell_ref(range.end_row, range.end_col)
            )
            .into(),
        );
        form.set_name(setup.name.as_str().into());
        form.set_header(setup.header_row);
        form.set_total(setup.total_row);
        form.set_row_bands(setup.banded_rows);
        form.set_column_bands(setup.banded_columns);
        form.set_first_column(setup.first_column);
        form.set_last_column(setup.last_column);
        form.set_excel(look.is_none());
        form.set_hue(look.map_or(3, |look| look.hue as i32));
        let layout = look.and_then(|look| LAYOUTS.iter().position(|(_, l)| *l == look.layout));
        form.set_layout(layout.map_or(1, |i| i as i32));
        let style = styles.iter().position(|name| match (name, &setup.style) {
            (None, None) => true,
            (Some(a), Some(b)) => same_name(a, b),
            _ => false,
        });
        form.set_style(style.map_or(-1, |i| i as i32));
        Ok(Target {
            id,
            range,
            style: setup.style,
            styles,
        })
    }

    fn cells_for_table(&self, used: (u32, u32)) -> MergedRange {
        let (row, col) = self.active();
        let sheet = self.current();
        let (r1, c1, mut r2, mut c2) = self.selected_cells();
        let merged = sheet.merged_range_at(row, col);
        let one = (r1, c1) == (r2, c2)
            || merged.is_some_and(|m| {
                (m.start_row, m.start_col, m.end_row, m.end_col) == (r1, c1, r2, c2)
            });
        if one {
            return block(sheet, row, col);
        }
        // Of whole columns or rows, only the ones in use.
        if self.whole(true).is_some() {
            r2 = r2.min(used.0.saturating_sub(1)).max(r1);
        }
        if self.whole(false).is_some() {
            c2 = c2.min(used.1.saturating_sub(1)).max(c1);
        }
        MergedRange::clamped(r1, c1, r2, c2)
    }

    /// Draw the styles and the preview for what the form holds.
    fn show_table(&self, w: &Window, target: &Target, styles: bool) {
        let form = w.global::<TableForm>();
        let arabic = w.get_ui_rtl();
        let sheet = self.current();
        let setup = read(&form, target, sheet.right_to_left);
        let book = self.session.workbook();
        let sketch = |size| Sketch {
            size,
            scale: w.window().scale_factor(),
            dark: w.get_dark_theme(),
            shade: w.get_page_shade(),
            rtl: sheet.right_to_left,
        };
        if let Ok((mut session, id)) = little_table(book, &setup) {
            if styles {
                let sketch = sketch(STYLE_TILE);
                let wb = session.workbook();
                let picture = |name: &Option<String>| {
                    let def = name.as_deref().and_then(|n| book.resolve_table_style(n));
                    TableTile {
                        name: style_label(name.as_deref(), arabic).into(),
                        picture: sketch.draw(wb, def.as_ref()),
                    }
                };
                form.set_styles(tiles(target.styles.iter().map(picture).collect()));
            } else {
                let sketch = sketch(LAYOUT_TILE);
                let hue = usize::try_from(form.get_hue()).unwrap_or(3) % HUES.len();
                let names = if arabic {
                    ["خطوط", "هادئ", "بارز", "عناوين", "شبكة", "أعمدة"]
                } else {
                    ["Lines", "Soft", "Strong", "Titles", "Grid", "Columns"]
                };
                let mut pictures = Vec::new();
                for ((_, layout), name) in LAYOUTS.into_iter().zip(names) {
                    let style = Look { hue, layout }.style_name();
                    let now = TableSetup {
                        name: String::new(),
                        style: Some(style.clone()),
                        // The titles are what this one is for.
                        first_column: setup.first_column || name == names[3],
                        ..setup.clone()
                    };
                    if session.change_table(0, id, &now).is_err() {
                        return;
                    }
                    let wb = session.workbook();
                    pictures.push(TableTile {
                        name: name.into(),
                        picture: sketch.draw(wb, wb.resolve_table_style(&style).as_ref()),
                    });
                }
                form.set_layouts(tiles(pictures));
            }
        }
        if let Ok(wb) = self.with_table(target, &setup) {
            let view = Viewport {
                width: PREVIEW.0,
                height: PREVIEW.1,
                show_headers: false,
                selection: None,
                ..Viewport::default()
            };
            let layout = GridLayout::for_editor(&wb.sheets[0]);
            let dl = layout.build_display_list(&wb, &wb.sheets[0], &view, self.renderer.shaper());
            let theme = editor_theme(w.get_dark_theme(), w.get_page_shade());
            let pixmap = self.renderer.render(&dl, &theme, w.window().scale_factor());
            let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(pixmap.width(), pixmap.height());
            buffer.make_mut_bytes().copy_from_slice(pixmap.data());
            form.set_preview(Image::from_rgba8_premultiplied(buffer));
        }
    }

    /// A workbook with the first of the cells, as the table that the form describes.
    fn with_table(&self, target: &Target, setup: &TableSetup) -> Result<Workbook> {
        let sheet = self.current();
        let book = self.session.workbook();
        let range = target.range;
        let table = target.id.and_then(|id| sheet.table_by_id(id));
        let header = table.map_or(setup.header_row, |t| t.header_row);
        let totals = table.is_some_and(|t| t.total_row);
        let first = range.start_row + u32::from(header);
        let data = first..=range.end_row.saturating_sub(u32::from(totals));
        let mut rows: Vec<u32> = data
            .clone()
            .take(LOOK_AHEAD)
            .filter(|&row| !sheet.is_row_hidden(row))
            .take(PREVIEW_ROWS)
            .collect();
        if rows.is_empty() {
            rows.push(*data.start());
        }
        if header {
            rows.insert(0, range.start_row);
        }
        if totals {
            rows.push(range.end_row);
        }
        // Hidden columns stay, so that each one keeps its colour.
        let mut last = range.start_col;
        let mut seen = 0;
        for col in range.start_col..=range.end_col {
            seen += usize::from(!sheet.is_col_hidden(col));
            last = col;
            if seen == PREVIEW_COLS {
                break;
            }
        }
        let cols = range.start_col..=last;
        let width = |col: u32| {
            if sheet.is_col_hidden(col) {
                0.
            } else {
                sheet.col_width_px(col).clamp(48., 220.)
            }
        };
        let wide: f32 = cols.clone().map(width).sum();
        let shrink = (PREVIEW.0 / wide.max(1.)).min(1.);

        let mut wb = Workbook::new("", SourceFormat::Xlsx);
        wb.date_1904 = book.date_1904;
        wb.styles = book.styles.clone();
        wb.dxfs = book.dxfs.clone();
        wb.dxf_styles = book.dxf_styles.clone();
        wb.custom_table_styles = book.custom_table_styles.clone();
        wb.number_formats = book.number_formats.clone();
        wb.theme_colors = book.theme_colors.clone();
        wb.indexed_colors = book.indexed_colors.clone();
        let mut page = Sheet::new("Sheet1");
        page.right_to_left = sheet.right_to_left;
        page.show_gridlines = sheet.show_gridlines;
        for (at, col) in cols.clone().enumerate() {
            page.columns.insert(
                at as u32,
                ColumnSpec {
                    width_px: Some((width(col) * shrink).floor()),
                    hidden: sheet.is_col_hidden(col),
                    default_style_id: None,
                    ..Default::default()
                },
            );
        }
        for (r, &row) in rows.iter().enumerate() {
            for (c, col) in cols.clone().enumerate() {
                if let Some(cell) = sheet.get_cell(row, col) {
                    let mut cell = cell.clone();
                    cell.formula = None;
                    if table.is_none() && header && r == 0 && !cell.value.is_empty() {
                        // Whether it can be a header is said when the table is made.
                        let text = book.format_cell_value(&cell.value, cell.style_id);
                        let text = text.chars().take(100);
                        // A hidden character would be refused here, too.
                        let hidden =
                            |c: char| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}');
                        let text = text.map(|c| if hidden(c) { ' ' } else { c });
                        cell.value = CellValue::text(text.collect::<String>());
                    }
                    page.set_cell(r as u32, c as u32, cell);
                }
            }
        }
        let whole = MergedRange::clamped(0, 0, rows.len() as u32 - 1, last - range.start_col);
        if let Some(table) = table {
            let mut table = table.clone();
            table.columns.truncate(whole.end_col as usize + 1);
            table.range = whole;
            table.raw_part = None;
            table.sort_state_xml = None;
            table.autofilter = header.then(|| {
                TableAutoFilter::simple(MergedRange {
                    end_row: whole.end_row - u32::from(totals),
                    ..whole
                })
            });
            page.tables.push(table);
        }
        wb.sheets.push(page);
        let mut session = EditSession::from_workbook(wb);
        match table {
            Some(table) => session.change_table(
                0,
                table.id,
                &TableSetup {
                    name: String::new(),
                    ..setup.clone()
                },
            )?,
            None => {
                let setup = TableSetup {
                    name: String::new(),
                    ..setup.clone()
                };
                session.format_as_table(0, whole, &setup)?;
            }
        }
        let mut wb = session.workbook().clone();
        // A new total row counts all the rows, not only the ones here.
        let page = &mut wb.sheets[0];
        let shown = page.tables[0].clone();
        if shown.total_row && !totals {
            for (at, column) in shown.columns.iter().enumerate() {
                let at = at as u32;
                let own =
                    table.and_then(|t| t.columns.get(at as usize)?.totals_row_function.as_ref());
                let cut = at == whole.end_col && last < range.end_col && own.is_none();
                let Some(function) = &column.totals_row_function else {
                    continue;
                };
                if let Some(cell) = page.get_cell_mut(shown.range.end_row, at) {
                    cell.formula = None;
                    cell.value = if cut {
                        CellValue::Empty
                    } else {
                        total(sheet, data.clone(), range.start_col + at, function)
                    };
                }
            }
        }
        Ok(wb)
    }
}
