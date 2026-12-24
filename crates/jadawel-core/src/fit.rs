// SPDX-License-Identifier: MPL-2.0
//! Numbers in a cell that is too narrow for them. A part of a number looks like another
//! number, so it is never drawn: the number is rounded, or `####` takes its place.
use crate::decimal::{Decimal, Rounding};
use crate::numfmt::{exponential, format_general_number, plain};
use crate::text::{TextMeasurer, TextStyleSpec};
use crate::typing::Signs;

/// How much smaller a number may be drawn. Another font than the one of the file is often
/// a little wider, and the number fits in the file's own font.
const SMALLEST: f32 = 0.9;
/// What stays free on both sides together.
const GAP_PX: f32 = 2.0;
/// Enough for the widest column.
const MAX_HASHES: usize = 255;
/// Digits have no parts above or below this share of the font size.
const DIGIT_HEIGHT: f32 = 0.75;

/// What a cell shows instead of its number.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Shown {
    /// The number as it is, with a font of this share of its size.
    Whole(f32),
    Rounded(String),
    /// Only `####`.
    Cut(String),
}

/// The room of one cell at a zoom of 1, and how wide a text is there.
pub(crate) struct Room<'a> {
    pub measurer: &'a dyn TextMeasurer,
    /// With the font size at a zoom of 1.
    pub style: TextStyleSpec,
    pub width: f32,
    pub height: f32,
    /// How far the text is turned. 0 and 255 are not.
    pub degrees: i16,
    /// Those that numbers have here.
    pub signs: Signs,
}

impl Room<'_> {
    pub(crate) fn measure(&self, text: &str) -> f32 {
        self.measurer.measure(text, &self.style, None).width
    }

    fn font_px(&self) -> f32 {
        self.style.font_size_pt * (96.0 / 72.0)
    }

    /// Whether the text fits for sure with this padding, whatever the font is. Most numbers
    /// are short.
    pub(crate) fn is_ample(&self, text: &str, padding: f32) -> bool {
        let is_narrow = |c: char| c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '/' | ':');
        self.is_level()
            && text.chars().all(is_narrow)
            && text.len() as f32 * self.font_px() * 0.75 <= self.width - padding
    }

    pub(crate) fn is_level(&self) -> bool {
        matches!(self.degrees, 0 | 255)
    }

    /// How long a text in this cell can be.
    fn length(&self) -> f32 {
        let (width, height) = (self.width - GAP_PX, self.height - GAP_PX);
        if self.is_level() {
            return width.max(0.0);
        }
        let angle = f32::from(self.degrees).to_radians();
        let (sin, cos) = (angle.sin().abs(), angle.cos().abs());
        let thick = self.font_px() * DIGIT_HEIGHT;
        let across = |room: f32, along: f32, aside: f32| {
            if along < 0.01 {
                f32::INFINITY
            } else {
                (room - thick * aside) / along
            }
        };
        across(width, cos, sin)
            .min(across(height, sin, cos))
            .max(0.0)
    }

    /// What this cell shows of `value`, which is `text` in its number format. Only a number
    /// without a format of its own (`is_general`) is rounded. The text does not tell: with
    /// the format `0`, many look the same.
    pub(crate) fn show(&self, value: f64, text: &str, is_general: bool) -> Shown {
        let room = self.length();
        let width = self.measure(text);
        if width <= room {
            return Shown::Whole(1.0);
        }
        let general = format_general_number(value);
        let is_general = is_general && value.is_finite();
        if is_general {
            let fewer = fewer_decimals(value, &general);
            let mut fewer = fewer.map(|text| self.signs.of_plain(text));
            if let Some(text) = fewer.find(|text| self.measure(text) <= room) {
                return Shown::Rounded(text);
            }
        }
        if width * SMALLEST <= room {
            return Shown::Whole(room / width);
        }
        if is_general {
            let mut digits = (1..=6)
                .rev()
                .map(|digits| exponential(value, Decimal::of(value).rounded_to(digits)))
                .map(|text| self.signs.of_plain(text));
            if let Some(text) = digits.find(|text| self.measure(text) <= room) {
                return Shown::Rounded(text);
            }
        }
        // Together, because a font can move two of them closer.
        let hash = self.measure("##########") / 10.0;
        let count = if hash > 0.0 { room / hash } else { 1.0 };
        Shown::Cut("#".repeat((count as usize).clamp(1, MAX_HASHES)))
    }
}

/// `value` with fewer and fewer decimals than `text` has, but never a zero for something
/// that is none.
fn fewer_decimals(value: f64, text: &str) -> impl Iterator<Item = String> {
    let number = Decimal::of(value);
    let places = match text.split_once('.') {
        Some((_, decimals)) if !text.contains('E') => decimals.len(),
        _ => 0,
    };
    (0..places as i32)
        .rev()
        .map(move |places| number.rounded(places, Rounding::Nearest))
        .take_while(|number| !number.is_zero())
        .map(move |number| plain(value, number))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::MetricTextMeasurer;

    /// Every character is ten pixels wide.
    struct Even;

    impl TextMeasurer for Even {
        fn measure(
            &self,
            text: &str,
            _: &TextStyleSpec,
            _: Option<f32>,
        ) -> crate::text::TextMetrics {
            crate::text::TextMetrics {
                width: text.chars().count() as f32 * 10.0,
                height: 20.0,
                line_count: 1,
            }
        }
    }

    fn room(chars: f32, degrees: i16) -> Room<'static> {
        Room {
            measurer: &Even,
            style: TextStyleSpec {
                font_family: "Calibri".into(),
                font_size_pt: 11.0,
                bold: false,
                italic: false,
                rtl: false,
            },
            width: chars * 10.0 + GAP_PX,
            height: 20.0,
            degrees,
            signs: Signs::default(),
        }
    }

    fn general(value: f64, chars: f32) -> Shown {
        room(chars, 0).show(value, &format_general_number(value), true)
    }

    fn rounded(text: &str) -> Shown {
        Shown::Rounded(text.into())
    }

    fn cut(count: usize) -> Shown {
        Shown::Cut("#".repeat(count))
    }

    #[test]
    fn a_general_number_is_rounded_to_the_width() {
        assert_eq!(general(1234.5678, 9.0), Shown::Whole(1.0));
        assert_eq!(general(1234.5678, 8.0), rounded("1234.568"));
        assert_eq!(general(1234.5678, 6.0), rounded("1234.6"));
        assert_eq!(general(1234.5678, 5.0), rounded("1235"));
        assert_eq!(general(1234.5678, 3.0), cut(3));
        assert_eq!(general(-1234.5678, 5.0), rounded("-1235"));
        assert_eq!(general(99.96, 4.0), rounded("100"));
        assert_eq!(general(1234567890.0, 9.0), Shown::Whole(0.9));
        assert_eq!(general(1234567890.0, 8.0), rounded("1.23E+09"));
        assert_eq!(general(1234567890.0, 5.0), rounded("1E+09"));
        assert_eq!(general(1234567890.0, 4.0), cut(4));
    }

    #[test]
    fn a_rounded_number_has_the_signs_of_the_region() {
        let mut room = room(8.0, 0);
        room.signs.decimal = ',';
        assert_eq!(room.show(1234.5678, "1234,5678", true), rounded("1234,568"));
        assert_eq!(
            room.show(1234567890.0, "1234567890", true),
            rounded("1,23E+09")
        );
    }

    #[test]
    fn a_small_number_is_not_shown_as_zero() {
        assert_eq!(general(0.0012345, 6.0), rounded("0.0012"));
        assert_eq!(general(0.0012345, 5.0), rounded("0.001"));
        assert_eq!(general(0.0012345, 4.0), cut(4));
        assert_eq!(general(0.6, 1.0), rounded("1"));
        assert_eq!(general(0.4, 1.0), cut(1));
        assert_eq!(general(0.0, 1.0), Shown::Whole(1.0));
    }

    /// The number of decimals is a part of the format, so nothing is rounded.
    #[test]
    fn a_number_with_a_format_is_whole_or_not_there() {
        let show = |chars| room(chars, 0).show(1234.5, "$1,234.50", false);
        assert_eq!(show(9.0), Shown::Whole(1.0));
        assert_eq!(show(8.2), Shown::Whole(82.0 / 90.0));
        assert_eq!(show(8.0), cut(8));
        assert_eq!(show(0.0), cut(1));
        assert_eq!(
            room(9.0, 0).show(46_387.0, "31/12/2026", false),
            Shown::Whole(0.9)
        );
        assert_eq!(room(8.0, 0).show(46_387.0, "31/12/2026", false), cut(8));
        // Also if the text looks like one without a format.
        assert_eq!(room(8.0, 0).show(123_456_789.0, "123456789", false), cut(8));
        assert_eq!(room(4.0, 0).show(12.34, "12.34", false), cut(4));
    }

    #[test]
    fn a_turned_number_uses_the_height() {
        for degrees in [90, -90] {
            let mut cell = room(2.0, degrees);
            assert_eq!(cell.show(2026.0, "2026", false), cut(1));
            cell.height = 42.0;
            assert_eq!(cell.show(2026.0, "2026", false), Shown::Whole(1.0));
        }
        // At an angle, both sides count.
        let mut cell = room(10.0, 45);
        cell.height = 60.0;
        assert_eq!(cell.show(2026.0, "2026", false), Shown::Whole(1.0));
        assert!(matches!(
            cell.show(46_387.0, "31/12/2026", false),
            Shown::Cut(_)
        ));
        // This one is not turned.
        assert_eq!(
            room(4.0, 255).show(2026.0, "2026", false),
            Shown::Whole(1.0)
        );
    }

    #[test]
    fn what_fits_for_sure_also_fits_when_it_is_measured() {
        let mut cell = room(0.0, 0);
        cell.measurer = &MetricTextMeasurer;
        for width in 10..200 {
            cell.width = width as f32;
            for text in ["7", "2026", "1,234.50", "31/12/2026"] {
                if cell.is_ample(text, 10.0) {
                    assert_eq!(
                        cell.show(1.0, text, false),
                        Shown::Whole(1.0),
                        "{width} {text}"
                    );
                }
            }
            assert!(!cell.is_ample("WWWW", 10.0) && !cell.is_ample("5%", 10.0));
        }
    }
}
