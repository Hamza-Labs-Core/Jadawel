//! Rendering regression tests reproducing review findings (overflow, bold Arabic, huge cell perf).

#![cfg(feature = "bundled-fonts")]

#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

use jadawel_core::layout::{GridLayout, Viewport};
use jadawel_core::model::{Cell, CellStyle, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_render::{RenderTheme, Renderer};

fn one_cell_wb(text: &str, bold: bool) -> Workbook {
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    let mut st = CellStyle::default();
    st.font.bold = bold;
    st.font.size_pt = 20.0;
    let sid = wb.add_style(st);
    let mut sh = Sheet::new("S");
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text(text.into()),
            style_id: sid,
            ..Default::default()
        },
    );
    wb.sheets.push(sh);
    wb
}

fn render(wb: &Workbook) -> tiny_skia::Pixmap {
    let r = Renderer::new();
    let sh = &wb.sheets[0];
    let layout = GridLayout::for_sheet(sh);
    let vp = Viewport {
        width: 600.0,
        height: 200.0,
        selection: None,
        ..Default::default()
    };
    let dl = layout.build_display_list(wb, sh, &vp, r.shaper());
    r.render(&dl, &RenderTheme::light(), 1.0)
}

fn ink_in(p: &tiny_skia::Pixmap, x0: u32, x1: u32, y0: u32, y1: u32) -> usize {
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            if let Some(px) = p.pixel(x, y) {
                if px.red() < 100 && px.green() < 100 && px.blue() < 100 {
                    n += 1;
                }
            }
        }
    }
    n
}

#[test]
fn repro_text_overflows_into_empty_neighbour() {
    let wb = one_cell_wb(
        "This is a long label that should spill into B1 and C1",
        false,
    );
    let p = render(&wb);
    let sh = &wb.sheets[0];
    let layout = GridLayout::for_sheet(sh);
    let hdr = 42.0f32;
    let b_x0 = (layout.col_offset(1) as f32 + hdr) as u32 + 20;
    let b_x1 = (layout.col_offset(2) as f32 + hdr) as u32;
    let b_ink = ink_in(&p, b_x0, b_x1, 24, 48);
    assert!(
        b_ink > 0,
        "expected text overflow into empty B1, got {b_ink} dark pixels"
    );
}

#[test]
fn repro_bold_arabic_differs_from_regular() {
    let reg = render(&one_cell_wb("مرحبا بالعالم", false));
    let bold = render(&one_cell_wb("مرحبا بالعالم", true));
    let reg_ink = ink_in(&reg, 0, 600, 24, 52);
    let bold_ink = ink_in(&bold, 0, 600, 24, 52);
    assert!(
        bold_ink as f64 > reg_ink as f64 * 1.12,
        "bold Arabic not bolder: reg={reg_ink}, bold={bold_ink}"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn repro_huge_cell_text_frame_cost() {
    let big = "word ".repeat(200_000);
    let wb = one_cell_wb(&big, false);
    let t = Instant::now();
    let _ = render(&wb);
    let el = t.elapsed();
    assert!(el.as_millis() < 100, "1 MB cell frame took {el:?}");
}

#[test]
fn repro_rich_text_runs_keep_distinct_colors() {
    use jadawel_core::model::{Color, FontStyle, RichTextRun};
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    let mut sh = Sheet::new("S");
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::RichText(
                vec![
                    RichTextRun {
                        text: "RED ".into(),
                        font: Some(FontStyle {
                            bold: true,
                            size_pt: 14.0,
                            color: Some(Color::rgb(220, 0, 0)),
                            ..Default::default()
                        }),
                    },
                    RichTextRun {
                        text: "BLUE".into(),
                        font: Some(FontStyle {
                            bold: true,
                            size_pt: 14.0,
                            color: Some(Color::rgb(0, 0, 220)),
                            ..Default::default()
                        }),
                    },
                ]
                .into(),
            ),
            ..Default::default()
        },
    );
    wb.sheets.push(sh);
    let p = render(&wb);
    let mut red_px = 0usize;
    let mut blue_px = 0usize;
    for y in 24..50 {
        for x in 42..220 {
            if let Some(px) = p.pixel(x, y) {
                if px.red() > 150 && px.blue() < 60 && px.green() < 60 {
                    red_px += 1;
                }
                if px.blue() > 150 && px.red() < 60 && px.green() < 60 {
                    blue_px += 1;
                }
            }
        }
    }
    assert!(red_px > 5, "expected red run pixels, got {red_px}");
    assert!(blue_px > 5, "expected blue run pixels, got {blue_px}");
}

#[test]
fn repro_font_family_honored_and_rotated_text_clipped() {
    let make_fam = |fam: &str| {
        let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
        let mut st = CellStyle::default();
        st.font.family = fam.into();
        st.font.size_pt = 16.0;
        let sid = wb.add_style(st);
        let mut sh = Sheet::new("S");
        sh.set_cell(
            0,
            0,
            Cell {
                value: CellValue::Text("MMMM iiii".into()),
                style_id: sid,
                ..Default::default()
            },
        );
        wb.sheets.push(sh);
        render(&wb)
    };
    let p_mono = make_fam("Courier New");
    let p_serif = make_fam("Times New Roman");
    assert_ne!(
        p_mono.data(),
        p_serif.data(),
        "Courier New and Times New Roman must render differently"
    );

    // Rotated long text in B2 must stay clipped inside B2 and NOT bleed into B1 or C2.
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    let mut st = CellStyle::default();
    st.alignment.text_rotation = 45;
    st.font.size_pt = 14.0;
    let sid = wb.add_style(st);
    let mut sh = Sheet::new("S");
    sh.set_cell(
        1,
        1,
        Cell {
            value: CellValue::Text("VERY_LONG_ROTATED_LABEL_SHOULD_CLIP".into()),
            style_id: sid,
            ..Default::default()
        },
    );
    wb.sheets.push(sh);
    let p = render(&wb);
    let sh = &wb.sheets[0];
    let layout = GridLayout::for_sheet(sh);
    let hdr_x = 42.0f32;
    let hdr_y = 24.0f32;
    let b2_x0 = (hdr_x + layout.col_offset(1) as f32) as u32;
    let b2_x1 = (hdr_x + layout.col_offset(2) as f32) as u32;
    let b2_y0 = (hdr_y + layout.row_offset(1) as f32) as u32;
    let b2_y1 = (hdr_y + layout.row_offset(2) as f32) as u32;
    let inside = ink_in(&p, b2_x0 + 1, b2_x1 - 1, b2_y0 + 1, b2_y1 - 1);
    let bleed_above = ink_in(&p, b2_x0 + 2, b2_x1 - 2, hdr_y as u32 + 2, b2_y0 - 2);
    let bleed_right = ink_in(&p, b2_x1 + 2, b2_x1 + 50, b2_y0 + 2, b2_y1 - 2);
    assert!(inside > 10, "expected rotated text inside B2, got {inside}");
    assert_eq!(bleed_above, 0, "rotated text bled into row 1 above B2");
    assert_eq!(bleed_right, 0, "rotated text bled into col C right of B2");
}

#[test]
fn repro_arabic_currency_mixed_id_diacritics_and_wrap() {
    use jadawel_core::model::RowSpec;
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    let mut st = CellStyle::default();
    st.font.family = "Noto Naskh Arabic".into();
    st.font.size_pt = 12.0;
    st.alignment.wrap_text = true;
    let sid = wb.add_style(st);
    let mut sh = Sheet::new("عربي");
    sh.right_to_left = true;
    sh.rows.insert(
        0,
        RowSpec {
            height_px: Some(54.0),
            hidden: false,
            default_style_id: None,
        },
    );
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text("148,500.00 ر.س — فاتورة INV-2026 مَرْحَبًا بِالْعَالَمِ".into()),
            style_id: sid,
            ..Default::default()
        },
    );
    wb.sheets.push(sh);
    let p = render(&wb);
    // Row 0 is height 54px, starting at y=24; verify ink appears in BOTH top half and bottom half (wrapped!)
    let top_ink = ink_in(&p, 400, 558, 25, 48);
    let bot_ink = ink_in(&p, 400, 558, 50, 76);
    assert!(
        top_ink > 20,
        "expected wrapped Arabic top-line ink, got {top_ink}"
    );
    assert!(
        bot_ink > 20,
        "expected wrapped Arabic second-line ink, got {bot_ink}"
    );
}
