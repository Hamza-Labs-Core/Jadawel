// SPDX-License-Identifier: MPL-2.0
//! Pictures as pixels: their place, cut, turned, mirrored and faded.
#![cfg(feature = "bundled-fonts")]
use std::io::Cursor;
use std::sync::Arc;

use image::{ImageFormat, Rgb, RgbImage};
use jadawel_core::layout::{DisplayCommand, GridLayout, Rect, Viewport};
use jadawel_core::model::{HorizontalAlign, Sheet, SourceFormat, VerticalAlign, Workbook};
use jadawel_core::picture::{InCell, Picture};
use jadawel_render::{too_large_note, PictureLimits, RenderTheme, Renderer};

const RED: [u8; 3] = [200, 30, 40];
const GREEN: [u8; 3] = [30, 160, 60];
const BLUE: [u8; 3] = [30, 60, 190];
const YELLOW: [u8; 3] = [230, 200, 40];
const BOX: Rect = Rect {
    x: 100.,
    y: 60.,
    w: 80.,
    h: 40.,
};

/// Red and green over blue and yellow.
fn colors(format: ImageFormat) -> Picture {
    let picture = RgbImage::from_fn(80, 40, |x, y| {
        Rgb(match (x < 40, y < 20) {
            (true, true) => RED,
            (false, true) => GREEN,
            (true, false) => BLUE,
            (false, false) => YELLOW,
        })
    });
    let mut bytes = Vec::new();
    let mut to = Cursor::new(&mut bytes);
    picture.write_to(&mut to, format).unwrap();
    Picture::new(bytes.into())
}

/// Draw it, and read the pixels at these places.
fn drawn<const N: usize>(
    picture: &Picture,
    in_cell: Option<InCell>,
    at: [(u32, u32); N],
) -> [[u8; 3]; N] {
    let mut book = Workbook::new("Pictures", SourceFormat::Xlsx);
    book.sheets.push(Sheet::new("Pictures"));
    let renderer = Renderer::new();
    let view = Viewport {
        width: 300.,
        height: 200.,
        ..Viewport::default()
    };
    let mut list = GridLayout::for_sheet(&book.sheets[0]).build_display_list(
        &book,
        &book.sheets[0],
        &view,
        renderer.shaper(),
    );
    list.commands = vec![DisplayCommand::DrawPicture {
        rect: BOX,
        picture: picture.clone(),
        in_cell,
        name: "Colors".into(),
        description: None,
    }];
    let pixels = renderer.render(&list, &RenderTheme::light(), 1.);
    at.map(|(x, y)| {
        let pixel = pixels.pixel(x, y).unwrap();
        [pixel.red(), pixel.green(), pixel.blue()]
    })
}

fn is_near(a: [u8; 3], b: [u8; 3], by: u8) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= by)
}

/// Smoothing may round a color.
#[track_caller]
fn same<const N: usize>(seen: [[u8; 3]; N], wanted: [[u8; 3]; N]) {
    let is_same = seen.iter().zip(wanted).all(|(a, b)| is_near(*a, b, 2));
    assert!(is_same, "{seen:?} {wanted:?}");
}

/// The middle of each quarter of the box.
const QUARTERS: [(u32, u32); 4] = [(120, 70), (160, 70), (120, 90), (160, 90)];

#[test]
fn every_kind_of_file_is_drawn_in_its_box() {
    for format in [
        ImageFormat::Png,
        ImageFormat::Jpeg,
        ImageFormat::Gif,
        ImageFormat::Bmp,
        ImageFormat::WebP,
    ] {
        let seen = drawn(&colors(format), None, QUARTERS);
        for (seen, wanted) in seen.into_iter().zip([RED, GREEN, BLUE, YELLOW]) {
            assert!(is_near(seen, wanted, 12), "{format:?}: {seen:?} {wanted:?}");
        }
    }
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="40" height="40" fill="#c81e28"/><rect x="40" width="40" height="40" fill="#1e3cbe"/></svg>"##;
    let seen = drawn(&Picture::new(Arc::from(&svg[..])), None, QUARTERS);
    same(seen, [RED, BLUE, RED, BLUE]);
}

#[test]
fn a_picture_is_mirrored_before_it_is_turned() {
    let mut picture = colors(ImageFormat::Png);
    picture.flip = (true, false);
    let seen = drawn(&picture, None, QUARTERS);
    same(seen, [GREEN, RED, YELLOW, BLUE]);
    // A quarter to the right: what was on the left is at the top now.
    picture.turn = 90.;
    let quarters = [(130, 60), (150, 60), (130, 100), (150, 100)];
    same(drawn(&picture, None, quarters), [YELLOW, GREEN, BLUE, RED]);
    picture.flip = (false, true);
    picture.turn = 180.;
    same(drawn(&picture, None, QUARTERS), [GREEN, RED, YELLOW, BLUE]);
}

#[test]
fn what_is_cut_off_is_not_there() {
    let mut picture = colors(ImageFormat::Png);
    picture.crop = [0.5, 0., 0., 0.];
    let seen = drawn(&picture, None, QUARTERS);
    same(seen, [GREEN, GREEN, YELLOW, YELLOW]);
    // Beside the box, and in the room that a crop below 0 leaves, is only paper.
    let paper = RenderTheme::light().paper;
    let paper = [paper.r, paper.g, paper.b];
    same(drawn(&picture, None, [(98, 70), (182, 70)]), [paper; 2]);
    picture.crop = [-1., 0., 0., 0.];
    let seen = drawn(&picture, None, [(120, 70), (150, 70), (170, 70)]);
    same(seen, [paper, RED, GREEN]);
}

#[test]
fn a_faded_picture_lets_the_paper_through() {
    let mut picture = colors(ImageFormat::Png);
    picture.opacity = 0.5;
    let paper = RenderTheme::light().paper;
    let half = |a: u8, b: u8| ((u16::from(a) + u16::from(b)) / 2) as u8;
    let wanted = [
        half(RED[0], paper.r),
        half(RED[1], paper.g),
        half(RED[2], paper.b),
    ];
    let [seen] = drawn(&picture, None, [QUARTERS[0]]);
    assert!(is_near(seen, wanted, 2), "{seen:?} {wanted:?}");
}

#[test]
fn a_picture_in_a_cell_keeps_its_shape() {
    let square = RgbImage::from_pixel(30, 30, Rgb(RED));
    let mut bytes = Vec::new();
    square
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .unwrap();
    let picture = Picture::new(bytes.into());
    let paper = RenderTheme::light().paper;
    let paper = [paper.r, paper.g, paper.b];
    // Half as wide as the cell, which goes from 100 to 180.
    let places = [(110, 80), (130, 80), (150, 80), (170, 80)];
    for (across, wanted) in [
        (HorizontalAlign::Left, [RED, RED, paper, paper]),
        (HorizontalAlign::General, [paper, RED, RED, paper]),
        (HorizontalAlign::Right, [paper, paper, RED, RED]),
    ] {
        let in_cell = InCell {
            across,
            down: VerticalAlign::Bottom,
        };
        same(drawn(&picture, Some(in_cell), places), wanted);
    }
}

/// Its frame says so, in the language of the app, beside what the picture shows.
#[test]
fn a_picture_that_is_too_large_says_so() {
    let picture = colors(ImageFormat::Png);
    let frame = |max_pixels, arabic, picture: &Picture, description: Option<&str>| {
        let mut book = Workbook::new("Pictures", SourceFormat::Xlsx);
        book.sheets.push(Sheet::new("Pictures"));
        let renderer = Renderer::new().with_picture_limits(PictureLimits {
            max_pixels,
            ..PictureLimits::default()
        });
        let view = Viewport {
            width: 500.,
            height: 200.,
            ..Viewport::default()
        };
        let sheet = &book.sheets[0];
        let layout = GridLayout::for_sheet(sheet);
        let mut list = layout.build_display_list(&book, sheet, &view, renderer.shaper());
        list.commands = vec![DisplayCommand::DrawPicture {
            rect: Rect::new(20., 20., 460., 160.),
            picture: picture.clone(),
            in_cell: None,
            name: "Colors".into(),
            description: description.map(Into::into),
        }];
        let theme = RenderTheme {
            arabic,
            ..RenderTheme::light()
        };
        renderer.render(&list, &theme, 1.).take()
    };
    let damaged = Picture::new(picture.bytes[..picture.bytes.len() / 2].into());
    for arabic in [false, true] {
        let note = too_large_note(arabic);
        let both = format!("A red box — {note}");
        for (description, wanted) in [
            (Some("A red box"), both.as_str()),
            (Some(""), note),
            (None, note),
        ] {
            let too_large = frame(1, arabic, &picture, description);
            let same = frame(1 << 20, arabic, &damaged, Some(wanted));
            assert!(too_large == same, "{description:?}, arabic: {arabic}");
            let other = frame(1 << 20, arabic, &damaged, description);
            assert!(
                too_large != other,
                "only there, {description:?}, arabic: {arabic}"
            );
        }
    }
    assert!(frame(1, false, &picture, None) != frame(1, true, &picture, None));
}

/// Someone sees that there is a picture, and what it is called.
#[test]
fn a_file_that_cannot_be_read_leaves_a_frame() {
    let good = colors(ImageFormat::Png);
    let half = Picture::new(good.bytes[..good.bytes.len() / 2].into());
    let paper = RenderTheme::light().paper;
    let [seen] = drawn(&half, None, [(103, 63)]);
    assert_ne!(seen, [paper.r, paper.g, paper.b]);
}

#[test]
fn a_sheet_arrow_has_a_shaft_and_a_point() {
    use jadawel_core::{
        model::Color,
        shapes::{Kind, Shape},
        EditSession,
    };
    let mut session = EditSession::new_blank(false);
    let mut arrow = Shape::new(Kind::Arrow);
    arrow.fill = Some(Color::rgb(200, 30, 40));
    session.put_shape(0, &arrow, [100., 60., 80., 40.]).unwrap();
    let book = session.workbook();
    let sheet = &book.sheets[0];
    let renderer = Renderer::new();
    let view = Viewport {
        width: 300.,
        height: 200.,
        show_headers: false,
        selection: None,
        ..Default::default()
    };
    let list =
        GridLayout::for_sheet(sheet).build_display_list(book, sheet, &view, renderer.shaper());
    let pixels = renderer.render(&list, &RenderTheme::light(), 1.);
    let red = |x, y| {
        let p = pixels.pixel(x, y).unwrap();
        [p.red(), p.green(), p.blue()] == RED
    };
    assert!(red(110, 80) && red(170, 80));
    assert!(!red(110, 64) && !red(175, 65));
}
