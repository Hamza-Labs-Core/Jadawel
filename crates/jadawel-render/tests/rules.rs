// SPDX-License-Identifier: MPL-2.0
//! The icons of formatting rules, on a light and on a dark page.
use jadawel_core::layout::{DisplayCommand, GridLayout, Rect, Viewport};
use jadawel_core::model::{Color, Sheet, SourceFormat, Workbook};
use jadawel_core::rules::{Icon, Shape};
use jadawel_render::{RenderTheme, Renderer};

const SIZE: u32 = 20;

fn shapes() -> Vec<(Shape, Color)> {
    use Shape::*;
    let green = Color::rgb(56, 158, 92);
    let yellow = Color::rgb(230, 172, 36);
    let red = Color::rgb(214, 73, 62);
    let black = Color::rgb(52, 56, 62);
    let blue = Color::rgb(72, 126, 190);
    let mut all = vec![
        (Arrow(0), green),
        (Arrow(45), yellow),
        (Arrow(90), yellow),
        (Arrow(135), yellow),
        (Arrow(180), red),
        (Flag, red),
        (Disc, green),
        (Disc, black),
        (Lamp, yellow),
        (Diamond, red),
        (Warning, yellow),
        (Check(true), green),
        (Check(false), green),
        (Exclamation(true), yellow),
        (Exclamation(false), yellow),
        (Cross(true), red),
        (Cross(false), red),
        (Up, green),
        (Dash, yellow),
        (Down, red),
    ];
    all.extend((0..=4).map(|n| (Bars(n), blue)));
    all.extend((0..=4).map(|n| (Quarters(n), black)));
    all.extend((0..=2).map(|n| (Star(n), yellow)));
    all.extend((0..=4).map(|n| (Boxes(n), blue)));
    all
}

/// Every icon can be seen on both pages, stays in its place, and no two look the same.
#[test]
fn every_icon_can_be_told_from_the_others() {
    let mut book = Workbook::new("Icons", SourceFormat::Xlsx);
    book.sheets.push(Sheet::new("Icons"));
    let renderer = Renderer::new();
    let layout = GridLayout::for_sheet(&book.sheets[0]);
    let view = Viewport {
        width: 40. * SIZE as f32,
        height: 3. * SIZE as f32,
        ..Viewport::default()
    };
    let list = layout.build_display_list(&book, &book.sheets[0], &view, renderer.shaper());
    let shapes = shapes();
    for theme in [RenderTheme::light(), RenderTheme::dark()] {
        let mut list = list.clone();
        list.commands = shapes
            .iter()
            .enumerate()
            .map(|(index, &(shape, color))| DisplayCommand::DrawIcon {
                rect: Rect::new((index as u32 * SIZE + 2) as f32, 22., 16., 16.),
                icon: Icon {
                    shape,
                    color,
                    place: (1, 1),
                },
                background: None,
            })
            .collect();
        let picture = renderer.render(&list, &theme, 1.0);
        let paper = (theme.paper.r, theme.paper.g, theme.paper.b);
        let at = |x: u32, y: u32| {
            let p = picture.pixel(x, y).unwrap();
            (p.red(), p.green(), p.blue())
        };
        let mut seen: Vec<Vec<(u8, u8, u8)>> = Vec::new();
        for (index, shape) in shapes.iter().enumerate() {
            let left = index as u32 * SIZE;
            let mut pixels = Vec::new();
            for y in 0..3 * SIZE {
                for x in left..left + SIZE {
                    let inside = (21..39).contains(&y) && (left + 1..left + 19).contains(&x);
                    if inside {
                        pixels.push(at(x, y));
                    } else {
                        assert_eq!(at(x, y), paper, "{shape:?} at {x}, {y}");
                    }
                }
            }
            let inked = pixels.iter().filter(|p| **p != paper).count();
            assert!(inked > 20, "{shape:?}: {inked}");
            let other = seen.iter().position(|other| *other == pixels);
            assert_eq!(
                other,
                None,
                "{shape:?} looks like {:?}",
                other.map(|i| shapes[i])
            );
            seen.push(pixels);
        }
    }
}

/// The dark end of a bar is dark enough for the light text on it.
#[test]
fn a_bar_on_a_dark_page_leaves_the_text_readable() {
    let mut book = Workbook::new("Bars", SourceFormat::Xlsx);
    book.sheets.push(Sheet::new("Bars"));
    let renderer = Renderer::new();
    let layout = GridLayout::for_sheet(&book.sheets[0]);
    let view = Viewport::default();
    let list = layout.build_display_list(&book, &book.sheets[0], &view, renderer.shaper());
    let light = |c: (u8, u8, u8)| {
        let part = |v: u8| {
            let v = f32::from(v) / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(c.0) + 0.7152 * part(c.1) + 0.0722 * part(c.2)
    };
    let theme = RenderTheme::dark();
    let ink = light((theme.ink.r, theme.ink.g, theme.ink.b)) + 0.05;
    for color in [
        Color::rgb(99, 142, 198),
        Color::rgb(255, 255, 0),
        Color::rgb(255, 0, 0),
        Color::rgb(255, 255, 255),
    ] {
        for pale_left in [None, Some(false), Some(true)] {
            let mut list = list.clone();
            list.commands = vec![DisplayCommand::DrawBar {
                rect: Rect::new(10., 10., 100., 20.),
                color,
                border: None,
                pale_left,
                background: None,
            }];
            let picture = renderer.render(&list, &theme, 1.0);
            for x in 11..109 {
                let p = picture.pixel(x, 20).unwrap();
                let behind = light((p.red(), p.green(), p.blue())) + 0.05;
                assert!(
                    ink / behind >= 4.4,
                    "{color:?} {pale_left:?} at {x}: {}",
                    ink / behind
                );
            }
        }
    }
}
