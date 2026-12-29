//! Pure-Rust `tiny-skia` + `nosos-text` rasterizer for `jadawel-core` display lists.
//!
//! Produces deterministic RGBA pixel buffers and PNGs for golden tests,
//! attachment thumbnails, and the virtualized Slint viewport.

mod borders;
mod charts;
mod fills;
pub use charts::{category_hints, CategoryHint};
mod metafile;
mod page;
mod pictures;
mod svg;
pub mod text_shaper;

pub use page::{Ink, Page};

use tiny_skia::{
    Color as SkiaColor, FillRule, FilterQuality, LineCap, LineJoin, Mask, Paint, PathBuilder,
    Pattern, Pixmap, Rect as SkiaRect, SpreadMode, Stroke, StrokeDash, Transform,
};
use tracing::trace;

use jadawel_core::chart_look::LegendPlace;
use jadawel_core::layout::{DisplayCommand, DisplayList, GridLayout, Rect, Viewport};
use jadawel_core::model::{ChartKind, ChartModel, Color, HorizontalAlign, VerticalAlign, Workbook};
use jadawel_core::picture::{InCell, Picture};
use jadawel_core::table_looks;
use jadawel_core::text::TextStyleSpec;
use jadawel_core::typing::Signs;

/// Register runtime font bytes before rendering when bundled fonts are disabled.
pub use nosos_text::{FontRegistry, Line};
pub use text_shaper::NososShaper;

pub use nosos_text::register_alexandria;

mod cell_ink;
mod rules;
use cell_ink::CellInk;
use page::Target;
pub use pictures::{prepare_picture, PictureLimits};
use pictures::{Pictures, Seen};

/// Light/dark color theme synchronized with Bareed's WCAG AA palette.
#[derive(Debug, Clone)]
pub struct RenderTheme {
    pub dark: bool,
    /// The language of what stands in the place of a picture, and not that of the workbook.
    pub arabic: bool,
    pub paper: Color,
    pub header_bg: Color,
    pub header_selected_bg: Color,
    pub header_border: Color,
    pub header_ink: Color,
    pub header_selected_ink: Color,
    pub gridline: Color,
    pub ink: Color,
    pub muted: Color,
    pub accent: Color,
    pub hyperlink: Color,
    pub selection_fill: Color,
    pub freeze_divider: Color,
    pub find_fill: Color,
    pub find_current_fill: Color,
    pub placeholder_bg: Color,
    pub placeholder_border: Color,
}

impl RenderTheme {
    pub fn light() -> Self {
        Self {
            dark: false,
            arabic: false,
            paper: Color::rgb(255, 255, 255),
            header_bg: Color::rgb(238, 236, 242),
            header_selected_bg: Color::rgb(221, 212, 255),
            header_border: Color::rgb(188, 182, 200),
            header_ink: Color::rgb(79, 75, 87),
            header_selected_ink: Color::rgb(34, 18, 122),
            gridline: Color::rgb(226, 223, 234),
            ink: Color::rgb(10, 9, 13),
            muted: Color::rgb(79, 75, 87),
            accent: Color::rgb(42, 0, 224),
            hyperlink: Color::rgb(42, 0, 224),
            selection_fill: Color::rgba(42, 0, 224, 34),
            freeze_divider: Color::rgb(124, 110, 201),
            find_fill: Color::rgba(255, 213, 79, 130),
            find_current_fill: Color::rgba(255, 160, 0, 195),
            placeholder_bg: Color::rgb(247, 246, 249),
            placeholder_border: Color::rgb(188, 182, 200),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            arabic: false,
            paper: Color::rgb(23, 22, 28),
            header_bg: Color::rgb(33, 31, 40),
            header_selected_bg: Color::rgb(64, 54, 106),
            header_border: Color::rgb(85, 80, 95),
            header_ink: Color::rgb(198, 192, 210),
            header_selected_ink: Color::rgb(235, 229, 255),
            gridline: Color::rgb(52, 48, 64),
            ink: Color::rgb(248, 246, 252),
            muted: Color::rgb(198, 192, 210),
            accent: Color::rgb(179, 162, 255),
            hyperlink: Color::rgb(179, 162, 255),
            selection_fill: Color::rgba(179, 162, 255, 44),
            freeze_divider: Color::rgb(149, 131, 232),
            find_fill: Color::rgba(255, 193, 7, 92),
            find_current_fill: Color::rgba(255, 120, 0, 100),
            placeholder_bg: Color::rgb(33, 31, 40),
            placeholder_border: Color::rgb(85, 80, 95),
        }
    }
}

/// What stands in the place of a picture that is not drawn.
fn image_label(name: &str, shows: Option<&str>, arabic: bool) -> String {
    let kind = if arabic { "صورة" } else { "Image" };
    match shows {
        Some(shows) if !shows.is_empty() => format!("[{kind}: {name}] — {shows}"),
        _ => format!("[{kind}: {name}]"),
    }
}

/// Why a picture above the [`PictureLimits`] has only a frame.
pub fn too_large_note(arabic: bool) -> &'static str {
    match arabic {
        true => "هذه الصورة أكبر من أن تُعرض هنا، وتبقى في الملف.",
        false => "This picture is too large to show here. It stays in the file.",
    }
}

/// Stateful rasterizer holding the `NososShaper` text engine.
pub struct Renderer {
    shaper: NososShaper,
    selection_outline: Option<Color>,
    pictures: Pictures,
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer {
    pub fn new() -> Self {
        Self {
            shaper: NososShaper::new(),
            selection_outline: None,
            pictures: Pictures::default(),
        }
    }

    /// Read pictures on another thread. Until one is there, its place is empty, and `wake`
    /// says that it can be drawn.
    pub fn with_later_pictures(mut self, wake: impl Fn() + Send + Sync + 'static) -> Self {
        self.pictures = Pictures::later(wake).with_limits(self.pictures.limits());
        self
    }

    /// Give pictures less memory than by default, for example in a browser. Those that need
    /// more are drawn as frames.
    pub fn with_picture_limits(mut self, limits: PictureLimits) -> Self {
        self.pictures = self.pictures.with_limits(limits);
        self
    }

    /// Give editor selections a distinct outline without changing chart colors.
    pub fn with_selection_outline(mut self, color: Color) -> Self {
        self.selection_outline = Some(color);
        self
    }

    pub fn shaper(&self) -> &NososShaper {
        &self.shaper
    }

    /// Rasterizes a [`DisplayList`] into a premultiplied RGBA8 [`Pixmap`].
    #[tracing::instrument(skip(self, dl, theme), fields(w = dl.viewport_width, h = dl.viewport_height, cmds = dl.commands.len(), scale))]
    pub fn render(&self, dl: &DisplayList, theme: &RenderTheme, scale: f32) -> Pixmap {
        let scale = scale.clamp(0.5, 3.0);
        let pw = ((dl.viewport_width * scale).ceil() as u32).clamp(1, 8192);
        let ph = ((dl.viewport_height * scale).ceil() as u32).clamp(1, 8192);

        let mut pixmap = Pixmap::new(pw, ph).expect("valid pixmap dimensions");
        pixmap.fill(to_skia(theme.paper));

        let full_clip = Rect::new(0.0, 0.0, dl.viewport_width, dl.viewport_height);
        let mut clip_stack: Vec<Rect> = vec![full_clip];
        let mut mask_cache: Option<(Rect, Mask)> = None;

        self.pictures.turn_page();
        // Tables in one of our own looks are dark on a dark page.
        let screen = |color: Color| {
            let dark = theme.dark.then(|| table_looks::on_dark(color)).flatten();
            dark.unwrap_or(color)
        };
        for cmd in &dl.commands {
            let cur_clip = *clip_stack.last().unwrap_or(&full_clip);
            match cmd {
                DisplayCommand::PushClip(r) => {
                    let inter = intersect_rect(cur_clip, *r);
                    clip_stack.push(inter);
                }
                DisplayCommand::PopClip => {
                    if clip_stack.len() > 1 {
                        clip_stack.pop();
                    }
                }
                DisplayCommand::CellFill { rect, fill } => fills::draw(
                    &mut Target::Pixels(&mut pixmap, None),
                    *rect,
                    cur_clip,
                    fill,
                    scale,
                ),
                DisplayCommand::FillRect { rect, color } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    // Cell borders snap to rounded device coordinates. Snap both
                    // ends of the fill to the same edges, including half-pixel
                    // RTL origins, so no fill survives outside its own border.
                    let x = (rect.x * scale).round();
                    let y = (rect.y * scale).round();
                    let right = (rect.right() * scale).round();
                    let bottom = (rect.bottom() * scale).round();
                    fill_rect(
                        &mut pixmap,
                        Rect::new(x, y, right - x, bottom - y),
                        screen(*color),
                        1.,
                        mask,
                    );
                }
                DisplayCommand::DrawBar {
                    rect,
                    color,
                    border,
                    pale_left,
                    background,
                } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    let fill = background.map(screen);
                    let bar = rules::Bar {
                        rect: *rect,
                        color: rules::bar_color(*color, theme, fill),
                        border: border.map(|color| rules::bar_color(color, theme, fill)),
                        pale_left: *pale_left,
                        behind: fill.unwrap_or(theme.paper),
                    };
                    rules::draw_bar(&mut pixmap, &bar, scale, mask);
                }
                DisplayCommand::DrawMark {
                    rect,
                    size,
                    on_right,
                    background,
                } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    let behind = background.map_or(theme.paper, screen);
                    rules::draw_mark(&mut pixmap, *rect, *size, *on_right, behind, scale, mask);
                }
                DisplayCommand::DrawIcon {
                    rect,
                    icon,
                    background,
                } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    let behind = background.map_or(theme.paper, screen);
                    let mut to = page::Target::Pixels(&mut pixmap, mask);
                    rules::draw_icon(&mut to, *icon, *rect, behind, scale);
                }
                DisplayCommand::DrawGridLine { x1, y1, x2, y2 } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    stroke_line(
                        &mut pixmap,
                        *x1,
                        *y1,
                        *x2,
                        *y2,
                        1.0,
                        theme.gridline,
                        false,
                        scale,
                        mask,
                    );
                }
                DisplayCommand::DrawShape { .. } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    Target::Pixels(&mut pixmap, mask).shape(cmd, scale);
                }
                DisplayCommand::SparkSegment {
                    from,
                    to,
                    width,
                    color,
                } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    Target::Pixels(&mut pixmap, mask).line(*from, *to, *width, *color, scale);
                }
                DisplayCommand::StrokeLine {
                    x1,
                    y1,
                    x2,
                    y2,
                    color,
                    style,
                    background,
                } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    // A dark line is lighter on dark paper, as dark text is.
                    let ink = cell_ink::CellInk {
                        theme,
                        fill: background.map(screen),
                        other_fill: false,
                        hyperlink: false,
                        by_rule: false,
                    }
                    .resolve(Some(screen(*color)), false);
                    let parts = theme.dark && table_looks::parts_cells(*color, *background);
                    let ink = if parts {
                        theme.paper
                    } else if theme.dark && table_looks::on_dark(*color).is_some() {
                        // The thin lines of one table look the same on every row of it.
                        screen(*color)
                    } else {
                        ink
                    };
                    let ends = [*x1, *y1, *x2, *y2];
                    borders::draw(&mut pixmap, ends, *style, ink, scale, mask);
                }
                DisplayCommand::StrokeRect {
                    rect,
                    width,
                    color,
                    dashed,
                } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    stroke_rect(&mut pixmap, *rect, *width, *color, *dashed, scale, mask);
                }
                DisplayCommand::DrawText {
                    rect,
                    clip_rect,
                    text,
                    runs,
                    style,
                    color,
                    h_align,
                    v_align,
                    wrap,
                    effects,
                    underline,
                    strikethrough,
                    rotation_deg,
                    is_hyperlink,
                    theme_text,
                    background,
                    other_fill,
                    by_rule,
                } => {
                    let ink = CellInk {
                        theme,
                        fill: background.map(screen),
                        other_fill: *other_fill,
                        hyperlink: *is_hyperlink,
                        by_rule: *by_rule,
                    };
                    let eff_color = ink.text(color.map(screen), *theme_text);
                    self.shaper.draw_cell_text(
                        |font| match font.color {
                            Some(c) => ink.text(Some(c), font.theme_text),
                            None => eff_color,
                        },
                        &mut Target::Pixels(&mut pixmap, None),
                        dl.on_paper,
                        *rect,
                        *clip_rect,
                        cur_clip,
                        text,
                        runs.as_deref(),
                        style,
                        eff_color,
                        *h_align,
                        *v_align,
                        *wrap,
                        effects,
                        *underline,
                        *strikethrough,
                        *rotation_deg,
                        scale,
                        Default::default(),
                    );
                }
                DisplayCommand::DrawHeaderCell {
                    rect,
                    label,
                    selected,
                    is_row_header,
                } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    let bg = if *selected {
                        theme.header_selected_bg
                    } else {
                        theme.header_bg
                    };
                    fill_rect(&mut pixmap, *rect, bg, scale, mask);
                    stroke_line(
                        &mut pixmap,
                        rect.x,
                        rect.bottom(),
                        rect.right(),
                        rect.bottom(),
                        1.0,
                        theme.header_border,
                        false,
                        scale,
                        mask,
                    );
                    let edge_x = if dl.right_to_left && *is_row_header {
                        rect.x
                    } else {
                        rect.right()
                    };
                    stroke_line(
                        &mut pixmap,
                        edge_x,
                        rect.y,
                        edge_x,
                        rect.bottom(),
                        1.0,
                        theme.header_border,
                        false,
                        scale,
                        mask,
                    );
                    let ink = if *selected {
                        theme.header_selected_ink
                    } else {
                        theme.header_ink
                    };
                    self.shaper.draw_text(
                        &mut pixmap,
                        *rect,
                        *rect,
                        cur_clip,
                        label,
                        None,
                        &TextStyleSpec {
                            font_family: "Carlito".to_string(),
                            font_size_pt: 9.5 * dl.zoom,
                            bold: *selected,
                            italic: false,
                            rtl: false,
                        },
                        ink,
                        HorizontalAlign::Center,
                        VerticalAlign::Center,
                        false,
                        false,
                        false,
                        0,
                        scale,
                    );
                }
                DisplayCommand::DrawCornerHeader { rect } => {
                    fill_rect(&mut pixmap, *rect, theme.header_bg, scale, None);
                    for mark in &dl.outline {
                        let r = mark.rect;
                        if mark.symbol.is_empty() {
                            fill_rect(&mut pixmap, r, theme.header_ink, scale, None);
                            continue;
                        }
                        fill_rect(&mut pixmap, r, theme.header_bg, scale, None);
                        stroke_rect(&mut pixmap, r, 1., theme.header_border, false, scale, None);
                        self.shaper.draw_text(
                            &mut pixmap,
                            r,
                            r,
                            full_clip,
                            &mark.symbol,
                            None,
                            &TextStyleSpec {
                                font_family: "Carlito".into(),
                                font_size_pt: 9. * dl.zoom,
                                bold: true,
                                italic: false,
                                rtl: false,
                            },
                            theme.header_ink,
                            HorizontalAlign::Center,
                            VerticalAlign::Center,
                            false,
                            false,
                            false,
                            0,
                            scale,
                        );
                    }
                    stroke_rect(
                        &mut pixmap,
                        *rect,
                        1.0,
                        theme.header_border,
                        false,
                        scale,
                        None,
                    );
                }
                DisplayCommand::DrawFreezeDivider { x1, y1, x2, y2 } => {
                    stroke_line(
                        &mut pixmap,
                        *x1,
                        *y1,
                        *x2,
                        *y2,
                        2.0,
                        theme.freeze_divider,
                        false,
                        scale,
                        None,
                    );
                }
                DisplayCommand::DrawFindHighlight { rect, is_current } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    let c = if *is_current {
                        theme.find_current_fill
                    } else {
                        theme.find_fill
                    };
                    fill_rect(&mut pixmap, *rect, c, scale, mask);
                }
                DisplayCommand::DrawSelectionFill { rect } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    fill_rect(&mut pixmap, *rect, theme.selection_fill, scale, mask);
                }
                DisplayCommand::DrawSelectionBorder { rect, is_active } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    if *is_active && self.selection_outline.is_some() && rect.w > 6. && rect.h > 6.
                    {
                        // Contrast against cells filled with the accent itself.
                        let inner = Rect::new(rect.x + 2., rect.y + 2., rect.w - 4., rect.h - 4.);
                        stroke_rect(&mut pixmap, inner, 1., theme.paper, false, scale, mask);
                    }
                    stroke_rect(
                        &mut pixmap,
                        *rect,
                        if *is_active { 2.0 } else { 1.0 },
                        self.selection_outline.unwrap_or(theme.accent),
                        false,
                        scale,
                        mask,
                    );
                }
                DisplayCommand::DrawImagePlaceholder {
                    rect,
                    name,
                    description,
                } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    self.draw_image_card(
                        &mut Target::Pixels(&mut pixmap, mask),
                        *rect,
                        cur_clip,
                        &image_label(name, description.as_deref(), theme.arabic),
                        theme,
                        dl.zoom,
                        scale,
                    );
                }
                DisplayCommand::DrawPicture {
                    rect,
                    picture,
                    in_cell,
                    name,
                    description,
                } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    let seen =
                        self.draw_picture(&mut pixmap, mask, *rect, *in_cell, picture, scale);
                    match seen {
                        Seen::Ready(_) => {}
                        Seen::Later if in_cell.is_some() => {}
                        Seen::Later => {
                            fill_rect(&mut pixmap, *rect, theme.placeholder_bg, scale, mask)
                        }
                        Seen::Never => {
                            let described = description.as_deref().filter(|d| !d.is_empty());
                            let note = self.pictures.is_too_large(picture);
                            let note = note.then(|| too_large_note(theme.arabic));
                            let shows: Vec<&str> = described.into_iter().chain(note).collect();
                            let shows = shows.join(" — ");
                            self.draw_image_card(
                                &mut Target::Pixels(&mut pixmap, mask),
                                *rect,
                                cur_clip,
                                &image_label(name, Some(&shows), theme.arabic),
                                theme,
                                dl.zoom,
                                scale,
                            )
                        }
                    }
                }
                DisplayCommand::DrawChartPlaceholder {
                    rect,
                    chart,
                    rtl,
                    number_format,
                    date_1904,
                    signs,
                    colors,
                } => {
                    let mask = clip_mask(cur_clip, full_clip, pw, ph, scale, &mut mask_cache);
                    self.draw_chart_card(
                        Target::Pixels(&mut pixmap, mask),
                        *rect,
                        cur_clip,
                        chart,
                        *rtl,
                        number_format.as_deref(),
                        *date_1904,
                        *signs,
                        colors,
                        theme,
                        dl.zoom,
                        scale,
                    );
                }
            }
        }

        self.pictures.end_page();
        trace!(pw, ph, "finished tiny-skia display list render");
        pixmap
    }

    /// Renders a [`DisplayList`] directly into PNG bytes.
    pub fn render_png(
        &self,
        dl: &DisplayList,
        theme: &RenderTheme,
        scale: f32,
    ) -> Result<Vec<u8>, String> {
        let pm = self.render(dl, theme, scale);
        pm.encode_png().map_err(|e| e.to_string())
    }

    /// Convenience helper: computes virtualized layout and renders a sheet to PNG bytes.
    pub fn render_sheet_png(
        &self,
        wb: &Workbook,
        sheet_idx: usize,
        vp: &Viewport,
        theme: &RenderTheme,
        scale: f32,
    ) -> Result<Vec<u8>, String> {
        let sheet = wb
            .sheets
            .get(sheet_idx)
            .ok_or_else(|| format!("sheet index {sheet_idx} out of range"))?;
        let layout = GridLayout::for_sheet(sheet);
        let dl = layout.build_display_list(wb, sheet, vp, &self.shaper);
        self.render_png(&dl, theme, scale)
    }

    /// Draw the picture in its box if it is there.
    fn draw_picture(
        &self,
        pixmap: &mut Pixmap,
        mask: Option<&Mask>,
        rect: Rect,
        in_cell: Option<InCell>,
        picture: &Picture,
        scale: f32,
    ) -> Seen {
        let whole = pictures::screen_rect(rect, picture);
        let seen = (self.pictures).get(picture, whole.map_or(1., |r| r.w.max(r.h)) * scale);
        let (Seen::Ready(levels), Some(mut whole)) = (&seen, whole) else {
            return seen;
        };
        let mut rect = rect;
        if let Some(in_cell) = in_cell {
            let size = (levels[0].width() as f32, levels[0].height() as f32);
            rect = in_cell.place(rect, size);
            whole = rect;
        }
        let pixels = pictures::enough(levels, whole.w * scale, whole.h * scale);
        // Below 0, the crop leaves room beside the picture.
        let (x, y) = (rect.x.max(whole.x), rect.y.max(whole.y));
        let right = rect.right().min(whole.right());
        let bottom = rect.bottom().min(whole.bottom());
        if let Some(path) = page::rectangle(Rect::new(x, y, right - x, bottom - y)) {
            let to_box = Transform::from_translate(whole.x, whole.y).pre_scale(
                whole.w / pixels.width() as f32,
                whole.h / pixels.height() as f32,
            );
            let paint = Paint {
                shader: Pattern::new(
                    pixels.as_ref(),
                    SpreadMode::Pad,
                    FilterQuality::Bilinear,
                    picture.opacity,
                    to_box,
                ),
                anti_alias: true,
                ..Paint::default()
            };
            let to_pixels = pictures::turned(rect, picture).post_scale(scale, scale);
            pixmap.fill_path(&path, &paint, FillRule::Winding, to_pixels, mask);
        }
        seen
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_image_card(
        &self,
        target: &mut Target<'_>,
        rect: Rect,
        clip: Rect,
        label: &str,
        theme: &RenderTheme,
        zoom: f32,
        scale: f32,
    ) {
        target.fill_rect(rect, theme.placeholder_bg, scale);
        target.stroke_rect(rect, 1.5, theme.placeholder_border, true, scale);
        self.shaper.draw_target(
            target,
            rect,
            rect,
            clip,
            label,
            None,
            &TextStyleSpec {
                font_family: "Carlito".into(),
                font_size_pt: 10.0 * zoom,
                bold: false,
                italic: true,
                rtl: jadawel_core::text::is_rtl_text(label),
            },
            theme.muted,
            HorizontalAlign::Center,
            VerticalAlign::Center,
            true,
            false,
            false,
            0,
            scale,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_chart_card(
        &self,
        mut target: Target<'_>,
        rect: Rect,
        clip: Rect,
        chart: &ChartModel,
        rtl: bool,
        number_format: Option<&str>,
        date_1904: bool,
        signs: Signs,
        colors: &[Option<Color>],
        theme: &RenderTheme,
        zoom: f32,
        scale: f32,
    ) {
        // Full plots need room for category labels and a numeric scale.
        let full_plot = !matches!(chart.kind, ChartKind::Column | ChartKind::Unknown)
            || chart.look.flat
            || chart.look.data_table
            || chart
                .series
                .iter()
                .any(|s| s.trend.is_some() || s.errors.is_some())
            || (chart.kind == ChartKind::Column
                && (rect.h >= 180. * zoom
                    || chart.series.len() > 1
                    || (chart.look.legend != LegendPlace::Auto && rect.h >= 120. * zoom)));
        if full_plot {
            self.plot(
                target,
                rect,
                clip,
                chart,
                rtl,
                number_format,
                date_1904,
                signs,
                colors,
                theme,
                zoom,
                scale,
            );
            return;
        }
        target.fill_rect(rect, theme.placeholder_bg, scale);
        target.stroke_rect(rect, 1.5, theme.accent, false, scale);
        let title = charts::title_of(chart).unwrap_or_default();
        let title_rect = Rect::new(
            rect.x + 8.0,
            rect.y + 6.0,
            (rect.w - 16.0).max(1.0),
            22.0 * zoom,
        );
        self.shaper.draw_target(
            &mut target,
            title_rect,
            title_rect,
            clip,
            title,
            None,
            &TextStyleSpec {
                font_family: "Carlito".into(),
                font_size_pt: 10.5 * zoom,
                bold: true,
                italic: false,
                rtl: jadawel_core::text::is_rtl_text(title),
            },
            theme.ink,
            HorizontalAlign::Center,
            VerticalAlign::Center,
            false,
            false,
            false,
            0,
            scale,
        );

        // Compact preview for small columns and less common imported kinds.
        let plot_y = rect.y + 32.0 * zoom;
        let plot_h = (rect.h - 44.0 * zoom).max(12.0);
        let plot_x = rect.x + 14.0;
        let plot_w = (rect.w - 28.0).max(12.0);

        if let Some(first_ser) = chart.series.first() {
            let vals = &first_ser.cached_values;
            if !vals.is_empty() && plot_h > 16.0 {
                let max_v = vals
                    .iter()
                    .copied()
                    .fold(0.0f64, |acc, v| acc.max(v.abs()))
                    .max(1e-6);
                let palette = [
                    theme.accent,
                    Color::rgb(68, 114, 196),
                    Color::rgb(237, 125, 49),
                    Color::rgb(112, 173, 71),
                ];
                let n = vals.len().min(12);
                let slot_w = plot_w / n as f32;
                for (i, &v) in vals.iter().take(n).enumerate() {
                    let frac = (v.abs() / max_v) as f32;
                    let bh = (frac * plot_h).max(2.0);
                    let bx = plot_x + i as f32 * slot_w + slot_w * 0.16;
                    let bw = (slot_w * 0.68).max(3.0);
                    let by = plot_y + (plot_h - bh);
                    let bar_color = palette[i % palette.len()];
                    target.fill_rect(Rect::new(bx, by, bw, bh), bar_color, scale);
                }
                return;
            }
        }

        let subtitle = format!("[{}]", chart.kind.label());
        let plot_rect = Rect::new(plot_x, plot_y, plot_w, plot_h);
        self.shaper.draw_target(
            &mut target,
            plot_rect,
            plot_rect,
            clip,
            &subtitle,
            None,
            &TextStyleSpec {
                font_family: "Carlito".into(),
                font_size_pt: 9.5 * zoom,
                bold: false,
                italic: true,
                rtl: false,
            },
            theme.muted,
            HorizontalAlign::Center,
            VerticalAlign::Center,
            false,
            false,
            false,
            0,
            scale,
        );
    }
}

fn to_skia(c: Color) -> SkiaColor {
    SkiaColor::from_rgba8(c.r, c.g, c.b, c.a)
}

fn intersect_rect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.right().min(b.right());
    let y1 = a.bottom().min(b.bottom());
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

fn clip_mask(
    cur: Rect,
    full: Rect,
    pw: u32,
    ph: u32,
    scale: f32,
    cache: &mut Option<(Rect, Mask)>,
) -> Option<&Mask> {
    if (cur.x - full.x).abs() < 0.5
        && (cur.y - full.y).abs() < 0.5
        && (cur.w - full.w).abs() < 0.5
        && (cur.h - full.h).abs() < 0.5
    {
        return None;
    }
    let needs_rebuild = match cache {
        Some((cached_r, _)) => *cached_r != cur,
        None => true,
    };
    if needs_rebuild {
        let mut m = Mask::new(pw, ph)?;
        if let Some(sr) = SkiaRect::from_xywh(
            (cur.x * scale).max(0.0),
            (cur.y * scale).max(0.0),
            (cur.w * scale).max(0.01),
            (cur.h * scale).max(0.01),
        ) {
            let path = PathBuilder::from_rect(sr);
            m.fill_path(&path, FillRule::Winding, false, Transform::identity());
        }
        *cache = Some((cur, m));
    }
    cache.as_ref().map(|(_, m)| m)
}

fn fill_rect(pixmap: &mut Pixmap, rect: Rect, color: Color, scale: f32, mask: Option<&Mask>) {
    let Some(sr) = SkiaRect::from_xywh(
        rect.x * scale,
        rect.y * scale,
        rect.w * scale,
        rect.h * scale,
    ) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(to_skia(color));
    paint.anti_alias = false;
    pixmap.fill_rect(sr, &paint, Transform::identity(), mask);
}

#[allow(clippy::too_many_arguments)]
fn stroke_line(
    pixmap: &mut Pixmap,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    width: f32,
    color: Color,
    dashed: bool,
    scale: f32,
    mask: Option<&Mask>,
) {
    let mut pb = PathBuilder::new();
    // Snap 1px strokes to half-pixel centers for razor-sharp gridlines.
    let snap = |v: f32| (v * scale).round() + 0.5;
    pb.move_to(snap(x1), snap(y1));
    pb.line_to(snap(x2), snap(y2));
    let Some(path) = pb.finish() else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(to_skia(color));
    paint.anti_alias = false;
    let mut stroke = Stroke {
        width: (width * scale).max(1.0),
        line_cap: LineCap::Square,
        line_join: LineJoin::Miter,
        ..Default::default()
    };
    if dashed {
        stroke.dash = StrokeDash::new(vec![4.0 * scale, 3.0 * scale], 0.0);
    }
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), mask);
}

fn stroke_rect(
    pixmap: &mut Pixmap,
    rect: Rect,
    width: f32,
    color: Color,
    dashed: bool,
    scale: f32,
    mask: Option<&Mask>,
) {
    let Some(sr) = SkiaRect::from_xywh(
        (rect.x * scale).round() + 0.5,
        (rect.y * scale).round() + 0.5,
        ((rect.w * scale).round() - 1.0).max(1.0),
        ((rect.h * scale).round() - 1.0).max(1.0),
    ) else {
        return;
    };
    let path = PathBuilder::from_rect(sr);
    let mut paint = Paint::default();
    paint.set_color(to_skia(color));
    paint.anti_alias = false;
    let mut stroke = Stroke {
        width: (width * scale).max(1.0),
        line_cap: LineCap::Square,
        line_join: LineJoin::Miter,
        ..Default::default()
    };
    if dashed {
        stroke.dash = StrokeDash::new(vec![4.0 * scale, 3.0 * scale], 0.0);
    }
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), mask);
}
