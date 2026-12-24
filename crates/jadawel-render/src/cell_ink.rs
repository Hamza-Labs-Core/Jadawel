// SPDX-License-Identifier: MPL-2.0
//! Screen-only cell ink. The display list retains the original workbook colors.

use super::{Color, RenderTheme};
use std::sync::OnceLock;

pub(super) struct CellInk<'a> {
    pub theme: &'a RenderTheme,
    pub fill: Option<Color>,
    /// The file has something else behind the text.
    pub other_fill: bool,
    pub hyperlink: bool,
    /// A rule chose the color of the text or of the fill.
    pub by_rule: bool,
}

/// The contrast that text needs to be easy to read.
pub(super) const READABLE: f32 = 4.5;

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

pub(super) fn contrast(ink: Color, background: Color) -> f32 {
    let a = luminance(ink) + 0.05;
    let b = luminance(background) + 0.05;
    a.max(b) / a.min(b)
}

fn readable(ink: Color, background: Color) -> bool {
    contrast(ink, background) >= 3.0
}

/// The same color, only as much lighter or darker as text on this background needs.
fn clear_on(ink: Color, background: Color) -> Color {
    let ends = [Color::rgb(255, 255, 255), Color::rgb(0, 0, 0)];
    let better = contrast(ends[0], background) >= contrast(ends[1], background);
    let end = ends[usize::from(!better)];
    let mixed = (0..=20u32).map(|step| {
        let part = |a: u8, b: u8| ((u32::from(a) * (20 - step) + u32::from(b) * step) / 20) as u8;
        Color::rgba(
            part(ink.r, end.r),
            part(ink.g, end.g),
            part(ink.b, end.b),
            ink.a,
        )
    });
    let mut mixed = mixed.filter(|c| contrast(*c, background) >= READABLE);
    mixed.next().unwrap_or(end)
}

impl CellInk<'_> {
    /// The color of a text. One that has the color behind it in the file is hidden on
    /// purpose, such as an error or a zero, and stays hidden on a dark page.
    pub fn text(&self, color: Option<Color>, theme_text: bool) -> Color {
        let page = (!self.other_fill).then(|| RenderTheme::light().paper);
        let behind = self.fill.or(page);
        if self.theme.dark && !theme_text && color.is_some() && color == behind {
            return self.fill.unwrap_or(self.theme.paper);
        }
        self.resolve(color, theme_text)
    }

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
            if self.by_rule {
                return clear_on(c, self.fill.unwrap_or(theme.paper));
            }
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
            other_fill: false,
            hyperlink: false,
            by_rule: false,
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

    #[test]
    fn hidden_text_stays_hidden_on_a_dark_page() {
        let theme = RenderTheme::dark();
        let white = Color::rgb(255, 255, 255);
        let red = Color::rgb(192, 0, 0);
        for by_rule in [false, true] {
            let mut ink = CellInk {
                theme: &theme,
                fill: None,
                other_fill: false,
                hyperlink: false,
                by_rule,
            };
            assert_eq!(ink.text(Some(white), false), theme.paper);
            assert!(readable(ink.text(Some(white), true), theme.paper));
            assert!(readable(ink.text(Some(red), false), theme.paper));
            // On a gradient that is not drawn, white text is there to be read.
            ink.other_fill = true;
            assert!(readable(ink.text(Some(white), false), theme.paper));
            ink.fill = Some(red);
            assert_eq!(ink.text(Some(red), false), red);
            assert_eq!(ink.text(Some(white), false), white);
        }
    }

    #[test]
    fn the_colors_of_a_rule_can_be_read_on_a_dark_page() {
        let theme = RenderTheme::dark();
        let shades = [0u8, 51, 102, 153, 204, 255];
        for fill in [
            None,
            Some(Color::rgb(99, 190, 123)),
            Some(Color::rgb(255, 199, 206)),
        ] {
            let ink = CellInk {
                theme: &theme,
                fill,
                other_fill: false,
                hyperlink: false,
                by_rule: true,
            };
            let behind = fill.unwrap_or(theme.paper);
            for r in shades {
                for g in shades {
                    for b in shades {
                        let color = Color::rgb(r, g, b);
                        let shown = ink.resolve(Some(color), false);
                        assert!(
                            contrast(shown, behind) >= READABLE,
                            "{color:?} on {behind:?}"
                        );
                        if contrast(color, behind) >= READABLE {
                            assert_eq!(shown, color);
                        }
                    }
                }
            }
        }
    }
}
