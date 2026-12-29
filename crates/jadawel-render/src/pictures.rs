// SPDX-License-Identifier: MPL-2.0
//! The pictures of a sheet as pixels. A file is read once, at about the size that is
//! needed, and in a window that is done beside it, so that nobody waits while scrolling.
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use image::{ImageDecoder, ImageFormat, ImageReader};
use jadawel_core::layout::Rect;
use jadawel_core::picture::Picture;
use tiny_skia::{IntSize, Pixmap, Transform};

use crate::{metafile, svg};

/// How much memory pictures may take. A picture that needs more is drawn as a frame and stays
/// in the file.
///
/// SVG drawings and metafiles have no pixels of their own. They are drawn as large as their
/// place needs, at most 2048 pixels on the longer side, so of these limits only
/// `max_kept_bytes`, and `max_pixels` at 0, matter for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureLimits {
    /// A picture with more pixels is not opened. With 0, no picture or drawing is read at all.
    pub max_pixels: u64,
    /// Each of the decoded source and the full-size RGBA buffer must fit this many bytes.
    pub max_read_bytes: u64,
    /// So many bytes are kept for all pictures, and twice as many for those in view.
    pub max_kept_bytes: usize,
}

impl Default for PictureLimits {
    fn default() -> Self {
        Self {
            max_pixels: 64_000_000,
            max_read_bytes: u64::MAX,
            max_kept_bytes: KEPT,
        }
    }
}

impl PictureLimits {
    /// Pictures in view that need more than this get a frame.
    fn most(&self) -> usize {
        self.max_kept_bytes.saturating_mul(2)
    }

    /// Whether a picture may not be read, by what its file says about its size.
    fn is_above(&self, decoder: &impl ImageDecoder) -> bool {
        let (w, h) = decoder.dimensions();
        let pixels = u64::from(w) * u64::from(h);
        // Even a single-channel source becomes RGBA before it is scaled down.
        pixels > self.max_pixels
            || pixels > self.max_read_bytes / 4
            || decoder.total_bytes() > self.max_read_bytes
    }
}

/// The longer side of what is kept of a picture.
const MAX_EDGE: u32 = 2048;
const MIN_EDGE: u32 = 64;
/// It is not halved below this.
const LAST_EDGE: u32 = 8;
/// See [`PictureLimits::max_kept_bytes`].
const KEPT: usize = 256 * 1024 * 1024;
/// The pixels of all drawings of one print. The rest of them get a frame.
const PAPER: usize = if cfg!(test) { 8 << 20 } else { KEPT };
/// The sizes on paper are this many pixels apart, so that boxes of almost one size share.
const PAPER_STEP: u32 = 64;

/// Told when a picture is ready to be drawn.
type Wake = Arc<dyn Fn() + Send + Sync>;

/// The pixels of a picture, and then each time half as many on both sides. Few places on the
/// screen are as large as what is kept, and most of the pixels would be left out there.
pub(crate) type Levels = Arc<[Pixmap]>;

/// The smallest pixels that are enough for a place of this size.
pub(crate) fn enough(levels: &Levels, w: f32, h: f32) -> &Pixmap {
    let is_enough = |p: &&Pixmap| p.width() as f32 >= w && p.height() as f32 >= h;
    levels.iter().rev().find(is_enough).unwrap_or(&levels[0])
}

/// A picture, or why there is none.
pub(crate) enum Seen {
    Ready(Levels),
    /// It is being read.
    Later,
    /// The file is damaged, too large or of a kind that is not known.
    Never,
}

#[derive(Default)]
pub(crate) struct Pictures {
    shelf: Arc<Mutex<Shelf>>,
    paper: Mutex<Paper>,
    wake: Option<Wake>,
    limits: PictureLimits,
}

/// Where the bytes are says which picture it is. They are kept with it, so that no other
/// picture can be there.
type Key = (usize, usize, [u32; 4]);

fn key(picture: &Picture) -> Key {
    let at = |bytes: &Arc<[u8]>| bytes.as_ptr() as usize;
    (
        at(&picture.bytes),
        picture.svg.as_ref().map_or(0, at),
        raster_crop(picture).map(f32::to_bits),
    )
}

struct Held {
    picture: Picture,
    pixels: Option<Levels>,
    /// The size that was asked for. It is not read again for a smaller one.
    edge: u32,
    /// The file has more than what is kept.
    has_more: bool,
    /// The last time that something was drawn with it.
    seen: u64,
    /// So many bytes of it had no room beside the others in view.
    missed: Option<usize>,
}

impl Held {
    fn size(&self) -> usize {
        let levels = self.pixels.iter().flat_map(|levels| levels.iter());
        levels.map(|p| p.data().len()).sum()
    }
}

/// A picture that somebody waits for.
struct Wanted {
    picture: Picture,
    edge: u32,
    seen: u64,
}

/// A drawing in pixels, premultiplied, with its width and its height.
pub(crate) type Drawn = (Arc<[u8]>, (u32, u32));

/// The drawings of one print. A picture is kept with its pixels, so that no other one can
/// have its key.
#[derive(Default)]
struct Paper {
    drawn: HashMap<(Key, u32), (Picture, Option<Drawn>)>,
    size: usize,
    is_full: bool,
}

#[derive(Default)]
struct Shelf {
    held: HashMap<Key, Held>,
    waiting: VecDeque<Wanted>,
    /// The one that is being read, and its size.
    reading: Option<(Key, u32)>,
    is_working: bool,
    now: u64,
    limits: PictureLimits,
}

fn open<T>(shelf: &Mutex<T>) -> MutexGuard<'_, T> {
    shelf.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shelf {
    fn put(&mut self, picture: Picture, edge: u32, read: Option<(Levels, bool)>) {
        let (pixels, has_more) = read.unzip();
        let mut held = Held {
            pixels,
            picture,
            edge,
            has_more: has_more.unwrap_or_default(),
            seen: self.now,
            missed: None,
        };
        let key = key(&held.picture);
        let before = self.held.remove(&key);
        let mut size = held.size() + self.held.values().map(Held::size).sum::<usize>();
        while size > self.limits.max_kept_bytes {
            // What is in view stays. Otherwise it would be read again and again.
            let old = self.held.iter().filter(|(_, h)| h.seen < self.now);
            let Some(old) = old.min_by_key(|(_, h)| h.seen).map(|(key, _)| *key) else {
                break;
            };
            size -= self.held.remove(&old).map_or(0, |held| held.size());
        }
        if size > self.limits.most() {
            held.missed = Some(held.size());
            held.pixels = None;
            // A smaller one is better than a frame.
            if let Some(before) = before {
                (held.pixels, held.edge) = (before.pixels, before.edge);
            }
        }
        self.held.insert(key, held);
    }

    /// The first picture that waits and is still in view.
    fn next(&mut self) -> Option<Wanted> {
        let now = self.now;
        self.waiting.retain(|wanted| wanted.seen >= now);
        self.waiting.pop_front()
    }

    /// Pictures that had no room get another chance when there is some now. Returns whether
    /// one of them does.
    fn make_room(&mut self) -> bool {
        let now = self.now;
        let in_view = self.held.values().filter(|h| h.seen >= now);
        let mut size: usize = in_view.map(Held::size).sum();
        let mut fits = Vec::new();
        for (key, held) in &self.held {
            let Some(missed) = held.missed.filter(|_| held.seen >= now) else {
                continue;
            };
            let more = missed.saturating_sub(held.size());
            if size + more <= self.limits.most() {
                size += more;
                fits.push(*key);
            }
        }
        self.held.retain(|key, held| {
            let has_room = fits.contains(key);
            if has_room {
                held.missed = None;
            }
            !has_room || held.pixels.is_some()
        });
        !fits.is_empty()
    }
}

impl Pictures {
    /// Read pictures on another thread, and call this when one is there.
    pub fn later(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            wake: Some(Arc::new(wake)),
            ..Self::default()
        }
    }

    pub fn with_limits(mut self, limits: PictureLimits) -> Self {
        open(&self.shelf).limits = limits;
        self.limits = limits;
        self
    }

    pub fn limits(&self) -> PictureLimits {
        self.limits
    }

    /// A new view begins. Pictures that are not in it may go.
    pub fn turn_page(&self) {
        open(&self.shelf).now += 1;
    }

    /// The view is complete, so it is known which pictures are in it.
    pub fn end_page(&self) {
        let has_room = open(&self.shelf).make_room();
        if let Some(wake) = self.wake.as_ref().filter(|_| has_room) {
            wake();
        }
    }

    /// Whether a picture has no pixels because of the limits, and not because it is damaged.
    pub fn is_too_large(&self, picture: &Picture) -> bool {
        if self.limits.max_pixels == 0 {
            return false;
        }
        let shelf = open(&self.shelf);
        let held = shelf.held.get(&key(picture));
        if held.is_some_and(|held| held.missed.is_some()) {
            return true;
        }
        drop(shelf);
        if is_drawing(picture) {
            return false;
        }
        let is_above = || {
            let decoder = decoder(&picture.bytes)?;
            Some(self.limits.is_above(&decoder))
        };
        let is_above = catch_unwind(AssertUnwindSafe(is_above));
        is_above.ok().flatten().unwrap_or_default()
    }

    /// The picture for a place of this many pixels on its longer side.
    pub fn get(&self, picture: &Picture, pixels: f32) -> Seen {
        let edge = (pixels.clamp(1., MAX_EDGE as f32).ceil() as u32)
            .next_power_of_two()
            .clamp(MIN_EDGE, MAX_EDGE);
        let mut shelf = open(&self.shelf);
        let now = shelf.now;
        let mut small = None;
        if let Some(held) = shelf.held.get_mut(&key(picture)) {
            held.seen = now;
            match &held.pixels {
                None => return Seen::Never,
                Some(pixels) if held.edge >= edge || !held.has_more || held.missed.is_some() => {
                    return Seen::Ready(pixels.clone())
                }
                Some(pixels) => small = Some(pixels.clone()),
            }
        }
        if let Some(wake) = &self.wake {
            let wanted = key(picture);
            let mut waiting = shelf.waiting.iter_mut();
            let is_read = |(key, size): (Key, u32)| key == wanted && size >= edge;
            if let Some(waits) = waiting.find(|w| key(&w.picture) == wanted) {
                (waits.edge, waits.seen) = (waits.edge.max(edge), now);
            } else if !shelf.reading.is_some_and(is_read) {
                shelf.waiting.push_back(Wanted {
                    picture: picture.clone(),
                    edge,
                    seen: now,
                });
            }
            if shelf.is_working || self.work(wake.clone()) {
                shelf.is_working = true;
                return small.map_or(Seen::Later, Seen::Ready);
            }
            // There is no other thread, so it is done here.
            shelf.waiting.clear();
        }
        drop(shelf);
        let read = read(picture, edge, self.limits, &|| false).map(Read::levels);
        let mut shelf = open(&self.shelf);
        shelf.put(picture.clone(), edge, read);
        let pixels = shelf.held.get(&key(picture)).and_then(|h| h.pixels.clone());
        pixels.map_or(Seen::Never, Seen::Ready)
    }

    /// A drawing for a place on paper of this many pixels on its longer side. Everything that
    /// is printed with it at this size shares the same pixels.
    pub fn on_paper(
        &self,
        picture: &Picture,
        pixels: f32,
        stop: &dyn Fn() -> bool,
    ) -> Option<Drawn> {
        let edge = (pixels.clamp(1., MAX_EDGE as f32).ceil() as u32).next_multiple_of(PAPER_STEP);
        let key = (key(picture), edge);
        let mut paper = open(&self.paper);
        if let Some((_, drawn)) = paper.drawn.get(&key) {
            return drawn.clone();
        }
        if paper.is_full {
            return None;
        }
        let read = read(picture, edge, self.limits, stop);
        if stop() {
            return None;
        }
        let mut drawn = read.map(|read| {
            let size = (read.pixels.width(), read.pixels.height());
            (Arc::from(read.pixels.take()), size)
        });
        let size = drawn.as_ref().map_or(0, |(data, _): &Drawn| data.len());
        if paper.size + size > PAPER {
            paper.is_full = true;
            drawn = None;
        } else {
            paper.size += size;
        }
        paper.drawn.insert(key, (picture.clone(), drawn.clone()));
        drawn
    }

    /// Start to read what waits. It stops when nothing is left.
    fn work(&self, wake: Wake) -> bool {
        let (shelf, limits) = (self.shelf.clone(), self.limits);
        let work = move || loop {
            let next = {
                let mut shelf = open(&shelf);
                let next = shelf.next();
                shelf.is_working = next.is_some();
                shelf.reading = next.as_ref().map(|w| (key(&w.picture), w.edge));
                next
            };
            let Some(Wanted { picture, edge, .. }) = next else {
                return;
            };
            let read = read(&picture, edge, limits, &|| false).map(Read::levels);
            {
                let mut shelf = open(&shelf);
                shelf.reading = None;
                shelf.put(picture, edge, read);
            }
            wake();
        };
        let thread = std::thread::Builder::new().name("pictures".into());
        thread.spawn(work).is_ok()
    }
}

struct Read {
    pixels: Pixmap,
    has_more: bool,
}

impl Read {
    fn levels(self) -> (Levels, bool) {
        let mut levels = vec![self.pixels];
        while let Some(half) = levels.last().and_then(half) {
            levels.push(half);
        }
        (levels.into(), self.has_more)
    }
}

/// With half as many pixels on both sides, or `None` if there are only a few.
fn half(pixels: &Pixmap) -> Option<Pixmap> {
    let (w, h) = (pixels.width(), pixels.height());
    if w.max(h) <= LAST_EDGE {
        return None;
    }
    let to = (w.div_ceil(2), h.div_ceil(2));
    let data = average(pixels.data(), (w, h), to);
    Pixmap::from_vec(data, IntSize::from_wh(to.0, to.1)?)
}

/// Fewer pixels. Each new one is the average of all that it covers, also of those that it
/// covers in part, so that slanted edges stay smooth.
fn average(data: &[u8], (w, h): (u32, u32), (to_w, to_h): (u32, u32)) -> Vec<u8> {
    let [w, h, to_w, to_h] = [w, h, to_w, to_h].map(u64::from);
    let add = |to: &mut [u64; 4], pixel: [u64; 4], part: u64| {
        for (to, from) in to.iter_mut().zip(pixel) {
            *to += from * part;
        }
    };
    let all = w * h;
    let mut out = Vec::with_capacity((to_w * to_h * 4) as usize);
    let mut line = vec![[0; 4]; to_w as usize];
    let mut sums = line.clone();
    // An old pixel is `to_w` wide and a new one `w`. This much of the new one is still open.
    let mut below = h;
    for row in data.as_chunks::<4>().0.chunks(w as usize) {
        line.fill([0; 4]);
        let (mut at, mut beside) = (0, w);
        for pixel in row {
            let pixel = pixel.map(u64::from);
            let part = to_w.min(beside);
            add(&mut line[at], pixel, part);
            beside -= part;
            if beside == 0 {
                (at, beside) = (at + 1, w);
                let rest = to_w - part;
                if rest > 0 {
                    add(&mut line[at], pixel, rest);
                    beside -= rest;
                }
            }
        }
        let part = to_h.min(below);
        for (sum, pixel) in sums.iter_mut().zip(&line) {
            add(sum, *pixel, part);
        }
        below -= part;
        if below == 0 {
            let done = sums.iter().flatten();
            out.extend(done.map(|sum| ((sum + all / 2) / all) as u8));
            let rest = to_h - part;
            for (sum, pixel) in sums.iter_mut().zip(&line) {
                *sum = pixel.map(|value| value * rest);
            }
            below = h - rest;
        }
    }
    out
}

/// `stop` says when nobody waits for it any more.
fn read(
    picture: &Picture,
    edge: u32,
    limits: PictureLimits,
    stop: &dyn Fn() -> bool,
) -> Option<Read> {
    if limits.max_pixels == 0 {
        return None;
    }
    // Someone else's file must not end the app.
    let read = || {
        let svg = picture.svg.as_deref().and_then(|svg| svg::draw(svg, edge));
        let svg = svg.or_else(|| svg::draw(&picture.bytes, edge));
        let svg = svg.map(|pixels| Read {
            pixels,
            has_more: edge < MAX_EDGE,
        });
        svg.or_else(|| match metafile::is_metafile(&picture.bytes) {
            true => {
                // Thin lines and small letters need more pixels than there is room for.
                let pixels = metafile::draw(&picture.bytes, edge.max(MAX_EDGE / 2), stop)?;
                let size = (pixels.width(), pixels.height());
                shrink(pixels.take(), size, edge)
            }
            false => read_pixels(&picture.bytes, edge, limits, raster_crop(picture)),
        })
    };
    catch_unwind(AssertUnwindSafe(read)).ok().flatten()
}

type Reader<'a> = ImageReader<Cursor<&'a [u8]>>;

/// Reads a file with pixels of a kind that is known.
fn reader(bytes: &[u8]) -> Option<Reader<'_>> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let is_known = matches!(
        reader.format()?,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Gif
            | ImageFormat::Bmp
            | ImageFormat::WebP
    );
    is_known.then_some(reader)
}

/// Decode before inserting anything. Excel readers expect PNG or JPEG, so keep those
/// files byte for byte and encode the displayed WebP frame as a lossless PNG.
pub fn prepare_picture(bytes: Vec<u8>) -> Option<(Vec<u8>, (u32, u32))> {
    if bytes.len() > jadawel_core::picture::MAX_INSERT_BYTES {
        return None;
    }
    let source = reader(&bytes)?;
    let format = source.format()?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return None;
    }
    let decoder = source.into_decoder().ok()?;
    let size = decoder.dimensions();
    let limits = PictureLimits {
        max_read_bytes: 128 * 1024 * 1024,
        ..Default::default()
    };
    if size.0 == 0 || size.1 == 0 || limits.is_above(&decoder) {
        return None;
    }
    let decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    if format == ImageFormat::WebP {
        let mut png = Cursor::new(Vec::new());
        decoded.write_to(&mut png, ImageFormat::Png).ok()?;
        if png.get_ref().len() > jadawel_core::picture::MAX_INSERT_BYTES {
            return None;
        }
        Some((png.into_inner(), size))
    } else {
        Some((bytes, size))
    }
}

/// Knows the size of a picture before its pixels are read.
fn decoder(bytes: &[u8]) -> Option<impl ImageDecoder + '_> {
    reader(bytes)?.into_decoder().ok()
}

// The screen cache for a raster holds just the visible source pixels. Keep
// negative crop (space around the image) in the destination transform.
fn raster_crop(picture: &Picture) -> [f32; 4] {
    if is_drawing(picture) {
        [0.; 4]
    } else {
        picture.crop.map(|v| v.clamp(0., 1.))
    }
}

pub(crate) fn screen_rect(rect: Rect, picture: &Picture) -> Option<Rect> {
    let full = whole(rect, picture.crop)?;
    let [l, t, r, b] = raster_crop(picture);
    Some(Rect::new(
        full.x + l * full.w,
        full.y + t * full.h,
        full.w * (1. - l - r),
        full.h * (1. - t - b),
    ))
}

fn read_pixels(bytes: &[u8], edge: u32, limits: PictureLimits, crop: [f32; 4]) -> Option<Read> {
    let decoder = decoder(bytes)?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || limits.is_above(&decoder) {
        return None;
    }
    drop(decoder);
    let mut pixels = reader(bytes)?.decode().ok()?.into_rgba8();
    if crop != [0.; 4] {
        let [l, t, r, b] = crop;
        if l + r >= 1. || t + b >= 1. {
            return None;
        }
        let x = (l * w as f32).floor() as u32;
        let y = (t * h as f32).floor() as u32;
        let width = (((1. - r) * w as f32).ceil() as u32)
            .min(w)
            .checked_sub(x)?;
        let height = (((1. - b) * h as f32).ceil() as u32)
            .min(h)
            .checked_sub(y)?;
        tracing::trace!(width, height, "sampling cropped raster");
        pixels = image::imageops::crop_imm(&pixels, x, y, width, height).to_image();
    }
    let (w, h) = pixels.dimensions();
    for pixel in pixels.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        if a < 255 {
            let by = |v: u8| ((u32::from(v) * u32::from(a) + 127) / 255) as u8;
            pixel.0 = [by(r), by(g), by(b), a];
        }
    }
    shrink(pixels.into_raw(), (w, h), edge)
}

/// The pixels with at most this many on the longer side.
fn shrink(mut pixels: Vec<u8>, mut size: (u32, u32), edge: u32) -> Option<Read> {
    let longer = size.0.max(size.1);
    let has_more = longer > edge;
    if has_more {
        let to = |side: u32| {
            let side = u64::from(side) * u64::from(edge) / u64::from(longer);
            (side as u32).max(1)
        };
        let to = (to(size.0), to(size.1));
        pixels = average(&pixels, size, to);
        size = to;
    }
    let pixels = Pixmap::from_vec(pixels, IntSize::from_wh(size.0, size.1)?)?;
    Some(Read { pixels, has_more })
}

/// Where a whole picture goes so that its box shows what is not cut off. `None` if nothing
/// is left of it.
pub(crate) fn whole(rect: Rect, crop: [f32; 4]) -> Option<Rect> {
    let [left, top, right, bottom] = crop;
    let (across, down) = (1. - left - right, 1. - top - bottom);
    if across < 0.0001 || down < 0.0001 {
        return None;
    }
    let (w, h) = (rect.w / across, rect.h / down);
    Some(Rect::new(rect.x - left * w, rect.y - top * h, w, h))
}

/// Whether it is made of shapes and has no pixels of its own.
pub(crate) fn is_drawing(picture: &Picture) -> bool {
    let bytes = &picture.bytes;
    picture.svg.is_some() || svg::is_svg(bytes) || metafile::is_metafile(bytes)
}

/// The width and the height of a picture with pixels, as its file says.
pub(crate) fn size(picture: &Picture) -> Option<(f32, f32)> {
    let reader = ImageReader::new(Cursor::new(&picture.bytes)).with_guessed_format();
    let (w, h) = reader.ok()?.into_dimensions().ok()?;
    Some((w as f32, h as f32))
}

/// From the box of a picture to its place on the sheet, mirrored and turned.
pub(crate) fn turned(rect: Rect, picture: &Picture) -> Transform {
    let (x, y) = (rect.x + rect.w / 2., rect.y + rect.h / 2.);
    let side = |is_flipped: bool| if is_flipped { -1. } else { 1. };
    Transform::from_translate(x, y)
        .pre_rotate(picture.turn)
        .pre_scale(side(picture.flip.0), side(picture.flip.1))
        .pre_translate(-x, -y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_webp_becomes_png_and_jpeg_and_png_keep_their_bytes() {
        let image = image::DynamicImage::new_rgb8(12, 6);
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let mut original = Cursor::new(Vec::new());
            image.write_to(&mut original, format).unwrap();
            let original = original.into_inner();
            let (data, size) = prepare_picture(original.clone()).unwrap();
            assert_eq!(size, (12, 6));
            if format == ImageFormat::WebP {
                assert_eq!(image::guess_format(&data).unwrap(), ImageFormat::Png);
            } else {
                assert_eq!(data, original);
            }
        }
        assert!(prepare_picture(b"\\x89PNG".to_vec()).is_none());
    }

    fn picture(w: u32, h: u32) -> Picture {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(w, h, image::Rgba([10, 200, 30, 255]))
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        Picture::new(bytes.into())
    }

    fn size(seen: Seen) -> (u32, u32) {
        match seen {
            Seen::Ready(levels) => (levels[0].width(), levels[0].height()),
            Seen::Later => (1, 1),
            Seen::Never => (0, 0),
        }
    }

    #[test]
    fn a_picture_is_read_at_the_size_that_is_needed() {
        let pictures = Pictures::default();
        let wide = picture(1000, 500);
        assert_eq!(size(pictures.get(&wide, 100.)), (128, 64));
        assert_eq!(size(pictures.get(&wide, 200.)), (256, 128));
        // Then a smaller one is there already, and it never gets larger than its file.
        assert_eq!(size(pictures.get(&wide, 100.)), (256, 128));
        assert_eq!(size(pictures.get(&wide, 9000.)), (1000, 500));
        assert_eq!(open(&pictures.shelf).held.len(), 1);
    }

    #[test]
    fn a_smaller_picture_has_no_steps() {
        // It gets lighter by the same amount from one pixel to the next.
        let light = |x: f32| x * 4.;
        let line: Vec<u8> = (0..64).flat_map(|x| [light(x as f32) as u8; 4]).collect();
        let data = line.repeat(10);
        let to = (51, 7);
        let smaller = average(&data, (64, 10), to);
        assert_eq!(smaller.len(), 51 * 7 * 4);
        for (index, pixel) in smaller.as_chunks::<4>().0.iter().enumerate() {
            let x = (index % 51) as f32;
            let wanted = light((x + 0.5) * 64. / 51. - 0.5);
            let seen = f32::from(pixel[0]);
            assert!((seen - wanted).abs() <= 1., "{index}: {seen} {wanted}");
        }
        // Parts of a pixel count as parts.
        let three = [[0; 4], [100; 4], [200; 4]].concat();
        assert_eq!(
            average(&three, (3, 1), (2, 1)),
            [[33; 4], [167; 4]].concat()
        );
        assert_eq!(average(&three, (1, 3), (1, 1)), [100; 4]);
    }

    #[test]
    fn a_large_picture_in_a_small_place_loses_no_lines() {
        let lines = image::RgbaImage::from_fn(256, 256, |x, _| {
            image::Rgba([if x % 2 == 0 { 255 } else { 0 }, 0, 0, 255])
        });
        let mut bytes = Vec::new();
        let mut to = Cursor::new(&mut bytes);
        lines.write_to(&mut to, ImageFormat::Png).unwrap();
        let pictures = Pictures::default();
        let Seen::Ready(levels) = pictures.get(&Picture::new(bytes.into()), 256.) else {
            panic!("it is not there");
        };
        let small = enough(&levels, 30., 20.);
        assert_eq!((small.width(), small.height()), (32, 32));
        assert!(small.pixels().iter().all(|p| p.red() == 128));
        assert_eq!(enough(&levels, 129., 20.).width(), 256);
        assert_eq!(enough(&levels, 900., 900.).width(), 256);
    }

    #[test]
    fn a_damaged_or_very_large_picture_is_refused() {
        let pictures = Pictures::default();
        let good = picture(40, 40);
        let short = Picture::new(good.bytes[..good.bytes.len() / 2].into());
        // The header says 60,000 by 60,000.
        let mut large = good.bytes.to_vec();
        large[16..24].copy_from_slice(&[0, 0, 0xea, 0x60, 0, 0, 0xea, 0x60]);
        let large = Picture::new(large.into());
        for bad in [short, large, Picture::new(Arc::from(&b"hello"[..]))] {
            assert_eq!(size(pictures.get(&bad, 100.)), (0, 0));
        }
        assert_eq!(size(pictures.get(&good, 100.)), (40, 40));
    }

    #[test]
    fn a_grayscale_picture_needs_room_for_four_bytes_per_pixel() {
        let mut bytes = Vec::new();
        image::DynamicImage::new_luma8(100, 100)
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        let picture = Picture::new(bytes.into());
        for (max_read_bytes, expected) in [(39_999, (0, 0)), (40_000, (100, 100))] {
            let pictures = Pictures::default().with_limits(PictureLimits {
                max_read_bytes,
                ..PictureLimits::default()
            });
            assert_eq!(size(pictures.get(&picture, 100.)), expected);
            assert_eq!(pictures.is_too_large(&picture), max_read_bytes < 40_000);
        }
    }

    #[test]
    fn a_host_can_lower_the_limits() {
        let png = |wide: bool| {
            let image = match wide {
                true => image::DynamicImage::new_rgba16(100, 100),
                false => image::DynamicImage::new_rgba8(100, 100),
            };
            let mut bytes = Vec::new();
            image
                .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
                .unwrap();
            Picture::new(bytes.into())
        };
        let usual = PictureLimits::default();
        let seen = |picture: &Picture, limits| {
            size(Pictures::default().with_limits(limits).get(picture, 100.))
        };
        let (plain, wide) = (png(false), png(true));
        for picture in [&plain, &wide] {
            assert_eq!(seen(picture, usual), (100, 100));
        }
        let pixels = |max_pixels| PictureLimits {
            max_pixels,
            ..usual
        };
        assert_eq!(seen(&plain, pixels(10_000)), (100, 100));
        assert_eq!(seen(&plain, pixels(9_999)), (0, 0));
        // 16 bits for each colour take twice the room.
        let bytes = PictureLimits {
            max_read_bytes: 40_000,
            ..usual
        };
        assert_eq!(seen(&plain, bytes), (100, 100));
        assert_eq!(seen(&wide, bytes), (0, 0));
        // Nothing is read, and drawings are not either.
        assert_eq!(seen(&drawing(0), usual), (128, 128));
        assert_eq!(seen(&drawing(0), pixels(0)), (0, 0));
        assert_eq!(seen(&plain, pixels(0)), (0, 0));
        // Two pictures of 40 KB and their smaller copies have no room together.
        let kept = PictureLimits {
            max_kept_bytes: 40_000,
            ..usual
        };
        let pictures = Pictures::default().with_limits(kept);
        assert_eq!(size(pictures.get(&plain, 100.)), (100, 100));
        let second = png(false);
        assert_eq!(size(pictures.get(&second, 100.)), (0, 0));
        assert!(pictures.is_too_large(&second));
        // Once the first one is out of view, the other one takes its place.
        pictures.turn_page();
        assert_eq!(size(pictures.get(&png(false), 100.)), (100, 100));
        assert_eq!(
            open(&pictures.shelf)
                .held
                .values()
                .filter(|h| h.pixels.is_some())
                .count(),
            1
        );
    }

    #[test]
    fn only_what_the_limits_keep_out_is_too_large() {
        let is_too_large = |picture: &Picture, max_pixels| {
            let limits = PictureLimits {
                max_pixels,
                ..PictureLimits::default()
            };
            let pictures = Pictures::default().with_limits(limits);
            let _ = pictures.get(picture, 100.);
            pictures.is_too_large(picture)
        };
        let good = picture(100, 100);
        assert!(!is_too_large(&good, 10_000));
        assert!(is_too_large(&good, 9_999));
        // Nothing is read then, so nothing is known about it.
        assert!(!is_too_large(&good, 0));
        let damaged = Picture::new(good.bytes[..good.bytes.len() / 2].into());
        assert!(!is_too_large(&damaged, 10_000));
        assert!(!is_too_large(&Picture::new(b"no picture"[..].into()), 1));
        assert!(!is_too_large(&drawing(0), 1));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_window_does_not_wait_for_a_picture() {
        let (tell, told) = std::sync::mpsc::channel();
        let pictures = Pictures::later(move || tell.send(()).unwrap());
        let (a, b) = (picture(300, 300), picture(500, 100));
        assert_eq!(size(pictures.get(&a, 64.)), (1, 1));
        let _ = pictures.get(&b, 64.);
        let long = std::time::Duration::from_secs(60);
        told.recv_timeout(long).unwrap();
        told.recv_timeout(long).unwrap();
        assert_eq!(size(pictures.get(&a, 64.)), (64, 64));
        assert_eq!(size(pictures.get(&b, 64.)), (64, 12));
        // A larger one comes later too, and the small one shows until then.
        assert_eq!(size(pictures.get(&a, 200.)), (64, 64));
        told.recv_timeout(long).unwrap();
        assert_eq!(size(pictures.get(&a, 200.)), (256, 256));
    }

    fn drawing(id: usize) -> Picture {
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" id="d{id}" viewBox="0 0 8 8"><path d="M0 0h8v8z" fill="#1f6675"/></svg>"##
        );
        Picture::new(svg.into_bytes().into())
    }

    #[test]
    fn copies_of_a_drawing_share_their_pixels_on_paper() {
        let pictures = Pictures::default();
        let icon = drawing(0);
        // 20 by 20 on the sheet, with 300 dots per inch.
        let drawn = || pictures.on_paper(&icon.clone(), 62.5, &|| false).unwrap();
        let first = drawn();
        assert_eq!(first.1, (64, 64));
        assert!((0..200).all(|_| Arc::ptr_eq(&first.0, &drawn().0)));
        assert_eq!(open(&pictures.paper).size, 64 * 64 * 4);
        // Another size has its own pixels, with the largest one as the end.
        let large = pictures.on_paper(&icon, 512., &|| false).unwrap();
        assert_eq!(large.1, (512, 512));
    }

    #[test]
    fn many_drawings_do_not_fill_the_memory() {
        let pictures = Pictures::default();
        let drawings: Vec<_> = (0..200).map(drawing).collect();
        let is_there = |d: &Picture| pictures.on_paper(d, 512., &|| false).is_some();
        // Each one takes a megabyte.
        assert_eq!(drawings.iter().filter(|d| is_there(d)).count(), 8);
        assert_eq!(open(&pictures.paper).size, PAPER);
        assert!(is_there(&drawings[0]), "it is there already");
    }

    #[test]
    fn a_print_that_was_stopped_keeps_nothing() {
        let pictures = Pictures::default();
        assert!(pictures.on_paper(&drawing(0), 64., &|| true).is_none());
        assert!(pictures.on_paper(&drawing(0), 64., &|| false).is_some());
    }

    #[test]
    fn a_picture_without_room_comes_when_there_is_some() {
        let mut shelf = Shelf::default();
        let (a, b) = (picture(4, 4), picture(5, 5));
        let read = |p: &Picture| {
            super::read(p, MIN_EDGE, PictureLimits::default(), &|| false).map(Read::levels)
        };
        shelf.put(a.clone(), 64, read(&a));
        shelf.put(b.clone(), 64, None);
        let missing = shelf.held.get_mut(&key(&b)).unwrap();
        missing.missed = Some(PictureLimits::default().most());
        assert!(!shelf.make_room(), "the other one is in view");
        shelf.now += 1;
        shelf.held.get_mut(&key(&b)).unwrap().seen = shelf.now;
        assert!(shelf.make_room());
        assert!(!shelf.held.contains_key(&key(&b)), "it is read again");
        // A damaged one is not.
        shelf.put(b.clone(), 64, None);
        assert!(!shelf.make_room());
    }

    #[test]
    fn what_is_out_of_view_is_not_read() {
        let mut shelf = Shelf::default();
        let wanted = |picture: Picture, seen| Wanted {
            picture,
            edge: 64,
            seen,
        };
        let (old, new) = (picture(4, 4), picture(5, 5));
        shelf
            .waiting
            .extend([wanted(old, 0), wanted(new.clone(), 1)]);
        shelf.now = 1;
        assert!(shelf.next().is_some_and(|w| key(&w.picture) == key(&new)));
        assert!(shelf.next().is_none());
    }

    #[test]
    fn a_narrow_crop_is_taken_before_downsampling_and_has_its_own_cache_entry() {
        let cache = Pictures::default();
        let mut cropped = picture(4096, 64);
        let full = cropped.clone();
        cropped.crop = [0.75, 0., 0.1875, 0.];
        assert_eq!(size(cache.get(&cropped, 256.)), (256, 64));
        assert_ne!(size(cache.get(&full, 256.)), (256, 64));
        cropped.crop = [0., 0., 0.96875, 0.];
        assert_eq!(size(cache.get(&cropped, 256.)), (128, 64));
    }

    #[test]
    fn a_cut_picture_fills_its_box() {
        let rect = Rect::new(10., 10., 50., 40.);
        let at = whole(rect, [0.25, 0., 0.25, 0.5]).unwrap();
        assert_eq!((at.x, at.y, at.w, at.h), (-15., 10., 100., 80.));
        assert!(whole(rect, [0.5, 0., 0.5, 0.]).is_none());
        // Below 0 there is room on both sides.
        let at = whole(rect, [-0.5, 0., -0.5, 0.]).unwrap();
        assert_eq!((at.x, at.w), (22.5, 25.));
    }
}
