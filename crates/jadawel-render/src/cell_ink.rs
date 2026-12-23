// SPDX-License-Identifier: MPL-2.0
//! Screen-only cell ink. The display list retains the original workbook colors.

use super::{Color, RenderTheme};
use std::sync::OnceLock;

pub(super) struct CellInk<'a> {
    pub theme: &'a RenderTheme,
    pub fill: Option<Color>,
    pub hyperlink: bool,
}

// Relative luminance in linear sRGB. Initialize the 256 channel values once.
fn luminance(c: Color) -> f32 {
    static LINEAR: OnceLock<[f32; 256]> = OnceLock::new();
    let channels = LINEAR.get_or_init(|| {
        std::array::from_fn(|i| {
            let v = i as f32 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    0.2126 * channels[c.r as usize]
        + 0.7152 * channels[c.g as usize]
        + 0.0722 * channels[c.b as usize]
}

fn readable(ink: Color, background: Color) -> bool {
    let a = luminance(ink) + 0.05;
    let b = luminance(background) + 0.05;
    a.max(b) >= 3.0 * a.min(b)
}

impl CellInk<'_> {
    pub fn resolve(&self, color: Option<Color>, theme_text: bool) -> Color {
        let theme = self.theme;
        let default = if self.hyperlink {
            theme.hyperlink
        } else {
            theme.ink
        };
        if !theme.dark {
            return color.unwrap_or(default);
        }
        if let Some(c) = color.filter(|_| !theme_text) {
            if self.fill.is_some() || readable(c, theme.paper) {
                return c;
            }
            // Equal mixing with white preserves hue, including neutral grays.
            let lift = |v: u8| 128 + v / 2;
            return Color::rgba(lift(c.r), lift(c.g), lift(c.b), c.a);
        }
        let Some(bg) = self.fill else { return default };
        if self.hyperlink {
            if readable(theme.hyperlink, bg) {
                return theme.hyperlink;
            }
            let link = RenderTheme::light().hyperlink;
            if readable(link, bg) {
                return link;
            }
        }
        let dark = RenderTheme::light().ink;
        // Pick the higher contrast of the two inks.
        if (luminance(bg) + 0.05).powi(2) > (luminance(dark) + 0.05) * (luminance(theme.ink) + 0.05)
        {
            dark
        } else {
            theme.ink
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_threshold_and_fill_precedence() {
        let theme = RenderTheme::dark();
        let mut ink = CellInk {
            theme: &theme,
            fill: None,
            hyperlink: false,
        };
        for i in 0..=255 {
            let c = Color::rgb(i, i, i);
            let result = ink.resolve(Some(c), false);
            assert_eq!(result == c, readable(c, theme.paper));
            assert!(readable(result, theme.paper));
        }
        let navy = Color::rgb(12, 32, 76);
        assert_eq!(ink.resolve(Some(navy), false), Color::rgb(134, 144, 166));
        ink.fill = Some(theme.paper);
        assert_eq!(ink.resolve(Some(navy), false), navy);
        assert_eq!(ink.resolve(Some(navy), true), theme.ink);
        ink.fill = Some(Color::rgb(255, 242, 204));
        assert_eq!(ink.resolve(None, false), RenderTheme::light().ink);
        ink.hyperlink = true;
        assert!(readable(ink.resolve(None, false), ink.fill.unwrap()));
        assert_eq!(ink.resolve(Some(navy), false), navy);
    }
}
