// SPDX-License-Identifier: MPL-2.0
//! The pictures of a sheet as pixels. A file is read once, at about the size that is
//! needed, and in a window that is done beside it, so that nobody waits while scrolling.
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use image::{ImageFormat, ImageReader};
use jadawel_core::layout::Rect;
use jadawel_core::picture::Picture;
use tiny_skia::{IntSize, Pixmap, Transform};

use crate::{metafile, svg};

/// A picture with more pixels is not opened.
const MAX_PIXELS: u64 = 64_000_000;
/// The longer side of what is kept of a picture.
const MAX_EDGE: u32 = 2048;
const MIN_EDGE: u32 = 64;
/// So many bytes are kept for all pictures, more only for those in view.
const KEPT: usize = 256 * 1024 * 1024;
/// Pictures in view that need more than this get a frame.
const MOST: usize = 2 * KEPT;

/// Told when a picture is ready to be drawn.
type Wake = Arc<dyn Fn() + Send + Sync>;

/// A picture, or why there is none.
pub(crate) enum Seen {
    Ready(Arc<Pixmap>),
    /// It is being read.
    Later,
    /// The file is damaged, too large or of a kind that is not known.
    Never,
}

#[derive(Default)]
pub(crate) struct Pictures {
    shelf: Arc<Mutex<Shelf>>,
    wake: Option<Wake>,
}

/// Where the bytes are says which picture it is. They are kept with it, so that no other
/// picture can be there.
type Key = (usize, usize);

fn key(picture: &Picture) -> Key {
    let at = |bytes: &Arc<[u8]>| bytes.as_ptr() as usize;
    (at(&picture.bytes), picture.svg.as_ref().map_or(0, at))
}

struct Held {
    picture: Picture,
    pixels: Option<Arc<Pixmap>>,
    /// The size that was asked for. It is not read again for a smaller one.
    edge: u32,
    /// The file has more than what is kept.
    has_more: bool,
    /// The last time that something was drawn with it.
    seen: u64,
}

impl Held {
    fn size(&self) -> usize {
        self.pixels.as_ref().map_or(0, |p| p.data().len())
    }
}

#[derive(Default)]
struct Shelf {
    held: HashMap<Key, Held>,
    waiting: VecDeque<(Picture, u32)>,
    is_working: bool,
    now: u64,
}

fn open(shelf: &Mutex<Shelf>) -> MutexGuard<'_, Shelf> {
    shelf.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shelf {
    fn put(&mut self, picture: Picture, edge: u32, read: Option<Read>) {
        let has_more = read.as_ref().is_some_and(|read| read.has_more);
        let mut held = Held {
            pixels: read.map(|read| Arc::new(read.pixels)),
            picture,
            edge,
            has_more,
            seen: self.now,
        };
        let key = key(&held.picture);
        self.held.remove(&key);
        let mut size = held.size() + self.held.values().map(Held::size).sum::<usize>();
        while size > KEPT {
            // What is in view stays. Otherwise it would be read again and again.
            let old = self.held.iter().filter(|(_, h)| h.seen < self.now);
            let Some(old) = old.min_by_key(|(_, h)| h.seen).map(|(key, _)| *key) else {
                break;
            };
            size -= self.held.remove(&old).map_or(0, |held| held.size());
        }
        if size > MOST {
            held.pixels = None;
        }
        self.held.insert(key, held);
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

    /// A new view begins. Pictures that are not in it may go.
    pub fn turn_page(&self) {
        open(&self.shelf).now += 1;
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
                Some(pixels) if held.edge >= edge || !held.has_more => {
                    return Seen::Ready(pixels.clone())
                }
                Some(pixels) => small = Some(pixels.clone()),
            }
        }
        if let Some(wake) = &self.wake {
            let wanted = key(picture);
            if !(shelf.waiting.iter()).any(|(p, size)| key(p) == wanted && *size >= edge) {
                shelf.waiting.push_back((picture.clone(), edge));
            }
            if shelf.is_working || self.work(wake.clone()) {
                shelf.is_working = true;
                return small.map_or(Seen::Later, Seen::Ready);
            }
            // There is no other thread, so it is done here.
            shelf.waiting.clear();
        }
        drop(shelf);
        let read = read(picture, edge);
        let mut shelf = open(&self.shelf);
        shelf.put(picture.clone(), edge, read);
        let pixels = shelf.held.get(&key(picture)).and_then(|h| h.pixels.clone());
        pixels.map_or(Seen::Never, Seen::Ready)
    }

    /// The same for paper, which waits for it. Nothing is kept.
    pub fn read_now(picture: &Picture) -> Option<Pixmap> {
        read(picture, MAX_EDGE).map(|read| read.pixels)
    }

    /// Start to read what waits. It stops when nothing is left.
    fn work(&self, wake: Wake) -> bool {
        let shelf = self.shelf.clone();
        let work = move || loop {
            let next = {
                let mut shelf = open(&shelf);
                let next = shelf.waiting.front().cloned();
                shelf.is_working = next.is_some();
                next
            };
            let Some((picture, edge)) = next else {
                return;
            };
            let read = read(&picture, edge);
            {
                let mut shelf = open(&shelf);
                // While it was being read, it stayed first, so that nobody asked again.
                shelf.waiting.pop_front();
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

fn read(picture: &Picture, edge: u32) -> Option<Read> {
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
                let pixels = metafile::draw(&picture.bytes, edge.max(MAX_EDGE / 2))?;
                let size = (pixels.width(), pixels.height());
                shrink(pixels.take(), size, edge)
            }
            false => read_pixels(&picture.bytes, edge),
        })
    };
    catch_unwind(AssertUnwindSafe(read)).ok().flatten()
}

fn read_pixels(bytes: &[u8], edge: u32) -> Option<Read> {
    let reader = || ImageReader::new(Cursor::new(bytes)).with_guessed_format();
    let reader_of_size = reader().ok()?;
    if !matches!(
        reader_of_size.format()?,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Gif
            | ImageFormat::Bmp
            | ImageFormat::WebP
    ) {
        return None;
    }
    let (w, h) = reader_of_size.into_dimensions().ok()?;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let mut pixels = reader().ok()?.decode().ok()?.into_rgba8();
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
fn shrink(pixels: Vec<u8>, (w, h): (u32, u32), edge: u32) -> Option<Read> {
    let mut pixels = image::RgbaImage::from_raw(w, h, pixels)?;
    let longer = w.max(h);
    let has_more = longer > edge;
    if has_more {
        let to = |side: u32| {
            let side = u64::from(side) * u64::from(edge) / u64::from(longer);
            (side as u32).max(1)
        };
        pixels = image::imageops::thumbnail(&pixels, to(w), to(h));
    }
    let size = IntSize::from_wh(pixels.width(), pixels.height())?;
    let pixels = Pixmap::from_vec(pixels.into_raw(), size)?;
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

/// The width and the height of a picture, as its file says.
pub(crate) fn size(picture: &Picture) -> Option<(f32, f32)> {
    if is_drawing(picture) {
        let read = read(picture, MIN_EDGE)?;
        return Some((read.pixels.width() as f32, read.pixels.height() as f32));
    }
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

    fn picture(w: u32, h: u32) -> Picture {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(w, h, image::Rgba([10, 200, 30, 255]))
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        Picture::new(bytes.into())
    }

    fn size(seen: Seen) -> (u32, u32) {
        match seen {
            Seen::Ready(pixels) => (pixels.width(), pixels.height()),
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
