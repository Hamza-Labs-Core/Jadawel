// SPDX-License-Identifier: MPL-2.0
//! Excel margin fields. Expanded values are text, never more formatting codes.
use jadawel_core::model::{Color, FontStyle, RichTextRun};
use jadawel_core::{CalcClock, SystemClock};
use std::path::{Path, MAIN_SEPARATOR};

pub(super) struct Fields {
    file: String,
    directory: String,
    date: String,
    time: String,
}

impl Fields {
    pub(super) fn new(source: Option<&Path>, title: &str) -> Self {
        let now = SystemClock.local_datetime().ok();
        let file = source
            .and_then(Path::file_name)
            .map_or_else(|| title.to_owned(), |s| s.to_string_lossy().into_owned());
        let mut directory = source
            .and_then(Path::parent)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !directory.is_empty() && !directory.ends_with(MAIN_SEPARATOR) {
            directory.push(MAIN_SEPARATOR);
        }
        Self {
            file,
            directory,
            date: now
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_default(),
            time: now
                .map(|d| d.format("%H:%M").to_string())
                .unwrap_or_default(),
        }
    }

    pub(super) fn expand(
        &self,
        markup: &str,
        sheet: &str,
        numbers: (usize, usize, bool),
        scale: f32,
        theme: &[Color],
    ) -> ([Vec<RichTextRun>; 3], [bool; 3]) {
        let (page, count, eastern) = numbers;
        let digits = |n: usize| {
            n.to_string()
                .chars()
                .map(|c| {
                    if eastern {
                        char::from_u32('٠' as u32 + c as u32 - '0' as u32).unwrap_or(c)
                    } else {
                        c
                    }
                })
                .collect::<String>()
        };
        let mut sections = [Vec::new(), Vec::new(), Vec::new()];
        let mut fonts: [FontStyle; 3] = std::array::from_fn(|_| FontStyle::default());
        let mut section: usize = 1;
        let mut picture = [false; 3];
        let mut text = String::new();
        let flush = |runs: &mut Vec<RichTextRun>, text: &mut String, font: &FontStyle| {
            if !text.is_empty() {
                let mut font = font.clone();
                font.size_pt *= scale;
                runs.push(RichTextRun {
                    text: std::mem::take(text).into(),
                    font: Some(font),
                });
            }
        };
        // Excel limits a header to 255 characters. Bound work on malformed
        // files as well, especially repeated directory fields.
        let input: String = markup.chars().take(1024).collect();
        let mut chars = input.chars();
        while let Some(ch) = chars.next() {
            if ch != '&' {
                text.push(ch);
                continue;
            }
            let Some(code) = chars.next() else {
                text.push('&');
                break;
            };
            let font = &mut fonts[section];
            match code {
                '&' => text.push('&'),
                'P' => text.push_str(&digits(page)),
                'N' => text.push_str(&digits(count)),
                'D' => text.push_str(&self.date),
                'T' => text.push_str(&self.time),
                'Z' => text.push_str(&self.directory),
                'F' => text.push_str(&self.file),
                'A' => text.push_str(sheet),
                'G' => picture[section] = true,
                _ => {
                    flush(&mut sections[section], &mut text, font);
                    match code {
                        'L' => section = 0,
                        'C' => section = 1,
                        'R' => section = 2,
                        'B' => font.bold = !font.bold,
                        'I' => font.italic = !font.italic,
                        'U' | 'E' => font.underline = !font.underline,
                        'S' => font.strikethrough = !font.strikethrough,
                        '"' => {
                            let face: String = chars.by_ref().take_while(|c| *c != '"').collect();
                            let (family, style) = face.split_once(',').unwrap_or((&face, ""));
                            if !matches!(family, "" | "-") {
                                font.family = family.into();
                            }
                            let style = style.to_ascii_lowercase();
                            font.bold = style.contains("bold");
                            font.italic = style.contains("italic");
                        }
                        '0'..='9' => {
                            let mut size = code.to_digit(10).unwrap();
                            while let Some(digit) =
                                chars.clone().next().and_then(|c| c.to_digit(10))
                            {
                                let _ = chars.next();
                                size = (size * 10 + digit).min(409);
                            }
                            if size > 0 {
                                font.size_pt = size as f32;
                            }
                        }
                        'K' => {
                            if let Some(value) = chars.as_str().get(..6).filter(|s| s.is_ascii()) {
                                if let Some(ink) = color(value, theme) {
                                    font.color = Some(ink);
                                    chars = chars.as_str()[6..].chars();
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        flush(&mut sections[section], &mut text, &fonts[section]);
        (sections, picture)
    }
}

fn color(value: &str, theme: &[Color]) -> Option<Color> {
    if let Some((index, tint)) = value.split_once('.') {
        let base = theme.get(index.parse::<usize>().ok()?)?;
        return Some(base.with_tint(tint.parse::<i16>().ok()? as f64 / 100.));
    }
    let rgb = u32::from_str_radix(value, 16).ok()?;
    Some(Color::rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> Fields {
        Fields {
            file: "A&B.xlsx".into(),
            directory: "/work/".into(),
            date: "2026-12-26".into(),
            time: "08:09".into(),
        }
    }

    #[test]
    fn fields_do_not_interpret_inserted_codes() {
        let (runs, picture) = fields().expand(
            "&L&Z&F&C&A && &P/&N&R&D &T&&G",
            "A&P",
            (2, 7, false),
            1.,
            &[],
        );
        assert_eq!(picture, [false; 3]);
        assert_eq!(
            runs.map(|r| r[0].text.to_string()),
            ["/work/A&B.xlsx", "A&P & 2/7", "2026-12-26 08:09&G"]
        );
    }

    #[test]
    fn eastern_numbers_leave_dates_and_sheet_names_alone() {
        let (runs, pictures) =
            fields().expand("&L&A&C&P / &N&R&D&G", "2026", (10, 23, true), 1., &[]);
        assert_eq!(
            runs.map(|s| s[0].text.to_string()),
            ["2026", "١٠ / ٢٣", "2026-12-26"]
        );
        assert_eq!(pictures, [false, false, true]);
    }

    #[test]
    fn styles_are_local_to_each_section() {
        let (runs, picture) = fields().expand(
            r#"&L&"Arial,Bold Italic"&14&K123456&Uone&Utwo&Rplain&G&L&Bthree"#,
            "",
            (1, 1, false),
            0.5,
            &[],
        );
        assert_eq!(picture, [false, false, true]);
        let font = runs[0][0].font.as_ref().unwrap();
        assert_eq!(&*font.family, "Arial");
        assert_eq!(font.size_pt, 7.);
        assert_eq!(font.color, Some(Color::rgb(18, 52, 86)));
        assert!(font.bold && font.italic && font.underline);
        assert!(!runs[0][1].font.as_ref().unwrap().underline);
        assert!(!runs[0][2].font.as_ref().unwrap().bold);
        assert!(!runs[2][0].font.as_ref().unwrap().italic);
    }

    #[test]
    fn theme_tint_and_incomplete_codes() {
        let blue = Color::rgb(0, 0, 255);
        let (runs, _) = fields().expand("&K00.+50blue&Kx&", "", (1, 1, false), 1., &[blue]);
        assert_eq!(
            runs[1][0].font.as_ref().unwrap().color,
            Some(blue.with_tint(0.5))
        );
        assert_eq!(&*runs[1][1].text, "x&");
    }
}
