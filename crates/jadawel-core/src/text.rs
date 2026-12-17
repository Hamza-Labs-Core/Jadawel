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

/// Strong bidirectional class of `c`: `Some(true)` for right-to-left (Unicode bidi
/// classes R and AL), `Some(false)` for left-to-right (class L), and `None` for
/// everything that is weak or neutral.
///
/// The Arabic blocks hold many characters that are *not* strong: Arabic-Indic and
/// Extended Arabic-Indic digits (AN / EN), the Arabic decimal and thousands separators,
/// the Arabic percent sign and comma, combining marks, and number signs. Those return
/// `None`, so a number written with Arabic-Indic digits never counts as right-to-left
/// text.
pub fn strong_direction(c: char) -> Option<bool> {
    let cp = c as u32;
    if cp < 0x0590 {
        // Latin, Greek, Cyrillic, Armenian and the rest of the low planes: letters are
        // class L, everything else (digits, signs, punctuation, spaces) is weak/neutral.
        return if c.is_alphabetic() { Some(false) } else { None };
    }
    let rtl = match cp {
        // Hebrew: maqaf, paseq, sof pasuq, nun hafukha, letters, ligatures, punctuation.
        0x05BE | 0x05C0 | 0x05C3 | 0x05C6 | 0x05D0..=0x05EA | 0x05EF..=0x05F4 => true,
        // Arabic letters and the strong signs around them. Left out on purpose:
        // U+0600-0605 number signs (AN), U+0606-060A (ON / ET), U+060C Arabic comma (CS),
        // U+060E-061A (ON / NSM), U+064B-065F marks (NSM), U+0660-066C digits and
        // separators (AN, with U+066A percent ET), U+0670 (NSM), U+06D6-06E4 and
        // U+06E7-06ED marks (NSM / AN / ON) and U+06F0-06F9 digits (EN).
        0x0608
        | 0x060B
        | 0x060D
        | 0x061B..=0x064A
        | 0x066D..=0x066F
        | 0x0671..=0x06D5
        | 0x06E5
        | 0x06E6
        | 0x06EE
        | 0x06EF
        | 0x06FA..=0x06FF => true,
        // Syriac, Arabic Supplement, Thaana.
        0x0700..=0x070D | 0x070F | 0x0710 | 0x0712..=0x072F | 0x074D..=0x07A5 | 0x07B1 => true,
        // NKo, Samaritan, Mandaic, Syriac Supplement, Arabic Extended-B / -A.
        0x07C0..=0x07EA
        | 0x07F4
        | 0x07F5
        | 0x07FA
        | 0x07FE..=0x0815
        | 0x081A
        | 0x0824
        | 0x0828
        | 0x0830..=0x083E
        | 0x0840..=0x0858
        | 0x085E
        | 0x0860..=0x086A
        | 0x0870..=0x088E
        | 0x08A0..=0x08C9 => true,
        // Right-to-left mark.
        0x200F => true,
        // Hebrew and Arabic presentation forms.
        0xFB1D
        | 0xFB1F..=0xFB28
        | 0xFB2A..=0xFB4F
        | 0xFB50..=0xFBC1
        | 0xFBD3..=0xFD3D
        | 0xFD50..=0xFD8F
        | 0xFD92..=0xFDC7
        | 0xFDF0..=0xFDFC
        | 0xFE70..=0xFE74
        | 0xFE76..=0xFEFC => true,
        // Right-to-left scripts of the supplementary planes (Phoenician ... Adlam,
        // Arabic Mathematical Alphabetic Symbols); their digits and marks are rare
        // enough in spreadsheets that letters-only is the useful approximation.
        0x10800..=0x10FFF | 0x1E800..=0x1EFFF => c.is_alphabetic(),
        _ => false,
    };
    if rtl {
        return Some(true);
    }
    if is_rtl_char(c) {
        // A weak or neutral character of a right-to-left block.
        return None;
    }
    if c.is_alphabetic() {
        Some(false)
    } else {
        None
    }
}

/// Returns `true` if `c` is a strong right-to-left character (bidi class R or AL).
pub fn is_strong_rtl_char(c: char) -> bool {
    strong_direction(c) == Some(true)
}

/// Returns `true` if the first strong directional character in `text` is right-to-left
/// (bidi class R or AL). Weak and neutral characters - digits of any script, separators,
/// signs, punctuation, combining marks - are skipped, and text with no strong character
/// is left-to-right.
pub fn is_rtl_text(text: &str) -> bool {
    text.chars().find_map(strong_direction).unwrap_or(false)
}

/// Returns `true` if `c` belongs to an RTL script block. This is a script test, not a
/// direction test: the blocks also hold digits, separators and marks that are not strong
/// right-to-left characters. Use [`strong_direction`] to decide text direction.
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
