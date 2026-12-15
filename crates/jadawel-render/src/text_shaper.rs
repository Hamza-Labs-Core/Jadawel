use std::borrow::Cow;
use std::sync::Mutex;

use cosmic_text::{
    Align, Attrs, Buffer, Color as CosmicColor, Family, FontSystem, Metrics, Shaping, Style,
    SwashCache, Weight, Wrap,
};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

use jadawel_core::layout::Rect;
use jadawel_core::model::{Color, HorizontalAlign, VerticalAlign};
use jadawel_core::text::{TextMeasurer, TextMetrics, TextStyleSpec};

const CARLITO_REGULAR: &[u8] = include_bytes!("../assets/fonts/Carlito-Regular.ttf");
const CARLITO_BOLD: &[u8] = include_bytes!("../assets/fonts/Carlito-Bold.ttf");
const CARLITO_ITALIC: &[u8] = include_bytes!("../assets/fonts/Carlito-Italic.ttf");
const CARLITO_BOLD_ITALIC: &[u8] = include_bytes!("../assets/fonts/Carlito-BoldItalic.ttf");
const NOTO_NASKH_ARABIC: &[u8] = include_bytes!("../assets/fonts/NotoNaskhArabic.ttf");

/// Pure-Rust Arabic + Latin text shaper and glyph rasterizer backed by
/// `cosmic-text` (`harfrust` + `unicode-bidi` + `swash`) using bundled OFL
/// fonts for bit-for-bit deterministic rendering across platforms.
pub struct CosmicShaper {
    inner: Mutex<ShaperInner>,
}

struct ShaperInner {
    font_system: FontSystem,
    swash_cache: SwashCache,
}

impl Default for CosmicShaper {
    fn default() -> Self {
        Self::new()
    }
}

impl CosmicShaper {
    pub fn new() -> Self {
        let mut db = cosmic_text::fontdb::Database::new();
        db.load_font_data(CARLITO_REGULAR.to_vec());
        db.load_font_data(CARLITO_BOLD.to_vec());
        db.load_font_data(CARLITO_ITALIC.to_vec());
        db.load_font_data(CARLITO_BOLD_ITALIC.to_vec());
        db.load_font_data(NOTO_NASKH_ARABIC.to_vec());
        db.set_sans_serif_family("Carlito");
        db.set_serif_family("Noto Naskh Arabic");

        let font_system = FontSystem::new_with_locale_and_db("en-US".to_string(), db);
        let swash_cache = SwashCache::new();
        Self {
            inner: Mutex::new(ShaperInner {
                font_system,
                swash_cache,
            }),
        }
    }

    /// Rasterizes shaped text directly into `pixmap` within `rect` clipped by `clip`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &self,
        pixmap: &mut Pixmap,
        rect: Rect,
        clip: Rect,
        text: &str,
        style: &TextStyleSpec,
        color: Color,
        h_align: HorizontalAlign,
        v_align: VerticalAlign,
        wrap: bool,
        underline: bool,
        strikethrough: bool,
        rotation_deg: i16,
        scale: f32,
    ) {
        if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 {
            return;
        }

        let mut guard = self.inner.lock().expect("shaper mutex poisoned");
        let ShaperInner {
            font_system,
            swash_cache,
        } = &mut *guard;

        let font_px = (style.font_size_pt * (96.0 / 72.0) * scale).clamp(6.0, 240.0);
        let line_h = (font_px * 1.32).ceil();
        let pad_x = 5.0 * scale;
        let pad_y = 2.0 * scale;

        let inner_w = (rect.w * scale - 2.0 * pad_x).max(1.0);

        let mut buffer = Buffer::new(font_system, Metrics::new(font_px, line_h));
        buffer.set_wrap(if wrap { Wrap::WordOrGlyph } else { Wrap::None });
        buffer.set_size(
            if wrap { Some(inner_w) } else { None },
            None,
        );

        let family = if jadawel_core::text::is_rtl_text(text) {
            Family::Serif
        } else {
            Family::SansSerif
        };

        let mut attrs = Attrs::new()
            .family(family)
            .weight(if style.bold { Weight::BOLD } else { Weight::NORMAL })
            .style(if style.italic {
                Style::Italic
            } else {
                Style::Normal
            });
        attrs = attrs.color(CosmicColor::rgba(color.r, color.g, color.b, color.a));

        // Always anchor layout runs at x=0 inside cosmic-text (while preserving full
        // BiDi & Arabic RTL shaping), then position each run using `h_align` below.
        let shaped_text = prepare_bidi_text(text);
        buffer.set_text(&shaped_text, &attrs, Shaping::Advanced, Some(Align::Left));
        buffer.shape_until_scroll(font_system, false);

        // Compute content bounding box from shaped layout runs.
        let mut content_w: f32 = 0.0;
        let mut line_count: usize = 0;
        for run in buffer.layout_runs() {
            content_w = content_w.max(run.line_w);
            line_count += 1;
        }
        let content_h = (line_count.max(1) as f32) * line_h;

        // Handle rotated text via a compact scratch pixmap.
        if rotation_deg != 0 && rotation_deg != 255 {
            let sw = (content_w.ceil() as u32).clamp(4, 1024);
            let sh = (content_h.ceil() as u32).clamp(4, 1024);
            if let Some(mut scratch) = Pixmap::new(sw, sh) {
                blit_buffer_runs(
                    &buffer,
                    font_system,
                    swash_cache,
                    &mut scratch,
                    0.0,
                    0.0,
                    Rect::new(0.0, 0.0, sw as f32, sh as f32),
                    color,
                );
                let cx = (rect.x + rect.w * 0.5) * scale;
                let cy = (rect.y + rect.h * 0.5) * scale;
                let tf = Transform::from_translate(cx - sw as f32 * 0.5, cy - sh as f32 * 0.5)
                    .post_rotate_at(-(rotation_deg as f32), cx, cy);
                let paint = PixmapPaint::default();
                pixmap.draw_pixmap(0, 0, scratch.as_ref(), &paint, tf, None);
            }
            return;
        }

        let origin_x = match h_align {
            HorizontalAlign::Center => rect.x * scale + pad_x + (inner_w - content_w) * 0.5,
            HorizontalAlign::Right => rect.x * scale + pad_x + (inner_w - content_w),
            _ => rect.x * scale + pad_x,
        };
        let origin_y = match v_align {
            VerticalAlign::Top => rect.y * scale + pad_y,
            VerticalAlign::Center => rect.y * scale + (rect.h * scale - content_h) * 0.5,
            VerticalAlign::Bottom => rect.y * scale + rect.h * scale - pad_y - content_h,
        };

        // Intersect cell rect with active clip rect (in physical pixel coordinates).
        let cell_px = Rect::new(
            rect.x * scale,
            rect.y * scale,
            rect.w * scale,
            rect.h * scale,
        );
        let clip_px = Rect::new(
            clip.x * scale,
            clip.y * scale,
            clip.w * scale,
            clip.h * scale,
        );
        let eff_x0 = cell_px.x.max(clip_px.x).max(0.0);
        let eff_y0 = cell_px.y.max(clip_px.y).max(0.0);
        let eff_x1 = cell_px.right().min(clip_px.right()).min(pixmap.width() as f32);
        let eff_y1 = cell_px.bottom().min(clip_px.bottom()).min(pixmap.height() as f32);
        if eff_x1 <= eff_x0 || eff_y1 <= eff_y0 {
            return;
        }
        let eff_clip = Rect::new(eff_x0, eff_y0, eff_x1 - eff_x0, eff_y1 - eff_y0);

        // Per-line horizontal alignment so multi-line right/center wrapped text aligns cleanly.
        for run in buffer.layout_runs() {
            let line_ox = match h_align {
                HorizontalAlign::Center => rect.x * scale + pad_x + (inner_w - run.line_w) * 0.5,
                HorizontalAlign::Right => rect.x * scale + pad_x + (inner_w - run.line_w),
                _ => rect.x * scale + pad_x,
            };
            let _ = origin_x;
            for glyph in run.glyphs {
                let physical = glyph.physical((line_ox, origin_y + run.line_y), 1.0);
                if let Some(image) = swash_cache.get_image(font_system, physical.cache_key) {
                    blit_glyph(
                        pixmap,
                        physical.x + image.placement.left,
                        physical.y - image.placement.top,
                        image.placement.width,
                        image.placement.height,
                        &image.data,
                        image.content,
                        color,
                        eff_clip,
                    );
                }
            }
            if underline {
                let uy = (origin_y + run.line_y + font_px * 0.14).round() as i32;
                draw_hline_clipped(
                    pixmap,
                    line_ox.round() as i32,
                    (line_ox + run.line_w).round() as i32,
                    uy,
                    color,
                    eff_clip,
                );
            }
            if strikethrough {
                let sy = (origin_y + run.line_y - font_px * 0.30).round() as i32;
                draw_hline_clipped(
                    pixmap,
                    line_ox.round() as i32,
                    (line_ox + run.line_w).round() as i32,
                    sy,
                    color,
                    eff_clip,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_buffer_runs(
    buffer: &Buffer,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
    pixmap: &mut Pixmap,
    ox: f32,
    oy: f32,
    clip: Rect,
    color: Color,
) {
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let physical = glyph.physical((ox, oy + run.line_y), 1.0);
            if let Some(image) = swash_cache.get_image(font_system, physical.cache_key) {
                blit_glyph(
                    pixmap,
                    physical.x + image.placement.left,
                    physical.y - image.placement.top,
                    image.placement.width,
                    image.placement.height,
                    &image.data,
                    image.content,
                    color,
                    clip,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_glyph(
    pixmap: &mut Pixmap,
    gx: i32,
    gy: i32,
    gw: u32,
    gh: u32,
    data: &[u8],
    content: cosmic_text::SwashContent,
    color: Color,
    clip: Rect,
) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let cx0 = clip.x.floor() as i32;
    let cy0 = clip.y.floor() as i32;
    let cx1 = clip.right().ceil() as i32;
    let cy1 = clip.bottom().ceil() as i32;
    let pixels = pixmap.data_mut();

    for row in 0..gh as i32 {
        let py = gy + row;
        if py < cy0 || py >= cy1 || py < 0 || py >= ph {
            continue;
        }
        for col in 0..gw as i32 {
            let px = gx + col;
            if px < cx0 || px >= cx1 || px < 0 || px >= pw {
                continue;
            }
            let (sr, sg, sb, sa) = match content {
                cosmic_text::SwashContent::Mask => {
                    let cov = data[(row as u32 * gw + col as u32) as usize];
                    if cov == 0 {
                        continue;
                    }
                    let a = ((cov as u32 * color.a as u32 + 127) / 255) as u8;
                    (color.r, color.g, color.b, a)
                }
                cosmic_text::SwashContent::Color => {
                    let idx = ((row as u32 * gw + col as u32) * 4) as usize;
                    if idx + 3 >= data.len() {
                        continue;
                    }
                    (data[idx], data[idx + 1], data[idx + 2], data[idx + 3])
                }
                cosmic_text::SwashContent::SubpixelMask => {
                    let idx = ((row as u32 * gw + col as u32) * 3) as usize;
                    if idx + 2 >= data.len() {
                        continue;
                    }
                    let cov = ((data[idx] as u32 + data[idx + 1] as u32 + data[idx + 2] as u32) / 3)
                        as u8;
                    if cov == 0 {
                        continue;
                    }
                    let a = ((cov as u32 * color.a as u32 + 127) / 255) as u8;
                    (color.r, color.g, color.b, a)
                }
            };
            if sa == 0 {
                continue;
            }
            blend_premul_pixel(pixels, (py * pw + px) as usize * 4, sr, sg, sb, sa);
        }
    }
}

fn draw_hline_clipped(pixmap: &mut Pixmap, x0: i32, x1: i32, y: i32, color: Color, clip: Rect) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    if y < clip.y.floor() as i32 || y >= clip.bottom().ceil() as i32 || y < 0 || y >= ph {
        return;
    }
    let sx = x0.max(clip.x.floor() as i32).max(0);
    let ex = x1.min(clip.right().ceil() as i32).min(pw);
    let pixels = pixmap.data_mut();
    for x in sx..ex {
        blend_premul_pixel(
            pixels,
            (y * pw + x) as usize * 4,
            color.r,
            color.g,
            color.b,
            color.a,
        );
    }
}

#[inline]
fn blend_premul_pixel(buf: &mut [u8], idx: usize, sr: u8, sg: u8, sb: u8, sa: u8) {
    let a = sa as u32;
    let inv = 255 - a;
    // tiny-skia stores premultiplied RGBA8888.
    let src_r = (sr as u32 * a + 127) / 255;
    let src_g = (sg as u32 * a + 127) / 255;
    let src_b = (sb as u32 * a + 127) / 255;

    let dr = buf[idx] as u32;
    let dg = buf[idx + 1] as u32;
    let db = buf[idx + 2] as u32;
    let da = buf[idx + 3] as u32;

    buf[idx] = (src_r + (dr * inv + 127) / 255).min(255) as u8;
    buf[idx + 1] = (src_g + (dg * inv + 127) / 255).min(255) as u8;
    buf[idx + 2] = (src_b + (db * inv + 127) / 255).min(255) as u8;
    buf[idx + 3] = (a + (da * inv + 127) / 255).min(255) as u8;
}

impl TextMeasurer for CosmicShaper {
    fn measure(&self, text: &str, style: &TextStyleSpec, max_width: Option<f32>) -> TextMetrics {
        let mut guard = self.inner.lock().expect("shaper mutex poisoned");
        let font_px = style.font_size_pt * (96.0 / 72.0);
        let line_h = (font_px * 1.32).ceil();
        let mut buffer = Buffer::new(&mut guard.font_system, Metrics::new(font_px, line_h));
        buffer.set_wrap(if max_width.is_some() {
            Wrap::WordOrGlyph
        } else {
            Wrap::None
        });
        buffer.set_size(max_width, None);
        let family = if jadawel_core::text::is_rtl_text(text) {
            Family::Serif
        } else {
            Family::SansSerif
        };
        let attrs = Attrs::new()
            .family(family)
            .weight(if style.bold { Weight::BOLD } else { Weight::NORMAL })
            .style(if style.italic {
                Style::Italic
            } else {
                Style::Normal
            });
        let shaped_text = prepare_bidi_text(text);
        buffer.set_text(&shaped_text, &attrs, Shaping::Advanced, Some(Align::Left));
        buffer.shape_until_scroll(&mut guard.font_system, false);

        let mut max_w: f32 = 0.0;
        let mut lines: usize = 0;
        for run in buffer.layout_runs() {
            max_w = max_w.max(run.line_w);
            lines += 1;
        }
        TextMetrics {
            width: max_w,
            height: lines.max(1) as f32 * line_h,
            line_count: lines.max(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_arabic_and_digits_shape_all_glyphs_in_bounds() {
        let shaper = CosmicShaper::new();
        for (sample, min_glyphs) in [
            ("148,500.00 ر.س", 13usize),
            ("15 رمضان 1447", 14usize),
            ("1 رمضان 1447 هـ", 16usize),
        ] {
            let m = shaper.measure(
                sample,
                &TextStyleSpec {
                    font_size_pt: 11.0,
                    rtl: true,
                    ..Default::default()
                },
                None,
            );
            assert!(
                m.width > 50.0,
                "expected full measured width for '{sample}', got {:.1}",
                m.width
            );
            let mut guard = shaper.inner.lock().unwrap();
            let mut buffer = Buffer::new(&mut guard.font_system, Metrics::new(16.0, 21.0));
            buffer.set_wrap(Wrap::None);
            buffer.set_size(None, None);
            let attrs = Attrs::new().family(Family::Serif);
            let prepared = prepare_bidi_text(sample);
            buffer.set_text(&prepared, &attrs, Shaping::Advanced, Some(Align::Left));
            buffer.shape_until_scroll(&mut guard.font_system, false);
            let total_glyphs: usize = buffer.layout_runs().map(|r| r.glyphs.len()).sum();
            assert!(
                total_glyphs >= min_glyphs,
                "expected >= {min_glyphs} glyphs for '{sample}', got {total_glyphs}"
            );
        }
    }
}

/// Work around a `cosmic-text 0.19` BiDi bug where an RTL paragraph starting
/// with a leading weak/numeric run (e.g. `"148,500.00 ر.س"` or `"15 رمضان 1447"`)
/// drops the initial numeric span. Prepending an invisible Right-to-Left Mark
/// (`U+200F`) anchors byte 0 as RTL with zero advance width so every digit and
/// Arabic glyph shapes and orders accurately.
fn prepare_bidi_text(text: &str) -> Cow<'_, str> {
    if jadawel_core::text::is_rtl_text(text)
        && !text
            .chars()
            .next()
            .is_some_and(jadawel_core::text::is_rtl_char)
    {
        Cow::Owned(format!("\u{200F}{text}"))
    } else {
        Cow::Borrowed(text)
    }
}
