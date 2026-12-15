//! Abstract text measurement trait for `jadawel-core`.
//!
//! Layout depends only on this trait so `jadawel-core` remains GUI- and
//! font-backend-agnostic. `jadawel-render` provides a `cosmic-text` backed
//! implementation, and Jadawel will switch directly to `nosos-text`
//! (`Hamza-Labs-Core/Nosos`) once `nosos-text` publishes its Rust crate.

/// Font style description used for text measurement.
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyleSpec {
    pub font_family: String,
    pub font_size_pt: f32,
    pub bold: bool,
    pub italic: bool,
    pub rtl: bool,
}

impl Default for TextStyleSpec {
    fn default() -> Self {
        Self {
            font_family: "Carlito".to_string(),
            font_size_pt: 11.0,
            bold: false,
            italic: false,
            rtl: false,
        }
    }
}

/// Measured bounding box of a single-line or wrapped text run in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextMetrics {
    pub width: f32,
    pub height: f32,
    pub line_count: usize,
}

/// Pluggable text measurement backend.
pub trait TextMeasurer: Send + Sync {
    /// Measures `text` with `style`. If `max_width` is `Some(w)`, wraps text to
    /// fit within `w` logical pixels.
    fn measure(&self, text: &str, style: &TextStyleSpec, max_width: Option<f32>) -> TextMetrics;
}

/// Lightweight script-aware heuristic text measurer used when no font shaping
/// backend (such as `cosmic-text` or `nosos-text`) is attached.
#[derive(Debug, Default, Clone, Copy)]
pub struct MetricTextMeasurer;

impl MetricTextMeasurer {
    fn char_width_factor(c: char) -> f32 {
        if c == ' ' || c == '\t' {
            0.30
        } else if ('\u{0600}'..='\u{06FF}').contains(&c)
            || ('\u{0750}'..='\u{077F}').contains(&c)
            || ('\u{08A0}'..='\u{08FF}').contains(&c)
            || ('\u{FB50}'..='\u{FDFF}').contains(&c)
            || ('\u{FE70}'..='\u{FEFF}').contains(&c)
        {
            // Connected Arabic glyphs average slightly narrower than Latin caps.
            0.52
        } else if c.is_ascii_uppercase() || c == 'W' || c == 'M' {
            0.66
        } else if matches!(c, 'i' | 'l' | 'I' | '.' | ',' | ':' | ';' | '!' | '|') {
            0.28
        } else if c.is_ascii() {
            0.54
        } else {
            0.85
        }
    }
}

impl TextMeasurer for MetricTextMeasurer {
    fn measure(&self, text: &str, style: &TextStyleSpec, max_width: Option<f32>) -> TextMetrics {
        let px = style.font_size_pt * (96.0 / 72.0);
        let bold_mul = if style.bold { 1.07 } else { 1.0 };
        let line_height = (px * 1.32).ceil();

        if text.is_empty() {
            return TextMetrics {
                width: 0.0,
                height: line_height,
                line_count: 1,
            };
        }

        let mut max_line_w: f32 = 0.0;
        let mut total_lines: usize = 0;

        for raw_line in text.split('\n') {
            let line_w: f32 = raw_line
                .chars()
                .map(|c| Self::char_width_factor(c) * px * bold_mul)
                .sum();
            if let Some(limit) = max_width {
                if limit > 1.0 && line_w > limit {
                    let wrapped = (line_w / limit).ceil() as usize;
                    total_lines += wrapped.max(1);
                    max_line_w = max_line_w.max(limit);
                } else {
                    total_lines += 1;
                    max_line_w = max_line_w.max(line_w);
                }
            } else {
                total_lines += 1;
                max_line_w = max_line_w.max(line_w);
            }
        }

        TextMetrics {
            width: max_line_w,
            height: line_height * total_lines.max(1) as f32,
            line_count: total_lines.max(1),
        }
    }
}

/// Returns `true` if the first strong directional character in `text` is RTL
/// (Arabic, Hebrew, Syriac, Thaana).
pub fn is_rtl_text(text: &str) -> bool {
    for c in text.chars() {
        if is_rtl_char(c) {
            return true;
        }
        if c.is_ascii_alphabetic()
            || ('\u{00C0}'..='\u{02AF}').contains(&c)
            || ('\u{0370}'..='\u{052F}').contains(&c)
        {
            return false;
        }
    }
    false
}

/// Returns `true` if `c` belongs to an RTL script block.
pub fn is_rtl_char(c: char) -> bool {
    matches!(
        c,
        '\u{0590}'..='\u{05FF}'
            | '\u{0600}'..='\u{06FF}'
            | '\u{0700}'..='\u{077F}'
            | '\u{08A0}'..='\u{08FF}'
            | '\u{FB1D}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}'
    )
}
