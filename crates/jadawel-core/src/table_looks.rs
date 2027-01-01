// SPDX-License-Identifier: MPL-2.0
//! Jadawel's own table styles: eight calm colours in six layouts. They are ordinary custom
//! table styles, so Excel shows them and lists them in its gallery. Only a colour for every
//! column is more than a table style can hold: that layout is painted on the cells.
use crate::model::{BorderEdge, BorderLineStyle, CellStyle, Color, Workbook};
use crate::table::{
    DxfStyle, Table, TableBorders, TableStyleDef, TableStyleElement, TableStyleElementType,
};
use std::collections::HashMap;

const WHITE: Color = Color::rgb(255, 255, 255);
const BLACK: Color = Color::rgb(0, 0, 0);
/// The page of the dark theme.
const NIGHT: Color = Color::rgb(24, 27, 33);

/// The colours, by the name they have in a style. White text can be read on each.
pub const HUES: [(&str, Color); 8] = [
    ("Slate", Color::rgb(0x47, 0x55, 0x69)),
    ("Blue", Color::rgb(0x2b, 0x5f, 0xab)),
    ("Teal", Color::rgb(0x0f, 0x6e, 0x78)),
    ("Green", Color::rgb(0x2f, 0x6f, 0x4f)),
    ("Olive", Color::rgb(0x5f, 0x6f, 0x23)),
    ("Ochre", Color::rgb(0x8a, 0x5a, 0x14)),
    ("Rose", Color::rgb(0xa3, 0x40, 0x5e)),
    ("Violet", Color::rgb(0x6b, 0x4f, 0xa0)),
];

/// How a look uses its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Layout {
    /// Only lines between the rows.
    Rules,
    /// A tinted header.
    Soft,
    /// A solid header.
    Strong,
    /// A solid header, and coloured titles for the rows.
    Titles,
    /// Thin lines around every cell.
    Grid,
    /// A colour for every column.
    Columns,
}

pub const LAYOUTS: [(&str, Layout); 6] = [
    ("Rules", Layout::Rules),
    ("Soft", Layout::Soft),
    ("Strong", Layout::Strong),
    ("Titles", Layout::Titles),
    ("Grid", Layout::Grid),
    ("Columns", Layout::Columns),
];

/// One colour in one layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub hue: usize,
    pub layout: Layout,
}

fn mix(color: Color, other: Color, share: f32) -> Color {
    let part = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * share).round() as u8;
    Color::rgb(
        part(color.r, other.r),
        part(color.g, other.g),
        part(color.b, other.b),
    )
}

/// The shades that a layout makes of its colour.
#[derive(Clone, Copy)]
struct Shades {
    solid: Color,
    band: Color,
    total: Color,
    title: Color,
    line: Color,
    ink: Color,
}

impl Shades {
    fn of(hue: usize) -> Self {
        let solid = HUES[hue % HUES.len()].1;
        Self {
            solid,
            band: mix(solid, WHITE, 0.91),
            total: mix(solid, WHITE, 0.84),
            title: mix(solid, WHITE, 0.77),
            line: mix(solid, WHITE, 0.55),
            ink: mix(solid, BLACK, 0.25),
        }
    }

    /// Each shade with the one that takes its place on a dark page.
    fn at_night(self) -> [(Color, Color); 5] {
        [
            (self.band, mix(self.solid, NIGHT, 0.80)),
            (self.total, mix(self.solid, NIGHT, 0.68)),
            (self.title, mix(self.solid, NIGHT, 0.56)),
            (self.line, mix(self.solid, NIGHT, 0.30)),
            (self.ink, mix(self.solid, WHITE, 0.72)),
        ]
    }
}

/// The shade for a dark page of a colour that one of the looks uses. Files keep their
/// colours: this is only for the screen.
pub fn on_dark(color: Color) -> Option<Color> {
    (0..HUES.len())
        .flat_map(|hue| Shades::of(hue).at_night())
        .find(|&(day, _)| day == color)
        .map(|(_, night)| night)
}

/// Whether a white line on this fill only parts two painted cells. A dark page has a dark
/// one there.
pub fn parts_cells(line: Color, fill: Option<Color>) -> bool {
    line == WHITE
        && fill.is_some_and(|fill| on_dark(fill).is_some() || HUES.iter().any(|h| h.1 == fill))
}

impl Look {
    pub fn style_name(self) -> String {
        let layout = LAYOUTS.iter().find(|(_, l)| *l == self.layout);
        format!(
            "Jadawel {} {}",
            HUES[self.hue % HUES.len()].0,
            layout.map_or("", |(name, _)| name)
        )
    }

    pub fn from_name(name: &str) -> Option<Self> {
        let mut words = name.split(' ');
        let (app, hue, layout) = (words.next()?, words.next()?, words.next()?);
        if app != "Jadawel" || words.next().is_some() {
            return None;
        }
        Some(Self {
            hue: HUES.iter().position(|(name, _)| *name == hue)?,
            layout: LAYOUTS.iter().find(|(name, _)| *name == layout)?.1,
        })
    }

    /// The table style that Excel shows.
    pub fn definition(self) -> TableStyleDef {
        use TableStyleElementType::*;
        let s = Shades::of(self.hue);
        let line = |style, color| {
            Some(BorderEdge {
                style,
                color: Some(color),
            })
        };
        let thin = |color| line(BorderLineStyle::Thin, color);
        let firm = |color| line(BorderLineStyle::Medium, color);
        let bold = |fill: Option<Color>, ink: Color, borders: TableBorders| DxfStyle {
            bold: Some(true),
            fill_color: fill,
            text_color: Some(ink),
            borders,
            ..Default::default()
        };
        let none = TableBorders::default();
        let above = |edge| TableBorders { top: edge, ..none };
        let below = |edge| TableBorders {
            bottom: edge,
            ..none
        };
        let around = |edge, inside_h, inside_v| TableBorders {
            left: inside_v,
            right: inside_v,
            top: edge,
            bottom: edge,
            inside_h,
            inside_v,
        };
        let (whole, header, total) = match self.layout {
            Layout::Rules => (
                around(firm(s.solid), thin(s.line), None),
                bold(None, s.ink, below(firm(s.solid))),
                bold(None, s.ink, above(firm(s.solid))),
            ),
            Layout::Soft => (
                around(thin(s.line), None, None),
                bold(Some(s.title), s.ink, below(thin(s.solid))),
                bold(Some(s.total), s.ink, above(thin(s.solid))),
            ),
            Layout::Strong | Layout::Titles => (
                around(thin(s.solid), None, None),
                bold(Some(s.solid), WHITE, none),
                bold(Some(s.total), s.ink, above(firm(s.solid))),
            ),
            Layout::Grid => (
                around(thin(s.line), thin(s.line), thin(s.line)),
                bold(Some(s.total), s.ink, below(firm(s.solid))),
                bold(None, s.ink, above(firm(s.solid))),
            ),
            Layout::Columns => (
                around(thin(s.line), thin(WHITE), thin(WHITE)),
                DxfStyle {
                    bold: Some(true),
                    ..Default::default()
                },
                DxfStyle {
                    bold: Some(true),
                    ..Default::default()
                },
            ),
        };
        let mut parts = vec![
            (
                WholeTable,
                DxfStyle {
                    borders: whole,
                    ..Default::default()
                },
            ),
            (HeaderRow, header),
            (TotalRow, total),
        ];
        if self.layout == Layout::Columns {
            let bold = DxfStyle {
                bold: Some(true),
                ..Default::default()
            };
            parts.extend([(FirstColumn, bold.clone()), (LastColumn, bold)]);
        } else {
            let titles = (self.layout == Layout::Titles).then_some(s.title);
            let band = DxfStyle {
                fill_color: Some(s.band),
                ..Default::default()
            };
            parts.extend([
                (FirstColumn, bold(titles, s.ink, none)),
                (LastColumn, bold(None, s.ink, none)),
                (FirstRowStripe, band.clone()),
                (FirstColumnStripe, band),
            ]);
        }
        TableStyleDef {
            name: self.style_name(),
            pivot: false,
            table: true,
            elements: parts
                .into_iter()
                .map(|(element_type, style)| TableStyleElement {
                    element_type,
                    size: 1,
                    style,
                    dxf_id: None,
                })
                .collect(),
        }
    }
}

/// The look of a table whose colours are painted on its cells.
pub fn painted(table: &Table) -> Option<Look> {
    Look::from_name(table.style_id.as_deref()?).filter(|look| look.layout == Layout::Columns)
}

/// The workbook knows a look only when a table uses it.
pub(crate) fn install(wb: &mut Workbook, style: Option<&str>) {
    let Some(look) = style.and_then(Look::from_name) else {
        return;
    };
    let name = look.style_name();
    if wb.custom_table_styles.iter().all(|def| def.name != name) {
        wb.custom_table_styles.push(look.definition());
    }
}

/// Whether painting gave a cell this fill.
fn is_paint(fill: Color) -> bool {
    (0..HUES.len()).any(|hue| {
        let s = Shades::of(hue);
        [s.solid, s.band, s.title].contains(&fill)
    })
}

/// A fill, and the colour of the text on it.
type Paint = (Color, Option<Color>);

/// The styles that painting gave others already. Looking for one goes through all of them.
pub(crate) type Painted = HashMap<(usize, Option<Paint>), usize>;

/// Put the colours of the columns on the cells in `rows`, or take them off. A cell with a
/// fill of its own keeps it, and one that has none gets one only if it is `new`.
pub(crate) fn paint(
    wb: &mut Workbook,
    sheet: usize,
    table: &Table,
    look: Option<Look>,
    rows: std::ops::RangeInclusive<u32>,
    new: impl Fn(u32, u32) -> bool,
) {
    paint_again(wb, sheet, table, look, rows, new, &mut Painted::new());
}

/// The same for a caller that paints row by row.
pub(crate) fn paint_again(
    wb: &mut Workbook,
    sheet: usize,
    table: &Table,
    look: Option<Look>,
    rows: std::ops::RangeInclusive<u32>,
    new: impl Fn(u32, u32) -> bool,
    known: &mut Painted,
) {
    for row in rows {
        for col in table.range.start_col..=table.range.end_col {
            let old = wb.sheets[sheet]
                .get_cell(row, col)
                .map(|cell| cell.style_id);
            let shade = look.map(|look| {
                let index = (col - table.range.start_col) as usize;
                let s = Shades::of(look.hue + index);
                if table.is_header_row(row) {
                    (s.solid, Some(WHITE))
                } else if table.is_total_row(row)
                    || (index == 0 && table.first_column)
                    || (col == table.range.end_col && table.last_column)
                {
                    (s.title, Some(s.ink))
                } else {
                    (s.band, None)
                }
            });
            if old.is_none() && shade.is_none() {
                continue;
            }
            let from = old
                .or_else(|| wb.sheets[sheet].empty_style(row, col))
                .unwrap_or(0);
            if shade.is_some() && wb.style(from).fill.background.is_none() && !new(row, col) {
                continue;
            }
            let to = match known.get(&(from, shade)) {
                Some(&id) => id,
                None => {
                    let mut style = wb.style(from).clone();
                    let id = if recolour(&mut style, shade) {
                        match wb.styles.iter().position(|s| *s == style) {
                            Some(id) => id,
                            None => wb.add_style(style),
                        }
                    } else {
                        from
                    };
                    known.insert((from, shade), id);
                    id
                }
            };
            if old == Some(to) {
                continue;
            }
            let sheet = &mut wb.sheets[sheet];
            match sheet.get_cell_mut(row, col) {
                Some(cell) => cell.style_id = to,
                None => sheet.set_cell(
                    row,
                    col,
                    crate::model::Cell {
                        style_id: to,
                        ..Default::default()
                    },
                ),
            }
        }
    }
}

/// Whether the style changed.
fn recolour(style: &mut CellStyle, shade: Option<Paint>) -> bool {
    let fill = style.fill.background;
    if fill.is_some_and(|fill| !is_paint(fill)) {
        return false;
    }
    let own_ink = style.font.color.filter(|_| !style.font.theme_text);
    let painted_ink = fill.is_some()
        && own_ink.is_some_and(|ink| {
            ink == WHITE || (0..HUES.len()).any(|hue| Shades::of(hue).ink == ink)
        });
    let before = style.clone();
    style.fill.background = shade.map(|(fill, _)| fill);
    if own_ink.is_none() || painted_ink {
        style.font.color = shade.and_then(|(_, ink)| ink);
        style.font.theme_text = false;
    }
    *style != before
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::wcag_contrast_ratio as contrast;

    #[test]
    fn names_are_read_back() {
        for hue in 0..HUES.len() {
            for (_, layout) in LAYOUTS {
                let look = Look { hue, layout };
                assert_eq!(Look::from_name(&look.style_name()), Some(look));
                assert_eq!(look.definition().name, look.style_name());
            }
        }
        for name in ["", "Jadawel", "Jadawel Teal", "Jadawel Teal Strong 2"] {
            assert_eq!(Look::from_name(name), None, "{name}");
        }
        assert_eq!(Look::from_name("TableStyleMedium2"), None);
    }

    #[test]
    fn text_can_be_read_on_every_shade_by_day_and_by_night() {
        let night = |color| on_dark(color).unwrap_or(color);
        // The usual text of a cell without a colour, on a light and a dark page.
        let (dark_text, light_text) = (Color::rgb(8, 8, 8), Color::rgb(0xe5, 0xe7, 0xeb));
        for (hue, (name, _)) in HUES.iter().enumerate() {
            let s = Shades::of(hue);
            assert!(contrast(WHITE, s.solid) >= 4.5, "{name}");
            assert!(contrast(s.ink, WHITE) >= 4.5, "{name}");
            assert!(contrast(night(s.ink), NIGHT) >= 4.5, "{name}");
            for fill in [s.band, s.total, s.title] {
                assert!(contrast(s.ink, fill) >= 4.5, "{name}");
                assert!(contrast(dark_text, fill) >= 7.0, "{name}");
                assert!(
                    contrast(night(s.ink), night(fill)) >= 4.5,
                    "{name} at night"
                );
                assert!(contrast(light_text, night(fill)) >= 4.5, "{name} at night");
            }
        }
    }

    #[test]
    fn no_two_shades_are_the_same() {
        let mut seen = Vec::new();
        for hue in 0..HUES.len() {
            let s = Shades::of(hue);
            for color in [s.solid, s.band, s.total, s.title, s.line, s.ink] {
                assert!(!seen.contains(&color), "{color:?}");
                seen.push(color);
            }
        }
    }

    #[test]
    fn paint_comes_off_and_leaves_what_a_person_chose() {
        let mut style = CellStyle::default();
        let look = Shades::of(2);
        assert!(recolour(&mut style, Some((look.solid, Some(WHITE)))));
        assert!(recolour(&mut style, Some((look.band, None))));
        assert_eq!(style.font.color, CellStyle::default().font.color);
        assert!(recolour(&mut style, None));
        assert_eq!(style, CellStyle::default());

        let mut own = CellStyle::default();
        own.fill.background = Some(Color::rgb(255, 230, 0));
        assert!(!recolour(&mut own, Some((look.band, None))));
        let mut ink = CellStyle::default();
        ink.font.color = Some(Color::rgb(200, 0, 0));
        assert!(recolour(&mut ink, Some((look.band, None))));
        assert_eq!(ink.font.color, Some(Color::rgb(200, 0, 0)));
    }
}
