// SPDX-License-Identifier: MPL-2.0
//! EMF and WMF: drawings that are stored as the calls that Windows drew them with. What is
//! not known for sure is not guessed. Such a file keeps its frame.
use std::io::Cursor;
use std::sync::Arc;

use image::codecs::bmp::BmpDecoder;
use image::DynamicImage;
use jadawel_core::layout::Rect;
use jadawel_core::model::{Color, HorizontalAlign, VerticalAlign};
use jadawel_core::text::{is_rtl_text, TextMeasurer, TextStyleSpec};
use tiny_skia::{
    BlendMode, FillRule, FilterQuality, LineCap, LineJoin, Mask, Paint, Path, PathBuilder, Pattern,
    Pixmap, PixmapPaint, Point, Rect as Area, SpreadMode, Stroke, StrokeDash, Transform,
};

use crate::page::Target;
use crate::text_shaper::NososShaper;

const MAX_RECORDS: usize = 200_000;
const MAX_OBJECTS: usize = 65_536;
const MAX_SAVED: usize = 64;
/// So many pixels may be touched. A small file could fill the picture again and again.
const MAX_WORK: u64 = if cfg!(test) { 20_000_000 } else { 600_000_000 };
const MAX_IMAGE: u64 = 16_000_000;
const MAX_TEXT: usize = 4_096;
/// The parts of a font size above and under the line, about as Windows has them.
const ABOVE: f32 = 0.92;
const UNDER: f32 = 0.25;

const EMF_MARK: &[u8] = b" EMF";
const PLACEABLE: u32 = 0x9ac6_cdd7;
const COPY: u32 = 0x00cc_0020;

/// Numbers from a part of the file. `None` when it is too short.
#[derive(Clone, Copy)]
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn part(self, at: usize, len: usize) -> Option<&'a [u8]> {
        self.0.get(at..at.checked_add(len)?)
    }
    fn array<const N: usize>(self, at: usize) -> Option<[u8; N]> {
        self.part(at, N)?.try_into().ok()
    }
    fn u16(self, at: usize) -> Option<u16> {
        self.array(at).map(u16::from_le_bytes)
    }
    fn u32(self, at: usize) -> Option<u32> {
        self.array(at).map(u32::from_le_bytes)
    }
    fn size(self, at: usize) -> Option<usize> {
        self.u32(at)?.try_into().ok()
    }
    /// A length or a place.
    fn short(self, at: usize) -> Option<f32> {
        self.array(at).map(|n| f32::from(i16::from_le_bytes(n)))
    }
    fn long(self, at: usize) -> Option<f32> {
        self.array(at).map(|n| i32::from_le_bytes(n) as f32)
    }
    fn real(self, at: usize) -> Option<f32> {
        let number = self.array(at).map(f32::from_le_bytes)?;
        number.is_finite().then_some(number)
    }
    fn color(self, at: usize, palette: &[Color]) -> Option<Color> {
        let [r, g, b, kind] = self.array(at)?;
        match kind {
            0 | 2 => Some(Color::rgb(r, g, b)),
            1 if b == 0 => palette
                .get(usize::from(u16::from_le_bytes([r, g])))
                .copied(),
            _ => None,
        }
    }
    fn palette(self, at: usize) -> Option<Object> {
        if self.u16(at)? != 0x300 {
            return None;
        }
        let count = usize::from(self.u16(at + 2)?);
        let entries = self.part(at + 4, count * 4)?.as_chunks::<4>().0;
        let colors = entries
            .iter()
            .map(|&[r, g, b, flags]| {
                // PC_EXPLICIT names a physical device entry, unavailable here.
                (flags & 2 == 0).then(|| Color::rgb(r, g, b))
            })
            .collect::<Option<Vec<_>>>()?;
        tracing::trace!(count, "read logical palette");
        Some(Object::Palette(colors.into()))
    }
    fn long_points(self, at: usize, count: usize) -> Option<Vec<Point>> {
        self.part(at, count.checked_mul(8)?)?;
        let point = |i: usize| {
            let at = at + i * 8;
            Some(Point::from_xy(self.long(at)?, self.long(at + 4)?))
        };
        (0..count).map(point).collect()
    }
    fn short_points(self, at: usize, count: usize) -> Option<Vec<Point>> {
        self.part(at, count.checked_mul(4)?)?;
        let point = |i: usize| {
            let at = at + i * 4;
            Some(Point::from_xy(self.short(at)?, self.short(at + 2)?))
        };
        (0..count).map(point).collect()
    }
    /// Left, top, right and bottom.
    fn long_box(self, at: usize) -> Option<[f32; 4]> {
        Some([
            self.long(at)?,
            self.long(at + 4)?,
            self.long(at + 8)?,
            self.long(at + 12)?,
        ])
    }
    /// The same from the older format, which has it the other way round.
    fn short_box(self, at: usize) -> Option<[f32; 4]> {
        Some([
            self.short(at + 6)?,
            self.short(at + 4)?,
            self.short(at + 2)?,
            self.short(at)?,
        ])
    }
}

#[derive(Clone)]
struct Pen {
    color: Option<Color>,
    width: f32,
    /// Lengths of lines and gaps, as many times the width.
    dash: Vec<f32>,
    cap: LineCap,
    join: LineJoin,
}

impl Pen {
    fn solid(color: Color) -> Self {
        Self {
            color: Some(color),
            width: 0.,
            dash: Vec::new(),
            cap: LineCap::Round,
            join: LineJoin::Round,
        }
    }

    /// `None` for a kind that is not drawn here.
    fn read(style: u32, width: f32, color: Color) -> Option<Self> {
        let dash = match style & 0xf {
            0 | 5 | 6 => Vec::new(),
            1 => vec![3., 1.],
            2 => vec![1., 1.],
            3 => vec![3., 1., 1., 1.],
            4 => vec![3., 1., 1., 1., 1., 1.],
            _ => return None,
        };
        Some(Self {
            color: (style & 0xf != 5).then_some(color),
            width: width.abs(),
            dash,
            cap: match style & 0xf00 {
                0x100 => LineCap::Square,
                0x200 => LineCap::Butt,
                _ => LineCap::Round,
            },
            join: match style & 0xf000 {
                0x1000 => LineJoin::Bevel,
                0x2000 => LineJoin::Miter,
                _ => LineJoin::Round,
            },
        })
    }
}

#[derive(Clone, Copy)]
enum Brush {
    None,
    Solid(Color),
    /// Lines or a picture, which are not drawn here.
    Other,
}

impl Brush {
    fn read(style: u32, color: Color) -> Self {
        match style {
            0 => Self::Solid(color),
            1 => Self::None,
            _ => Self::Other,
        }
    }
}

#[derive(Clone)]
struct Font {
    height: f32,
    /// In tenths of a degree, against the clock.
    turn: f32,
    bold: bool,
    italic: bool,
    underline: bool,
    strikeout: bool,
    charset: u8,
    family: String,
}

impl Default for Font {
    fn default() -> Self {
        Self {
            height: 0.,
            turn: 0.,
            bold: false,
            italic: false,
            underline: false,
            strikeout: false,
            charset: 0,
            family: "Arial".into(),
        }
    }
}

#[derive(Clone)]
enum Object {
    /// `None` for a pen that is not drawn here.
    Pen(Option<Pen>),
    Brush(Brush),
    Font(Font),
    Palette(Arc<[Color]>),
    /// A region takes up a number.
    Other,
}

/// How numbers of the file become pixels.
#[derive(Clone, Copy)]
struct Map {
    mode: u32,
    from: Point,
    size: Point,
    to: Point,
    to_size: Point,
}

#[derive(Clone)]
struct State {
    map: Map,
    world: Transform,
    pen: Option<Pen>,
    brush: Brush,
    font: Font,
    palette: Arc<[Color]>,
    ink: Color,
    paper: Color,
    has_paper: bool,
    align: u32,
    extra: f32,
    rule: FillRule,
    /// How new pixels are put over the old ones.
    mix: u32,
    clockwise: bool,
    at: Point,
    clip: Option<Arc<Mask>>,
}

struct Painter {
    pixels: Pixmap,
    /// From pixels of the device that it was made for.
    to_pixels: Transform,
    /// How many of them are in a millimeter.
    per_mm: Point,
    now: State,
    saved: Vec<State>,
    objects: Vec<Option<Object>>,
    /// The path that is being put together, and whether it is still open.
    path: Option<(PathBuilder, bool)>,
    shaper: NososShaper,
    work: u64,
}

/// Whether the file looks like one of them.
pub(crate) fn is_metafile(bytes: &[u8]) -> bool {
    let bytes = Bytes(bytes);
    is_emf(bytes) || bytes.u32(0) == Some(PLACEABLE) || is_wmf_head(bytes)
}

fn is_emf(bytes: Bytes<'_>) -> bool {
    bytes.u32(0) == Some(1) && bytes.part(40, 4) == Some(EMF_MARK)
}

fn is_wmf_head(bytes: Bytes<'_>) -> bool {
    matches!(bytes.u16(0), Some(1 | 2))
        && bytes.u16(2) == Some(9)
        && matches!(bytes.u16(4), Some(0x100 | 0x300))
}

/// The drawing with this many pixels on its longer side.
pub(crate) fn draw(bytes: &[u8], edge: u32, stop: &dyn Fn() -> bool) -> Option<Pixmap> {
    let bytes = Bytes(bytes);
    if is_emf(bytes) {
        draw_emf(bytes, edge, stop)
    } else {
        draw_wmf(bytes, edge, stop)
    }
}

/// How large the picture gets, and how many pixels one of the file becomes.
fn fit(w: f32, h: f32, edge: u32) -> Option<(Pixmap, f32, f32)> {
    if !(w > 0. && h > 0. && w.is_finite() && h.is_finite()) {
        return None;
    }
    let scale = edge as f32 / w.max(h);
    let side = |length: f32| ((length * scale).round() as u32).clamp(1, edge);
    let pixels = Pixmap::new(side(w), side(h))?;
    let (across, down) = (pixels.width() as f32 / w, pixels.height() as f32 / h);
    Some((pixels, across, down))
}

fn zero() -> Point {
    Point::from_xy(0., 0.)
}

impl Painter {
    fn new(pixels: Pixmap, to_pixels: Transform, per_mm: Point, map: Map) -> Self {
        Self {
            pixels,
            to_pixels,
            per_mm,
            now: State {
                map,
                world: Transform::identity(),
                pen: Some(Pen::solid(Color::rgb(0, 0, 0))),
                brush: Brush::Solid(Color::rgb(255, 255, 255)),
                font: Font::default(),
                palette: Arc::default(),
                ink: Color::rgb(0, 0, 0),
                paper: Color::rgb(255, 255, 255),
                has_paper: true,
                align: 0,
                extra: 0.,
                rule: FillRule::EvenOdd,
                mix: 13,
                clockwise: false,
                at: zero(),
                clip: None,
            },
            saved: Vec::new(),
            objects: Vec::new(),
            path: None,
            shaper: NososShaper::new(),
            work: MAX_WORK,
        }
    }

    /// From the numbers of the file to pixels.
    fn place(&self) -> Option<Transform> {
        let map = self.now.map;
        let fixed = |mm: f32| (self.per_mm.x * mm, -self.per_mm.y * mm);
        let (mut across, mut down) = match map.mode {
            2 => fixed(0.1),
            3 => fixed(0.01),
            4 => fixed(0.254),
            5 => fixed(0.0254),
            6 => fixed(25.4 / 1440.),
            7 | 8 => (map.to_size.x / map.size.x, map.to_size.y / map.size.y),
            _ => (1., 1.),
        };
        if map.mode == 7 {
            let both = across.abs().min(down.abs());
            (across, down) = (both.copysign(across), both.copysign(down));
        }
        let place = Transform::from_row(
            across,
            0.,
            0.,
            down,
            map.to.x - map.from.x * across,
            map.to.y - map.from.y * down,
        );
        let place = self.to_pixels.pre_concat(place).pre_concat(self.now.world);
        (place.is_finite() && place.invert().is_some()).then_some(place)
    }

    fn spend(&mut self, pixels: u64) -> Option<()> {
        self.work = self.work.checked_sub(pixels.saturating_add(500))?;
        Some(())
    }

    fn whole(&self) -> u64 {
        u64::from(self.pixels.width()) * u64::from(self.pixels.height())
    }

    /// The pixels that something in this area can touch.
    fn touched(&self, area: Area) -> u64 {
        let part = |from: f32, to: f32, side: u32| {
            (to.min(side as f32) - from.max(0.) + 2.).clamp(0., side as f32) as u64
        };
        part(area.left(), area.right(), self.pixels.width())
            * part(area.top(), area.bottom(), self.pixels.height())
    }

    /// The color of new pixels, if they are drawn at all.
    fn mixed(&self, color: Color) -> Option<Option<Color>> {
        match self.now.mix {
            1 => Some(Some(Color::rgb(0, 0, 0))),
            11 => Some(None),
            13 => Some(Some(color)),
            16 => Some(Some(Color::rgb(255, 255, 255))),
            _ => None,
        }
    }

    fn fill(&mut self, path: &Path) -> Option<()> {
        let color = match self.now.brush {
            Brush::None => return Some(()),
            Brush::Solid(color) => color,
            Brush::Other => return None,
        };
        let Some(color) = self.mixed(color)? else {
            return Some(());
        };
        self.fill_with(path, color)
    }

    fn fill_with(&mut self, path: &Path, color: Color) -> Option<()> {
        self.spend(self.touched(path.bounds()))?;
        let clip = self.now.clip.clone();
        let (rule, same) = (self.now.rule, Transform::identity());
        (self.pixels).fill_path(path, &solid(color), rule, same, clip.as_deref());
        Some(())
    }

    fn stroke(&mut self, path: &Path) -> Option<()> {
        let pen = self.now.pen.clone()?;
        let Some(color) = pen.color else {
            return Some(());
        };
        let Some(color) = self.mixed(color)? else {
            return Some(());
        };
        let place = self.place()?;
        let scale = (place.sx * place.sy - place.kx * place.ky).abs().sqrt();
        let width = (pen.width * scale).max(1.);
        if width > 100_000. {
            return None;
        }
        let bounds = path.bounds();
        let area = bounds.outset(width, width).unwrap_or(bounds);
        self.spend(self.touched(area))?;
        let dash = pen.dash.iter().map(|part| part * width).collect();
        // A line of the finest dashes over a large area would never end.
        let length = (bounds.width() + bounds.height()) * path.len() as f32;
        let has_dash = !pen.dash.is_empty();
        if has_dash {
            let parts = length / width;
            if parts > 1_000_000. {
                return None;
            }
            self.spend(parts as u64 * 200)?;
        }
        let stroke = Stroke {
            width,
            line_cap: if has_dash { LineCap::Butt } else { pen.cap },
            line_join: pen.join,
            dash: has_dash.then(|| StrokeDash::new(dash, 0.)).flatten(),
            ..Stroke::default()
        };
        let clip = self.now.clip.clone();
        let same = Transform::identity();
        (self.pixels).stroke_path(path, &solid(color), &stroke, same, clip.as_deref());
        Some(())
    }

    /// Draw a shape, or put it into the path that is open. `add` gets the way to pixels.
    fn shape(
        &mut self,
        is_filled: bool,
        add: impl FnOnce(&mut PathBuilder, &dyn Fn(Point) -> Point),
    ) -> Option<()> {
        let place = self.place()?;
        let to = |mut point: Point| {
            place.map_point(&mut point);
            point
        };
        if let Some((path, true)) = &mut self.path {
            add(path, &to);
            return Some(());
        }
        let mut path = PathBuilder::new();
        add(&mut path, &to);
        // A shape of one point has nothing to draw.
        let Some(path) = path.finish() else {
            return Some(());
        };
        if is_filled {
            self.fill(&path)?;
        }
        self.stroke(&path)
    }

    fn lines(&mut self, points: &[Point], is_closed: bool) -> Option<()> {
        self.spend(points.len() as u64 * 20)?;
        self.shape(is_closed, |path, to| add_lines(path, to, points, is_closed))
    }

    fn many(&mut self, points: &[Point], counts: &[usize], is_closed: bool) -> Option<()> {
        self.spend(points.len() as u64 * 20)?;
        let total = counts
            .iter()
            .try_fold(0usize, |sum, n| sum.checked_add(*n))?;
        if total > points.len() {
            return None;
        }
        self.shape(is_closed, |path, to| {
            let mut rest = points;
            for &count in counts {
                let (these, after) = rest.split_at(count);
                add_lines(path, to, these, is_closed);
                rest = after;
            }
        })
    }

    /// Lines or curves that go on from where the last one ended.
    fn go_on(&mut self, points: &[Point], is_curved: bool) -> Option<()> {
        self.spend(points.len() as u64 * 20)?;
        let from = self.now.at;
        let Some(&last) = points.last() else {
            return Some(());
        };
        self.shape(false, |path, to| {
            if path.is_empty() || path.last_point() != Some(to(from)) {
                let from = to(from);
                path.move_to(from.x, from.y);
            }
            if is_curved {
                add_curves(path, to, points);
            } else {
                for point in points.iter().map(|p| to(*p)) {
                    path.line_to(point.x, point.y);
                }
            }
        })?;
        self.now.at = last;
        Some(())
    }

    fn curve(&mut self, points: &[Point]) -> Option<()> {
        self.spend(points.len() as u64 * 20)?;
        let Some((&first, rest)) = points.split_first() else {
            return Some(());
        };
        self.shape(false, |path, to| {
            let first = to(first);
            path.move_to(first.x, first.y);
            add_curves(path, to, rest);
        })
    }

    fn rectangle(&mut self, [left, top, right, bottom]: [f32; 4]) -> Option<()> {
        let corners = [(left, top), (right, top), (right, bottom), (left, bottom)];
        self.lines(&corners.map(|(x, y)| Point::from_xy(x, y)), true)
    }

    fn rounded(&mut self, [left, top, right, bottom]: [f32; 4], w: f32, h: f32) -> Option<()> {
        let (left, right) = (left.min(right), left.max(right));
        let (top, bottom) = (top.min(bottom), top.max(bottom));
        let (rx, ry) = (
            (w.abs() / 2.).min((right - left) / 2.),
            (h.abs() / 2.).min((bottom - top) / 2.),
        );
        // From the middle of each corner, over the four quarters.
        let corners = [
            (right - rx, top + ry, -90.),
            (right - rx, bottom - ry, 0.),
            (left + rx, bottom - ry, 90.),
            (left + rx, top + ry, 180.),
        ];
        self.shape(true, |path, to| {
            for (index, (x, y, from)) in corners.into_iter().enumerate() {
                let arc = arc(Point::from_xy(x, y), (rx, ry), from, 90.);
                add_arc(path, to, &arc, index == 0);
            }
            path.close();
        })
    }

    fn ellipse(&mut self, [left, top, right, bottom]: [f32; 4]) -> Option<()> {
        let middle = Point::from_xy((left + right) / 2., (top + bottom) / 2.);
        let radii = ((right - left).abs() / 2., (bottom - top).abs() / 2.);
        self.shape(true, |path, to| {
            add_arc(path, to, &arc(middle, radii, 0., 360.), true);
            path.close();
        })
    }

    /// A part of an ellipse, between the directions to two points.
    fn part(&mut self, area: [f32; 4], from: Point, end: Point, kind: Part) -> Option<()> {
        let [left, top, right, bottom] = area;
        let middle = Point::from_xy((left + right) / 2., (top + bottom) / 2.);
        let (rx, ry) = ((right - left).abs() / 2., (bottom - top).abs() / 2.);
        if rx == 0. || ry == 0. {
            return Some(());
        }
        let angle = |point: Point| {
            let (x, y) = ((point.x - middle.x) / rx, (point.y - middle.y) / ry);
            y.atan2(x).to_degrees()
        };
        let (start, stop) = (angle(from), angle(end));
        // On a page whose numbers grow to the top, the angles go the other way round.
        let place = self.place()?;
        let is_mirrored = place.sx * place.sy - place.kx * place.ky < 0.;
        let mut sweep = (stop - start).rem_euclid(360.);
        if self.now.clockwise == is_mirrored {
            sweep -= 360.;
        }
        if sweep == 0. || sweep == -360. {
            sweep = 360.;
        }
        let arc = arc(middle, (rx, ry), start, sweep);
        let is_first = kind != Part::On;
        self.shape(matches!(kind, Part::Pie | Part::Chord), |path, to| {
            add_arc(path, to, &arc, is_first || path.is_empty());
            if kind == Part::Pie {
                let middle = to(middle);
                path.line_to(middle.x, middle.y);
            }
            if matches!(kind, Part::Pie | Part::Chord) {
                path.close();
            }
        })?;
        if kind == Part::On {
            self.now.at = arc.last().copied().unwrap_or(middle);
        }
        Some(())
    }

    fn save(&mut self) -> Option<()> {
        (self.saved.len() < MAX_SAVED).then(|| self.saved.push(self.now.clone()))
    }

    /// Below 0 it counts from the last one, above from the first.
    fn restore(&mut self, which: i32) -> Option<()> {
        let kept = match which {
            ..=-1 => (self.saved.len()).checked_sub(which.unsigned_abs() as usize)?,
            0 => return None,
            _ => which as usize - 1,
        };
        self.now = self.saved.get(kept)?.clone();
        self.saved.truncate(kept);
        Some(())
    }

    fn select(&mut self, index: usize) -> Option<()> {
        match self.objects.get(index)?.clone()? {
            Object::Pen(pen) => self.now.pen = pen,
            Object::Brush(brush) => self.now.brush = brush,
            Object::Font(font) => self.now.font = font,
            Object::Palette(colors) => self.now.palette = colors,
            Object::Other => {}
        }
        Some(())
    }

    /// The pens, brushes and fonts that Windows always has.
    fn select_stock(&mut self, index: u32) -> Option<()> {
        let gray = |shade: u8| Brush::Solid(Color::rgb(shade, shade, shade));
        match index {
            0 | 18 => self.now.brush = gray(255),
            1 => self.now.brush = gray(192),
            2 => self.now.brush = gray(128),
            3 => self.now.brush = gray(64),
            4 => self.now.brush = gray(0),
            5 => self.now.brush = Brush::None,
            6 => self.now.pen = Some(Pen::solid(Color::rgb(255, 255, 255))),
            7 | 19 => self.now.pen = Some(Pen::solid(Color::rgb(0, 0, 0))),
            8 => self.now.pen = Pen::read(5, 0., Color::rgb(0, 0, 0)),
            15 => self.now.palette = Arc::default(),
            10..=17 => self.now.font = Font::default(),
            _ => return None,
        }
        Some(())
    }

    fn put(&mut self, index: usize, object: Object) -> Option<()> {
        if index >= MAX_OBJECTS {
            return None;
        }
        if index >= self.objects.len() {
            self.objects.resize(index + 1, None);
        }
        self.objects[index] = Some(object);
        Some(())
    }

    /// Only what is in this path too is drawn from now on.
    fn clip_to(&mut self, path: &Path, rule: FillRule) -> Option<()> {
        self.spend(self.whole() * 2)?;
        let mut mask = match &self.now.clip {
            Some(clip) => Mask::clone(clip),
            None => {
                let mut mask = Mask::new(self.pixels.width(), self.pixels.height())?;
                mask.fill_path(path, rule, true, Transform::identity());
                self.now.clip = Some(Arc::new(mask));
                return Some(());
            }
        };
        mask.intersect_path(path, rule, true, Transform::identity());
        self.now.clip = Some(Arc::new(mask));
        Some(())
    }

    fn clip_to_nothing(&mut self) -> Option<()> {
        self.spend(self.whole())?;
        let mask = Mask::new(self.pixels.width(), self.pixels.height())?;
        self.now.clip = Some(Arc::new(mask));
        Some(())
    }

    fn clip_to_box(&mut self, area: [f32; 4]) -> Option<()> {
        match box_path(area, self.place()?) {
            Some(path) => self.clip_to(&path, FillRule::Winding),
            None => self.clip_to_nothing(),
        }
    }

    /// A region of boxes, in pixels of the device.
    fn clip_to_region(&mut self, region: Bytes<'_>, mode: u32) -> Option<()> {
        if mode == 5 {
            self.now.clip = None;
        } else if mode != 1 {
            return None;
        }
        if region.0.is_empty() {
            return (mode == 5).then_some(());
        }
        let (head, count) = (region.size(0)?, region.size(8)?);
        region.part(head, count.checked_mul(16)?)?;
        self.spend(count as u64 * 100)?;
        let mut path = PathBuilder::new();
        for index in 0..count {
            let area = region.long_box(head + index * 16)?;
            if let Some(part) = box_path(area, self.to_pixels) {
                path.push_path(&part);
            }
        }
        match path.finish() {
            Some(path) => self.clip_to(&path, FillRule::Winding),
            None => self.clip_to_nothing(),
        }
    }

    /// Draw a part of an image over a box. `part` is left, top, width and height. Some calls
    /// count the rows of an image as it is stored, which is mostly from the lowest one.
    fn image(
        &mut self,
        (head, bits): (&[u8], &[u8]),
        part: [f32; 4],
        to: [f32; 4],
        as_stored: bool,
    ) -> Option<()> {
        // To unpack it is work too, however small it is drawn.
        let (across, down, _) = dib_size(head)?;
        self.spend(across as u64 * down as u64)?;
        let (image, from_below) = read_dib(head, bits)?;
        let [mut left, mut top, mut w, mut h] = part;
        let [mut x, mut y, mut across, mut down] = to;
        if w < 0. {
            (left, w, x, across) = (left + w, -w, x + across, -across);
        }
        if h < 0. {
            (top, h, y, down) = (top + h, -h, y + down, -down);
        }
        if w == 0. || h == 0. || across == 0. || down == 0. {
            return Some(());
        }
        if as_stored && from_below {
            top = image.height() as f32 - top - h;
        }
        let place = self.place()?;
        let Some(path) = box_path([x, y, x + across, y + down], place) else {
            return Some(());
        };
        let to_box = place
            .pre_translate(x, y)
            .pre_scale(across / w, down / h)
            .pre_translate(-left, -top);
        self.spend(self.touched(path.bounds()))?;
        let paint = Paint {
            shader: Pattern::new(
                image.as_ref(),
                SpreadMode::Pad,
                FilterQuality::Bilinear,
                1.,
                to_box,
            ),
            ..Paint::default()
        };
        let clip = self.now.clip.clone();
        let same = Transform::identity();
        (self.pixels).fill_path(&path, &paint, FillRule::Winding, same, clip.as_deref());
        Some(())
    }

    /// Fill a box without a picture. `rop` says with what.
    fn pattern(&mut self, [x, y, w, h]: [f32; 4], rop: u32) -> Option<()> {
        let color = match (rop, self.now.brush) {
            (0x00aa_0029, _) => return Some(()),
            (0x0000_0042, _) => Color::rgb(0, 0, 0),
            (0x00ff_0062, _) => Color::rgb(255, 255, 255),
            (0x00f0_0021, Brush::Solid(color)) => color,
            (0x00f0_0021, Brush::None) => return Some(()),
            _ => return None,
        };
        match box_path([x, y, x + w, y + h], self.place()?) {
            Some(path) => self.fill_with(&path, color),
            None => Some(()),
        }
    }

    /// `options` say what the box is for: 2 to fill it, 4 to cut the text off at its edges.
    fn text(
        &mut self,
        text: &str,
        at: Point,
        area: Option<[f32; 4]>,
        options: u32,
        dx: &[f32],
    ) -> Option<()> {
        let place = self.place()?;
        // Many files have the box 0, 0, -1, -1 where there is none. Upside down, it is one only
        // when the numbers grow to the top.
        let area = area.filter(|[left, top, right, bottom]| {
            let is_side = |size: f32, scale: f32| size > 0. || (size < 0. && scale < 0.);
            is_side(right - left, place.sx) && is_side(bottom - top, place.sy)
        });
        let cut = area.filter(|_| options & 4 != 0);
        let cut = cut.map(|area| box_path(area, place));
        let area = area.filter(|_| options & 2 != 0);
        if let Some(path) = area.and_then(|area| box_path(area, place)) {
            self.fill_with(&path, self.now.paper)?;
        }
        let text = text.trim_end_matches('\0');
        if text.trim().is_empty() {
            return Some(());
        }
        let font = self.now.font.clone();
        // The signs of a symbol font are other ones here. So is text in an open path.
        let is_open = matches!(self.path, Some((_, true)));
        if font.charset == 2 || is_open || text.chars().count() > MAX_TEXT {
            return None;
        }
        let down = place.kx.hypot(place.sy);
        let height = match font.height {
            0. => 16. * self.to_pixels.sy.abs(),
            // A height above 0 has the room over and under the letters too.
            height if height > 0. => height * down / (ABOVE + UNDER),
            height => -height * down,
        };
        if !(4. ..=1_000.).contains(&height) {
            // Too small to read, or larger than the picture.
            return (height < 4.).then_some(());
        }
        let align = self.now.align;
        let style = TextStyleSpec {
            font_family: font.family.clone(),
            font_size_pt: height * 0.75,
            bold: font.bold,
            italic: font.italic,
            rtl: align & 0x100 != 0 || is_rtl_text(text),
        };
        let natural = self.shaper.measure(text, &style, None).width;
        let along = place.sx.hypot(place.ky);
        let extra = self.now.extra * along;
        let mut wide = natural;
        let mut origins = Vec::new();
        if !dx.is_empty() || extra != 0. {
            // Index by UTF-8 byte, just as the shaper indexes clusters. A
            // surrogate pair has two distances in an EMR_EXTTEXTOUTW.
            let mut pos = 0.;
            let mut unit = 0;
            for (byte, ch) in text.char_indices() {
                let next = unit + ch.len_utf16();
                let advance = if dx.is_empty() {
                    0.
                } else {
                    dx.get(unit..next)?.iter().sum::<f32>() * along
                };
                let next_pos = pos + advance + extra;
                origins.resize(byte + ch.len_utf8(), (pos, next_pos));
                pos = next_pos;
                unit = next;
            }
            wide = if dx.is_empty() { natural + pos } else { pos };
            if !(0. ..=1_000_000.).contains(&wide) {
                return None;
            }
            tracing::trace!(units = unit, "positioning metafile text");
        }
        let spacing = crate::text_shaper::Spacing {
            origins: &origins,
            width: wide,
            relative: dx.is_empty(),
        };
        let from = if align & 1 != 0 { self.now.at } else { at };
        let mut start = from;
        place.map_point(&mut start);
        let back = match align & 6 {
            6 => wide / 2.,
            2 => wide,
            _ => 0.,
        };
        // The line that the letters stand on, from the place that the file names.
        let line = match align & 24 {
            24 => 0.,
            8 => -UNDER * height,
            _ => ABOVE * height,
        };
        self.spend(((wide.max(natural) + height) * height * 4.) as u64)?;
        let turn = place.ky.atan2(place.sx).to_degrees() - font.turn / 10.;
        if place.sx * place.sy - place.kx * place.ky < 0. && place.sx < 0. {
            return None;
        }
        let turn = if place.sx * place.sy < 0. && place.kx == 0. {
            // Only the numbers grow to the top. Windows keeps the letters upright.
            -font.turn / 10.
        } else {
            turn
        };
        let is_upright = turn.rem_euclid(360.) < 0.1;
        // Mostly the text is not larger than its box.
        let cut = cut.filter(|path| {
            let fits = |area: Area| {
                area.left() <= start.x - back
                    && area.right() >= start.x - back + wide
                    && area.top() <= start.y + line - ABOVE * height
                    && area.bottom() >= start.y + line + UNDER * height
            };
            !(is_upright && path.as_ref().is_some_and(|path| fits(path.bounds())))
        });
        let has_paper = self.now.has_paper && area.is_none();
        if has_paper && cut.is_none() {
            let around = Transform::from_translate(start.x, start.y).pre_rotate(turn);
            let area = [
                -back,
                line - ABOVE * height,
                wide - back,
                line + UNDER * height,
            ];
            if let Some(path) = box_path(area, around) {
                self.fill_with(&path, self.now.paper)?;
            }
        }
        let color = self.now.ink;
        if is_upright && self.now.clip.is_none() && cut.is_none() {
            let place = Point::from_xy(start.x - back, start.y + line);
            write(
                &self.shaper,
                &mut self.pixels,
                text,
                place,
                (wide, height),
                &font,
                &style,
                color,
                spacing,
            );
        } else {
            // On a sheet of its own, which is turned around the place of the text.
            let (w, h) = ((wide + 8.).ceil(), (height * 1.6).ceil());
            if w * h > MAX_IMAGE as f32 {
                return None;
            }
            let mut sheet = Pixmap::new(w as u32, h as u32)?;
            let place = Point::from_xy(4., height);
            if let (true, Some(_), Some(under)) = (
                has_paper,
                &cut,
                Area::from_xywh(4., (1. - ABOVE) * height, wide, (ABOVE + UNDER) * height),
            ) {
                sheet.fill_rect(under, &solid(self.now.paper), Transform::identity(), None);
            }
            write(
                &self.shaper,
                &mut sheet,
                text,
                place,
                (wide, height),
                &font,
                &style,
                color,
                spacing,
            );
            let to = Transform::from_translate(start.x, start.y)
                .pre_rotate(turn)
                .pre_translate(-back - place.x, line - place.y);
            let clip = self.now.clip.clone();
            match cut {
                None => {
                    let paint = PixmapPaint {
                        opacity: 1.,
                        blend_mode: BlendMode::SourceOver,
                        quality: FilterQuality::Bilinear,
                    };
                    (self.pixels).draw_pixmap(0, 0, sheet.as_ref(), &paint, to, clip.as_deref());
                }
                // Around the letters, the sheet is empty. So is what goes on after its edge.
                Some(Some(path)) => {
                    self.spend(self.touched(path.bounds()))?;
                    let shader = Pattern::new(
                        sheet.as_ref(),
                        SpreadMode::Pad,
                        FilterQuality::Bilinear,
                        1.,
                        to,
                    );
                    let paint = Paint {
                        shader,
                        ..Paint::default()
                    };
                    let same = Transform::identity();
                    (self.pixels).fill_path(
                        &path,
                        &paint,
                        FillRule::Winding,
                        same,
                        clip.as_deref(),
                    );
                }
                // The box has no room at all.
                Some(None) => {}
            }
        }
        if align & 1 != 0 {
            // The next text goes on after this one.
            let along = place.sx.hypot(place.ky);
            let sign = if align & 6 == 2 { -1. } else { 1. };
            self.now.at.x += sign * wide / along.max(0.000_1);
        }
        Some(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Line,
    /// With a line from the last place.
    On,
    Chord,
    Pie,
}

/// Write a line of text on pixels, with its letters standing on this place.
#[allow(clippy::too_many_arguments)]
fn write(
    shaper: &NososShaper,
    pixels: &mut Pixmap,
    text: &str,
    at: Point,
    (wide, height): (f32, f32),
    font: &Font,
    style: &TextStyleSpec,
    color: Color,
    spacing: crate::text_shaper::Spacing<'_>,
) {
    // The writer of cells leaves this room on the left and at the top.
    let (left, top) = (5., 2. + 0.95 * height);
    let area = Rect::new(at.x - left, at.y - top, wide + 4. * left, height * 2. + 8.);
    shaper.draw_cell_text(
        |_| color,
        &mut Target::Pixels(pixels, None),
        false,
        area,
        area,
        area,
        text,
        None,
        style,
        color,
        HorizontalAlign::Left,
        VerticalAlign::Top,
        false,
        &Default::default(),
        font.underline,
        font.strikeout,
        0,
        1.,
        spacing,
    );
}

fn solid(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r, color.g, color.b, 255);
    paint
}

type To<'a> = &'a dyn Fn(Point) -> Point;

fn add_lines(path: &mut PathBuilder, to: To<'_>, points: &[Point], is_closed: bool) {
    for (index, point) in points.iter().map(|p| to(*p)).enumerate() {
        match index {
            0 => path.move_to(point.x, point.y),
            _ => path.line_to(point.x, point.y),
        }
    }
    if is_closed && !points.is_empty() {
        path.close();
    }
}

fn add_curves(path: &mut PathBuilder, to: To<'_>, points: &[Point]) {
    for part in points.as_chunks::<3>().0 {
        let [a, b, c] = part.map(to);
        path.cubic_to(a.x, a.y, b.x, b.y, c.x, c.y);
    }
}

/// The curves of a part of an ellipse: its first point, then three for each curve.
fn arc(middle: Point, (rx, ry): (f32, f32), from: f32, sweep: f32) -> Vec<Point> {
    let count = (sweep.abs() / 90.).ceil().clamp(1., 4.) as usize;
    let step = (sweep / count as f32).to_radians();
    let reach = 4. / 3. * (step / 4.).tan();
    let at = |x: f32, y: f32| Point::from_xy(middle.x + rx * x, middle.y + ry * y);
    let start = from.to_radians();
    let mut points = vec![at(start.cos(), start.sin())];
    for index in 0..count {
        let a = start + step * index as f32;
        let b = a + step;
        points.push(at(a.cos() - reach * a.sin(), a.sin() + reach * a.cos()));
        points.push(at(b.cos() + reach * b.sin(), b.sin() - reach * b.cos()));
        points.push(at(b.cos(), b.sin()));
    }
    points
}

fn add_arc(path: &mut PathBuilder, to: To<'_>, arc: &[Point], is_first: bool) {
    let Some((first, rest)) = arc.split_first() else {
        return;
    };
    let first = to(*first);
    match is_first {
        true => path.move_to(first.x, first.y),
        false => path.line_to(first.x, first.y),
    }
    add_curves(path, to, rest);
}

/// `None` if the box is empty.
fn box_path([left, top, right, bottom]: [f32; 4], place: Transform) -> Option<Path> {
    let area = Area::from_ltrb(
        left.min(right),
        top.min(bottom),
        left.max(right),
        top.max(bottom),
    )?;
    if area.width() <= 0. || area.height() <= 0. {
        return None;
    }
    PathBuilder::from_rect(area).transform(place)
}

/// The width and the height of such an image, and whether its rows go from the bottom to the
/// top.
fn dib_size(head: &[u8]) -> Option<(f32, f32, bool)> {
    let head = Bytes(head);
    let (w, h) = match head.u32(0)? >= 40 {
        true => (head.long(4)?, head.long(8)?),
        false => (head.short(4)?, head.short(6)?),
    };
    let is_usable = w >= 1. && h != 0. && f64::from(w) * f64::from(h.abs()) <= MAX_IMAGE as f64;
    is_usable.then_some((w, h.abs(), h > 0.))
}

/// An image as Windows keeps it: a head with the colors, and the pixels. Also whether its
/// rows go from the bottom to the top.
fn read_dib(head: &[u8], bits: &[u8]) -> Option<(Pixmap, bool)> {
    let (.., from_below) = dib_size(head)?;
    let mut file = Vec::with_capacity(head.len() + bits.len());
    file.extend_from_slice(head);
    file.extend_from_slice(bits);
    let decoder = BmpDecoder::new_without_file_header(Cursor::new(file)).ok()?;
    // In these files, the fourth byte of a pixel says nothing.
    let image = DynamicImage::from_decoder(decoder).ok()?.into_rgb8();
    let mut pixels = Pixmap::new(image.width(), image.height())?;
    let to = pixels.data_mut().as_chunks_mut::<4>().0;
    for (to, from) in to.iter_mut().zip(image.pixels()) {
        *to = [from.0[0], from.0[1], from.0[2], 255];
    }
    Some((pixels, from_below))
}

/// Text of the older format, and of fonts by the letters they are for.
fn letters(bytes: &[u8], charset: u8) -> Option<String> {
    use encoding_rs as is;
    let encoding = match charset {
        _ if bytes.is_ascii() => is::WINDOWS_1252,
        0 | 1 | 77 => is::WINDOWS_1252,
        128 => is::SHIFT_JIS,
        129 => is::EUC_KR,
        134 => is::GBK,
        136 => is::BIG5,
        161 => is::WINDOWS_1253,
        162 => is::WINDOWS_1254,
        163 => is::WINDOWS_1258,
        177 => is::WINDOWS_1255,
        178 => is::WINDOWS_1256,
        186 => is::WINDOWS_1257,
        204 => is::WINDOWS_1251,
        222 => is::WINDOWS_874,
        238 => is::WINDOWS_1250,
        _ => return None,
    };
    let text = encoding.decode_without_bom_handling_and_without_replacement(bytes)?;
    Some(text.into_owned())
}

fn wide_letters(bytes: &[u8]) -> Option<String> {
    let units = bytes.as_chunks::<2>().0;
    let units = units.iter().map(|unit| u16::from_le_bytes(*unit));
    String::from_utf16(&units.collect::<Vec<_>>()).ok()
}

fn draw_emf(file: Bytes<'_>, edge: u32, stop: &dyn Fn() -> bool) -> Option<Pixmap> {
    let frame = file.long_box(24)?;
    // Millimeters and pixels of the device.
    let (device, mm) = (
        (file.long(72)?, file.long(76)?),
        (file.long(80)?, file.long(84)?),
    );
    if !(device.0 > 0. && device.1 > 0. && mm.0 > 0. && mm.1 > 0.) {
        return None;
    }
    let per_mm = Point::from_xy(device.0 / mm.0, device.1 / mm.1);
    // The frame is in hundredths of a millimeter.
    let [left, top, right, bottom] = [
        frame[0] * per_mm.x / 100.,
        frame[1] * per_mm.y / 100.,
        frame[2] * per_mm.x / 100.,
        frame[3] * per_mm.y / 100.,
    ];
    let (pixels, across, down) = fit(right - left, bottom - top, edge)?;
    let to_pixels = Transform::from_scale(across, down).pre_translate(-left, -top);
    let one = Point::from_xy(1., 1.);
    let map = Map {
        mode: 1,
        from: zero(),
        size: one,
        to: zero(),
        to_size: one,
    };
    let mut painter = Painter::new(pixels, to_pixels, per_mm, map);
    let mut at = 0usize;
    for _ in 0..MAX_RECORDS {
        let (kind, size) = (file.u32(at)?, file.size(at + 4)?);
        if stop() || size < 8 || size % 4 != 0 {
            return None;
        }
        if kind == 14 {
            return Some(painter.pixels);
        }
        painter.spend(0)?;
        let record = Bytes(file.part(at, size)?);
        painter.emf_record(kind, record)?;
        at = at.checked_add(size)?;
    }
    None
}

impl Painter {
    /// `None` for what cannot be drawn as it should look.
    fn emf_record(&mut self, kind: u32, r: Bytes<'_>) -> Option<()> {
        let point = |at: usize| Some(Point::from_xy(r.long(at)?, r.long(at + 4)?));
        // A list of points with their number at 24.
        let points = |is_short: bool| match is_short {
            true => r.short_points(28, r.size(24)?),
            false => r.long_points(28, r.size(24)?),
        };
        match kind {
            1 => {}
            2 => self.curve(&points(false)?)?,
            85 => self.curve(&points(true)?)?,
            3 => self.lines(&points(false)?, true)?,
            86 => self.lines(&points(true)?, true)?,
            4 => self.lines(&points(false)?, false)?,
            87 => self.lines(&points(true)?, false)?,
            5 => self.go_on(&points(false)?, true)?,
            88 => self.go_on(&points(true)?, true)?,
            6 => self.go_on(&points(false)?, false)?,
            89 => self.go_on(&points(true)?, false)?,
            7 | 8 | 90 | 91 => {
                let (lists, total) = (r.size(24)?, r.size(28)?);
                r.part(32, lists.checked_mul(4)?)?;
                let counts: Option<Vec<_>> = (0..lists).map(|i| r.size(32 + i * 4)).collect();
                let at = 32 + lists * 4;
                let points = match kind {
                    7 | 8 => r.long_points(at, total)?,
                    _ => r.short_points(at, total)?,
                };
                self.many(&points, &counts?, matches!(kind, 8 | 91))?;
            }
            9 => self.now.map.size = point(8)?,
            10 => self.now.map.from = point(8)?,
            11 => self.now.map.to_size = point(8)?,
            12 => self.now.map.to = point(8)?,
            17 => self.now.map.mode = r.u32(8)?,
            18 => self.now.has_paper = r.u32(8)? == 2,
            19 => self.now.rule = rule(r.u32(8)?),
            20 => self.now.mix = r.u32(8)?,
            22 => self.now.align = r.u32(8)?,
            24 => self.now.ink = r.color(8, &self.now.palette)?,
            25 => self.now.paper = r.color(8, &self.now.palette)?,
            27 => self.now.at = point(8)?,
            // The region so far becomes a second one, which has the same effect.
            28 => {}
            30 => self.clip_to_box(r.long_box(8)?)?,
            31 | 32 => {
                let by = |at: usize| Some(r.long(at)? / r.long(at + 4)?);
                let size = match kind {
                    31 => &mut self.now.map.to_size,
                    _ => &mut self.now.map.size,
                };
                *size = Point::from_xy(size.x * by(8)?, size.y * by(16)?);
            }
            33 => self.save()?,
            34 => self.restore(r.u32(8)? as i32)?,
            35 => self.now.world = world(r)?,
            36 => {
                let old = self.now.world;
                self.now.world = match r.u32(32)? {
                    1 => Transform::identity(),
                    2 => old.pre_concat(world(r)?),
                    3 => world(r)?.pre_concat(old),
                    4 => world(r)?,
                    _ => return None,
                };
            }
            37 => match r.u32(8)? {
                index if index & 0x8000_0000 != 0 => self.select_stock(index & 0x7fff_ffff)?,
                index => self.select(index as usize)?,
            },
            38 => {
                let pen = Pen::read(r.u32(12)?, r.long(16)?, r.color(24, &self.now.palette)?);
                self.put(r.size(8)?, Object::Pen(pen))?;
            }
            39 => {
                let brush = Brush::read(r.u32(12)?, r.color(16, &self.now.palette)?);
                self.put(r.size(8)?, Object::Brush(brush))?;
            }
            40 => {
                let index = r.size(8)?;
                if let Some(object) = self.objects.get_mut(index) {
                    *object = None;
                }
            }
            42 => self.ellipse(r.long_box(8)?)?,
            43 => self.rectangle(r.long_box(8)?)?,
            44 => self.rounded(r.long_box(8)?, r.long(24)?, r.long(28)?)?,
            45 | 46 | 47 | 55 => {
                let part = match kind {
                    45 => Part::Line,
                    46 => Part::Chord,
                    47 => Part::Pie,
                    _ => Part::On,
                };
                if part == Part::On && !matches!(self.path, Some((_, true))) {
                    return None;
                }
                self.part(r.long_box(8)?, point(24)?, point(32)?, part)?;
            }
            54 => self.go_on(&[point(8)?], false)?,
            57 => self.now.clockwise = r.u32(8)? == 2,
            // Colors by their number in a list are not used on a screen of today.
            48 => match r.u32(8)? {
                0x8000_000f => self.now.palette = Arc::default(),
                i => self.select(i as usize)?,
            },
            49 => self.put(r.size(8)?, r.palette(12)?)?,
            // Do not use stale colors after a palette modification.
            50 | 51 => return None,
            52 => {}
            59 => self.path = Some((PathBuilder::new(), true)),
            60 => {
                if let Some((_, is_open)) = &mut self.path {
                    *is_open = false;
                }
            }
            61 => {
                if let Some((path, true)) = &mut self.path {
                    path.close();
                }
            }
            62..=64 => {
                let (path, _) = self.path.take()?;
                if let Some(path) = path.finish() {
                    if kind != 64 {
                        self.fill(&path)?;
                    }
                    if kind != 62 {
                        self.stroke(&path)?;
                    }
                }
            }
            67 => {
                let (path, _) = self.path.take()?;
                match (r.u32(8)?, path.finish()) {
                    (1, Some(path)) => self.clip_to(&path, self.now.rule)?,
                    (5, Some(path)) => {
                        self.now.clip = None;
                        self.clip_to(&path, self.now.rule)?;
                    }
                    (1 | 5, None) => self.clip_to_nothing()?,
                    _ => return None,
                }
            }
            68 => self.path = None,
            70 => {
                // Newer calls in a comment. Most files have the old ones for the same picture
                // too, and say so.
                let is_newer = r.part(12, 4) == Some(b"EMF+");
                let is_head = r.u16(16) == Some(0x4001);
                if is_newer && is_head && r.u16(18)? & 1 == 0 {
                    return None;
                }
            }
            75 => {
                let size = r.size(8)?;
                self.clip_to_region(Bytes(r.part(16, size)?), r.u32(12)?)?;
            }
            76 | 77 => {
                let to = [r.long(24)?, r.long(28)?, r.long(32)?, r.long(36)?];
                let rop = r.u32(40)?;
                let (head, head_size) = (r.size(84)?, r.size(88)?);
                if head_size == 0 {
                    return self.pattern(to, rop);
                }
                if rop != COPY || r.u32(80)? != 0 {
                    return None;
                }
                let (w, h) = match kind {
                    76 => (to[2], to[3]),
                    _ => (r.long(100)?, r.long(104)?),
                };
                let part = [r.long(44)?, r.long(48)?, w, h];
                let bits = r.part(r.size(92)?, r.size(96)?)?;
                self.image((r.part(head, head_size)?, bits), part, to, false)?;
            }
            81 => {
                if r.u32(68)? != COPY || r.u32(64)? != 0 {
                    return None;
                }
                let to = [r.long(24)?, r.long(28)?, r.long(72)?, r.long(76)?];
                let part = [r.long(32)?, r.long(36)?, r.long(40)?, r.long(44)?];
                let head = r.part(r.size(48)?, r.size(52)?)?;
                let bits = r.part(r.size(56)?, r.size(60)?)?;
                self.image((head, bits), part, to, true)?;
            }
            82 => {
                let font = Font {
                    height: r.long(12)?,
                    turn: r.long(20)?,
                    bold: r.u32(28)? >= 600,
                    italic: r.part(32, 1)? != [0],
                    underline: r.part(33, 1)? != [0],
                    strikeout: r.part(34, 1)? != [0],
                    charset: r.part(35, 1)?[0],
                    family: {
                        let name = wide_letters(r.part(40, 64)?).unwrap_or_default();
                        name.split('\0').next().unwrap_or_default().to_owned()
                    },
                };
                self.put(r.size(8)?, Object::Font(font))?;
            }
            83 | 84 => {
                let (count, options) = (r.size(44)?, r.u32(52)?);
                // Numbers of letters in a font that is not here say nothing.
                if options & 0x10 != 0 || count > MAX_TEXT {
                    return None;
                }
                let text = match kind {
                    84 => wide_letters(r.part(r.size(48)?, count * 2)?)?,
                    _ => letters(r.part(r.size(48)?, count)?, self.now.font.charset)?,
                };
                let area = (options & 6 != 0).then(|| r.long_box(56)).flatten();
                let offset = r.size(72)?;
                let mut dx = Vec::new();
                if offset != 0 {
                    let stride = if options & 0x2000 != 0 { 8 } else { 4 };
                    let data = Bytes(r.part(offset, count * stride)?);
                    for i in 0..count {
                        if stride == 8 && data.long(i * stride + 4)? != 0. {
                            return None;
                        }
                        dx.push(data.long(i * stride)?);
                    }
                }
                self.text(&text, point(36)?, area, options, &dx)?;
            }
            108 => {
                let (count, options) = (r.size(16)?, r.u32(20)?);
                if options & 0x10 != 0 || count > MAX_TEXT {
                    return None;
                }
                let has_box = options & 0x100 == 0;
                let area = has_box.then(|| r.long_box(36)).flatten();
                let start = if has_box { 52 } else { 36 };
                let text = match options & 0x200 {
                    0 => wide_letters(r.part(start, count * 2)?)?,
                    _ => r
                        .part(start, count)?
                        .iter()
                        .map(|b| char::from(*b))
                        .collect(),
                };
                self.text(&text, point(8)?, area, options, &[])?;
            }
            93 | 94 => self.put(r.size(8)?, Object::Brush(Brush::Other))?,
            95 => {
                let style = r.u32(28)?;
                let is_plain = r.u32(36)? == 0 || style & 0xf == 5;
                let pen = is_plain
                    .then(|| Pen::read(style, r.long(32)?, r.color(40, &self.now.palette)?));
                self.put(r.size(8)?, Object::Pen(pen.flatten()))?;
            }
            // From right to left, everything would be mirrored.
            115 => (r.u32(8)? == 0).then_some(())?,
            // Hints for printers, colors and devices. They draw nothing.
            13 | 16 | 21 | 23 | 58 | 98..=101 | 104 | 109..=113 | 119..=122 => {}
            _ => return None,
        }
        Some(())
    }
}

fn rule(mode: u32) -> FillRule {
    match mode {
        2 => FillRule::Winding,
        _ => FillRule::EvenOdd,
    }
}

fn world(r: Bytes<'_>) -> Option<Transform> {
    Some(Transform::from_row(
        r.real(8)?,
        r.real(12)?,
        r.real(16)?,
        r.real(20)?,
        r.real(24)?,
        r.real(28)?,
    ))
}

/// The length of a record, its number and what comes after it.
fn wmf_record_at(file: Bytes<'_>, at: usize) -> Option<(usize, u16, &[u8])> {
    let size = file.size(at)?.checked_mul(2)?;
    let kind = file.u16(at + 4)?;
    Some((size, kind, file.part(at, size)?.get(6..)?))
}

/// Every record: its number and what comes after it.
fn wmf_records(file: Bytes<'_>, start: usize) -> impl Iterator<Item = Option<(u16, Bytes<'_>)>> {
    let mut at = Some(start);
    std::iter::from_fn(move || {
        let from = at?;
        let record = wmf_record_at(file, from);
        at = record.and_then(|(size, kind, _)| (kind != 0).then_some(from + size));
        Some(record.map(|(_, kind, rest)| (kind, Bytes(rest))))
    })
}

fn draw_wmf(file: Bytes<'_>, edge: u32, stop: &dyn Fn() -> bool) -> Option<Pixmap> {
    let mut start = 0;
    let mut window = None;
    if file.u32(0) == Some(PLACEABLE) {
        let [left, top] = [file.short(6)?, file.short(8)?];
        window = Some((left, top, file.short(10)? - left, file.short(12)? - top));
        start = 22;
    }
    if !is_wmf_head(Bytes(file.0.get(start..)?)) {
        return None;
    }
    start += 18;
    let records = || wmf_records(file, start).take(MAX_RECORDS);
    if window.is_none() {
        // The first window that it opens is the whole picture.
        let find = |wanted: u16| {
            let mut found = records().map_while(|record| record);
            let (_, r) = found.find(|(kind, _)| *kind == wanted)?;
            Some((r.short(2)?, r.short(0)?))
        };
        let ((w, h), (x, y)) = (find(0x020c)?, find(0x020b).unwrap_or((0., 0.)));
        window = Some((x, y, w, h));
    }
    let (x, y, w, h) = window?;
    let (pixels, ..) = fit(w.abs(), h.abs(), edge)?;
    let map = Map {
        mode: 8,
        from: Point::from_xy(x, y),
        size: Point::from_xy(w, h),
        to: zero(),
        to_size: Point::from_xy(pixels.width() as f32, pixels.height() as f32),
    };
    let one = Point::from_xy(1., 1.);
    let mut painter = Painter::new(pixels, Transform::identity(), one, map);
    for record in records() {
        let (kind, record) = record?;
        if stop() {
            return None;
        }
        if kind == 0 {
            return Some(painter.pixels);
        }
        painter.spend(0)?;
        painter.wmf_record(kind, record)?;
    }
    None
}

impl Painter {
    /// A new object gets the first number that is free.
    fn add(&mut self, object: Object) -> Option<()> {
        self.spend(self.objects.len() as u64)?;
        let free = self.objects.iter().position(Option::is_none);
        self.put(free.unwrap_or(self.objects.len()), object)
    }

    fn wmf_record(&mut self, kind: u16, r: Bytes<'_>) -> Option<()> {
        // Places have the lower number first in this format.
        let point = |at: usize| Some(Point::from_xy(r.short(at + 2)?, r.short(at)?));
        match kind {
            0x020b => self.now.map.from = point(0)?,
            0x020c => self.now.map.size = point(0)?,
            0x020f => {
                let by = point(0)?;
                let from = self.now.map.from;
                self.now.map.from = Point::from_xy(from.x + by.x, from.y + by.y);
            }
            0x001e => self.save()?,
            0x0127 => self.restore(r.short(0)? as i32)?,
            0x0102 => self.now.has_paper = r.u16(0)? == 2,
            0x0104 => self.now.mix = r.u16(0)?.into(),
            0x0106 => self.now.rule = rule(r.u16(0)?.into()),
            0x012e => self.now.align = r.u16(0)?.into(),
            0x0201 => self.now.paper = r.color(0, &self.now.palette)?,
            0x0209 => self.now.ink = r.color(0, &self.now.palette)?,
            0x0214 => self.now.at = point(0)?,
            0x0213 => self.go_on(&[point(0)?], false)?,
            0x0324 | 0x0325 => {
                let points = r.short_points(2, r.u16(0)?.into())?;
                self.lines(&points, kind == 0x0324)?;
            }
            0x0538 => {
                let lists = usize::from(r.u16(0)?);
                let counts: Option<Vec<usize>> =
                    (0..lists).map(|i| Some(r.u16(2 + i * 2)?.into())).collect();
                let counts = counts?;
                let points = r.short_points(2 + lists * 2, counts.iter().sum())?;
                self.many(&points, &counts, true)?;
            }
            0x041b => self.rectangle(r.short_box(0)?)?,
            0x061c => self.rounded(r.short_box(4)?, r.short(2)?, r.short(0)?)?,
            0x0418 => self.ellipse(r.short_box(0)?)?,
            0x0817 | 0x081a | 0x0830 => {
                let part = match kind {
                    0x0817 => Part::Line,
                    0x081a => Part::Pie,
                    _ => Part::Chord,
                };
                self.part(r.short_box(8)?, point(4)?, point(0)?, part)?;
            }
            0x0416 => self.clip_to_box(r.short_box(0)?)?,
            0x02fa => {
                let pen = Pen::read(
                    r.u16(0)?.into(),
                    r.short(2)?,
                    r.color(6, &self.now.palette)?,
                );
                self.add(Object::Pen(pen))?;
            }
            0x02fc => {
                let brush = Brush::read(r.u16(0)?.into(), r.color(2, &self.now.palette)?);
                self.add(Object::Brush(brush))?;
            }
            0x02fb => {
                let charset = r.part(13, 1)?[0];
                let name = r.0.get(18..)?;
                let name = name.split(|b| *b == 0).next().unwrap_or_default();
                let font = Font {
                    height: r.short(0)?,
                    turn: r.short(4)?,
                    bold: r.u16(8)? >= 600,
                    italic: r.part(10, 1)? != [0],
                    underline: r.part(11, 1)? != [0],
                    strikeout: r.part(12, 1)? != [0],
                    charset,
                    family: letters(name, charset).unwrap_or_default(),
                };
                self.add(Object::Font(font))?;
            }
            0x00f7 => self.add(r.palette(0)?)?,
            0x0234 => self.select(usize::from(r.u16(if r.0.len() >= 4 { 2 } else { 0 })?))?,
            0x06ff => self.add(Object::Other)?,
            0x01f9 | 0x0142 => self.add(Object::Brush(Brush::Other))?,
            0x012d => self.select(r.u16(0)?.into())?,
            0x01f0 => {
                if let Some(object) = self.objects.get_mut(usize::from(r.u16(0)?)) {
                    *object = None;
                }
            }
            0x0a32 => {
                let (count, options) = (usize::from(r.u16(4)?), r.u16(6)?);
                if options & 0x10 != 0 || count > MAX_TEXT {
                    return None;
                }
                let has_box = options & 6 != 0;
                let start = if has_box { 16 } else { 8 };
                let text = letters(r.part(start, count)?, self.now.font.charset)?;
                // This box is not the other way round.
                let area = || {
                    let side = |index: usize| r.short(8 + index * 2);
                    Some([side(0)?, side(1)?, side(2)?, side(3)?])
                };
                let area = has_box.then(area).flatten();
                let off = start + count.next_multiple_of(2);
                let mut dx = Vec::new();
                if r.0.len() > off {
                    for i in 0..count {
                        dx.push(r.short(off + i * 2)?);
                    }
                }
                self.text(&text, point(0)?, area, options.into(), &dx)?;
            }
            0x0521 => {
                let count = usize::from(r.u16(0)?);
                let text = letters(r.part(2, count)?, self.now.font.charset)?;
                self.text(&text, point(2 + count.next_multiple_of(2))?, None, 0, &[])?;
            }
            0x061d => {
                let to = [r.short(10)?, r.short(8)?, r.short(6)?, r.short(4)?];
                self.pattern(to, r.u32(0)?)?;
            }
            0x0f43 | 0x0b41 | 0x0940 => {
                if r.u32(0)? != COPY {
                    return None;
                }
                // After the kind of colors, which only one of them has.
                let at = if kind == 0x0f43 { 6 } else { 4 };
                if kind == 0x0f43 && r.u16(4)? != 0 {
                    return None;
                }
                let (part, to, image) = if kind == 0x0940 {
                    let to = [r.short(14)?, r.short(12)?, r.short(10)?, r.short(8)?];
                    ([r.short(6)?, r.short(4)?, to[2], to[3]], to, 16)
                } else {
                    let four = |at: usize| {
                        Some([
                            r.short(at + 6)?,
                            r.short(at + 4)?,
                            r.short(at + 2)?,
                            r.short(at)?,
                        ])
                    };
                    (four(at)?, four(at + 8)?, at + 16)
                };
                let image = r.0.get(image..)?;
                self.image((image, &[]), part, to, kind == 0x0f43)?;
            }
            0x0149 => (r.u32(0)? == 0).then_some(())?,
            // The mode is always the one that fits the picture into its place. The others are
            // hints for printers, colors and devices.
            0x0108 => self.now.extra = r.short(0)?,
            0x0103 | 0x020d | 0x020e | 0x0107 | 0x020a | 0x0231 | 0x0035 | 0x0626 => {}
            _ => return None,
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(bytes: &[u8], edge: u32) -> Option<Pixmap> {
        super::draw(bytes, edge, &|| false)
    }

    const RED: [i32; 1] = [0x0000_00ff];
    const BLUE: [i32; 1] = [0x00ff_0000];

    fn longs(numbers: &[i32]) -> Vec<u8> {
        numbers.iter().flat_map(|n| n.to_le_bytes()).collect()
    }

    fn shorts(numbers: &[i16]) -> Vec<u8> {
        numbers.iter().flat_map(|n| n.to_le_bytes()).collect()
    }

    /// A drawing of 200 by 100 pixels, of which four are in a millimeter.
    fn emf(records: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut head = longs(&[0, 0, 200, 100, 0, 0, 5000, 2500]);
        head.extend_from_slice(EMF_MARK);
        head.extend(longs(&[0x10000, 0, 0, 0, 0, 0, 0, 800, 400, 200, 100]));
        let mut file = Vec::new();
        for (kind, data) in std::iter::once(&(1, head))
            .chain(records)
            .chain(&[(14, longs(&[0, 0, 20]))])
        {
            file.extend(longs(&[*kind as i32, data.len() as i32 + 8]));
            file.extend(data);
        }
        file
    }

    /// A drawing of 200 by 100 units.
    fn wmf(records: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut file = PLACEABLE.to_le_bytes().to_vec();
        file.extend(shorts(&[0, 0, 0, 200, 100, 96, 0, 0, 0]));
        file.extend(shorts(&[1, 9, 0x300, 0, 0, 8, 0, 0, 0]));
        for (kind, data) in records.iter().chain(&[(0, Vec::new())]) {
            file.extend(longs(&[data.len() as i32 / 2 + 3]));
            file.extend(kind.to_le_bytes());
            file.extend(data);
        }
        file
    }

    fn at(pixels: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let pixel = pixels.pixel(x, y).unwrap();
        [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()]
    }

    /// Take a brush of this color, and no pen.
    fn brush(color: [i32; 1]) -> Vec<(u32, Vec<u8>)> {
        vec![
            (39, longs(&[1, 0, color[0], 0])),
            (37, longs(&[1])),
            (37, longs(&[0x8000_0008_u32 as i32])),
        ]
    }

    const FULL_RED: [u8; 4] = [255, 0, 0, 255];
    const FULL_BLUE: [u8; 4] = [0, 0, 255, 255];

    fn sample() -> Vec<u8> {
        let mut records = brush(RED);
        // The left half in red, by numbers that are ten times as large.
        records.extend([
            (17, longs(&[8])),
            (9, longs(&[2000, 1000])),
            (11, longs(&[200, 100])),
            (43, longs(&[0, 0, 1000, 1000])),
            (33, Vec::new()),
            (30, longs(&[1500, 0, 2000, 1000])),
        ]);
        records.extend(brush(BLUE));
        records.extend([
            // Only the last quarter of it is not clipped.
            (
                3,
                longs(&[0, 0, 0, 0, 4, 1000, 0, 2000, 0, 2000, 1000, 1000, 1000]),
            ),
            (34, longs(&[-1])),
        ]);
        emf(&records)
    }

    #[test]
    fn shapes_are_filled_where_the_file_says() {
        assert!(is_metafile(&sample()));
        let pixels = draw(&sample(), 200).unwrap();
        assert_eq!((pixels.width(), pixels.height()), (200, 100));
        assert_eq!(at(&pixels, 50, 50), FULL_RED);
        assert_eq!(at(&pixels, 125, 50), [0; 4]);
        assert_eq!(at(&pixels, 175, 50), FULL_BLUE);
        // It is as sharp at another size.
        let pixels = draw(&sample(), 1000).unwrap();
        assert_eq!(at(&pixels, 498, 250), FULL_RED);
        assert_eq!(at(&pixels, 502, 250), [0; 4]);
    }

    #[test]
    fn a_path_a_pie_and_a_turned_box_are_drawn() {
        let mut records = brush(RED);
        records.extend([
            (59, Vec::new()),
            (27, longs(&[10, 10])),
            (
                89,
                longs(&[0, 0, 0, 0, 2])
                    .into_iter()
                    .chain(shorts(&[60, 10, 10, 90]))
                    .collect(),
            ),
            (61, Vec::new()),
            (60, Vec::new()),
            (62, longs(&[0, 0, 0, 0])),
            // A quarter of a circle, from the right to the top.
            (47, longs(&[80, 10, 160, 90, 160, 50, 120, 10])),
        ]);
        // A box that is turned by a quarter around its corner.
        let mut turn = Vec::new();
        for n in [0f32, 1., -1., 0., 195., 10.] {
            turn.extend(n.to_le_bytes());
        }
        records.push((35, turn));
        records.push((43, longs(&[0, 0, 80, 20])));
        let pixels = draw(&emf(&records), 200).unwrap();
        assert_eq!(at(&pixels, 20, 20), FULL_RED);
        assert_eq!(at(&pixels, 55, 80), [0; 4]);
        assert_eq!(at(&pixels, 135, 35), FULL_RED);
        assert_eq!(at(&pixels, 105, 35), [0; 4]);
        assert_eq!(at(&pixels, 135, 65), [0; 4]);
        assert_eq!(at(&pixels, 185, 50), FULL_RED);
        assert_eq!(at(&pixels, 170, 50), [0; 4]);
    }

    #[test]
    fn the_older_kind_is_drawn_too() {
        let color = |color: i32| longs(&[color]);
        let mut red = shorts(&[0]);
        red.extend(color(RED[0]));
        red.extend(shorts(&[0]));
        let mut pen = shorts(&[0, 10, 0]);
        pen.extend(color(BLUE[0]));
        let mut picture = longs(&[COPY as i32]);
        // An image of two pixels in the last quarter: green and white.
        picture.extend(shorts(&[1, 2, 0, 0, 50, 50, 50, 150]));
        picture.extend(longs(&[40, 2, 1, 1 | (24 << 16), 0, 0, 0, 0, 0, 0]));
        picture.extend([0, 255, 0, 255, 255, 255, 0, 0]);
        let records = [
            (0x02fc, red),
            (0x02fa, pen),
            (0x012d, shorts(&[0])),
            (0x012d, shorts(&[1])),
            (0x041b, shorts(&[80, 90, 10, 10])),
            (0x0214, shorts(&[20, 100])),
            (0x0213, shorts(&[20, 190])),
            (0x0b41, picture),
        ];
        let file = wmf(&records);
        assert!(is_metafile(&file));
        let pixels = draw(&file, 200).unwrap();
        assert_eq!(at(&pixels, 50, 40), FULL_RED);
        assert_eq!(at(&pixels, 10, 40), FULL_BLUE);
        assert_eq!(at(&pixels, 150, 20), FULL_BLUE);
        assert_eq!(at(&pixels, 155, 75), [0, 255, 0, 255]);
        assert_eq!(at(&pixels, 195, 75), [255; 4]);
        assert_eq!(at(&pixels, 120, 75), [0; 4]);
    }

    #[test]
    fn indexed_brush_colors_use_the_selected_palette_or_leave_the_frame() {
        let mut palette = shorts(&[0x300, 2]);
        palette.extend(longs(&[0, 255]));
        let mut entries = longs(&[2]);
        entries.extend(&palette);
        let indexed = 0x0100_0001;
        let mut records = vec![(49, entries), (48, longs(&[2]))];
        records.extend(brush([indexed]));
        records.push((43, longs(&[0, 0, 100, 100])));
        assert_eq!(at(&draw(&emf(&records), 200).unwrap(), 50, 50), FULL_RED);
        assert!(draw(&emf(&records[2..]), 200).is_none());
        let mut brush = shorts(&[0]);
        brush.extend(longs(&[indexed]));
        brush.extend(shorts(&[0]));
        let records = [
            (0x00f7, palette),
            (0x0234, shorts(&[0, 0])),
            (0x02fc, brush),
            (0x012d, shorts(&[1])),
            (0x041b, shorts(&[100, 100, 0, 0])),
        ];
        assert_eq!(at(&draw(&wmf(&records), 200).unwrap(), 50, 50), FULL_RED);
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn text_records_honor_distances_between_glyph_origins() {
        let mut wide = longs(&[0, 0, 0, 0, 1, 0, 0, 20, 20, 2, 76, 0, 0, 0, 0, 0, 80]);
        wide.extend("HH".encode_utf16().flat_map(u16::to_le_bytes));
        wide.extend(longs(&[80, 16]));
        let mut old = shorts(&[20, 20, 2, 0]);
        old.extend(b"HH");
        old.extend(shorts(&[80, 16]));
        for file in [
            emf(&[(18, longs(&[1])), (84, wide)]),
            wmf(&[(0x0102, shorts(&[1])), (0x0a32, old)]),
        ] {
            let pixels = draw(&file, 200).unwrap();
            let ink = |x| (0..100).any(|y| at(&pixels, x, y)[3] > 128);
            assert!((20..40).any(ink));
            assert!(!(45..95).any(ink));
            assert!((100..120).any(ink));
        }
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn an_arabic_word_keeps_its_join_when_the_record_stretches_it() {
        let mut text = longs(&[0, 0, 0, 0, 1, 0, 0, 20, 20, 2, 76, 0, 0, 0, 0, 0, 80]);
        text.extend("بب".encode_utf16().flat_map(u16::to_le_bytes));
        text.extend(longs(&[48, 48]));
        let file = emf(&[(18, longs(&[1])), (84, text)]);
        let image = draw(&file, 200).unwrap();
        // The joined stroke passes across the boundary between both slots.
        let ink = |x| (0..100).any(|y| at(&image, x, y)[3] > 0);
        assert!((64..68).any(ink) && (68..72).any(ink));
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn text_stands_on_its_line() {
        let mut font = longs(&[1, -40, 0, 0, 0, 400, 0, 0]);
        font.extend("Arial\0".encode_utf16().flat_map(u16::to_le_bytes));
        font.resize(8 * 4 + 64, 0);
        let mut text = longs(&[0, 0, 0, 0, 1, 0, 0, 20, 70, 2, 76, 0, 0, 0, 0, 0, 0]);
        text.extend("HH".encode_utf16().flat_map(u16::to_le_bytes));
        let records = [
            (82, font),
            (37, longs(&[1])),
            (18, longs(&[1])),
            (22, longs(&[24])),
            (24, longs(&BLUE)),
            (84, text),
        ];
        let pixels = draw(&emf(&records), 200).unwrap();
        let inked = |rows: std::ops::Range<u32>| {
            let places = rows.flat_map(|y| (0..200).map(move |x| (x, y)));
            places.filter(|&(x, y)| at(&pixels, x, y)[3] > 128).count()
        };
        // A capital letter is about 29 of 40 pixels high.
        assert!(inked(44..69) > 200, "{}", inked(44..69));
        assert_eq!((inked(0..38), inked(73..100)), (0, 0));
        let left = (0..200).find(|&x| (44..69).any(|y| at(&pixels, x, y)[3] > 128));
        assert!((20..28).contains(&left.unwrap()), "{left:?}");
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn a_text_ends_at_the_edge_of_its_box() {
        let mut font = longs(&[1, -40, 0, 0, 0, 400, 0, 0]);
        font.extend("Arial\0".encode_utf16().flat_map(u16::to_le_bytes));
        font.resize(8 * 4 + 64, 0);
        // The box is 20 wide, and the letters are not.
        let newer_in = |options: i32, area: [i32; 4]| {
            let mut text = longs(&[0, 0, 0, 0, 1, 0, 0, 20, 30, 4, 76, options]);
            text.extend(longs(&area));
            text.extend(longs(&[0]));
            text.extend("HHHH".encode_utf16().flat_map(u16::to_le_bytes));
            let records = [(82, font.clone()), (37, longs(&[1])), (84, text)];
            draw(&emf(&records), 200).unwrap()
        };
        let newer = |options: i32| newer_in(options, [20, 20, 40, 90]);
        let older = |options: i16| {
            let mut face = shorts(&[-40, 0, 0, 0, 400, 0, 0, 0, 0]);
            face.extend(b"Arial\0");
            let mut text = shorts(&[30, 20, 4, options, 20, 20, 40, 90]);
            text.extend(b"HHHH");
            let records = [(0x02fb, face), (0x012d, shorts(&[0])), (0x0a32, text)];
            draw(&wmf(&records), 200).unwrap()
        };
        let inked = |pixels: &Pixmap, columns: std::ops::Range<u32>| {
            let places = columns.flat_map(|x| (0..100).map(move |y| (x, y)));
            places.filter(|&(x, y)| at(pixels, x, y)[3] > 0).count()
        };
        for (cut, free) in [(newer(4), newer(0)), (older(4), older(0x2))] {
            assert!(inked(&cut, 20..40) > 100);
            assert_eq!(inked(&cut, 41..200), 0);
            assert!(inked(&free, 41..200) > 100);
        }
        // Filled and cut off, it stands on the color of the paper.
        let both = newer(6);
        assert_eq!(at(&both, 21, 85), [255; 4]);
        assert_eq!(inked(&both, 41..200), 0);
        // Files say like this that there is no box.
        let free = newer(0);
        for area in [
            [0, 0, -1, -1],
            [0, 0, 0, 0],
            [20, 20, 20, 90],
            [40, 90, 20, 20],
        ] {
            for options in [2, 4, 6] {
                let found = newer_in(options, area);
                assert!(found.data() == free.data(), "{options} {area:?}");
            }
        }
    }

    #[test]
    fn an_image_is_paid_for_before_it_is_unpacked() {
        // Four bytes that say "nothing more" stand for all 16 million pixels.
        let image = |w: i32, h: i32| {
            let mut record = longs(&[0, 0, 0, 0, 10, 10, 0, 0, w, h, 80, 44, 124, 4]);
            record.extend(longs(&[0, COPY as i32, 1, 1]));
            record.extend(longs(&[40, w, h, 1 | (8 << 16), 1, 4, 0, 0, 1, 0]));
            record.extend(longs(&[0x00ff_0000]));
            record.extend([0, 1, 0, 0]);
            (81, record)
        };
        assert!(draw(&emf(&[image(40, 40)]), 100).is_some());
        assert!(draw(&emf(&vec![image(4000, 4000); 5000]), 100).is_none());
    }

    #[test]
    fn a_drawing_stops_when_nobody_waits() {
        let asked = std::cell::Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() > 3
        };
        assert!(super::draw(&sample(), 64, &stop).is_none());
        assert_eq!(asked.get(), 4);
    }

    /// A drawing with something that is not known gets no half picture.
    #[test]
    fn what_is_not_known_is_refused() {
        let with = |record: (u32, Vec<u8>)| draw(&emf(&[record]), 100).is_some();
        assert!(with((43, longs(&[0, 0, 10, 10]))));
        assert!(!with((118, longs(&[0, 0, 10, 10]))), "a gradient");
        assert!(!with((3000, Vec::new())));
        let mut newer = longs(&[28]);
        newer.extend(b"EMF+");
        newer.extend(shorts(&[0x4001, 0, 28, 0]));
        assert!(!with((70, newer.clone())), "only newer calls");
        newer[10] = 1;
        assert!(with((70, newer)));
        // A brush with lines may be made, but nothing can be filled with it.
        let lines = [(39, longs(&[1, 2, 0, 0])), (37, longs(&[1]))];
        assert!(draw(&emf(&lines), 100).is_some());
        let mut used = lines.to_vec();
        used.push((43, longs(&[0, 0, 10, 10])));
        assert!(draw(&emf(&used), 100).is_none());
    }

    #[test]
    fn a_file_cannot_keep_the_app_busy() {
        let mut records = brush(RED);
        for _ in 0..5000 {
            records.push((43, longs(&[0, 0, 200, 100])));
        }
        assert!(draw(&emf(&records), 2048).is_none());
    }

    /// Whatever is wrong in a file, the answer is a picture or none.
    #[test]
    fn damaged_files_do_no_harm() {
        let file = sample();
        // The last record has 20 bytes. When its kind and size are there, the picture is whole.
        for end in 0..file.len() - 12 {
            assert!(draw(&file[..end], 64).is_none(), "{end}");
        }
        for at in 0..file.len() {
            for bad in [0, 1, 0x7f, 0x80, 0xff] {
                let mut file = file.clone();
                file[at] = bad;
                let _ = draw(&file, 64);
            }
        }
    }
}
