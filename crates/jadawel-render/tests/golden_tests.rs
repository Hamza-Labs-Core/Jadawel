#![cfg(all(feature = "bundled-fonts", not(target_arch = "wasm32")))]

use std::path::PathBuf;
use std::sync::Arc;

use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::layout::{SelectionRange, Viewport};
use jadawel_core::model::{
    Alignment, BorderEdge, BorderLineStyle, Borders, Cell, CellStyle, CellValue, ChartKind,
    ChartModel, ChartSeries, Color, ColumnSpec, DrawingAnchor, FillStyle, FontStyle, FreezePanes,
    HorizontalAlign, Hyperlink, ImagePlaceholder, MergedRange, RowSpec, Sheet, SourceFormat,
    VerticalAlign, Workbook,
};
use jadawel_render::{RenderTheme, Renderer};

fn thin_border(c: Color) -> Borders {
    let e = BorderEdge {
        style: BorderLineStyle::Thin,
        color: Some(c),
    };
    Borders {
        left: e,
        right: e,
        top: e,
        bottom: e,
        ..Default::default()
    }
}

pub fn build_arabic_rtl_workbook() -> Workbook {
    let mut wb = Workbook::new("تقرير المبيعات 1447.xlsx", SourceFormat::Xlsx);

    // Style 1: Title banner
    let s_banner = wb.add_style(CellStyle {
        font: FontStyle {
            family: "Noto Naskh Arabic".into(),
            size_pt: 14.0,
            bold: true,
            color: Some(Color::rgb(255, 255, 255)),
            ..Default::default()
        },
        fill: FillStyle {
            background: Some(Color::rgb(42, 0, 224)),
            ..FillStyle::default()
        },
        borders: thin_border(Color::rgb(34, 18, 122)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            reading_order: 2,
            ..Default::default()
        },
        num_fmt_id: 0,
        num_fmt_code: None,
        ..Default::default()
    });

    // Style 2: Column headers
    let s_hdr = wb.add_style(CellStyle {
        font: FontStyle {
            family: "Noto Naskh Arabic".into(),
            size_pt: 11.0,
            bold: true,
            color: Some(Color::rgb(34, 18, 122)),
            ..Default::default()
        },
        fill: FillStyle {
            background: Some(Color::rgb(221, 212, 255)),
            ..FillStyle::default()
        },
        borders: thin_border(Color::rgb(160, 150, 196)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            reading_order: 2,
            ..Default::default()
        },
        num_fmt_id: 0,
        num_fmt_code: None,
        ..Default::default()
    });

    // Style 3: Currency SAR
    let s_sar = wb.add_style(CellStyle {
        font: FontStyle::default(),
        fill: FillStyle::default(),
        borders: thin_border(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 164,
        num_fmt_code: Some("#,##0.00 \"ر.س\"".into()),
        ..Default::default()
    });

    // Style 4: Hijri Date
    let s_hijri = wb.add_style(CellStyle {
        font: FontStyle::default(),
        fill: FillStyle::default(),
        borders: thin_border(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            reading_order: 2,
            ..Default::default()
        },
        num_fmt_id: 165,
        num_fmt_code: Some("[$-170401]d mmmm yyyy".into()),
        ..Default::default()
    });

    // Style 5: Total row
    let s_total = wb.add_style(CellStyle {
        font: FontStyle {
            bold: true,
            color: Some(Color::rgb(10, 9, 13)),
            ..Default::default()
        },
        fill: FillStyle {
            background: Some(Color::rgb(238, 236, 242)),
            ..FillStyle::default()
        },
        borders: Borders {
            top: BorderEdge {
                style: BorderLineStyle::Medium,
                color: Some(Color::rgb(42, 0, 224)),
            },
            bottom: BorderEdge {
                style: BorderLineStyle::Double,
                color: Some(Color::rgb(42, 0, 224)),
            },
            left: BorderEdge {
                style: BorderLineStyle::Thin,
                color: Some(Color::rgb(188, 182, 200)),
            },
            right: BorderEdge {
                style: BorderLineStyle::Thin,
                color: Some(Color::rgb(188, 182, 200)),
            },
            ..Default::default()
        },
        alignment: Alignment {
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 164,
        num_fmt_code: Some("#,##0.00 \"ر.س\"".into()),
        ..Default::default()
    });

    // Style 6: Text cell
    let s_text = wb.add_style(CellStyle {
        borders: thin_border(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            vertical: VerticalAlign::Center,
            reading_order: 2,
            ..Default::default()
        },
        ..Default::default()
    });

    // Style 7: Percent
    let s_pct = wb.add_style(CellStyle {
        borders: thin_border(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 10,
        num_fmt_code: Some("0.0%".into()),
        ..Default::default()
    });

    let mut sheet = Sheet::new("تقرير المبيعات");
    sheet.right_to_left = true;
    sheet.freeze_panes = FreezePanes {
        frozen_rows: 2,
        frozen_cols: 1,
    };
    sheet.columns.insert(
        0,
        ColumnSpec {
            width_px: Some(150.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    sheet.columns.insert(
        1,
        ColumnSpec {
            width_px: Some(135.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    sheet.columns.insert(
        2,
        ColumnSpec {
            width_px: Some(135.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    sheet.columns.insert(
        3,
        ColumnSpec {
            width_px: Some(140.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    sheet.columns.insert(
        4,
        ColumnSpec {
            width_px: Some(105.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );

    sheet.rows.insert(
        0,
        RowSpec {
            height_px: Some(36.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    sheet.rows.insert(
        1,
        RowSpec {
            height_px: Some(28.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    for r in 2..=7 {
        sheet.rows.insert(
            r,
            RowSpec {
                height_px: Some(26.0),
                hidden: false,
                default_style_id: None,
                ..Default::default()
            },
        );
    }

    sheet.merged_cells.push(MergedRange {
        start_row: 0,
        start_col: 0,
        end_row: 0,
        end_col: 4,
    });
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text("ملخص مبيعات الفروع — رمضان ١٤٤٧ هـ".into()),
            style_id: s_banner,
            ..Default::default()
        },
    );

    let headers = [
        "الفرع",
        "التاريخ الهجري",
        "المبيعات",
        "المصروفات",
        "هامش الربح",
    ];
    for (c, h) in headers.iter().enumerate() {
        sheet.set_cell(
            1,
            c as u32,
            Cell {
                value: CellValue::Text((*h).into()),
                style_id: s_hdr,
                ..Default::default()
            },
        );
    }

    let rows_data = [
        ("فرع الرياض", "HIJRI.DATE(1447, 9, 1)", 148_500.0, 62_300.0),
        ("فرع جدة", "HIJRI.DATE(1447, 9, 5)", 119_200.0, 51_800.0),
        ("فرع الدمام", "HIJRI.DATE(1447, 9, 10)", 94_750.0, 40_100.0),
        (
            "فرع مكة المكرمة",
            "HIJRI.DATE(1447, 9, 15)",
            132_400.0,
            54_900.0,
        ),
    ];

    for (idx, (branch, hdate, sales, cost)) in rows_data.iter().enumerate() {
        let r = (idx + 2) as u32;
        sheet.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text((*branch).into()),
                style_id: s_text,
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            1,
            Cell {
                formula: Some((*hdate).into()),
                style_id: s_hijri,
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            2,
            Cell {
                value: CellValue::Number(*sales),
                style_id: s_sar,
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            3,
            Cell {
                value: CellValue::Number(*cost),
                style_id: s_sar,
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            4,
            Cell {
                formula: Some(format!("(C{}-D{})/C{}", r + 1, r + 1, r + 1).into()),
                style_id: s_pct,
                ..Default::default()
            },
        );
    }

    // Total row (row index 6 = Excel row 7)
    sheet.set_cell(
        6,
        0,
        Cell {
            value: CellValue::Text("الإجمالي".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    sheet.set_cell(
        6,
        1,
        Cell {
            formula: Some("HIJRI.TEXT(B3, \"ar\")".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    sheet.set_cell(
        6,
        2,
        Cell {
            formula: Some("SUM(C3:C6)".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    sheet.set_cell(
        6,
        3,
        Cell {
            formula: Some("SUM(D3:D6)".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    sheet.set_cell(
        6,
        4,
        Cell {
            formula: Some("(C7-D7)/C7".into()),
            style_id: s_pct,
            ..Default::default()
        },
    );

    sheet.set_cell(
        7,
        0,
        Cell {
            value: CellValue::Text("بوابة التقارير المالية".into()),
            hyperlink: Some(Arc::new(Hyperlink {
                target: "https://example.test/reports".into(),
                display: Some("بوابة التقارير المالية".into()),
                tooltip: None,
                is_external: true,
            })),
            ..Default::default()
        },
    );

    sheet.charts.push(ChartModel {
        title: Some("مبيعات الفروع (ر.س)".into()),
        kind: ChartKind::Column,
        series: vec![ChartSeries {
            name: Some("المبيعات".into()),
            categories_formula: Some("A3:A6".into()),
            values_formula: Some("C3:C6".into()),
            cached_categories: vec!["الرياض".into(), "جدة".into(), "الدمام".into(), "مكة".into()],
            cached_values: vec![148_500.0, 119_200.0, 94_750.0, 132_400.0],
            ..Default::default()
        }],
        show_legend: true,
        look: Default::default(),
        anchor: DrawingAnchor {
            from_row: 8,
            from_col: 0,
            to_row: 15,
            to_col: 3,
            ..Default::default()
        },
    });

    sheet.images.push(ImagePlaceholder {
        name: "شعار الشركة".into(),
        description: Some("PNG".into()),
        target_part: Some("xl/media/logo.png".into()),
        anchor: DrawingAnchor {
            from_row: 8,
            from_col: 3,
            to_row: 13,
            to_col: 5,
            ..Default::default()
        },
        ..Default::default()
    });

    wb.sheets.push(sheet);
    recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
    wb
}

pub fn build_english_ltr_workbook() -> Workbook {
    let mut wb = Workbook::new("Q1_2026_Summary.xlsx", SourceFormat::Xlsx);

    let s_banner = wb.add_style(CellStyle {
        font: FontStyle {
            family: "Carlito".into(),
            size_pt: 14.0,
            bold: true,
            color: Some(Color::rgb(255, 255, 255)),
            ..Default::default()
        },
        fill: FillStyle {
            background: Some(Color::rgb(42, 0, 224)),
            ..FillStyle::default()
        },
        borders: thin_border(Color::rgb(34, 18, 122)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 0,
        num_fmt_code: None,
        ..Default::default()
    });

    let s_hdr = wb.add_style(CellStyle {
        font: FontStyle {
            bold: true,
            color: Some(Color::rgb(34, 18, 122)),
            ..Default::default()
        },
        fill: FillStyle {
            background: Some(Color::rgb(221, 212, 255)),
            ..FillStyle::default()
        },
        borders: thin_border(Color::rgb(160, 150, 196)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 0,
        num_fmt_code: None,
        ..Default::default()
    });

    let s_usd = wb.add_style(CellStyle {
        borders: thin_border(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 8,
        num_fmt_code: Some("$#,##0.00;[Red]($#,##0.00)".into()),
        ..Default::default()
    });

    let s_pct = wb.add_style(CellStyle {
        borders: thin_border(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 10,
        num_fmt_code: Some("0.0%".into()),
        ..Default::default()
    });

    let s_date = wb.add_style(CellStyle {
        borders: thin_border(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 14,
        num_fmt_code: Some("yyyy-mm-dd".into()),
        ..Default::default()
    });

    let s_total = wb.add_style(CellStyle {
        font: FontStyle {
            bold: true,
            ..Default::default()
        },
        fill: FillStyle {
            background: Some(Color::rgb(238, 236, 242)),
            ..FillStyle::default()
        },
        borders: Borders {
            top: BorderEdge {
                style: BorderLineStyle::Medium,
                color: Some(Color::rgb(42, 0, 224)),
            },
            bottom: BorderEdge {
                style: BorderLineStyle::Double,
                color: Some(Color::rgb(42, 0, 224)),
            },
            left: BorderEdge {
                style: BorderLineStyle::Thin,
                color: Some(Color::rgb(188, 182, 200)),
            },
            right: BorderEdge {
                style: BorderLineStyle::Thin,
                color: Some(Color::rgb(188, 182, 200)),
            },
            ..Default::default()
        },
        alignment: Alignment {
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 8,
        num_fmt_code: Some("$#,##0.00;[Red]($#,##0.00)".into()),
        ..Default::default()
    });

    let s_text = wb.add_style(CellStyle {
        borders: thin_border(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        ..Default::default()
    });

    let mut sheet = Sheet::new("Q1 Financial Summary");
    sheet.freeze_panes = FreezePanes {
        frozen_rows: 2,
        frozen_cols: 1,
    };
    sheet.columns.insert(
        0,
        ColumnSpec {
            width_px: Some(150.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    sheet.columns.insert(
        1,
        ColumnSpec {
            width_px: Some(110.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    sheet.columns.insert(
        2,
        ColumnSpec {
            width_px: Some(125.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    sheet.columns.insert(
        3,
        ColumnSpec {
            width_px: Some(125.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    sheet.columns.insert(
        4,
        ColumnSpec {
            width_px: Some(125.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    sheet.columns.insert(
        5,
        ColumnSpec {
            width_px: Some(95.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );

    sheet.rows.insert(
        0,
        RowSpec {
            height_px: Some(36.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    sheet.rows.insert(
        1,
        RowSpec {
            height_px: Some(28.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    for r in 2..=6 {
        sheet.rows.insert(
            r,
            RowSpec {
                height_px: Some(26.0),
                hidden: false,
                default_style_id: None,
                ..Default::default()
            },
        );
    }

    sheet.merged_cells.push(MergedRange {
        start_row: 0,
        start_col: 0,
        end_row: 0,
        end_col: 5,
    });
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text("Q1 2026 Regional Revenue & Margin Summary".into()),
            style_id: s_banner,
            ..Default::default()
        },
    );

    let headers = [
        "Region",
        "Close Date",
        "Revenue",
        "Expenses",
        "Net Income",
        "Margin",
    ];
    for (c, h) in headers.iter().enumerate() {
        sheet.set_cell(
            1,
            c as u32,
            Cell {
                value: CellValue::Text((*h).into()),
                style_id: s_hdr,
                ..Default::default()
            },
        );
    }

    let data = [
        ("North America", "DATE(2026, 1, 31)", 245_000.0, 142_000.0),
        ("MENA", "DATE(2026, 2, 28)", 198_500.0, 89_200.0),
        ("Europe", "DATE(2026, 3, 15)", 164_200.0, 118_400.0),
        ("APAC Pilot", "DATE(2026, 3, 31)", 52_000.0, 64_500.0),
    ];

    for (idx, (region, date_f, rev, exp)) in data.iter().enumerate() {
        let r = (idx + 2) as u32;
        sheet.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text((*region).into()),
                style_id: s_text,
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            1,
            Cell {
                formula: Some((*date_f).into()),
                style_id: s_date,
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            2,
            Cell {
                value: CellValue::Number(*rev),
                style_id: s_usd,
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            3,
            Cell {
                value: CellValue::Number(*exp),
                style_id: s_usd,
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            4,
            Cell {
                formula: Some(format!("C{}-D{}", r + 1, r + 1).into()),
                style_id: s_usd,
                ..Default::default()
            },
        );
        sheet.set_cell(
            r,
            5,
            Cell {
                formula: Some(format!("E{}/C{}", r + 1, r + 1).into()),
                style_id: s_pct,
                ..Default::default()
            },
        );
    }

    sheet.set_cell(
        6,
        0,
        Cell {
            value: CellValue::Text("Total".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    sheet.set_cell(
        6,
        1,
        Cell {
            value: CellValue::Text("Q1 2026".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    sheet.set_cell(
        6,
        2,
        Cell {
            formula: Some("SUM(C3:C6)".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    sheet.set_cell(
        6,
        3,
        Cell {
            formula: Some("SUM(D3:D6)".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    sheet.set_cell(
        6,
        4,
        Cell {
            formula: Some("SUM(E3:E6)".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    sheet.set_cell(
        6,
        5,
        Cell {
            formula: Some("E7/C7".into()),
            style_id: s_pct,
            ..Default::default()
        },
    );

    sheet.charts.push(ChartModel {
        title: Some("Revenue by Region (USD)".into()),
        kind: ChartKind::Column,
        series: vec![ChartSeries {
            name: Some("Revenue".into()),
            categories_formula: Some("A3:A6".into()),
            values_formula: Some("C3:C6".into()),
            cached_categories: vec!["NA".into(), "MENA".into(), "EU".into(), "APAC".into()],
            cached_values: vec![245_000.0, 198_500.0, 164_200.0, 52_000.0],
            ..Default::default()
        }],
        show_legend: true,
        look: Default::default(),
        anchor: DrawingAnchor {
            from_row: 8,
            from_col: 0,
            to_row: 15,
            to_col: 4,
            ..Default::default()
        },
    });

    wb.sheets.push(sheet);
    recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
    wb
}

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

/// The name of the picture when it is another one than before.
fn check_or_update_golden<'a>(name: &'a str, png: &[u8]) -> Option<&'a str> {
    let path = golden_dir().join(name);
    // CI keeps the new picture beside the failure.
    if let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(PathBuf::from(dir).join(format!("golden-{name}")), png).unwrap();
    }
    let update = std::env::var("JADAWEL_UPDATE_GOLDEN")
        .map(|v| {
            let t = v.trim();
            t == "1" || t.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false);
    if update {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, png).unwrap();
        None
    } else {
        assert!(
            path.exists(),
            "missing golden PNG {} (run with JADAWEL_UPDATE_GOLDEN=1 to create)",
            path.display()
        );
        (std::fs::read(&path).unwrap() != png).then_some(name)
    }
}

#[test]
fn golden_arabic_rtl_and_english_ltr_and_dark_theme() {
    let renderer = Renderer::new();

    // 1. Arabic RTL Light
    let wb_ar = build_arabic_rtl_workbook();
    let vp_ar = Viewport {
        width: 820.0,
        height: 440.0,
        selection: Some(SelectionRange::single(6, 2)),
        ..Default::default()
    };
    let png_ar = renderer
        .render_sheet_png(&wb_ar, 0, &vp_ar, &RenderTheme::light(), 1.0)
        .unwrap();
    assert!(png_ar.starts_with(b"\x89PNG\r\n\x1a\n"));
    let ar = check_or_update_golden("arabic_rtl_light.png", &png_ar);

    // 2. English LTR Light
    let wb_en = build_english_ltr_workbook();
    let vp_en = Viewport {
        width: 820.0,
        height: 440.0,
        selection: Some(SelectionRange::single(6, 4)),
        ..Default::default()
    };
    let png_en = renderer
        .render_sheet_png(&wb_en, 0, &vp_en, &RenderTheme::light(), 1.0)
        .unwrap();
    assert!(png_en.starts_with(b"\x89PNG\r\n\x1a\n"));
    let en = check_or_update_golden("english_ltr_light.png", &png_en);

    // 3. Arabic RTL Dark
    let png_dark = renderer
        .render_sheet_png(&wb_ar, 0, &vp_ar, &RenderTheme::dark(), 1.0)
        .unwrap();
    assert!(png_dark.starts_with(b"\x89PNG\r\n\x1a\n"));
    let dark = check_or_update_golden("arabic_rtl_dark.png", &png_dark);
    let changed: Vec<&str> = [ar, en, dark].into_iter().flatten().collect();
    assert!(
        changed.is_empty(),
        "golden PNG mismatch for {changed:?} (run with JADAWEL_UPDATE_GOLDEN=1 to refresh)"
    );

    // Also emit docs screenshots when JADAWEL_UPDATE_GOLDEN=1 is set!
    if std::env::var("JADAWEL_UPDATE_GOLDEN").is_ok() {
        let docs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs");
        std::fs::create_dir_all(&docs).unwrap();
        let png_ar_hi = renderer
            .render_sheet_png(&wb_ar, 0, &vp_ar, &RenderTheme::light(), 1.5)
            .unwrap();
        let png_en_hi = renderer
            .render_sheet_png(&wb_en, 0, &vp_en, &RenderTheme::light(), 1.5)
            .unwrap();
        std::fs::write(docs.join("arabic_rtl_sheet.png"), png_ar_hi).unwrap();
        std::fs::write(docs.join("english_sheet.png"), png_en_hi).unwrap();
    }
}
