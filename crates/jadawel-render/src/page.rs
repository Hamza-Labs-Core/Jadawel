// SPDX-License-Identifier: MPL-2.0
//! Drawing for paper: the sheet as shapes and text instead of pixels. Cells,
//! text and charts go through the same code as on screen.
use super::*;
use jadawel_core::layout::DisplayCommand as Command;
use std::collections::HashMap;
use std::sync::Arc;
use tiny_skia::Path;

/// A page that takes shapes and text, such as one of a PDF. Lengths are in the
/// units of the display list, from the top left corner.
pub trait Page {
    fn fill(&mut self, path: &Path, color: Color);
    /// `round` line ends and corners, or square ones.
    fn stroke(&mut self, path: &Path, color: Color, width: f32, round: bool, dashed: bool);
    /// Fills with colours that change from `top` to `bottom`.
    fn fade(&mut self, path: &Path, top: f32, bottom: f32, stops: &[(f32, Color)]);
    /// A line of `text` with its baseline starting at `x`, `y`. The page goes
    /// `across` from one side to the other: what is beyond is on another one.
    fn text(
        &mut self,
        text: &str,
        line: &nosos_text::Line,
        x: f32,
        y: f32,
        across: (f32, f32),
        ink: Ink<'_>,
    );
    /// Shows only what lies in this rectangle until `pop`.
    fn push_clip(&mut self, rect: Rect);
    fn push_transform(&mut self, transform: Transform);
    /// Draws what follows as one layer that is not opaque until `pop`.
    fn push_opacity(&mut self, opacity: f32);
    /// Draws a PNG, JPEG, GIF, BMP or WebP file over this rectangle, if it can be read.
    fn picture(&mut self, file: &Arc<[u8]>, rect: Rect) -> bool;
    /// The same for pixels: rows of red, green, blue and opacity, premultiplied.
    fn pixels(&mut self, data: &Arc<[u8]>, size: (u32, u32), rect: Rect) -> bool;
    /// How many pixels are sharp enough for one unit.
    fn sharpness(&self) -> f32;
    /// Something cannot be drawn. A frame is in its place.
    fn missing(&mut self);
    /// Nobody waits for the page any more.
    fn is_stopped(&self) -> bool;
    fn pop(&mut self);
}

/// The colour of a glyph.
pub type Ink<'a> = &'a dyn Fn(&nosos_text::Glyph) -> Color;

/// Where charts and text are drawn.
pub(crate) enum Target<'a> {
    Pixels(&'a mut Pixmap, Option<&'a Mask>),
    /// Drawn at a scale of 1.
    Page(&'a mut dyn Page),
}

impl Target<'_> {
    pub(crate) fn shape(&mut self, command: &Command, scale: f32) {
        use jadawel_core::shapes::Kind;
        use tiny_skia::PathBuilder;
        let Command::DrawShape {
            rect,
            kind,
            fill,
            stroke,
            width,
            flip,
            ends,
        } = *command
        else {
            return;
        };
        let point = |x: f32, y: f32| {
            (
                rect.x + rect.w * if flip.0 { 1. - x } else { x },
                rect.y + rect.h * if flip.1 { 1. - y } else { y },
            )
        };
        if kind == Kind::Line {
            let Some(ink) = stroke else { return };
            let (a, b) = (point(0., 0.), point(1., 1.));
            self.line(a, b, width, ink, scale);
            for (show, tip, base) in [(ends.0, a, b), (ends.1, b, a)] {
                if !show {
                    continue;
                }
                let (dx, dy) = (base.0 - tip.0, base.1 - tip.1);
                let length = dx.hypot(dy).max(1.);
                let factor = (width * 5.).max(8.).min(length) / length;
                let (x, y) = (dx * factor, dy * factor);
                let mut path = PathBuilder::new();
                path.move_to(tip.0, tip.1);
                path.line_to(tip.0 + x - y * 0.45, tip.1 + y + x * 0.45);
                path.line_to(tip.0 + x + y * 0.45, tip.1 + y - x * 0.45);
                path.close();
                if let Some(path) = path.finish() {
                    self.fill_path(&path, ink, scale)
                }
            }
            return;
        }
        let path = if kind == Kind::Ellipse {
            tiny_skia::Rect::from_xywh(rect.x, rect.y, rect.w, rect.h)
                .and_then(PathBuilder::from_oval)
        } else {
            let points: &[(f32, f32)] = match kind {
                Kind::Arrow => &[
                    (0., 0.25),
                    (0.6, 0.25),
                    (0.6, 0.),
                    (1., 0.5),
                    (0.6, 1.),
                    (0.6, 0.75),
                    (0., 0.75),
                ],
                Kind::Triangle => &[(0.5, 0.), (1., 1.), (0., 1.)],
                Kind::Diamond => &[(0.5, 0.), (1., 0.5), (0.5, 1.), (0., 0.5)],
                _ => &[(0., 0.), (1., 0.), (1., 1.), (0., 1.)],
            };
            let mut builder = PathBuilder::new();
            for (i, &(x, y)) in points.iter().enumerate() {
                let (x, y) = point(x, y);
                if i == 0 {
                    builder.move_to(x, y)
                } else {
                    builder.line_to(x, y)
                }
            }
            builder.close();
            builder.finish()
        };
        if let Some(path) = path {
            if let Some(c) = fill {
                self.fill_path(&path, c, scale)
            }
            if let Some(c) = stroke {
                self.stroke_path(&path, c, width, scale)
            }
        }
    }

    pub fn fill_rect(&mut self, rect: Rect, color: Color, scale: f32) {
        match self {
            Self::Pixels(pixmap, mask) => fill_rect(pixmap, rect, color, scale, *mask),
            Self::Page(page) => {
                if let Some(path) = rectangle(rect) {
                    page.fill(&path, color)
                }
            }
        }
    }

    pub fn stroke_rect(&mut self, rect: Rect, width: f32, color: Color, dashed: bool, scale: f32) {
        match self {
            Self::Pixels(pixmap, mask) => {
                stroke_rect(pixmap, rect, width, color, dashed, scale, *mask)
            }
            Self::Page(page) => {
                let inside = Rect::new(rect.x + 0.5, rect.y + 0.5, rect.w - 1., rect.h - 1.);
                if let Some(path) = rectangle(inside) {
                    page.stroke(&path, color, width, false, dashed)
                }
            }
        }
    }

    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, color: Color, scale: f32) {
        match self {
            Self::Pixels(pixmap, mask) => stroke_line(
                pixmap, a.0, a.1, b.0, b.1, width, color, false, scale, *mask,
            ),
            Self::Page(page) => page_line(*page, a, b, width, color),
        }
    }

    pub fn fill_path(&mut self, path: &Path, color: Color, scale: f32) {
        match self {
            Self::Pixels(pixmap, mask) => {
                let mut paint = Paint::default();
                paint.set_color(to_skia(color));
                let to_pixels = Transform::from_scale(scale, scale);
                pixmap.fill_path(path, &paint, FillRule::Winding, to_pixels, *mask);
            }
            Self::Page(page) => page.fill(path, color),
        }
    }

    /// A shape in a space of its own, moved to its place in pixels.
    pub fn fill_placed(&mut self, path: &Path, color: Color, to_place: Transform) {
        match self {
            Self::Pixels(pixmap, mask) => {
                let mut paint = Paint::default();
                paint.set_color(to_skia(color));
                paint.anti_alias = true;
                pixmap.fill_path(path, &paint, FillRule::Winding, to_place, *mask);
            }
            Self::Page(page) => {
                if let Some(path) = path.clone().transform(to_place) {
                    page.fill(&path, color)
                }
            }
        }
    }

    /// A line in a space of its own, which is only moved and scaled.
    pub fn stroke_placed(&mut self, path: &Path, color: Color, width: f32, to_place: Transform) {
        match self {
            Self::Pixels(pixmap, mask) => {
                let mut paint = Paint::default();
                paint.set_color(to_skia(color));
                paint.anti_alias = true;
                let stroke = Stroke {
                    width,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                };
                pixmap.stroke_path(path, &paint, &stroke, to_place, *mask);
            }
            Self::Page(page) => {
                if let Some(path) = path.clone().transform(to_place) {
                    page.stroke(&path, color, width * to_place.sx, true, false)
                }
            }
        }
    }

    pub fn stroke_path(&mut self, path: &Path, color: Color, width: f32, scale: f32) {
        match self {
            Self::Pixels(pixmap, mask) => {
                let mut paint = Paint::default();
                paint.set_color(to_skia(color));
                let stroke = Stroke {
                    width,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                };
                let to_pixels = Transform::from_scale(scale, scale);
                pixmap.stroke_path(path, &paint, &stroke, to_pixels, *mask);
            }
            Self::Page(page) => page.stroke(path, color, width, true, false),
        }
    }
}

pub(crate) fn rectangle(r: Rect) -> Option<Path> {
    SkiaRect::from_xywh(r.x, r.y, r.w, r.h).map(PathBuilder::from_rect)
}

fn page_line(page: &mut dyn Page, a: (f32, f32), b: (f32, f32), width: f32, color: Color) {
    let mut path = PathBuilder::new();
    path.move_to(a.0, a.1);
    path.line_to(b.0, b.1);
    if let Some(path) = path.finish() {
        page.stroke(&path, color, width, false, false)
    }
}

/// The part of an upright or level line on a page of this size. A line on the
/// edge of the page belongs to it.
fn on_page(size: (f32, f32), a: (f32, f32), b: (f32, f32)) -> Option<((f32, f32), (f32, f32))> {
    const NEAR: f32 = 0.01;
    let on = |v: f32, end: f32| v >= -NEAR && v <= end + NEAR;
    let (x, y) = (|v: f32| v.clamp(0., size.0), |v: f32| v.clamp(0., size.1));
    let cut = ((x(a.0), y(a.1)), (x(b.0), y(b.1)));
    let level = a.1 == b.1;
    let there = if level {
        on(a.1, size.1)
    } else {
        on(a.0, size.0)
    };
    let long = (cut.0 .0 - cut.1 .0).abs() + (cut.0 .1 - cut.1 .1).abs() > NEAR;
    (there && long).then_some(cut)
}

/// Joins the cells of one colour, so that no hairline shows between them.
fn joined(fills: impl Iterator<Item = (Rect, Color)>) -> Vec<(Rect, Color)> {
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
    let mut rows: Vec<(Rect, Color)> = Vec::new();
    for (rect, color) in fills {
        if let Some((last, of)) = rows.last_mut() {
            if *of == color && near(last.y, rect.y) && near(last.h, rect.h) {
                // A sheet from right to left goes the other way.
                if near(last.right(), rect.x) || near(rect.right(), last.x) {
                    last.x = last.x.min(rect.x);
                    last.w += rect.w;
                    continue;
                }
            }
        }
        rows.push((rect, color));
    }
    let mut out: Vec<(Rect, Color)> = Vec::new();
    let mut above = HashMap::new();
    for (rect, color) in rows {
        let hundredths = |v: f32| (v * 100.).round() as i64;
        let key = (
            hundredths(rect.x),
            hundredths(rect.w),
            [color.r, color.g, color.b, color.a],
        );
        if let Some(&i) = above.get(&key) {
            let (last, _): &mut (Rect, Color) = &mut out[i];
            if near(last.bottom(), rect.y) {
                last.h += rect.h;
                continue;
            }
        }
        above.insert(key, out.len());
        out.push((rect, color));
    }
    out
}

impl Renderer {
    /// Draw an embedded margin picture in paper coordinates.
    pub fn draw_margin_picture(&self, page: &mut dyn Page, rect: Rect, picture: &Picture) -> bool {
        self.page_picture(page, rect, None, picture)
    }

    /// A picture on paper, with all that its file has. Returns whether it is there.
    fn page_picture(
        &self,
        page: &mut dyn Page,
        rect: Rect,
        in_cell: Option<InCell>,
        picture: &Picture,
    ) -> bool {
        let Some(whole) = pictures::whole(rect, picture.crop) else {
            return true;
        };
        // A drawing becomes pixels, at a size that is good enough for its place.
        let drawn = match pictures::is_drawing(picture) {
            true => {
                let edge = whole.w.max(whole.h) * page.sharpness();
                let stop = || page.is_stopped();
                match self.pictures.on_paper(picture, edge, &stop) {
                    Some(drawn) => Some(drawn),
                    None => return false,
                }
            }
            false => None,
        };
        let (rect, whole) = match in_cell {
            Some(in_cell) => {
                let size = match &drawn {
                    Some((_, (w, h))) => Some((*w as f32, *h as f32)),
                    None => pictures::size(picture),
                };
                let Some(size) = size else {
                    return false;
                };
                let place = in_cell.place(rect, size);
                (place, place)
            }
            None => (rect, whole),
        };
        page.push_transform(pictures::turned(rect, picture));
        page.push_clip(rect);
        page.push_opacity(picture.opacity);
        let is_there = match drawn {
            Some((pixels, size)) => page.pixels(&pixels, size, whole),
            None => page.picture(&picture.bytes, whole),
        };
        for _ in 0..3 {
            page.pop();
        }
        is_there
    }

    /// Draws a display list made without headings, selection and frozen panes,
    /// at a zoom of 1. Lines come over all fills, and text over the lines.
    pub fn draw(&self, dl: &DisplayList, theme: &RenderTheme, page: &mut dyn Page) {
        let size = (dl.viewport_width, dl.viewport_height);
        let full = Rect::new(0., 0., size.0, size.1);
        for command in &dl.commands {
            if let Command::DrawGridLine { x1, y1, x2, y2 } = command {
                if let Some((a, b)) = on_page(size, (*x1, *y1), (*x2, *y2)) {
                    page_line(page, a, b, 0.5, theme.gridline);
                }
            }
        }
        let fills = dl.commands.iter().filter_map(|command| match command {
            Command::FillRect { rect, color } => {
                let rect = intersect_rect(full, *rect);
                (rect.w > 0. && rect.h > 0. && color.a > 0).then_some((rect, *color))
            }
            _ => None,
        });
        for (rect, color) in joined(fills) {
            Target::Page(page).fill_rect(rect, color, 1.);
        }
        for command in &dl.commands {
            match command {
                Command::CellFill { rect, fill } => {
                    fills::draw(&mut Target::Page(page), *rect, full, fill, 1.)
                }
                Command::DrawShape { .. } => Target::Page(page).shape(command, 1.),
                Command::SparkSegment {
                    from,
                    to,
                    width,
                    color,
                } => Target::Page(page).line(*from, *to, *width, *color, 1.),
                Command::StrokeLine {
                    x1,
                    y1,
                    x2,
                    y2,
                    color,
                    style,
                    background,
                } => {
                    let ink = cell_ink::CellInk {
                        theme,
                        fill: *background,
                        other_fill: false,
                        hyperlink: false,
                        by_rule: false,
                    }
                    .resolve(Some(*color), false);
                    let cut = on_page(size, (*x1, *y1), (*x2, *y2));
                    let path =
                        cut.and_then(|(a, b)| borders::shape([a.0, a.1, b.0, b.1], *style, size));
                    if let Some(path) = path {
                        page.fill(&path, ink);
                    }
                }
                Command::StrokeRect {
                    rect,
                    width,
                    color,
                    dashed,
                } => Target::Page(page).stroke_rect(*rect, *width, *color, *dashed, 1.),
                Command::DrawBar {
                    rect,
                    color,
                    border,
                    pale_left,
                    background,
                } => {
                    let bar = rules::Bar {
                        rect: *rect,
                        color: rules::bar_color(*color, theme, *background),
                        border: border.map(|c| rules::bar_color(c, theme, *background)),
                        pale_left: *pale_left,
                        behind: background.unwrap_or(theme.paper),
                    };
                    page.push_clip(full);
                    rules::page_bar(page, &bar);
                    page.pop();
                }
                Command::DrawIcon {
                    rect,
                    icon,
                    background,
                } => {
                    let behind = background.unwrap_or(theme.paper);
                    page.push_clip(full);
                    rules::draw_icon(&mut Target::Page(page), *icon, *rect, behind, 1.);
                    page.pop();
                }
                Command::DrawMark {
                    rect,
                    size,
                    on_right,
                    background,
                } => {
                    let behind = background.unwrap_or(theme.paper);
                    page.push_clip(full);
                    rules::page_mark(page, *rect, *size, *on_right, behind);
                    page.pop();
                }
                Command::DrawText { .. } => self.cell_text(command, theme, full, page),
                Command::DrawImagePlaceholder {
                    rect,
                    name,
                    description,
                } => {
                    page.push_clip(full);
                    let mut to = Target::Page(page);
                    self.draw_image_card(
                        &mut to,
                        *rect,
                        full,
                        &crate::image_label(name, description.as_deref(), theme.arabic),
                        theme,
                        dl.zoom,
                        1.,
                    );
                    page.pop();
                }
                Command::DrawPicture {
                    rect,
                    picture,
                    in_cell,
                    name,
                    description,
                } => {
                    page.push_clip(full);
                    if !self.page_picture(page, *rect, *in_cell, picture) {
                        page.missing();
                        self.draw_image_card(
                            &mut Target::Page(page),
                            *rect,
                            full,
                            &crate::image_label(name, description.as_deref(), theme.arabic),
                            theme,
                            dl.zoom,
                            1.,
                        );
                    }
                    page.pop();
                }
                Command::DrawChartPlaceholder {
                    rect,
                    chart,
                    rtl,
                    number_format,
                    date_1904,
                    signs,
                    colors,
                } => {
                    page.push_clip(full);
                    self.draw_chart_card(
                        Target::Page(page),
                        *rect,
                        full,
                        chart,
                        *rtl,
                        number_format.as_deref(),
                        *date_1904,
                        *signs,
                        colors,
                        theme,
                        dl.zoom,
                        1.,
                    );
                    page.pop();
                }
                _ => {}
            }
        }
    }

    fn cell_text(&self, command: &Command, theme: &RenderTheme, full: Rect, page: &mut dyn Page) {
        let Command::DrawText {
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
        } = command
        else {
            return;
        };
        let ink = CellInk {
            theme,
            fill: *background,
            other_fill: *other_fill,
            hyperlink: *is_hyperlink,
            by_rule: *by_rule,
        };
        let main = ink.text(*color, *theme_text);
        self.shaper.draw_cell_text(
            |font| match font.color {
                Some(c) => ink.text(Some(c), font.theme_text),
                None => main,
            },
            &mut Target::Page(page),
            true,
            *rect,
            *clip_rect,
            full,
            text,
            runs.as_deref(),
            style,
            main,
            *h_align,
            *v_align,
            *wrap,
            effects,
            *underline,
            *strikethrough,
            *rotation_deg,
            1.,
            Default::default(),
        );
    }

    /// Draws a header or footer in points. The section anchors are physical
    /// paper edges, independent of the direction used to shape the text.
    pub fn draw_margin_text(
        &self,
        sections: &[Vec<jadawel_core::model::RichTextRun>; 3],
        bounds: [Rect; 3],
        footer: bool,
        rtl: bool,
        page: &mut dyn Page,
    ) {
        // The shaper takes 96 dpi units and adds cell padding. Undo that
        // padding for the layout, keeping the actual margin as the clip.
        let scale = 72. / 96.;
        let align = [
            HorizontalAlign::Left,
            HorizontalAlign::Center,
            HorizontalAlign::Right,
        ];
        page.push_transform(tiny_skia::Transform::from_scale(scale, scale));
        for ((runs, horizontal), bounds) in sections.iter().zip(align).zip(bounds) {
            let Some(first) = runs.first() else { continue };
            if bounds.w <= 0. || bounds.h <= 0. {
                continue;
            }
            let clip = Rect::new(
                bounds.x / scale,
                bounds.y / scale,
                bounds.w / scale,
                bounds.h / scale,
            );
            let rect = Rect::new(clip.x - 5., clip.y - 2., clip.w + 10., clip.h + 4.);
            let style = TextStyleSpec {
                rtl: rtl
                    || runs
                        .iter()
                        .any(|r| jadawel_core::text::is_rtl_text(&r.text)),
                font_size_pt: first.font.as_ref().map_or(11., |f| f.size_pt),
                ..Default::default()
            };
            self.shaper.draw_target(
                &mut Target::Page(page),
                rect,
                clip,
                clip,
                &first.text,
                Some(runs),
                &style,
                Color::rgb(0, 0, 0),
                horizontal,
                if footer {
                    VerticalAlign::Bottom
                } else {
                    VerticalAlign::Top
                },
                false,
                false,
                false,
                0,
                1.,
            );
        }
        page.pop();
    }

    /// Writes one line of text in the middle of `rect`, such as a heading.
    pub fn draw_label(
        &self,
        text: &str,
        rect: Rect,
        size_pt: f32,
        ink: Color,
        page: &mut dyn Page,
    ) {
        self.shaper.draw_target(
            &mut Target::Page(page),
            rect,
            rect,
            rect,
            text,
            None,
            &TextStyleSpec {
                font_family: "Carlito".into(),
                font_size_pt: size_pt,
                bold: false,
                italic: false,
                rtl: jadawel_core::text::is_rtl_text(text),
            },
            ink,
            HorizontalAlign::Center,
            VerticalAlign::Center,
            false,
            false,
            false,
            0,
            1.,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_of_one_colour_become_one_shape() {
        let (a, b) = (Color::rgb(1, 2, 3), Color::rgb(9, 9, 9));
        let cell = |x: f32, y: f32| Rect::new(x, y, 10., 5.);
        // Two rows of a sheet from right to left, and one other cell.
        let fills = [
            (cell(10., 0.), a),
            (cell(0., 0.), a),
            (cell(10., 5.), a),
            (cell(0., 5.), a),
            (cell(0., 10.), b),
        ];
        assert_eq!(
            joined(fills.into_iter()),
            [(Rect::new(0., 0., 20., 10.), a), (cell(0., 10.), b)]
        );
    }

    #[test]
    fn borders_keep_their_pattern_and_width() {
        use jadawel_core::model::BorderLineStyle as Style;
        let bounds = |style| {
            let path = borders::shape([10., 20., 50., 20.], style, (100., 100.)).unwrap();
            let r = path.bounds();
            (path.verbs().len() / 5, r.top(), r.height())
        };
        assert_eq!(bounds(Style::Thin), (1, 20., 1.));
        assert_eq!(bounds(Style::Medium), (1, 19., 2.));
        assert_eq!(bounds(Style::Thick), (1, 19., 3.));
        assert_eq!(bounds(Style::Double), (2, 19., 3.));
        // From 8 to 48 in steps of 8, and the start of the dash at 48.
        assert_eq!(bounds(Style::Dashed), (6, 20., 1.));
        // What is off the page has no shapes.
        let far = borders::shape([0., 5., 1e6, 5.], Style::Dotted, (40., 40.)).unwrap();
        assert_eq!(far.verbs().len() / 5, 10);
    }

    #[test]
    fn lines_end_at_the_page() {
        let size = (100., 50.);
        let cut = |a, b| on_page(size, a, b);
        assert_eq!(cut((-5., 50.), (120., 50.)), Some(((0., 50.), (100., 50.))));
        assert_eq!(cut((0., 51.), (100., 51.)), None);
        assert_eq!(
            cut((100., 40.), (100., 60.)),
            Some(((100., 40.), (100., 50.)))
        );
        assert_eq!(cut((40., 50.), (40., 60.)), None);
    }
}
