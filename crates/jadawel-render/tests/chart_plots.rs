// SPDX-License-Identifier: MPL-2.0
//! Chart rendering has its own test binary so repeated large plots don't run
//! alongside the single-frame latency regression tests.
#![cfg(feature = "bundled-fonts")]
use jadawel_core::layout::{GridLayout, Viewport};
use jadawel_render::{RenderTheme, Renderer};

#[test]
fn chart_plots_change_with_their_sources_in_both_directions() {
    use jadawel_core::{
        model::{ChartKind, MergedRange},
        EditSession,
    };
    let renderer = Renderer::new();
    for rtl in [true, false] {
        let mut pictures = Vec::new();
        for kind in [
            ChartKind::Column,
            ChartKind::Line,
            ChartKind::Area,
            ChartKind::Pie,
            ChartKind::Bar,
            ChartKind::Doughnut,
            ChartKind::Radar,
            ChartKind::ScatterSmooth,
            ChartKind::Bubble,
            ChartKind::Waterfall,
            ChartKind::Histogram,
            ChartKind::Pareto,
            ChartKind::BoxWhisker,
            ChartKind::Treemap,
            ChartKind::Sunburst,
            ChartKind::Funnel,
        ] {
            let mut session = EditSession::new_blank(rtl);
            for (r, name, value) in [
                (0, "الشهر", "المبيعات"),
                (1, "يناير", "34"),
                (2, "فبراير", "12"),
                (3, "مارس", "19"),
            ] {
                let label = if rtl {
                    name
                } else {
                    ["Month", "January", "February", "March"][r as usize]
                };
                let value = if !rtl && r == 0 { "Sales" } else { value };
                session.set_cell_input(0, r, 0, label).unwrap();
                session.set_cell_input(0, r, 1, value).unwrap();
            }
            session
                .insert_chart(0, MergedRange::clamped(0, 0, 3, 1), kind)
                .unwrap();
            let plot = |session: &EditSession| {
                let wb = session.workbook();
                let sheet = &wb.sheets[0];
                let dl = GridLayout::for_sheet(sheet).build_display_list(
                    wb,
                    sheet,
                    &Viewport {
                        width: 720.,
                        height: 540.,
                        selection: None,
                        ..Default::default()
                    },
                    renderer.shaper(),
                );
                renderer.render(&dl, &RenderTheme::light(), 1.)
            };
            let before = plot(&session);
            if let Some(dir) = std::env::var_os("JADAWEL_CHART_SAMPLES") {
                before
                    .save_png(std::path::Path::new(&dir).join(format!("{kind:?}-{rtl}.png")))
                    .unwrap();
            }
            session.set_cell_input(0, 2, 1, "51").unwrap();
            let after = plot(&session);
            // Compare only the plot, excluding the edited worksheet cells.
            let pixels = |pix: &tiny_skia::Pixmap| pix.data()[720 * 190 * 4..].to_vec();
            let original = pixels(&before);
            assert!(original != pixels(&after));
            assert!(!pictures.contains(&original));
            pictures.push(original);
        }
    }
}

#[test]
fn branch_sales_samples() {
    use jadawel_core::{
        model::{ChartKind, MergedRange},
        write_xlsx, EditSession, StylePatch,
    };
    let Some(dir) = std::env::var_os("JADAWEL_CHART_SAMPLES") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let renderer = Renderer::new();
    let sales = [
        [
            48500, 51600, 54200, 49100, 53800, 60500, 57800, 63200, 68700, 65400, 72400, 78600,
        ],
        [
            39200, 42500, 41700, 44900, 50100, 48200, 52000, 54600, 57400, 61900, 60800, 68200,
        ],
        [
            30900, 33700, 38600, 35400, 42100, 46700, 43500, 48800, 53300, 51200, 57900, 62700,
        ],
    ];
    for rtl in [true, false] {
        let language = if rtl { "ar" } else { "en" };
        let labels = if rtl {
            [
                "يناير",
                "فبراير",
                "مارس",
                "أبريل",
                "مايو",
                "يونيو",
                "يوليو",
                "أغسطس",
                "سبتمبر",
                "أكتوبر",
                "نوفمبر",
                "ديسمبر",
            ]
        } else {
            [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ]
        };
        let headings = if rtl {
            ["الشهر", "العليا", "الروضة", "النخيل"]
        } else {
            ["Month", "Market Square", "Harbour Walk", "North Gate"]
        };
        let mut data = EditSession::new_blank(rtl);
        for (c, h) in headings.iter().enumerate() {
            data.set_cell_input(0, 0, c as u32, h).unwrap();
        }
        for (row, name) in labels.iter().enumerate() {
            data.set_cell_input(0, row as u32 + 1, 0, name).unwrap();
            for (i, series) in sales.iter().enumerate() {
                data.set_cell_input(0, row as u32 + 1, i as u32 + 1, &series[row].to_string())
                    .unwrap();
            }
        }
        data.set_range_style(
            0,
            1,
            1,
            12,
            3,
            &StylePatch {
                num_fmt_code: Some(Some("#,##0".into())),
                ..Default::default()
            },
        )
        .unwrap();
        for (kind, dozen) in [
            (ChartKind::Column, false),
            (ChartKind::Line, false),
            (ChartKind::Area, false),
            (ChartKind::Pie, false),
            (ChartKind::Pie, true),
        ] {
            let mut s = EditSession::from_workbook(data.workbook().clone());
            let pie = kind == ChartKind::Pie && !dozen;
            if pie {
                s = EditSession::new_blank(rtl);
                let names = if rtl {
                    ["الفرع", "العليا", "الروضة", "النخيل", "الصفا", "النسيم"]
                } else {
                    [
                        "Branch",
                        "Market Square",
                        "Harbour Walk",
                        "North Gate",
                        "Palm Court",
                        "West End",
                    ]
                };
                for (row, name) in names.iter().enumerate() {
                    s.set_cell_input(0, row as u32, 0, name).unwrap();
                    let value = if row == 0 && rtl {
                        "المبيعات"
                    } else {
                        ["Sales", "154300", "146500", "104100", "122600", "102000"][row]
                    };
                    s.set_cell_input(0, row as u32, 1, value).unwrap();
                }
            }
            s.insert_chart(
                0,
                MergedRange::clamped(
                    0,
                    0,
                    if pie { 5 } else { 12 },
                    if kind == ChartKind::Pie { 1 } else { 3 },
                ),
                kind,
            )
            .unwrap();
            let mut wb = s.workbook().clone();
            let chart = &mut wb.sheets[0].charts[0];
            if pie {
                chart.anchor.to_col = 10;
                chart.anchor.to_row = chart.anchor.from_row + 17;
            }
            chart.title = Some(
                match (rtl, kind == ChartKind::Pie) {
                    (true, true) => "حصة الفروع من مبيعات الربع الأول",
                    (false, true) => "Share of first-quarter sales by branch",
                    (true, false) => "مبيعات الفروع بالريال السعودي",
                    (false, false) => "Branch sales in SAR",
                }
                .into(),
            );
            let stem = if dozen {
                chart.title = Some(
                    if rtl {
                        "المبيعات الشهرية"
                    } else {
                        "Monthly sales"
                    }
                    .into(),
                );
                format!("Pie12-{language}")
            } else {
                format!("{kind:?}-{language}")
            };
            std::fs::write(dir.join(format!("{stem}.xlsx")), write_xlsx(&wb).unwrap()).unwrap();
            let sheet = &wb.sheets[0];
            let layout = GridLayout::for_sheet(sheet);
            let vp = Viewport {
                width: 704.,
                height: 432.,
                scroll_y: layout.row_offset(if pie { 7 } else { 14 }),
                show_headers: false,
                selection: None,
                ..Default::default()
            };
            let dl = layout.build_display_list(&wb, sheet, &vp, renderer.shaper());
            for (name, theme) in [
                ("light", RenderTheme::light()),
                ("dark", RenderTheme::dark()),
            ] {
                for scale in [1, 2] {
                    let image = renderer.render(&dl, &theme, scale as f32);
                    assert_eq!(image.width(), 704 * scale);
                    image
                        .save_png(dir.join(format!("{stem}-{name}-{scale}x.png")))
                        .unwrap();
                }
            }
        }
    }
}

#[test]
fn long_categories_negative_values_and_zero_series() {
    use jadawel_core::{
        model::{ChartKind, MergedRange},
        EditSession,
    };
    let renderer = Renderer::new();
    for rtl in [false, true] {
        let mut s = EditSession::new_blank(rtl);
        for (i, name) in [
            "Branch",
            "Total revenue for the northern sales district",
            "Central district",
            "Harbour district",
        ]
        .iter()
        .enumerate()
        {
            s.set_cell_input(0, 0, i as u32, name).unwrap();
        }
        for row in 1..=30 {
            s.set_cell_input(
                0,
                row,
                0,
                &format!("{row} • Long branch name by the harbour"),
            )
            .unwrap();
            for col in 1..=3 {
                let v = if rtl {
                    0
                } else {
                    (row as i32 - 15) * (col as i32)
                };
                s.set_cell_input(0, row, col, &v.to_string()).unwrap();
            }
        }
        s.insert_chart(0, MergedRange::clamped(0, 0, 30, 3), ChartKind::Column)
            .unwrap();
        let wb = s.workbook();
        let sheet = &wb.sheets[0];
        let layout = GridLayout::for_sheet(sheet);
        let vp = Viewport {
            width: 704.,
            height: 432.,
            scroll_y: layout.row_offset(32),
            show_headers: false,
            selection: None,
            ..Default::default()
        };
        let list = layout.build_display_list(wb, sheet, &vp, renderer.shaper());
        let hints = jadawel_render::category_hints(&list);
        assert_eq!(hints.len(), 30);
        assert!(hints[0].text.ends_with("by the harbour"));
        let image = renderer.render(&list, &RenderTheme::light(), 1.);
        assert!(image.pixels().iter().filter(|p| p.red() < 140).count() > 300);
        if let Some(dir) = std::env::var_os("JADAWEL_CHART_SAMPLES") {
            let name = if rtl { "zero" } else { "negative" };
            image
                .save_png(std::path::Path::new(&dir).join(format!("dense-{name}.png")))
                .unwrap();
        }
    }
}

#[test]
fn hijri_labels_and_blank_modes_in_dark_rtl() {
    use jadawel_core::{
        model::{ChartBlanks, ChartKind, MergedRange},
        EditSession, StylePatch,
    };
    let mut s = EditSession::new_blank(true);
    for (r, label, value) in [
        (0, "التاريخ", "المبيعات"),
        (1, "46071", "10"),
        (2, "46072", ""),
        (3, "46073", "30"),
    ] {
        s.set_cell_input(0, r, 0, label).unwrap();
        s.set_cell_input(0, r, 1, value).unwrap();
    }
    s.set_range_style(
        0,
        1,
        0,
        3,
        0,
        &StylePatch {
            num_fmt_code: Some(Some("[$-170401]d mmmm yyyy".into())),
            ..Default::default()
        },
    )
    .unwrap();
    s.insert_chart(0, MergedRange::clamped(0, 0, 3, 1), ChartKind::Line)
        .unwrap();
    let mut b = s.workbook().clone();
    let r = Renderer::new();
    let mut images = Vec::new();
    for mode in [ChartBlanks::Gap, ChartBlanks::Zero, ChartBlanks::Span] {
        b.sheets[0].charts[0].series[0].blanks = mode;
        let sh = &b.sheets[0];
        assert_eq!(
            sh.charts[0].resolved(&b, sh).series[0].cached_categories[0],
            "1 رمضان 1447"
        );
        let dl = GridLayout::for_sheet(sh).build_display_list(
            &b,
            sh,
            &Viewport {
                width: 720.,
                height: 540.,
                selection: None,
                ..Default::default()
            },
            r.shaper(),
        );
        let image = r.render(&dl, &RenderTheme::dark(), 1.);
        if let Some(dir) = std::env::var_os("JADAWEL_CHART_SAMPLES") {
            image
                .save_png(std::path::Path::new(&dir).join(format!("hijri-{mode:?}.png")))
                .unwrap();
        }
        assert!(!images.contains(&image.data().to_vec()));
        images.push(image.data().to_vec());
    }
}

#[test]
fn dates_in_pie_tooltips_and_axis_labels_use_the_workbook_epoch() {
    use jadawel_core::{
        model::{ChartKind, MergedRange},
        EditSession, StylePatch,
    };
    let mut s = EditSession::new_blank(false);
    for (r, value) in ["Date", "43830", "43831"].into_iter().enumerate() {
        s.set_cell_input(0, r as u32, 1, value).unwrap();
    }
    s.set_range_style(
        0,
        1,
        1,
        2,
        1,
        &StylePatch {
            num_fmt_code: Some(Some("yyyy-mm-dd".into())),
            ..Default::default()
        },
    )
    .unwrap();
    s.insert_chart(0, MergedRange::clamped(0, 0, 2, 1), ChartKind::Pie)
        .unwrap();
    let renderer = Renderer::new();
    let mut book = s.workbook().clone();
    let layout = GridLayout::for_sheet(&book.sheets[0]);
    let vp = Viewport {
        width: 800.,
        height: 520.,
        // Exclude the date cells so only the chart can change the pixels.
        scroll_y: layout.row_offset(4),
        show_headers: false,
        selection: None,
        ..Default::default()
    };
    let mut images = Vec::new();
    for (date_1904, expected) in [(false, "2019-12-31"), (true, "2024-01-01")] {
        book.date_1904 = date_1904;
        book.sheets[0].charts[0].kind = ChartKind::Pie;
        let dl = layout.build_display_list(&book, &book.sheets[0], &vp, renderer.shaper());
        assert!(jadawel_render::category_hints(&dl)[0]
            .text
            .ends_with(expected));
        book.sheets[0].charts[0].kind = ChartKind::Line;
        let dl = layout.build_display_list(&book, &book.sheets[0], &vp, renderer.shaper());
        images.push(renderer.render(&dl, &RenderTheme::light(), 1.));
    }
    assert!(images[0].data() != images[1].data());
}

#[test]
fn mixed_scale_pie_hints_keep_the_source_precision() {
    use jadawel_core::{
        model::{ChartKind, MergedRange},
        EditSession, StylePatch,
    };
    let renderer = Renderer::new();
    for (numbers, expected) in [
        (
            ["1E-13", "2E-13", "3E-13"],
            ["1.00E-13", "2.00E-13", "3.00E-13"],
        ),
        (
            ["1E+80", "2E+80", "3E+80"],
            ["1.00E+80", "2.00E+80", "3.00E+80"],
        ),
        (
            ["1E-13", "0.3", "3E+80"],
            ["1.00E-13", "3.00E-01", "3.00E+80"],
        ),
    ] {
        let mut s = EditSession::new_blank(true);
        s.set_cell_input(0, 0, 1, "Scale").unwrap();
        for (i, value) in numbers.into_iter().enumerate() {
            s.set_cell_input(0, i as u32 + 1, 1, value).unwrap();
        }
        s.set_range_style(
            0,
            1,
            1,
            3,
            1,
            &StylePatch {
                num_fmt_code: Some(Some("0.00E+00".into())),
                ..Default::default()
            },
        )
        .unwrap();
        s.insert_chart(0, MergedRange::clamped(0, 0, 3, 1), ChartKind::Pie)
            .unwrap();
        let wb = s.workbook();
        let sh = &wb.sheets[0];
        let list = GridLayout::for_sheet(sh).build_display_list(
            wb,
            sh,
            &Viewport {
                width: 800.,
                height: 540.,
                ..Default::default()
            },
            renderer.shaper(),
        );
        let hints = jadawel_render::category_hints(&list);
        assert_eq!(hints.len(), 3);
        for (hint, expected) in hints.iter().zip(expected) {
            assert!(hint.text.ends_with(expected), "{}", hint.text);
        }
    }
}

#[test]
fn what_is_changed_in_a_chart_is_seen() {
    use jadawel_core::{
        chart_edit::ChartChange as C,
        chart_look::LegendPlace,
        model::{ChartKind, Color, MergedRange},
        EditSession,
    };
    let renderer = Renderer::new();
    let own = Color::rgb(201, 40, 160);
    let mut session = EditSession::new_blank(false);
    let rows = [
        ["Month", "Dates"],
        ["Jan", "40"],
        ["Feb", "4"],
        ["Mar", "4"],
    ];
    for (row, cells) in (0..).zip(rows) {
        for (col, cell) in (0..).zip(cells) {
            session.set_cell_input(0, row, col, cell).unwrap();
        }
    }
    let cells = MergedRange::clamped(0, 0, 3, 1);
    session.insert_chart(0, cells, ChartKind::Column).unwrap();
    session
        .place_chart(0, 0, [0., 0., 700., 420.])
        .and_then(|()| session.change_chart(0, 0, &C::Color(0, own)))
        .unwrap();
    let plot = |session: &EditSession| {
        let book = session.workbook();
        let sheet = &book.sheets[0];
        let view = Viewport {
            width: 800.,
            height: 480.,
            selection: None,
            ..Default::default()
        };
        let layout = GridLayout::for_sheet(sheet);
        let list = layout.build_display_list(book, sheet, &view, renderer.shaper());
        renderer.render(&list, &RenderTheme::light(), 1.)
    };
    // How much of the series is in the left and in the right half.
    let halves = |pixels: &tiny_skia::Pixmap| {
        let mut found = [0, 0];
        for (at, pixel) in pixels.pixels().iter().enumerate() {
            let color = (pixel.red(), pixel.green(), pixel.blue());
            if color == (own.r, own.g, own.b) {
                found[usize::from(at % 800 > 400)] += 1;
            }
        }
        found
    };
    let first = plot(&session);
    let [left, right] = halves(&first);
    assert!(left > 4 * right && right > 100, "{left} {right}");
    let some = |text: &str| Some(text.to_owned());
    let changes = [
        C::FromRight(true),
        C::Title(None),
        C::Title(some("Dates in tons")),
        C::Legend(LegendPlace::Top),
        C::Legend(LegendPlace::Left),
        C::Labels(false),
        C::Labels(true),
        C::AxisTitle(false, some("Month")),
        C::AxisTitle(true, some("Tons")),
        C::Format(some("0.0")),
        C::Format(some("[$-2000401]0.0")),
        C::Scale {
            min: None,
            max: Some(200.),
            step: Some(50.),
        },
        C::Grid(false),
        C::AxisShown(true, false),
        C::AxisShown(false, false),
        C::Kind(ChartKind::Line),
        C::Kind(ChartKind::Pie),
    ];
    let mut before = first;
    for change in changes {
        session.change_chart(0, 0, &change).unwrap();
        let after = plot(&session);
        assert!(before.data() != after.data(), "{change:?}");
        if change == C::FromRight(true) {
            let [left, right] = halves(&after);
            assert!(right > 4 * left && left > 100, "{left} {right}");
        }
        before = after;
    }
}
