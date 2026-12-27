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
    // Both inputs exceed the visible text budget. Rendering should scale with
    // the viewport, even when the source is much longer than an Excel cell.
    let baseline = one_cell_wb(&"word ".repeat(6_500), false);
    let huge = one_cell_wb(&"word ".repeat(200_000), false);
    let frame = |wb: &Workbook| {
        let start = Instant::now();
        let _ = render(wb);
        start.elapsed()
    };
    // Interleave samples so a single scheduling delay cannot fail the test.
    // Each render still constructs a fresh renderer and display list.
    let samples = [(); 5].map(|_| (frame(&baseline), frame(&huge)));
    let normal = samples.iter().map(|s| s.0).min().unwrap();
    let large = samples.iter().map(|s| s.1).min().unwrap();
    assert!(
        large.as_millis() < 100 && large <= normal * 3,
        "1 MB frame {large:?}, 32.5 KB baseline {normal:?}, samples {samples:?}"
    );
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
fn a_print_tile_can_show_a_late_rich_text_run_until_another_cell_blocks_it() {
    use jadawel_core::model::{Color, FontStyle, RichTextRun};
    use jadawel_core::{TextMeasurer, TextStyleSpec};

    let renderer = Renderer::new();
    let prefix = "word ".repeat(900);
    let width = renderer
        .shaper()
        .measure(&prefix, &TextStyleSpec::default(), None)
        .width;
    let runs = vec![
        RichTextRun {
            text: prefix.into(),
            font: None,
        },
        RichTextRun {
            text: "BLUE ".repeat(10).into(),
            font: Some(FontStyle {
                color: Some(Color::rgb(0, 0, 220)),
                ..Default::default()
            }),
        },
    ];
    let mut wb = Workbook::new("Print", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("S");
    sheet.show_gridlines = false;
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::RichText(runs.into()),
            ..Default::default()
        },
    );
    wb.sheets.push(sheet);

    // Start inside the second run, beyond even the editor's largest prefix.
    let view = Viewport {
        scroll_x: f64::from(width + 12.),
        width: 128.,
        height: 40.,
        show_headers: false,
        selection: None,
        on_paper: true,
        ..Viewport::default()
    };
    let blue = |wb: &Workbook| {
        let sheet = &wb.sheets[0];
        let grid = GridLayout::for_editor(sheet);
        let list = grid.build_display_list(wb, sheet, &view, renderer.shaper());
        let page = renderer.render(&list, &RenderTheme::light(), 1.);
        page.pixels().iter().any(|p| p.blue() > 150 && p.red() < 60)
    };
    assert!(blue(&wb));
    wb.sheets[0].set_cell(
        0,
        1,
        Cell {
            value: CellValue::text("stop"),
            ..Default::default()
        },
    );
    assert!(!blue(&wb));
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
            ..Default::default()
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

fn ink_y_bounds(p: &tiny_skia::Pixmap, x0: u32, x1: u32, y0: u32, y1: u32) -> Option<(u32, u32)> {
    let mut min_y = u32::MAX;
    let mut max_y = 0u32;
    for y in y0..y1 {
        for x in x0..x1 {
            if let Some(px) = p.pixel(x, y) {
                if px.red() < 120 && px.green() < 120 && px.blue() < 120 {
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
    }
    (min_y <= max_y).then_some((min_y, max_y))
}

#[test]
fn row_cells_share_one_baseline_across_latin_arabic_mixed_numbers_and_bold_in_ltr_and_rtl() {
    use jadawel_core::model::VerticalAlign;

    for rtl in [false, true] {
        for v_align in [
            VerticalAlign::Bottom,
            VerticalAlign::Center,
            VerticalAlign::Top,
        ] {
            let mut wb = Workbook::new("baseline.test", SourceFormat::Xlsx);
            let mut regular = CellStyle::default();
            regular.alignment.vertical = v_align;
            let s_reg = wb.add_style(regular);

            let mut bold = CellStyle::default();
            bold.font.bold = true;
            bold.alignment.vertical = v_align;
            let s_bold = wb.add_style(bold);

            let mut sh = Sheet::new("S");
            sh.right_to_left = rtl;
            sh.default_row_height_px = 30.0;
            sh.default_col_width_px = 130.0;

            // Columns 0..=7 have no descenders so their lowest ink pixel sits directly on the baseline.
            // Columns 8..=9 include Arabic descenders ("النخيل") as in the screenshot row 2.
            let entries: [(CellValue, &str, usize, bool, &str); 10] = [
                (
                    CellValue::Text("Palm".into()),
                    "Palm",
                    s_reg,
                    false,
                    "latin-reg",
                ),
                (
                    CellValue::Number(1240.0),
                    "1240",
                    s_reg,
                    false,
                    "number-reg",
                ),
                (
                    CellValue::Text("داتا".into()),
                    "داتا",
                    s_reg,
                    false,
                    "arabic-reg",
                ),
                (
                    CellValue::Text("داتا / Palm".into()),
                    "داتا / Palm",
                    s_reg,
                    false,
                    "mixed-reg",
                ),
                (
                    CellValue::Text("Palm".into()),
                    "Palm",
                    s_bold,
                    true,
                    "latin-bold",
                ),
                (
                    CellValue::Number(1240.0),
                    "1240",
                    s_bold,
                    true,
                    "number-bold",
                ),
                (
                    CellValue::Text("داتا".into()),
                    "داتا",
                    s_bold,
                    true,
                    "arabic-bold",
                ),
                (
                    CellValue::Text("داتا / Palm".into()),
                    "داتا / Palm",
                    s_bold,
                    true,
                    "mixed-bold",
                ),
                (
                    CellValue::Text("النخيل".into()),
                    "النخيل",
                    s_reg,
                    false,
                    "arabic-desc",
                ),
                (
                    CellValue::Text("النخيل / Palm".into()),
                    "النخيل / Palm",
                    s_reg,
                    false,
                    "mixed-desc",
                ),
            ];
            for (col, (val, _, sid, _, _)) in entries.iter().enumerate() {
                sh.set_cell(
                    0,
                    col as u32,
                    Cell {
                        value: val.clone(),
                        style_id: *sid,
                        ..Default::default()
                    },
                );
            }
            wb.sheets.push(sh);

            let r = Renderer::new();
            let sh = &wb.sheets[0];
            let layout = GridLayout::for_sheet(sh);
            let vp = Viewport {
                width: 1400.0,
                height: 100.0,
                selection: None,
                ..Default::default()
            };
            let dl = layout.build_display_list(&wb, sh, &vp, r.shaper());
            let pm = r.render(&dl, &RenderTheme::light(), 1.0);

            let mut bounds = Vec::with_capacity(entries.len());
            for (_, expected_text, _, is_bold, name) in &entries {
                let rect = dl
                    .commands
                    .iter()
                    .find_map(|cmd| match cmd {
                        jadawel_core::layout::DisplayCommand::DrawText {
                            rect,
                            text,
                            style,
                            ..
                        } if text == expected_text && style.bold == *is_bold => Some(*rect),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing DrawText for {name}"));
                let x0 = (rect.x + 2.0).ceil() as u32;
                let x1 = (rect.right() - 2.0).floor() as u32;
                let y0 = (rect.y + 1.0).ceil() as u32;
                let y1 = (rect.bottom() - 1.0).floor() as u32;
                let b = ink_y_bounds(&pm, x0, x1, y0, y1)
                    .unwrap_or_else(|| panic!("no ink in {name} (rtl={rtl}, v={v_align:?})"));
                bounds.push((*name, b));
            }

            let num_bot = bounds[1].1 .1;
            for (name, (min_y, max_y)) in &bounds[..8] {
                let diff = (*max_y as i32 - num_bot as i32).abs();
                assert!(
                    diff <= 1,
                    "baseline mismatch for {name} vs number-reg (rtl={rtl}, v={v_align:?}): \
                     {name}=({min_y}..={max_y}), number-reg={:?}, all={bounds:?}",
                    bounds[1].1
                );
            }

            // "النخيل" and "النخيل / Palm" share the same top-of-alef as "داتا" and the same descender bottom as each other.
            let ar_top = bounds[2].1 .0;
            for &(idx, label) in &[(8usize, "arabic-desc"), (9usize, "mixed-desc")] {
                let (min_y, max_y) = bounds[idx].1;
                let top_diff = (min_y as i32 - ar_top as i32).abs();
                assert!(
                    top_diff <= 1,
                    "Arabic top mismatch for {label} vs arabic-reg (rtl={rtl}, v={v_align:?}): \
                     {label}=({min_y}..={max_y}), arabic-reg={:?}, all={bounds:?}",
                    bounds[2].1
                );
            }
            let desc_bot_diff = (bounds[8].1 .1 as i32 - bounds[9].1 .1 as i32).abs();
            assert!(
                desc_bot_diff <= 1,
                "descender bottom mismatch between arabic-desc and mixed-desc (rtl={rtl}, v={v_align:?}): \
                 all={bounds:?}"
            );
        }
    }
}

#[test]
fn fractional_cell_edges_never_leave_a_strip_outside_the_border() {
    use jadawel_core::model::{BorderEdge, BorderLineStyle, Borders, Color, FillStyle};
    let renderer = Renderer::new();
    for rtl in [false, true] {
        for zoom in [1., 0.9375, 1.5] {
            let mut wb = Workbook::new("Edges", SourceFormat::Xlsx);
            let mut sheet = Sheet::new("Data");
            sheet.right_to_left = rtl;
            sheet.show_gridlines = false;
            sheet.default_col_width_px = 66.;
            sheet.default_row_height_px = 40.;
            let edge = BorderEdge {
                style: BorderLineStyle::Medium,
                color: Some(Color::rgb(0, 0, 0)),
            };
            for col in 0..2 {
                let fill = if col == 0 {
                    Color::rgb(200, 0, 0)
                } else {
                    Color::rgb(0, 0, 200)
                };
                let style_id = wb.add_style(CellStyle {
                    fill: FillStyle {
                        background: Some(fill),
                        ..FillStyle::default()
                    },
                    borders: Borders {
                        left: edge,
                        right: edge,
                        ..Default::default()
                    },
                    ..Default::default()
                });
                sheet.set_cell(
                    0,
                    col,
                    Cell {
                        style_id,
                        value: CellValue::Empty,
                        ..Default::default()
                    },
                );
            }
            wb.sheets.push(sheet);
            let sheet = &wb.sheets[0];
            let layout = GridLayout::for_editor(sheet);
            let vp = Viewport {
                width: 400.,
                height: 140.,
                zoom,
                selection: None,
                ..Default::default()
            };
            let dl = layout.build_display_list(&wb, sheet, &vp, renderer.shaper());
            let image = renderer.render(&dl, &RenderTheme::light(), 1.);
            let y = (29. * zoom) as u32;
            // In logical column order, the scanline must be red, border,
            // blue, border, paper. Include the outer edge of the last cell.
            let mut runs = Vec::new();
            for offset in 10..((140. * zoom) as u32) {
                let x = (layout.header_col_width() * zoom) as u32 + offset;
                let px = image.pixel(if rtl { 399 - x } else { x }, y).unwrap();
                let rgb = (px.red(), px.green(), px.blue());
                if runs.last() != Some(&rgb) {
                    runs.push(rgb);
                }
            }
            assert_eq!(
                runs,
                [
                    (200, 0, 0),
                    (0, 0, 0),
                    (0, 0, 200),
                    (0, 0, 0),
                    (255, 255, 255)
                ],
                "rtl={rtl}, zoom={zoom}"
            );
        }
    }
}

#[test]
fn cell_direction_moves_the_indented_start_and_rotations_keep_arabic_joined() {
    use jadawel_core::layout::DisplayCommand;
    use jadawel_core::model::HorizontalAlign;
    let mut wb = one_cell_wb("تقرير ABC", false);
    let id = wb.sheets[0].get_cell(0, 0).unwrap().style_id;
    let renderer = Renderer::new();
    let mut left = 0.;
    for order in [1, 2] {
        wb.styles[id].alignment.reading_order = order;
        wb.styles[id].alignment.indent = 2;
        wb.styles[id].alignment.text_rotation = if order == 1 { 90 } else { -90 };
        let sheet = &wb.sheets[0];
        let dl = GridLayout::for_sheet(sheet).build_display_list(
            &wb,
            sheet,
            &Viewport::default(),
            renderer.shaper(),
        );
        let (rect, rtl, align) = dl
            .commands
            .iter()
            .find_map(|cmd| match cmd {
                DisplayCommand::DrawText {
                    text,
                    rect,
                    style,
                    h_align,
                    ..
                } if text == "تقرير ABC" => Some((rect, style.rtl, *h_align)),
                _ => None,
            })
            .unwrap();
        assert_eq!(rtl, order == 2);
        if order == 1 {
            assert_eq!(align, HorizontalAlign::Left);
            left = rect.x;
        } else {
            assert_eq!(align, HorizontalAlign::Right);
            assert!(rect.x < left);
        }
    }
}

#[test]
fn shrinking_and_stacking_do_not_spill_into_the_next_column() {
    let mut wb = one_cell_wb("LONG LONG LONG LABEL", false);
    let id = wb.sheets[0].get_cell(0, 0).unwrap().style_id;
    let layout = GridLayout::for_sheet(&wb.sheets[0]);
    let start = (42.0 + layout.col_offset(1)) as u32 + 4;
    for angle in [0, 255] {
        wb.styles[id].alignment.text_rotation = angle;
        wb.styles[id].alignment.shrink_to_fit = true;
        let picture = render(&wb);
        assert_eq!(ink_in(&picture, start, start + 50, 26, 40), 0);
    }
}

#[test]
fn center_across_spans_only_consecutive_empty_cells() {
    use jadawel_core::layout::DisplayCommand;
    use jadawel_core::model::HorizontalAlign;
    let mut wb = one_cell_wb("Title", false);
    let id = wb.sheets[0].get_cell(0, 0).unwrap().style_id;
    wb.styles[id].alignment.horizontal = HorizontalAlign::CenterContinuous;
    let sheet = &mut wb.sheets[0];
    sheet.set_cell(
        0,
        1,
        Cell {
            style_id: id,
            ..Default::default()
        },
    );
    sheet.set_cell(
        0,
        2,
        Cell {
            style_id: id,
            value: CellValue::text("Stop"),
            ..Default::default()
        },
    );
    let sheet = &wb.sheets[0];
    let renderer = Renderer::new();
    let dl = GridLayout::for_sheet(sheet).build_display_list(
        &wb,
        sheet,
        &Viewport::default(),
        renderer.shaper(),
    );
    let width = dl
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            DisplayCommand::DrawText { text, rect, .. } if text == "Title" => Some(rect.w),
            _ => None,
        })
        .unwrap();
    assert!((width - sheet.col_width_px(0) - sheet.col_width_px(1)).abs() < 0.01);
    assert!(sheet.merged_cells.is_empty());
}
