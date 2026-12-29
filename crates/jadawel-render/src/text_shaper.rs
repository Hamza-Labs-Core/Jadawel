//! Pure-Rust Arabic + Latin text shaper and glyph outline rasterizer backed by
//! `nosos-text` (`rustybuzz` + `unicode-bidi` + `ttf-parser`) and `tiny-skia`.

use jadawel_core::model::{FontEffects, ScriptPosition, Underline};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use nosos_text::ttf_parser::GlyphId;
use nosos_text::{Font, Limits, Line, Options, Span, Style};
use tiny_skia::{
    Color as SkiaColor, FillRule, FilterQuality, Paint, PathBuilder, Pixmap, PixmapPaint,
    Rect as SkiaRect, Transform,
};

use crate::page::{Page, Target};
use jadawel_core::layout::Rect;
use jadawel_core::model::{
    Color, HorizontalAlign, RichTextRun, VerticalAlign, MAX_CELL_TEXT_CHARS,
};
use jadawel_core::text::{TextMeasurer, TextMetrics, TextStyleSpec};

const MAX_SHAPED_CACHE_ENTRIES: usize = 2048;
/// The largest font of Excel, 409 points, at twice the zoom on a display with twice the pixels.
const MAX_FONT_PX: f32 = 2200.0;
/// Matches `nosos-text`'s default byte budget (32 KiB) while also capping Excel's 32,767 char limit.
const MAX_SHAPE_BYTES: usize = 32_767;

use jadawel_core::modern_chart::SkiaOutline;

#[derive(Clone, Copy)]
struct RunVisual {
    kind: Underline,
    position: ScriptPosition,
    shadow: bool,
    outline: bool,
    color: Color,
    underline: bool,
    strikethrough: bool,
}

/// Optional metafile advances. Position clusters only after shaping the entire
/// run so ligatures, marks and Arabic joining forms survive.
#[derive(Clone, Copy, Default)]
pub(crate) struct Spacing<'a> {
    pub origins: &'a [(f32, f32)],
    pub width: f32,
    pub relative: bool,
}

/// Pure-Rust text shaper backed by `nosos-text` with bounded shaped-run caching.
pub struct NososShaper {
    cache: Mutex<HashMap<u64, Arc<Vec<Line>>>>,
}

impl Default for NososShaper {
    fn default() -> Self {
        Self::new()
    }
}

impl NososShaper {
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(HashMap::with_capacity(256)),
        }
    }

    /// Clears cached shaped runs (for example, after registering new runtime fonts).
    pub fn clear_cache(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.clear();
        }
    }

    fn resolve_font(family: &str, bold: bool, italic: bool) -> Font {
        let fam = family.trim();
        let canonical = match fam.to_ascii_lowercase().as_str() {
            "" | "calibri" | "carlito" | "sans-serif" => "Carlito",
            "cambria" | "caladea" => "Cambria",
            "arial" | "helvetica" | "liberation sans" => "Arial",
            "times" | "times new roman" | "serif" | "liberation serif" => "Times",
            "courier" | "courier new" | "consolas" | "monospace" | "liberation mono" => {
                "Courier New"
            }
            "noto naskh arabic" | "arabic" | "tahoma" | "simplified arabic" => "Noto Naskh Arabic",
            _ => fam,
        };
        Font::resolve(canonical, bold, italic)
    }

    /// Truncates `text` safely on UTF-8 character boundaries to at most `max_chars` characters
    /// and `MAX_SHAPE_BYTES` bytes.
    fn truncate_str(text: &str, max_chars: usize) -> &str {
        let cap_chars = max_chars.min(MAX_CELL_TEXT_CHARS);
        if text.len() <= MAX_SHAPE_BYTES && text.len() <= cap_chars {
            return text;
        }
        let mut end = 0usize;
        for (count, (idx, ch)) in text.char_indices().enumerate() {
            let next_end = idx + ch.len_utf8();
            if count >= cap_chars || next_end > MAX_SHAPE_BYTES {
                break;
            }
            end = next_end;
        }
        &text[..end]
    }

    fn shape_cached(
        &self,
        text: &str,
        spans: &[Span],
        options: Options,
        single_line: bool,
    ) -> Arc<Vec<Line>> {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        single_line.hash(&mut hasher);
        options.width.to_bits().hash(&mut hasher);
        options.rtl.hash(&mut hasher);
        options.max_lines.hash(&mut hasher);
        for s in spans {
            s.range.start.hash(&mut hasher);
            s.range.end.hash(&mut hasher);
            format!("{:?}", s.style.font).hash(&mut hasher);
            #[cfg(not(feature = "bundled-fonts"))]
            s.style
                .font
                .try_face()
                .map(|face| face as *const _ as usize)
                .hash(&mut hasher);
            s.style.size.to_bits().hash(&mut hasher);
            s.style.rtl.hash(&mut hasher);
        }
        #[cfg(not(feature = "bundled-fonts"))]
        for (family, bold) in [
            ("Noto Naskh Arabic", false),
            ("Noto Naskh Arabic", true),
            ("Arial", false),
            ("Arial", true),
            ("Noto Sans Symbols 2", false),
            ("Noto Emoji", false),
        ] {
            Font::resolve(family, bold, false)
                .try_face()
                .map(|face| face as *const _ as usize)
                .hash(&mut hasher);
        }
        let key = hasher.finish();

        if let Ok(guard) = self.cache.lock() {
            if let Some(hit) = guard.get(&key) {
                return Arc::clone(hit);
            }
        }

        let lines = if single_line && !text.contains('\n') {
            nosos_text::measure(text, spans, options).map(|line| vec![line])
        } else {
            nosos_text::layout(text, spans, options)
        };
        // A host can register fonts after the first frame. Retry failed shapes.
        let Ok(lines) = lines else {
            return Arc::default();
        };
        let arc = Arc::new(lines);

        if let Ok(mut guard) = self.cache.lock() {
            if guard.len() >= MAX_SHAPED_CACHE_ENTRIES {
                guard.clear();
            }
            guard.insert(key, Arc::clone(&arc));
        }
        arc
    }

    /// Rasterizes shaped text outlines directly into `pixmap` within `rect`, clipped to
    /// the intersection of `cell_clip` (which may widen into empty neighbors for overflow)
    /// and `pane_clip` (the active viewport/pane clip).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &self,
        pixmap: &mut Pixmap,
        rect: Rect,
        cell_clip: Rect,
        pane_clip: Rect,
        text: &str,
        runs: Option<&[RichTextRun]>,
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
        self.draw_target(
            &mut Target::Pixels(pixmap, None),
            rect,
            cell_clip,
            pane_clip,
            text,
            runs,
            style,
            color,
            h_align,
            v_align,
            wrap,
            underline,
            strikethrough,
            rotation_deg,
            scale,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_target(
        &self,
        target: &mut Target<'_>,
        rect: Rect,
        cell_clip: Rect,
        pane_clip: Rect,
        text: &str,
        runs: Option<&[RichTextRun]>,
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
        let on_paper = matches!(target, Target::Page(_));
        self.draw_cell_text(
            |f| f.color.unwrap_or(color),
            target,
            on_paper,
            rect,
            cell_clip,
            pane_clip,
            text,
            runs,
            style,
            color,
            h_align,
            v_align,
            wrap,
            &FontEffects::default(),
            underline,
            strikethrough,
            rotation_deg,
            scale,
            Spacing::default(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_cell_text(
        &self,
        run_ink: impl Fn(&jadawel_core::model::FontStyle) -> Color,
        target: &mut Target<'_>,
        on_paper: bool,
        rect: Rect,
        cell_clip: Rect,
        pane_clip: Rect,
        text: &str,
        runs: Option<&[RichTextRun]>,
        style: &TextStyleSpec,
        color: Color,
        h_align: HorizontalAlign,
        v_align: VerticalAlign,
        wrap: bool,
        effects: &FontEffects,
        underline: bool,
        strikethrough: bool,
        rotation_deg: i16,
        scale: f32,
        spacing: Spacing<'_>,
    ) {
        if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 {
            return;
        }

        // Compute effective clip rect in physical pixels.
        let (most_w, most_h) = match target {
            Target::Pixels(pixmap, _) => (pixmap.width() as f32, pixmap.height() as f32),
            Target::Page(_) => (f32::MAX, f32::MAX),
        };
        let eff_x0 = (cell_clip.x.max(pane_clip.x) * scale).max(0.0);
        let eff_y0 = (cell_clip.y.max(pane_clip.y) * scale).max(0.0);
        let eff_x1 = (cell_clip.right().min(pane_clip.right()) * scale).min(most_w);
        let eff_y1 = (cell_clip.bottom().min(pane_clip.bottom()) * scale).min(most_h);
        if eff_x1 <= eff_x0 || eff_y1 <= eff_y0 {
            return;
        }
        let eff_clip = Rect::new(eff_x0, eff_y0, eff_x1 - eff_x0, eff_y1 - eff_y0);

        let font_px = (style.font_size_pt * (96.0 / 72.0) * scale).clamp(4.0, MAX_FONT_PX);
        let pad_x = 5.0 * scale;
        let pad_y = 2.0 * scale;
        let inner_w = (rect.w * scale - 2.0 * pad_x).max(1.0);
        let est_line_h = (font_px * 1.32).max(1.0);

        // Limit the number of lines by the visible height.
        let max_lines = if wrap {
            ((eff_clip.h / est_line_h).ceil() as usize + 3).clamp(1, 256)
        } else {
            ((eff_clip.h / est_line_h).ceil() as usize + 2).clamp(1, 64)
        };
        // Every tile of a printed row must shape the same line before clipping.
        // Taking only a tile-sized prefix loses a distant tail and moves the
        // midpoint of centered text. Keep the viewport budget for editing.
        let char_budget = if on_paper {
            MAX_CELL_TEXT_CHARS
        } else if wrap {
            let chars_per_line = (inner_w / (font_px * 0.25)).ceil() as usize + 32;
            (max_lines.saturating_mul(chars_per_line)).clamp(256, MAX_CELL_TEXT_CHARS)
        } else {
            let clip_w = if rotation_deg != 0 && rotation_deg != 255 {
                eff_clip.w.hypot(eff_clip.h)
            } else {
                eff_clip.w
            };
            ((clip_w / (font_px * 0.25)).ceil() as usize + 64).clamp(128, 4_096)
        };

        // Build source string + nosos-text spans + per-span visuals (supporting rich-text runs).
        let mut owned_buf = String::new();
        let mut spans: Vec<Span> = Vec::new();
        let mut visuals: Vec<RunVisual> = Vec::new();

        let shaped_slice: &str = if let Some(rich) = runs.filter(|r| !r.is_empty()) {
            let mut chars_used = 0usize;
            for run in rich {
                if chars_used >= char_budget || owned_buf.len() >= MAX_SHAPE_BYTES {
                    break;
                }
                let rem_bytes = MAX_SHAPE_BYTES - owned_buf.len();
                let mut take = 0usize;
                for (i, ch) in run.text.char_indices() {
                    let next = i + ch.len_utf8();
                    if chars_used >= char_budget || next > rem_bytes {
                        break;
                    }
                    take = next;
                    chars_used += 1;
                }
                if take == 0 {
                    continue;
                }
                let start = owned_buf.len();
                owned_buf.push_str(&run.text[..take]);
                let end = owned_buf.len();
                let (rfam, rsize, rbold, ritalic, rcolor, runder, rstrike) = match &run.font {
                    Some(f) => (
                        if f.family.is_empty() {
                            style.font_family.as_str()
                        } else {
                            f.family.as_ref()
                        },
                        (f.size_pt * (96.0 / 72.0) * scale).clamp(4.0, MAX_FONT_PX),
                        f.bold,
                        f.italic,
                        run_ink(f),
                        f.underline || underline,
                        f.strikethrough || strikethrough,
                    ),
                    None => (
                        style.font_family.as_str(),
                        font_px,
                        style.bold,
                        style.italic,
                        color,
                        underline,
                        strikethrough,
                    ),
                };
                let effect = run.font.as_ref().map_or(effects, |f| &f.effects);
                spans.push(Span {
                    range: start..end,
                    style: Style {
                        font: Self::resolve_font(rfam, rbold, ritalic),
                        size: if effect.position == ScriptPosition::Baseline {
                            rsize
                        } else {
                            rsize * 0.67
                        },
                        rtl: false,
                        object_width: 0.0,
                        ..Style::default()
                    },
                });
                visuals.push(RunVisual {
                    color: rcolor,
                    kind: effect.underline,
                    position: effect.position,
                    shadow: effect.shadow,
                    outline: effect.outline,
                    underline: runder,
                    strikethrough: rstrike,
                });
            }
            &owned_buf
        } else {
            let truncated = Self::truncate_str(text, char_budget);
            spans.push(Span {
                range: 0..truncated.len(),
                style: Style {
                    font: Self::resolve_font(&style.font_family, style.bold, style.italic),
                    size: if effects.position == ScriptPosition::Baseline {
                        font_px
                    } else {
                        font_px * 0.67
                    },
                    rtl: false,
                    object_width: 0.0,
                    ..Style::default()
                },
            });
            visuals.push(RunVisual {
                kind: effects.underline,
                position: effects.position,
                shadow: effects.shadow,
                outline: effects.outline,
                color,
                underline,
                strikethrough,
            });
            truncated
        };

        if shaped_slice.is_empty() {
            return;
        }

        let options = Options {
            width: if wrap { inner_w } else { 1_000_000.0 },
            rtl: Some(style.rtl),
            max_lines,
            ellipsis: false,
            limits: Limits {
                bytes: 32_768,
                spans: 4096,
                grapheme: 256,
            },
            ..Options::default()
        };

        let mut lines = self.shape_cached(shaped_slice, &spans, options, !wrap);
        let mut stretch = Vec::new();
        if !spacing.origins.is_empty() {
            if style.rtl {
                stretch.resize(spacing.origins.len(), 1.);
            }
            for line in Arc::make_mut(&mut lines) {
                // The end of a ligature is the start of the next cluster, not
                // necessarily the next code point. Include combining marks.
                let mut ends = Vec::new();
                if style.rtl {
                    ends.resize(spacing.origins.len(), 0);
                    let mut next = ends.len();
                    for g in &line.glyphs {
                        if let Some(end) = ends.get_mut(g.byte) {
                            *end = 1;
                        }
                    }
                    for (byte, end) in ends.iter_mut().enumerate().rev() {
                        if *end != 0 {
                            *end = next;
                            next = byte;
                        }
                    }
                }
                let mut cluster = None;
                let mut shift = 0.;
                let mut anchor = 0.;
                for glyph in &mut line.glyphs {
                    let Some(&(start, end)) = spacing.origins.get(glyph.byte) else {
                        continue;
                    };
                    if cluster != Some(glyph.byte) {
                        cluster = Some(glyph.byte);
                        anchor = glyph.x;
                        let end = ends
                            .get(glyph.byte)
                            .and_then(|n| n.checked_sub(1))
                            .map_or(end, |i| spacing.origins[i].1);
                        // Repositioning alone pulls joined Arabic strokes apart.
                        // Fit the outline to the requested advance as well.
                        if style.rtl
                            && glyph.advance > 0.
                            && matches!(
                                shaped_slice
                                    .get(glyph.byte..)
                                    .and_then(|s| s.chars().next()),
                                Some('\u{0600}'..='\u{06ff}')
                            )
                        {
                            let extra = if spacing.relative { 1. } else { 0. };
                            stretch[glyph.byte] =
                                (extra + (end - start) / glyph.advance).clamp(0.1, 16.);
                        }
                        shift = match (spacing.relative, style.rtl) {
                            (true, false) => start,
                            (true, true) => spacing.width - line.width - end,
                            (false, false) => start - glyph.x,
                            (false, true) => spacing.width - end - glyph.x,
                        };
                    }
                    let factor = stretch.get(glyph.byte).copied().unwrap_or(1.);
                    glyph.x = anchor + shift + (glyph.x - anchor) * factor;
                    glyph.advance *= factor;
                }
                line.width = spacing.width;
            }
        }
        if h_align == HorizontalAlign::Distributed
            || visuals
                .iter()
                .any(|v| v.position != ScriptPosition::Baseline)
        {
            for line in Arc::make_mut(&mut lines) {
                let space = if h_align == HorizontalAlign::Distributed {
                    (inner_w - line.width).max(0.) / line.glyphs.len().max(1) as f32
                } else {
                    0.
                };
                for (i, g) in line.glyphs.iter_mut().enumerate() {
                    g.x += space * (i as f32 + 0.5);
                    if let Some(v) = g.span.and_then(|i| visuals.get(i)) {
                        g.y += match v.position {
                            ScriptPosition::Baseline => 0.,
                            ScriptPosition::Superscript => -0.48 * g.size,
                            ScriptPosition::Subscript => 0.22 * g.size,
                        };
                    }
                }
            }
        }
        if lines.is_empty() {
            return;
        }

        let line_heights: Vec<f32> = lines
            .iter()
            .map(|l| {
                let h = l.metrics.ascent + l.metrics.descent + l.metrics.line_gap.max(0.0);
                h.max(est_line_h)
            })
            .collect();
        let content_h: f32 = line_heights.iter().sum();
        let content_w: f32 = lines.iter().fold(0.0f32, |acc, l| acc.max(l.width));

        // Handle rotated text with strict clipping to `eff_clip`.
        if rotation_deg != 0 && rotation_deg != 255 {
            self.draw_rotated(
                target,
                rect,
                eff_clip,
                shaped_slice,
                &lines,
                &line_heights,
                &visuals,
                content_w,
                content_h,
                color,
                rotation_deg,
                scale,
            );
            return;
        }

        // Position lines by baseline from nominal font-size metrics rather than each cell's
        // shaped line box, so cells with the same font size and vertical alignment share one
        // baseline across Latin, Arabic fallback, mixed text, numbers, and bold.
        let ref_px = spans.iter().map(|s| s.style.size).fold(font_px, f32::max);
        let ref_ascent = ref_px * 0.95;
        let ref_descent = ref_px * 0.37;
        let baseline_span: f32 = if line_heights.len() > 1 {
            line_heights[..line_heights.len() - 1].iter().sum()
        } else {
            0.0
        };
        let first_baseline_y = match v_align {
            VerticalAlign::Top => rect.y * scale + pad_y + ref_ascent,
            VerticalAlign::Center | VerticalAlign::Distributed | VerticalAlign::Justify => {
                let block_h = ref_ascent + baseline_span + ref_descent;
                rect.y * scale + (rect.h * scale - block_h) * 0.5 + ref_ascent
            }
            VerticalAlign::Bottom => {
                rect.y * scale + rect.h * scale - pad_y - ref_descent - baseline_span
            }
        };

        // Check whether all lines fit cleanly inside `eff_clip` without per-pixel clipping.
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut line_origins: Vec<(f32, f32)> = Vec::with_capacity(lines.len());
        let extra =
            (rect.h * scale - 2. * pad_y - ref_ascent - ref_descent - baseline_span).max(0.);
        let gap = match v_align {
            VerticalAlign::Distributed => extra / lines.len() as f32,
            VerticalAlign::Justify if lines.len() > 1 => extra / (lines.len() - 1) as f32,
            _ => 0.,
        };
        let mut baseline_y = first_baseline_y - gap * (lines.len() - 1) as f32 * 0.5;
        for (line, &lh) in lines.iter().zip(&line_heights) {
            let ox = match h_align {
                HorizontalAlign::Center | HorizontalAlign::CenterContinuous => {
                    rect.x * scale + pad_x + (inner_w - line.width) * 0.5
                }
                HorizontalAlign::Right => rect.x * scale + pad_x + (inner_w - line.width),
                _ => rect.x * scale + pad_x,
            };
            min_x = min_x.min(ox - 2.0);
            max_x = max_x.max(ox + line.width + 2.0);
            min_y = min_y.min(baseline_y - line.metrics.ascent);
            max_y = max_y.max(baseline_y + line.metrics.descent);
            line_origins.push((ox, baseline_y));
            baseline_y += lh + gap;
        }

        let needs_clip = min_x < eff_clip.x
            || max_x > eff_clip.right()
            || min_y < eff_clip.y
            || max_y > eff_clip.bottom();

        if let Target::Page(page) = target {
            if needs_clip {
                page.push_clip(eff_clip);
            }
            page_lines(
                *page,
                shaped_slice,
                &lines,
                &line_origins,
                &visuals,
                color,
                eff_clip,
                (pane_clip.x, pane_clip.right()),
            );
            if needs_clip {
                page.pop();
            }
            return;
        }
        let Target::Pixels(pixmap, _) = target else {
            return;
        };
        if !needs_clip {
            render_lines_direct(
                pixmap,
                &lines,
                &line_origins,
                &visuals,
                color,
                0.0,
                0.0,
                eff_clip,
                &stretch,
            );
        } else {
            // Render into a tiny cell-sized scratch pixmap positioned at `eff_clip`'s integer origin.
            let bx = eff_clip.x.floor();
            let by = eff_clip.y.floor();
            let sw = ((eff_clip.right().ceil() - bx) as u32).clamp(1, 4096);
            let sh = ((eff_clip.bottom().ceil() - by) as u32).clamp(1, 4096);
            if let Some(mut scratch) = Pixmap::new(sw, sh) {
                render_lines_direct(
                    &mut scratch,
                    &lines,
                    &line_origins,
                    &visuals,
                    color,
                    -bx,
                    -by,
                    eff_clip,
                    &stretch,
                );
                pixmap.draw_pixmap(
                    bx as i32,
                    by as i32,
                    scratch.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_rotated(
        &self,
        target: &mut Target<'_>,
        rect: Rect,
        eff_clip: Rect,
        text: &str,
        lines: &[Line],
        line_heights: &[f32],
        visuals: &[RunVisual],
        content_w: f32,
        content_h: f32,
        default_color: Color,
        rotation_deg: i16,
        scale: f32,
    ) {
        let pad = 4.0;
        let tw = (content_w.ceil() as u32 + 8).clamp(4, 1024);
        let th = (content_h.ceil() as u32 + 8).clamp(4, 1024);
        let mut cur_y = pad;
        let mut origins = Vec::with_capacity(lines.len());
        for (line, &lh) in lines.iter().zip(line_heights) {
            let baseline_y = cur_y + line.metrics.ascent.max(lh * 0.72);
            origins.push((pad, baseline_y));
            cur_y += lh;
        }
        let pixmap = match target {
            Target::Pixels(pixmap, _) => pixmap,
            Target::Page(page) => {
                // All of a long text, turned about the middle of the cell.
                let (tw, th) = (content_w + 2.0 * pad, content_h + 2.0 * pad);
                let (cx, cy) = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
                page.push_clip(eff_clip);
                page.push_transform(
                    Transform::from_translate(cx - tw * 0.5, cy - th * 0.5).post_rotate_at(
                        -(rotation_deg as f32),
                        cx,
                        cy,
                    ),
                );
                let all = Rect::new(0.0, 0.0, tw, th);
                let far = (f32::MIN, f32::MAX);
                page_lines(
                    *page,
                    text,
                    lines,
                    &origins,
                    visuals,
                    default_color,
                    all,
                    far,
                );
                page.pop();
                page.pop();
                return;
            }
        };
        let Some(mut text_pm) = Pixmap::new(tw, th) else {
            return;
        };
        let text_clip = Rect::new(0.0, 0.0, tw as f32, th as f32);
        render_lines_direct(
            &mut text_pm,
            lines,
            &origins,
            visuals,
            default_color,
            0.0,
            0.0,
            text_clip,
            &[],
        );

        // Blit rotated text into a cell-sized clipped scratch pixmap, then into `pixmap`.
        let bx = eff_clip.x.floor();
        let by = eff_clip.y.floor();
        let cw = ((eff_clip.right().ceil() - bx) as u32).clamp(1, 2048);
        let ch = ((eff_clip.bottom().ceil() - by) as u32).clamp(1, 2048);
        let Some(mut clip_pm) = Pixmap::new(cw, ch) else {
            return;
        };

        let cx = (rect.x + rect.w * 0.5) * scale - bx;
        let cy = (rect.y + rect.h * 0.5) * scale - by;
        let tf = Transform::from_translate(cx - tw as f32 * 0.5, cy - th as f32 * 0.5)
            .post_rotate_at(-(rotation_deg as f32), cx, cy);
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..Default::default()
        };
        clip_pm.draw_pixmap(0, 0, text_pm.as_ref(), &paint, tf, None);
        pixmap.draw_pixmap(
            bx as i32,
            by as i32,
            clip_pm.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }
}

/// Writes the lines as text, with the lines under and through them. The page
/// goes `across` from one side to the other.
#[allow(clippy::too_many_arguments)]
fn page_lines(
    page: &mut dyn Page,
    text: &str,
    lines: &[Line],
    origins: &[(f32, f32)],
    visuals: &[RunVisual],
    default_color: Color,
    clip: Rect,
    across: (f32, f32),
) {
    let visual = |g: &nosos_text::Glyph| g.span.and_then(|i| visuals.get(i)).copied();
    for (line, &(x, y)) in lines.iter().zip(origins) {
        if y - line.metrics.ascent > clip.bottom() || y + line.metrics.descent < clip.y {
            continue;
        }
        page.text(text, line, x, y, across, &|g| {
            visual(g).map_or(default_color, |v| v.color)
        });
        let thick = line.metrics.underline_thickness.max(1.0);
        for (under, at) in [
            (true, y + line.metrics.underline.max(1.5)),
            (false, y - line.metrics.ascent * 0.34),
        ] {
            let mut span: Option<(f32, f32, Color)> = None;
            for g in &line.glyphs {
                let marked =
                    visual(g).filter(|v| if under { v.underline } else { v.strikethrough });
                if let Some(v) = marked {
                    let (from, to) = (x + g.x, x + g.x + g.advance);
                    span = Some(match span {
                        None => (from, to, v.color),
                        Some((a, b, color)) => (a.min(from), b.max(to), color),
                    });
                }
            }
            if let Some((from, to, color)) = span {
                let rect = Rect::new(from, at, (to - from).max(0.5), thick);
                Target::Page(page).fill_rect(rect, color, 1.0);
                if under
                    && visuals.iter().any(|v| {
                        v.underline
                            && matches!(v.kind, Underline::Double | Underline::DoubleAccounting)
                    })
                {
                    Target::Page(page).fill_rect(
                        Rect::new(from, at - 2. * thick, rect.w, thick),
                        color,
                        1.,
                    );
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_lines_direct(
    pixmap: &mut Pixmap,
    lines: &[Line],
    origins: &[(f32, f32)],
    visuals: &[RunVisual],
    default_color: Color,
    dx: f32,
    dy: f32,
    eff_clip: Rect,
    stretch: &[f32],
) {
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };

    for (line, &(ox, baseline_y)) in lines.iter().zip(origins) {
        let mut ul_start: Option<(f32, f32, Color)> = None;
        let mut st_start: Option<(f32, f32, Color)> = None;

        for g in &line.glyphs {
            let gx = ox + g.x;
            // Cull glyphs completely outside horizontal clip bounds (important for overflowing cells).
            if gx + g.advance + g.size < eff_clip.x || gx - g.size > eff_clip.right() {
                continue;
            }
            let vis = g
                .span
                .and_then(|idx| visuals.get(idx))
                .copied()
                .unwrap_or(RunVisual {
                    color: default_color,
                    kind: Underline::Single,
                    position: ScriptPosition::Baseline,
                    shadow: false,
                    outline: false,
                    underline: false,
                    strikethrough: false,
                });

            if vis.underline {
                let x0 = gx;
                let x1 = gx + g.advance;
                match &mut ul_start {
                    Some((s0, s1, _)) => {
                        *s0 = s0.min(x0);
                        *s1 = s1.max(x1);
                    }
                    None => ul_start = Some((x0, x1, vis.color)),
                }
            }
            if vis.strikethrough {
                let x0 = gx;
                let x1 = gx + g.advance;
                match &mut st_start {
                    Some((s0, s1, _)) => {
                        *s0 = s0.min(x0);
                        *s1 = s1.max(x1);
                    }
                    None => st_start = Some((x0, x1, vis.color)),
                }
            }

            let Some(face) = g.font.try_face() else {
                continue;
            };
            let upem = face.units_per_em() as f32;
            if upem <= 0.0 {
                continue;
            }
            let k = g.size / upem;
            let mut outline = SkiaOutline(PathBuilder::new());
            if face.outline_glyph(GlyphId(g.id), &mut outline).is_some() {
                if let Some(path) = outline.0.finish() {
                    paint.set_color(SkiaColor::from_rgba8(
                        vis.color.r,
                        vis.color.g,
                        vis.color.b,
                        vis.color.a,
                    ));
                    let kx = k * stretch.get(g.byte).copied().unwrap_or(1.);
                    let tf = Transform::from_row(kx, 0.0, 0.0, -k, gx + dx, baseline_y + g.y + dy);
                    if vis.shadow {
                        pixmap.fill_path(
                            &path,
                            &paint,
                            FillRule::Winding,
                            tf.post_translate(1., 1.),
                            None,
                        );
                    }
                    if vis.outline {
                        let stroke = tiny_skia::Stroke {
                            width: 1. / k,
                            ..Default::default()
                        };
                        pixmap.stroke_path(&path, &paint, &stroke, tf, None);
                    } else {
                        pixmap.fill_path(&path, &paint, FillRule::Winding, tf, None);
                    }
                }
            }
        }

        let ul_thick = line.metrics.underline_thickness.max(1.0);
        if let Some((x0, x1, c)) = ul_start {
            let kind = visuals
                .iter()
                .find(|v| v.underline)
                .map_or(Underline::Single, |v| v.kind);
            let uy = baseline_y
                + line.metrics.underline.max(1.5)
                + dy
                + if matches!(
                    kind,
                    Underline::SingleAccounting | Underline::DoubleAccounting
                ) {
                    ul_thick
                } else {
                    0.
                };
            if let Some(sr) = SkiaRect::from_xywh(x0 + dx, uy, (x1 - x0).max(0.5), ul_thick) {
                paint.set_color(SkiaColor::from_rgba8(c.r, c.g, c.b, c.a));
                pixmap.fill_rect(sr, &paint, Transform::identity(), None);
                if matches!(kind, Underline::Double | Underline::DoubleAccounting) {
                    pixmap.fill_rect(
                        sr,
                        &paint,
                        Transform::from_translate(0., -2. * ul_thick),
                        None,
                    );
                }
            }
        }
        if let Some((x0, x1, c)) = st_start {
            let sy = baseline_y - line.metrics.ascent * 0.34 + dy;
            if let Some(sr) = SkiaRect::from_xywh(x0 + dx, sy, (x1 - x0).max(0.5), ul_thick) {
                paint.set_color(SkiaColor::from_rgba8(c.r, c.g, c.b, c.a));
                pixmap.fill_rect(sr, &paint, Transform::identity(), None);
            }
        }
    }
}

impl TextMeasurer for NososShaper {
    fn measure(&self, text: &str, style: &TextStyleSpec, max_width: Option<f32>) -> TextMetrics {
        let font_px = (style.font_size_pt * (96.0 / 72.0)).clamp(4.0, MAX_FONT_PX);
        let fallback_line_h = (font_px * 1.32).ceil();
        if text.is_empty() {
            return TextMetrics {
                width: 0.0,
                height: fallback_line_h,
                line_count: 1,
            };
        }

        let truncated = Self::truncate_str(text, MAX_CELL_TEXT_CHARS);
        let span = Span {
            range: 0..truncated.len(),
            style: Style {
                font: Self::resolve_font(&style.font_family, style.bold, style.italic),
                size: font_px,
                rtl: false,
                object_width: 0.0,
                ..Style::default()
            },
        };
        let options = Options {
            width: max_width.map(|w| w.max(1.0)).unwrap_or(1_000_000.0),
            rtl: Some(style.rtl),
            max_lines: if max_width.is_some() { 256 } else { 64 },
            ellipsis: false,
            limits: Limits {
                bytes: 32_768,
                spans: 4096,
                grapheme: 256,
            },
            ..Options::default()
        };

        let single_line = max_width.is_none() && !truncated.contains('\n');
        let lines = self.shape_cached(truncated, &[span], options, single_line);
        if lines.is_empty() {
            return TextMetrics {
                width: 0.0,
                height: fallback_line_h,
                line_count: 1,
            };
        }

        let mut max_w = 0.0f32;
        let mut total_h = 0.0f32;
        for line in lines.iter() {
            max_w = max_w.max(line.width);
            let lh = (line.metrics.ascent + line.metrics.descent + line.metrics.line_gap.max(0.0))
                .max(fallback_line_h);
            total_h += lh;
        }
        TextMetrics {
            width: max_w,
            height: total_h.max(fallback_line_h),
            line_count: lines.len().max(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "bundled-fonts")]
    fn mixed_arabic_and_digits_shape_without_rlm_hack_and_no_notdef() {
        let shaper = NososShaper::new();
        for (sample, min_glyphs) in [
            ("148,500.00 ر.س", 13usize),
            ("15 رمضان 1447", 12usize),
            ("1 رمضان 1447 هـ", 13usize),
            ("مَرْحَبًا بِالْعَالَمِ", 14usize),
        ] {
            let style = TextStyleSpec {
                font_family: "Noto Naskh Arabic".into(),
                font_size_pt: 11.0,
                rtl: true,
                ..Default::default()
            };
            let m = shaper.measure(sample, &style, None);
            assert!(
                m.width > 40.0,
                "expected full measured width for '{sample}', got {:.1}",
                m.width
            );

            let span = Span {
                range: 0..sample.len(),
                style: Style {
                    font: NososShaper::resolve_font("Noto Naskh Arabic", false, false),
                    size: 16.0,
                    rtl: false,
                    object_width: 0.0,
                    ..Style::default()
                },
            };
            let line = nosos_text::measure(
                sample,
                &[span],
                Options {
                    width: 1000.0,
                    rtl: Some(true),
                    ..Options::default()
                },
            )
            .expect("shape sample");
            assert!(
                line.glyphs.len() >= min_glyphs,
                "expected >= {min_glyphs} glyphs for '{sample}', got {}",
                line.glyphs.len()
            );
            // Every visible non-space glyph must resolve to a real glyph id (no .notdef == 0)
            // and lie inside the line's horizontal bounds.
            let mut covered_bytes = std::collections::HashSet::new();
            for g in &line.glyphs {
                assert_ne!(
                    g.id, 0,
                    "found .notdef glyph 0 in '{sample}' at byte {}",
                    g.byte
                );
                assert!(
                    g.x >= -2.0 && g.x <= line.width + 2.0,
                    "glyph x={} out of bounds [0..{}] in '{sample}'",
                    g.x,
                    line.width
                );
                covered_bytes.insert(g.byte);
            }
            assert!(
                covered_bytes.contains(&0),
                "leading byte 0 was dropped when shaping '{sample}'"
            );
        }
    }

    #[test]
    fn font_resolve_maps_standard_families() {
        assert_ne!(
            NososShaper::resolve_font("Arial", false, false),
            NososShaper::resolve_font("Times New Roman", false, false)
        );
        assert_ne!(
            NososShaper::resolve_font("Courier New", false, false),
            NososShaper::resolve_font("Cambria", false, false)
        );
        assert_ne!(
            NososShaper::resolve_font("Noto Naskh Arabic", false, false),
            NososShaper::resolve_font("Noto Naskh Arabic", true, false)
        );
    }
}
