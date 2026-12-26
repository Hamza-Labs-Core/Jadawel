#![cfg(feature = "bundled-fonts")]
//! Lines between cells: each style looks like itself, and none is cut by a fill.
use jadawel_core::edit::{BorderPatch, StylePatch};
use jadawel_core::model::{BorderEdge, BorderLineStyle, Color, MergedRange};
use jadawel_core::{EditSession, GridLayout, Viewport};
use jadawel_render::{RenderTheme, Renderer};
use tiny_skia::Pixmap;

fn draw(s: &EditSession, theme: &RenderTheme) -> Pixmap {
    let book = s.workbook();
    let sheet = &book.sheets[0];
    let renderer = Renderer::new();
    let view = Viewport {
        width: 400.,
        height: 160.,
        show_headers: false,
        selection: None,
        ..Viewport::default()
    };
    let list =
        GridLayout::for_sheet(sheet).build_display_list(book, sheet, &view, renderer.shaper());
    renderer.render(&list, theme, 1.)
}

/// B2 with this line on every side, on a fill that all cells have.
fn boxed(style: BorderLineStyle, color: Color) -> EditSession {
    let mut s = EditSession::new_blank(false);
    let fill = StylePatch {
        fill_color: Some(Some(Color::rgb(255, 250, 230))),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 0, 5, 5, &fill).unwrap();
    let edge = BorderEdge {
        style,
        color: Some(color),
    };
    s.set_range_borders(0, MergedRange::clamped(1, 1, 1, 1), &BorderPatch::all(edge))
        .unwrap();
    s
}

/// The rows of pixels with the line, going down through the top edge of B2.
fn across(picture: &Pixmap, s: &EditSession, color: Color) -> Vec<bool> {
    let sheet = &s.workbook().sheets[0];
    let x = (sheet.col_width_px(0) + sheet.col_width_px(1) / 2.) as u32;
    let y = sheet.row_height_px(0) as u32;
    (y - 4..y + 5)
        .map(|y| {
            (x..x + 12).any(|x| {
                let p = picture.pixel(x, y).unwrap();
                (p.red(), p.green(), p.blue()) == (color.r, color.g, color.b)
            })
        })
        .collect()
}

#[test]
fn every_line_has_its_own_look() {
    let blue = Color::rgb(0, 0, 255);
    let theme = RenderTheme::light();
    let mut pictures = Vec::new();
    for (style, rows) in [
        (BorderLineStyle::Hair, 1),
        (BorderLineStyle::Dotted, 1),
        (BorderLineStyle::Dashed, 1),
        (BorderLineStyle::Thin, 1),
        (BorderLineStyle::Medium, 2),
        (BorderLineStyle::Thick, 3),
        (BorderLineStyle::Double, 2),
        (BorderLineStyle::MediumDashed, 2),
        (BorderLineStyle::DashDot, 1),
        (BorderLineStyle::DashDotDot, 1),
        (BorderLineStyle::MediumDashDot, 2),
        (BorderLineStyle::MediumDashDotDot, 2),
        (BorderLineStyle::SlantDashDot, 2),
    ] {
        let s = boxed(style, blue);
        let picture = draw(&s, &theme);
        let lines = across(&picture, &s, blue);
        assert_eq!(lines.iter().filter(|l| **l).count(), rows, "{style:?}");
        pictures.push(picture.data().to_vec());
    }
    let all = pictures.len();
    pictures.sort();
    pictures.dedup();
    assert_eq!(pictures.len(), all, "two styles look the same");
}

#[test]
fn a_black_line_is_visible_on_dark_paper() {
    let black = Color::rgb(0, 0, 0);
    let mut s = EditSession::new_blank(false);
    let edge = BorderEdge {
        style: BorderLineStyle::Thick,
        color: Some(black),
    };
    s.set_range_borders(0, MergedRange::clamped(1, 1, 1, 1), &BorderPatch::all(edge))
        .unwrap();
    let light = draw(&s, &RenderTheme::light());
    assert!(across(&light, &s, black).contains(&true));
    let dark = draw(&s, &RenderTheme::dark());
    assert!(across(&dark, &s, Color::rgb(128, 128, 128)).contains(&true));
}

#[test]
fn an_indent_moves_the_text() {
    let ink = |indent| {
        let mut s = EditSession::new_blank(false);
        s.set_cell_input(0, 0, 0, "text").unwrap();
        let patch = StylePatch {
            horizontal_align: Some(jadawel_core::model::HorizontalAlign::Left),
            indent: Some(indent),
            ..StylePatch::default()
        };
        s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
        let picture = draw(&s, &RenderTheme::light());
        (0..60)
            .find(|&x| (4..16).any(|y| picture.pixel(x, y).unwrap().red() < 120))
            .expect("the text is drawn")
    };
    assert_eq!(ink(2) - ink(0), 18);
}
