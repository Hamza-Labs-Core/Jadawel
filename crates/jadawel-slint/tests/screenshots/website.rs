use std::path::Path;

use jadawel_core::{
    model::{
        Alignment, BorderEdge, BorderLineStyle, Borders, Cell, CellStyle, CellValue, Color,
        FillStyle, FontStyle, HorizontalAlign, MergedRange, Sheet, SourceFormat, VerticalAlign,
        Workbook,
    },
    parse_bytes, write_xlsx, EditSession, SecurityLimits,
};
use jadawel_slint::{bind_editor, JadawelEditor};
use slint::{ComponentHandle, LogicalSize};

/// One green family. Only the quarter total stands out from the other columns.
/// Each workbook owns its colors, independent of the app theme.
struct Palette {
    title: &'static str,
    header: &'static str,
    region: &'static str,
    branch: &'static str,
    bands: [&'static str; 2],
    quarter: [&'static str; 2],
    total: &'static str,
}

const DAY: Palette = Palette {
    title: "FFFFFF",
    header: "1F6F5C",
    region: "D3E5DF",
    branch: "E6F0EC",
    bands: ["F8FBFA", "F0F6F4"],
    quarter: ["E3F0EB", "DAEBE5"],
    total: "174F42",
};

const NIGHT: Palette = Palette {
    title: "151D1B",
    header: "1E5D4E",
    region: "20332E",
    branch: "1B2A26",
    bands: ["17211F", "1A2624"],
    quarter: ["1B3029", "1E362F"],
    total: "17443A",
};

fn cell_style(night: bool, fill: &str, size: f32, numeric: bool, bold: bool) -> CellStyle {
    let white = Color::rgb(255, 255, 255);
    let dark = night || fill == DAY.header || fill == DAY.total;
    let edge = BorderEdge {
        style: BorderLineStyle::Medium,
        color: Some(if night { Color::rgb(16, 24, 32) } else { white }),
    };
    CellStyle {
        font: FontStyle {
            family: "Alexandria".into(),
            size_pt: size,
            bold,
            color: Some(if dark { white } else { Color::rgb(16, 32, 48) }),
            ..Default::default()
        },
        fill: FillStyle {
            background: Some(Color::from_hex(fill).unwrap()),
        },
        borders: Borders {
            left: edge,
            right: edge,
            top: edge,
            bottom: edge,
        },
        alignment: Alignment {
            horizontal: if numeric {
                HorizontalAlign::Right
            } else {
                HorizontalAlign::Center
            },
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: if numeric { 3 } else { 0 },
        num_fmt_code: numeric.then(|| "#,##0".into()),
        ..Default::default()
    }
}

fn sales(rtl: bool, width: f32, height: f32, night: bool) -> Workbook {
    let palette = if night { NIGHT } else { DAY };
    let style = |fill: &str, size, numeric, bold| cell_style(night, fill, size, numeric, bold);
    let (file, tab, title, headers, regions, branches, total) = if rtl {
        (
            "مبيعات الفروع.xlsx",
            "الربع الأول",
            "مبيعات الفروع  ·  الربع الأول 2026  ·  بالريال السعودي",
            [
                "الفرع",
                "يناير",
                "فبراير",
                "مارس",
                "إجمالي الربع",
                "المستهدف",
            ],
            ["المنطقة الوسطى", "المنطقة الغربية"],
            [
                "العليا",
                "الملقا",
                "الياسمين",
                "النرجس",
                "العارض",
                "الروضة",
                "الصفا",
                "السلامة",
                "الزهراء",
                "النسيم",
            ],
            "الإجمالي",
        )
    } else {
        (
            "Branch sales.xlsx",
            "Q1 sales",
            "Branch sales  ·  January – March 2026  ·  SAR",
            [
                "Branch", "January", "February", "March", "Q1 sales", "Target",
            ],
            ["Central district", "West district"],
            [
                "Market Square",
                "Palm Court",
                "North Gate",
                "The Gardens",
                "Station Road",
                "Harbour Walk",
                "West End",
                "Lakeside",
                "Old Town",
                "Bay Centre",
            ],
            "Grand total",
        )
    };
    let mut wb = Workbook::new(file, SourceFormat::Xlsx);
    let mut sheet = Sheet::new(tab);
    sheet.right_to_left = rtl;
    // Leave room for the row and column headings at 100% zoom.
    let unit = (width - 75.5) / 6.25;
    for col in 0..6 {
        sheet.columns.entry(col).or_default().width_px =
            Some(if col == 0 { unit * 1.25 } else { unit });
    }
    // Short windows give the spare height to the data rows, so Arabic
    // letters keep the dots below the line.
    let (heading, region) = if height < 640. {
        (50., 30.)
    } else {
        (76., 42.)
    };
    let body = ((height - 24. - heading - 2. * region) / 12.).floor();
    for row in 0..15 {
        sheet.rows.entry(row).or_default().height_px = Some(match row {
            0 => heading,
            2 | 8 => region,
            _ => body,
        });
    }
    for (row, label) in [(0, title), (2, regions[0]), (8, regions[1])] {
        let mut c = super::cell(label);
        c.style_id = wb.add_style(if row == 0 {
            style(palette.title, 19., false, true)
        } else {
            style(palette.region, 13., false, true)
        });
        sheet.merged_cells.push(MergedRange {
            start_row: row,
            end_row: row,
            start_col: 0,
            end_col: 5,
        });
        sheet.set_cell(row, 0, c);
    }
    for (col, label) in headers.iter().enumerate() {
        let mut c = super::cell(label);
        c.style_id = wb.add_style(style(palette.header, 14., false, true));
        sheet.set_cell(1, col as u32, c);
    }
    let sales = [
        [48500, 51600, 54200, 150000],
        [38600, 41300, 42700, 125000],
        [32400, 33600, 38100, 105000],
        [29500, 31600, 34200, 90000],
        [37200, 39000, 41800, 120000],
        [46200, 48500, 51800, 145000],
        [31200, 34700, 36100, 100000],
        [39400, 40700, 43900, 120000],
        [28700, 31200, 32500, 95000],
        [35800, 37600, 39200, 110000],
    ];
    let mut sums = [0; 5];
    for (i, [jan, feb, mar, target]) in sales.into_iter().enumerate() {
        let row = 3 + i as u32 + u32::from(i >= 5);
        let mut label = super::cell(branches[i]);
        label.style_id = wb.add_style(style(palette.branch, 13., false, true));
        sheet.set_cell(row, 0, label);
        let band = i % 5 % 2;
        for (j, value) in [jan, feb, mar, jan + feb + mar, target]
            .into_iter()
            .enumerate()
        {
            sums[j] += value;
            let line = row + 1;
            let fill = if j == 3 {
                palette.quarter
            } else {
                palette.bands
            }[band];
            sheet.set_cell(
                row,
                j as u32 + 1,
                Cell {
                    value: CellValue::Number(f64::from(value)),
                    formula: (j == 3).then(|| format!("SUM(B{line}:D{line})").into()),
                    style_id: wb.add_style(style(fill, 14., true, j == 3)),
                    ..Default::default()
                },
            );
        }
    }
    let mut label = super::cell(total);
    label.style_id = wb.add_style(style(palette.total, 14., false, true));
    sheet.set_cell(14, 0, label);
    for (j, sum) in sums.into_iter().enumerate() {
        let col = char::from(b'B' + j as u8);
        sheet.set_cell(
            14,
            j as u32 + 1,
            Cell {
                value: CellValue::Number(f64::from(sum)),
                formula: Some(format!("SUM({col}4:{col}14)").into()),
                style_id: wb.add_style(style(palette.total, 14., true, true)),
                ..Default::default()
            },
        );
    }
    wb.sheets.push(sheet);
    wb
}

pub(super) fn capture(folder: &Path) {
    for (lang, rtl) in [("ar", true), ("en", false)] {
        for (theme, dark) in [("dark", true), ("light", false)] {
            for (key, width, height, scale_factor) in [
                ("editor", super::WIDTH, super::HEIGHT, 1.),
                ("retina", super::WIDTH, super::HEIGHT, 2.),
                ("compact", 1024., 700., 2.),
            ] {
                let editor = JadawelEditor::new().unwrap();
                editor
                    .window()
                    .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                        scale_factor,
                    });
                // The test adapter stores its size at 1x. Supply the physical
                // buffer and the logical resize separately on high-DPI screens.
                let size = LogicalSize::new(width, height);
                editor.window().set_size(size.to_physical(scale_factor));
                editor
                    .window()
                    .dispatch_event(slint::platform::WindowEvent::Resized { size });
                editor.set_rail_open(false);
                editor.set_inspector_open(false);
                editor.set_ui_rtl(rtl);
                editor.show().unwrap();
                let book = sales(rtl, editor.get_grid_width(), editor.get_grid_height(), dark);
                let bytes = write_xlsx(&book).unwrap();
                let source = folder.join(if key != "compact" {
                    format!("sales-{lang}-{theme}.xlsx")
                } else {
                    format!("compact-{lang}-{theme}.xlsx")
                });
                std::fs::write(&source, &bytes).unwrap();
                let reopened =
                    parse_bytes(&bytes, Some(&book.title), &SecurityLimits::default()).unwrap();
                bind_editor(&editor, EditSession::from_workbook(reopened), Some(source)).unwrap();
                editor.set_ui_rtl(rtl);
                editor.invoke_focus_grid();
                assert!(editor.invoke_navigate(14, 0, false));
                assert!(editor.invoke_navigate(0, 4, false));

                editor.set_dark_theme(dark);
                let shot = super::save(&editor, &folder.join(format!("{key}-{lang}-{theme}.png")));
                assert_eq!(
                    (shot.width(), shot.height()),
                    (
                        (width * scale_factor) as u32,
                        (height * scale_factor) as u32
                    )
                );
                if key == "retina" {
                    // Keep the title and formula bars above the first district.
                    let top = tiny_skia::IntRect::from_xywh(0, 0, shot.width(), 1088).unwrap();
                    shot.clone_rect(top)
                        .unwrap()
                        .save_png(folder.join(format!("detail-{lang}-{theme}.png")))
                        .unwrap();
                }
                editor.hide().unwrap();
            }
        }
    }
}
