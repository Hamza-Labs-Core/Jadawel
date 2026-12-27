// SPDX-License-Identifier: MPL-2.0
//! Comprehensive tests for worksheet tables, built-in and custom table styles,
//! effective cell style resolution, table editing/undo/redo, structured references,
//! RTL tables, sheet-edge tables, damaged XML, security limits, and ODS database ranges.

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use std::sync::Arc;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use jadawel_core::edit::{
    EditSession, FillDirection, StylePatch, MERGE_IN_TABLE_MESSAGE, TABLE_MERGE_MESSAGE,
    TABLE_OVERLAP_MESSAGE,
};
use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::layout::{DisplayCommand, GridLayout, Viewport};
use jadawel_core::model::{
    BorderEdge, BorderLineStyle, Cell, CellValue, Color, MergedRange, Sheet, SourceFormat,
    Workbook, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use jadawel_core::table::{
    effective_cell_style, ods_table_loss_warning, resolve_builtin_excel_table_style,
    wcag_contrast_ratio, DxfStyle, TableAutoFilter, TableBorders, TableCreateOptions,
    TableOptionsPatch, TableStyleDef, TableStyleElement, TableStyleElementType,
};
use jadawel_core::write::write_xlsx;
use jadawel_core::{parse_bytes, JadawelError, MetricTextMeasurer, SecurityLimits};

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }
    cursor.into_inner()
}

fn read_zip_parts(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut map = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        if entry.is_dir() {
            continue;
        }
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).unwrap();
        let name = entry.name().unwrap().into_owned();
        map.insert(name, buf);
    }
    map
}

#[test]
fn builtin_excel_styles_resolve_against_theme_and_meet_wcag_contrast() {
    let default_theme = jadawel_core::model::default_theme_colors();
    let custom_theme = vec![
        Color::rgb(255, 255, 255), // lt1
        Color::rgb(18, 18, 22),    // dk1
        Color::rgb(240, 240, 245), // lt2
        Color::rgb(50, 60, 75),    // dk2
        Color::rgb(255, 230, 0),   // accent1: very bright yellow!
        Color::rgb(16, 120, 80),   // accent2: deep green
        Color::rgb(210, 40, 90),   // accent3: vivid crimson
        Color::rgb(130, 220, 255), // accent4: pastel cyan
        Color::rgb(90, 40, 180),   // accent5: purple
        Color::rgb(240, 140, 30),  // accent6: orange
        Color::rgb(0, 102, 204),   // hlink
        Color::rgb(128, 0, 128),   // folHlink
    ];

    let all_names: Vec<String> = (1..=21)
        .map(|i| format!("TableStyleLight{i}"))
        .chain((1..=28).map(|i| format!("TableStyleMedium{i}")))
        .chain((1..=11).map(|i| format!("TableStyleDark{i}")))
        .collect();
    assert_eq!(all_names.len(), 60);

    for theme in [&default_theme, &custom_theme] {
        for name in &all_names {
            let def = resolve_builtin_excel_table_style(name, theme)
                .unwrap_or_else(|| panic!("expected built-in style {name} to resolve"));
            for el in &def.elements {
                if let (Some(bg), Some(fg)) = (el.style.fill_color, el.style.text_color) {
                    let ratio = wcag_contrast_ratio(fg, bg);
                    assert!(
                        ratio >= 4.5,
                        "style {name} element {:?} failed WCAG AA contrast: {ratio:.2} (fg={fg:?}, bg={bg:?})",
                        el.element_type
                    );
                }
            }
        }
    }

    // Changing workbook theme accent1 changes TableStyleMedium2 header fill!
    let def_a = resolve_builtin_excel_table_style("TableStyleMedium2", &default_theme).unwrap();
    let def_b = resolve_builtin_excel_table_style("TableStyleMedium2", &custom_theme).unwrap();
    assert_ne!(
        def_a
            .element(TableStyleElementType::HeaderRow)
            .unwrap()
            .style
            .fill_color,
        def_b
            .element(TableStyleElementType::HeaderRow)
            .unwrap()
            .style
            .fill_color
    );
    // Bright yellow accent1 picks dark text (not white) to preserve >= 4.5:1 contrast.
    let hdr_b = &def_b
        .element(TableStyleElementType::HeaderRow)
        .unwrap()
        .style;
    assert!(wcag_contrast_ratio(hdr_b.text_color.unwrap(), hdr_b.fill_color.unwrap()) >= 4.5);

    assert!(resolve_builtin_excel_table_style("TableStyleLight0", &default_theme).is_none());
    assert!(resolve_builtin_excel_table_style("TableStyleLight22", &default_theme).is_none());
    assert!(resolve_builtin_excel_table_style("TableStyleMedium29", &default_theme).is_none());
    assert!(resolve_builtin_excel_table_style("TableStyleDark12", &default_theme).is_none());
}

#[test]
fn effective_cell_style_layers_table_style_and_direct_formatting_wins() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "Item").unwrap();
    s.set_cell_input(0, 0, 1, "Qty").unwrap();
    s.set_cell_input(0, 0, 2, "Total").unwrap();
    s.set_cell_input(0, 1, 0, "Apples").unwrap();
    s.set_cell_input(0, 1, 1, "5").unwrap();
    // Leave (1, 2) empty to verify empty cells inside a table still receive table styling.
    s.set_cell_input(0, 2, 0, "Oranges").unwrap();
    s.set_cell_input(0, 2, 1, "3").unwrap();
    s.set_cell_input(0, 3, 0, "Total").unwrap();
    s.set_cell_input(0, 3, 2, "8").unwrap();

    s.create_table(
        0,
        0,
        0,
        3,
        2,
        TableCreateOptions {
            name: Some("Sales".into()),
            header_row: true,
            total_row: true,
            banded_rows: true,
            banded_columns: false,
            first_column: true,
            last_column: true,
            style_id: Some("TableStyleMedium2".into()),
        },
    )
    .unwrap();

    // Direct fill + text color on header cell (0, 1).
    let custom_bg = Color::rgb(200, 30, 30);
    let custom_fg = Color::rgb(255, 255, 0);
    s.set_range_style(
        0,
        0,
        1,
        0,
        1,
        &StylePatch {
            fill_color: Some(Some(custom_bg)),
            text_color: Some(Some(custom_fg)),
            ..Default::default()
        },
    )
    .unwrap();

    // Direct number format ONLY on striped data cell (1, 1): must keep table stripe fill!
    s.set_range_style(
        0,
        1,
        1,
        1,
        1,
        &StylePatch {
            num_fmt_code: Some(Some(Arc::from("#,##0.00"))),
            ..Default::default()
        },
    )
    .unwrap();

    let wb = s.workbook();
    let sheet = &wb.sheets[0];

    // Header cell (0, 0): table style blue fill + bold.
    let h0 = effective_cell_style(wb, sheet, 0, 0);
    assert!(h0.font.bold);
    assert_eq!(h0.fill.background, Some(wb.theme_colors[4]));

    // Header cell (0, 1): direct cell formatting wins over table header fill/text!
    let h1 = effective_cell_style(wb, sheet, 0, 1);
    assert_eq!(h1.fill.background, Some(custom_bg));
    assert_eq!(h1.font.color, Some(custom_fg));

    // Row 1 is first data row -> striped; empty cell (1, 2) gets stripe fill AND last_column bold!
    let d1_empty = effective_cell_style(wb, sheet, 1, 2);
    assert!(d1_empty.fill.background.is_some());
    assert!(d1_empty.font.bold);

    // Row 1 col 1 has direct num_fmt only -> keeps table stripe fill + gets direct num_fmt!
    let d1_num = effective_cell_style(wb, sheet, 1, 1);
    assert_eq!(d1_num.fill.background, d1_empty.fill.background);
    assert_eq!(d1_num.num_fmt_code.as_deref(), Some("#,##0.00"));
    assert!(!d1_num.font.bold);

    // Row 2 is second data row -> unstriped in Medium2; col 0 gets first_column bold.
    let d2_first = effective_cell_style(wb, sheet, 2, 0);
    assert_eq!(d2_first.fill.background, None);
    assert!(d2_first.font.bold);

    // Row 3 is total row -> bold + double bottom border.
    let tot = effective_cell_style(wb, sheet, 3, 2);
    assert!(tot.font.bold);
    assert_eq!(tot.borders.bottom.style, BorderLineStyle::Double);
}

#[test]
fn rtl_table_places_first_column_on_right_and_renders_display_list() {
    let mut wb = Workbook::new("rtl-table", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("المبيعات");
    sheet.right_to_left = true;

    let first_col_bg = Color::rgb(220, 235, 255);
    let last_col_bg = Color::rgb(255, 230, 210);
    let hdr_bg = Color::rgb(20, 60, 120);
    wb.custom_table_styles.push(TableStyleDef {
        name: "RtlCustom".into(),
        pivot: false,
        table: true,
        elements: vec![
            TableStyleElement {
                element_type: TableStyleElementType::HeaderRow,
                size: 1,
                style: DxfStyle {
                    bold: Some(true),
                    fill_color: Some(hdr_bg),
                    text_color: Some(Color::rgb(255, 255, 255)),
                    ..Default::default()
                },
                dxf_id: None,
            },
            TableStyleElement {
                element_type: TableStyleElementType::FirstColumn,
                size: 1,
                style: DxfStyle {
                    bold: Some(true),
                    fill_color: Some(first_col_bg),
                    borders: TableBorders {
                        left: Some(BorderEdge {
                            style: BorderLineStyle::Medium,
                            color: Some(Color::rgb(20, 60, 120)),
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                dxf_id: None,
            },
            TableStyleElement {
                element_type: TableStyleElementType::LastColumn,
                size: 1,
                style: DxfStyle {
                    fill_color: Some(last_col_bg),
                    ..Default::default()
                },
                dxf_id: None,
            },
        ],
    });
    wb.sheets.push(sheet);

    let mut s = EditSession::from_workbook(wb);
    s.set_cell_input(0, 0, 0, "المنتج").unwrap();
    s.set_cell_input(0, 0, 1, "الكمية").unwrap();
    s.set_cell_input(0, 0, 2, "الإجمالي").unwrap();
    s.set_cell_input(0, 1, 0, "قهوة").unwrap();
    s.set_cell_input(0, 1, 1, "4").unwrap();
    s.set_cell_input(0, 1, 2, "120").unwrap();
    s.create_table(
        0,
        0,
        0,
        1,
        2,
        TableCreateOptions {
            name: Some("جدول_المبيعات".into()),
            first_column: true,
            last_column: true,
            style_id: Some("RtlCustom".into()),
            ..Default::default()
        },
    )
    .unwrap();

    let wb = s.workbook();
    let sheet = &wb.sheets[0];
    let layout = GridLayout::for_sheet(sheet);
    let vp = Viewport {
        width: 800.0,
        height: 400.0,
        ..Default::default()
    };
    let dl = layout.build_display_list(wb, sheet, &vp, &MetricTextMeasurer);
    assert!(dl.right_to_left);

    let first_fill_x = dl
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            DisplayCommand::FillRect { rect, color } if *color == first_col_bg => Some(rect.x),
            _ => None,
        })
        .expect("first column fill drawn");
    let last_fill_x = dl
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            DisplayCommand::FillRect { rect, color } if *color == last_col_bg => Some(rect.x),
            _ => None,
        })
        .expect("last column fill drawn");
    // In an RTL sheet, the first column is drawn to the RIGHT of the last column!
    assert!(
        first_fill_x > last_fill_x,
        "expected first column (x={first_fill_x}) right of last column (x={last_fill_x}) in RTL"
    );
}

#[test]
fn table_edits_extend_rename_shift_refuse_conflicts_and_undo_redo() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 1, 1, "Item").unwrap();
    s.set_cell_input(0, 1, 2, "Item").unwrap(); // duplicate header -> auto-deduped to Item2
    s.set_cell_input(0, 1, 3, "").unwrap(); // blank header -> Column1
    s.set_cell_input(0, 2, 1, "A").unwrap();
    s.set_cell_input(0, 2, 2, "10").unwrap();
    s.set_cell_input(0, 2, 3, "20").unwrap();

    let tid = s
        .create_table(0, 1, 1, 2, 3, TableCreateOptions::default())
        .unwrap();
    let tbl = s.workbook().sheets[0].table_by_id(tid).unwrap();
    assert_eq!(tbl.name, "Table1");
    assert_eq!(tbl.range, MergedRange::clamped(1, 1, 2, 3));
    assert_eq!(
        tbl.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Item", "Item2", "Column1"]
    );
    // Header cells must match table column names.
    assert_eq!(
        s.workbook().sheets[0].get_cell(1, 2).unwrap().value,
        CellValue::text("Item2")
    );
    assert_eq!(
        s.workbook().sheets[0].get_cell(1, 3).unwrap().value,
        CellValue::text("Column1")
    );

    // Overlapping table refused with clear message.
    let err = s
        .create_table(0, 2, 2, 4, 4, TableCreateOptions::default())
        .unwrap_err();
    assert!(err.to_string().contains(TABLE_OVERLAP_MESSAGE), "{err}");

    // Merging inside a table refused with clear message.
    let err = s.merge_cells(0, 1, 1, 1, 2).unwrap_err();
    assert!(err.to_string().contains(MERGE_IN_TABLE_MESSAGE), "{err}");

    // Creating a table over a merged range refused with clear message.
    s.merge_cells(0, 10, 1, 10, 2).unwrap();
    let err = s
        .create_table(0, 9, 1, 11, 2, TableCreateOptions::default())
        .unwrap_err();
    assert!(err.to_string().contains(TABLE_MERGE_MESSAGE), "{err}");

    // Filling a merge into a table is refused.
    s.merge_cells(0, 0, 1, 0, 2).unwrap();
    let err = s
        .fill_range(0, 0, 1, 1, 2, FillDirection::Down)
        .unwrap_err();
    assert!(err.to_string().contains(MERGE_IN_TABLE_MESSAGE), "{err}");
    s.unmerge_cells(0, 0, 1, 0, 2).unwrap();

    // Typing directly under the table extends it and its autofilter.
    s.set_cell_input(0, 3, 1, "B").unwrap();
    let tbl = s.workbook().sheets[0].table_by_id(tid).unwrap();
    assert_eq!(tbl.range, MergedRange::clamped(1, 1, 3, 3));
    assert_eq!(
        tbl.autofilter.as_ref().unwrap().range,
        MergedRange::clamped(1, 1, 3, 3)
    );

    // Undo restores previous range; redo re-extends it.
    assert!(s.undo());
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().range,
        MergedRange::clamped(1, 1, 2, 3)
    );
    assert!(s.redo());
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().range,
        MergedRange::clamped(1, 1, 3, 3)
    );

    // Editing a header cell renames the table column.
    s.set_cell_input(0, 1, 3, "Amount").unwrap();
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().columns[2].name,
        "Amount"
    );
    assert!(s.undo());
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().columns[2].name,
        "Column1"
    );
    assert!(s.redo());
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().columns[2].name,
        "Amount"
    );

    // Insert row above shifts table down; insert row inside expands table.
    s.insert_rows(0, 0, 1).unwrap();
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().range,
        MergedRange::clamped(2, 1, 4, 3)
    );
    s.insert_rows(0, 3, 2).unwrap();
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().range,
        MergedRange::clamped(2, 1, 6, 3)
    );

    // Insert col inside table expands columns & creates unique header cell.
    s.insert_cols(0, 2, 1).unwrap();
    let tbl = s.workbook().sheets[0].table_by_id(tid).unwrap();
    assert_eq!(tbl.range, MergedRange::clamped(2, 1, 6, 4));
    assert_eq!(tbl.columns.len(), 4);
    assert_eq!(tbl.columns[1].name, "Column1");
    assert_eq!(
        s.workbook().sheets[0].get_cell(2, 2).unwrap().value,
        CellValue::text("Column1")
    );

    // Delete that column shrinks columns back to 3.
    s.delete_cols(0, 2, 1).unwrap();
    let tbl = s.workbook().sheets[0].table_by_id(tid).unwrap();
    assert_eq!(tbl.range, MergedRange::clamped(2, 1, 6, 3));
    assert_eq!(tbl.columns.len(), 3);
    assert_eq!(
        tbl.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Item", "Item2", "Amount"]
    );

    // Delete 2 interior rows shrinks table back.
    s.delete_rows(0, 3, 2).unwrap();
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().range,
        MergedRange::clamped(2, 1, 4, 3)
    );

    // Toggle total_row on: expands by 1 row; typing below total_row does NOT extend table.
    s.update_table_options(
        0,
        tid,
        &TableOptionsPatch {
            total_row: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().range,
        MergedRange::clamped(2, 1, 5, 3)
    );
    s.set_cell_input(0, 6, 1, "Outside").unwrap();
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().range,
        MergedRange::clamped(2, 1, 5, 3)
    );

    // Rename table and remove table + undo.
    s.rename_table(0, tid, "QuarterlySales").unwrap();
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().name,
        "QuarterlySales"
    );
    s.remove_table(0, tid).unwrap();
    assert!(s.workbook().sheets[0].tables.is_empty());
    assert!(s.undo());
    assert_eq!(s.workbook().sheets[0].tables.len(), 1);
}

#[test]
fn structured_references_kept_unchanged_across_recalc_edits_and_save() {
    let mut wb = Workbook::new("sref", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Data");
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::text("Q1"),
            ..Default::default()
        },
    );
    sheet.set_cell(
        0,
        1,
        Cell {
            value: CellValue::text("Qty"),
            ..Default::default()
        },
    );
    sheet.set_cell(
        0,
        2,
        Cell {
            value: CellValue::text("Total"),
            ..Default::default()
        },
    );
    sheet.set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(10.0),
            ..Default::default()
        },
    );
    sheet.set_cell(
        1,
        1,
        Cell {
            value: CellValue::Number(3.0),
            ..Default::default()
        },
    );
    // Structured reference formulas with cached values from Excel.
    sheet.set_cell(
        1,
        2,
        Cell {
            value: CellValue::Number(30.0),
            formula: Some(Arc::from("[@Q1]*[@Qty]")),
            ..Default::default()
        },
    );
    sheet.set_cell(
        2,
        2,
        Cell {
            value: CellValue::Number(30.0),
            formula: Some(Arc::from("SUBTOTAL(109,[Total])")),
            ..Default::default()
        },
    );
    sheet.set_cell(
        4,
        0,
        Cell {
            value: CellValue::Number(40.0),
            formula: Some(Arc::from("SUM(Sales[Q1])+A2")),
            ..Default::default()
        },
    );
    wb.sheets.push(sheet);

    let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
    assert_eq!(report.unsupported_cells, 3);
    assert!(report.incomplete());
    // All cached values and structured reference formulas must remain intact!
    assert_eq!(
        wb.sheets[0].get_cell(1, 2).unwrap().value,
        CellValue::Number(30.0)
    );
    assert_eq!(
        wb.sheets[0].get_cell(1, 2).unwrap().formula.as_deref(),
        Some("[@Q1]*[@Qty]")
    );
    assert_eq!(
        wb.sheets[0].get_cell(2, 2).unwrap().value,
        CellValue::Number(30.0)
    );
    assert_eq!(
        wb.sheets[0].get_cell(2, 2).unwrap().formula.as_deref(),
        Some("SUBTOTAL(109,[Total])")
    );
    assert_eq!(
        wb.sheets[0].get_cell(4, 0).unwrap().value,
        CellValue::Number(40.0)
    );
    assert_eq!(
        wb.sheets[0].get_cell(4, 0).unwrap().formula.as_deref(),
        Some("SUM(Sales[Q1])+A2")
    );

    // Row insertion shifts A2 -> A3, but MUST NOT touch [Q1] or [@Q1] inside brackets!
    let mut s = EditSession::from_workbook(wb);
    s.insert_rows(0, 0, 1).unwrap();
    assert_eq!(
        s.workbook().sheets[0]
            .get_cell(2, 2)
            .unwrap()
            .formula
            .as_deref(),
        Some("[@Q1]*[@Qty]")
    );
    assert_eq!(
        s.workbook().sheets[0]
            .get_cell(5, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[Q1])+A3")
    );

    // Round-trip through XLSX keeps structured references verbatim.
    let bytes = write_xlsx(s.workbook()).unwrap();
    let reopened = parse_bytes(&bytes, Some("sref.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(
        reopened.sheets[0]
            .get_cell(2, 2)
            .unwrap()
            .formula
            .as_deref(),
        Some("[@Q1]*[@Qty]")
    );
    assert_eq!(
        reopened.sheets[0]
            .get_cell(3, 2)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUBTOTAL(109,[Total])")
    );
    assert_eq!(
        reopened.sheets[0]
            .get_cell(5, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[Q1])+A3")
    );
}

#[test]
fn xlsx_table_round_trip_is_byte_exact_and_detects_unmodeled_xml() {
    let mut wb = Workbook::new("roundtrip", SourceFormat::Xlsx);
    wb.default_table_style = Some("TableStyleMedium2".into());
    wb.custom_table_styles.push(TableStyleDef {
        name: "BrandEmerald".into(),
        pivot: false,
        table: true,
        elements: vec![
            TableStyleElement {
                element_type: TableStyleElementType::WholeTable,
                size: 1,
                style: DxfStyle {
                    borders: TableBorders {
                        left: Some(BorderEdge {
                            style: BorderLineStyle::Thin,
                            color: Some(Color::rgb(16, 120, 80)),
                        }),
                        right: Some(BorderEdge {
                            style: BorderLineStyle::Thin,
                            color: Some(Color::rgb(16, 120, 80)),
                        }),
                        top: Some(BorderEdge {
                            style: BorderLineStyle::Thin,
                            color: Some(Color::rgb(16, 120, 80)),
                        }),
                        bottom: Some(BorderEdge {
                            style: BorderLineStyle::Thin,
                            color: Some(Color::rgb(16, 120, 80)),
                        }),
                        inside_h: Some(BorderEdge {
                            style: BorderLineStyle::Hair,
                            color: Some(Color::rgb(180, 215, 200)),
                        }),
                        inside_v: None,
                    },
                    ..Default::default()
                },
                dxf_id: None,
            },
            TableStyleElement {
                element_type: TableStyleElementType::HeaderRow,
                size: 1,
                style: DxfStyle {
                    bold: Some(true),
                    fill_color: Some(Color::rgb(16, 120, 80)),
                    text_color: Some(Color::rgb(255, 255, 255)),
                    ..Default::default()
                },
                dxf_id: None,
            },
            TableStyleElement {
                element_type: TableStyleElementType::FirstRowStripe,
                size: 2,
                style: DxfStyle {
                    fill_color: Some(Color::rgb(232, 246, 240)),
                    ..Default::default()
                },
                dxf_id: None,
            },
        ],
    });
    wb.sheets.push(Sheet::new("Orders"));
    let mut rtl_sheet = Sheet::new("التقارير");
    rtl_sheet.right_to_left = true;
    wb.sheets.push(rtl_sheet);

    let mut s = EditSession::from_workbook(wb);
    s.set_cell_input(0, 0, 0, "Product").unwrap();
    s.set_cell_input(0, 0, 1, "Amount").unwrap();
    s.set_cell_input(0, 1, 0, "Dates").unwrap();
    s.set_cell_input(0, 1, 1, "150").unwrap();
    s.set_cell_input(0, 2, 0, "Total").unwrap();
    s.set_cell_input(0, 2, 1, "=SUM(B2:B2)").unwrap();

    let t1 = s
        .create_table(
            0,
            0,
            0,
            2,
            1,
            TableCreateOptions {
                name: Some("OrdersTable".into()),
                header_row: true,
                total_row: true,
                banded_rows: true,
                banded_columns: false,
                first_column: true,
                last_column: false,
                style_id: Some("BrandEmerald".into()),
            },
        )
        .unwrap();
    assert_eq!(t1, 1);

    // Attach rich autofilter inner XML + totalsRow metadata to verify preservation.
    let mut wb_mod = s.workbook().clone();
    wb_mod.sheets[0].tables[0].autofilter = Some(TableAutoFilter {
        range: MergedRange::clamped(0, 0, 1, 1),
        raw_inner_xml: Some(
            "<filterColumn colId=\"0\"><filters><filter val=\"Dates\"/></filters></filterColumn>"
                .to_string(),
        ),
        raw_element_xml: None,
        inherited_namespaces: Vec::new(),
    });
    wb_mod.sheets[0].tables[0].columns[0].totals_row_label = Some("Total".into());
    wb_mod.sheets[0].tables[0].columns[1].totals_row_function = Some("sum".into());

    let mut s2 = EditSession::from_workbook(wb_mod);
    s2.set_cell_input(1, 0, 0, "البند").unwrap();
    s2.set_cell_input(1, 0, 1, "القيمة").unwrap();
    s2.set_cell_input(1, 1, 0, "رواتب").unwrap();
    s2.set_cell_input(1, 1, 1, "5000").unwrap();
    s2.create_table(
        1,
        0,
        0,
        1,
        1,
        TableCreateOptions {
            name: Some("الميزانية".into()),
            style_id: Some("TableStyleMedium2".into()),
            ..Default::default()
        },
    )
    .unwrap();

    let first_bytes = write_xlsx(s2.workbook()).unwrap();
    let first_parts = read_zip_parts(&first_bytes);
    assert!(first_parts.contains_key("xl/tables/table1.xml"));
    assert!(first_parts.contains_key("xl/tables/table2.xml"));
    assert!(first_parts.contains_key("xl/worksheets/_rels/sheet1.xml.rels"));
    assert!(first_parts.contains_key("xl/worksheets/_rels/sheet2.xml.rels"));
    let ct = std::str::from_utf8(&first_parts["[Content_Types].xml"]).unwrap();
    assert!(ct.contains("/xl/tables/table1.xml"));
    assert!(ct.contains("/xl/tables/table2.xml"));

    // Re-open and re-save: every ZIP part MUST be byte-for-byte identical (PR #39 safe-save invariant).
    let reopened = parse_bytes(&first_bytes, Some("rt.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(reopened.custom_table_styles.len(), 1);
    assert_eq!(reopened.custom_table_styles[0].name, "BrandEmerald");
    assert_eq!(reopened.sheets[0].tables.len(), 1);
    assert_eq!(reopened.sheets[1].tables.len(), 1);
    assert_eq!(
        reopened.sheets[0].tables[0]
            .autofilter
            .as_ref()
            .and_then(|a| a.raw_inner_xml.as_deref()),
        Some("<filterColumn colId=\"0\"><filters><filter val=\"Dates\"/></filters></filterColumn>")
    );
    assert_eq!(
        reopened.sheets[0].tables[0].columns[0]
            .totals_row_label
            .as_deref(),
        Some("Total")
    );
    assert_eq!(
        reopened.sheets[0].tables[0].columns[1]
            .totals_row_function
            .as_deref(),
        Some("sum")
    );
    assert_eq!(reopened.sheets[1].tables[0].name, "الميزانية");

    let second_bytes = write_xlsx(&reopened).unwrap();
    let second_parts = read_zip_parts(&second_bytes);
    assert_eq!(
        first_parts, second_parts,
        "round-tripped table workbook must produce byte-identical ZIP parts for PR #39 loss check"
    );

    // If an external file contains an unmodeled element (e.g. `<extLst>` inside table1.xml),
    // untouched tables are written back byte-for-byte so nothing is lost on save!
    let mut extra_parts = first_parts.clone();
    let orig_t1 = std::str::from_utf8(&extra_parts["xl/tables/table1.xml"]).unwrap();
    let with_ext = orig_t1.replace("</table>", "<extLst><ext uri=\"{0000}\"/></extLst></table>");
    extra_parts.insert("xl/tables/table1.xml".into(), with_ext.into_bytes());
    let ext_entries: Vec<(&str, &[u8])> = extra_parts
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let ext_bytes = build_zip(&ext_entries);
    let ext_reopened =
        parse_bytes(&ext_bytes, Some("ext.xlsx"), &SecurityLimits::default()).unwrap();
    let ext_written = write_xlsx(&ext_reopened).unwrap();
    let ext_written_parts = read_zip_parts(&ext_written);
    assert_eq!(
        extra_parts["xl/tables/table1.xml"], ext_written_parts["xl/tables/table1.xml"],
        "untouched table with <extLst> must round-trip byte-for-byte without loss"
    );
}

#[test]
fn table_at_sheet_edge_round_trips_and_enforces_excel_bounds() {
    let r_end = MAX_EXCEL_ROWS - 1;
    let c_end = MAX_EXCEL_COLS - 1;
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, r_end - 2, c_end - 1, "EdgeA").unwrap();
    s.set_cell_input(0, r_end - 2, c_end, "EdgeB").unwrap();
    s.set_cell_input(0, r_end - 1, c_end - 1, "1").unwrap();
    s.set_cell_input(0, r_end, c_end, "2").unwrap();

    let tid = s
        .create_table(
            0,
            r_end - 2,
            c_end - 1,
            r_end,
            c_end,
            TableCreateOptions::default(),
        )
        .unwrap();

    // Toggling total_row on at the bottom sheet edge must fail cleanly (cannot exceed MAX_EXCEL_ROWS).
    assert!(s
        .update_table_options(
            0,
            tid,
            &TableOptionsPatch {
                total_row: Some(true),
                ..Default::default()
            }
        )
        .is_err());
    // Inserting rows or columns must fail cleanly because table sits at sheet edge.
    assert!(s.insert_rows(0, 0, 1).is_err());
    assert!(s.insert_cols(0, 0, 1).is_err());

    let bytes = write_xlsx(s.workbook()).unwrap();
    let reopened = parse_bytes(&bytes, Some("edge.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(reopened.sheets[0].tables.len(), 1);
    assert_eq!(
        reopened.sheets[0].tables[0].range,
        MergedRange::clamped(r_end - 2, c_end - 1, r_end, c_end)
    );
    assert_eq!(reopened.sheets[0].extent_rows(), MAX_EXCEL_ROWS);
    assert_eq!(reopened.sheets[0].extent_cols(), MAX_EXCEL_COLS);
}

#[test]
fn damaged_table_xml_and_security_limits_are_handled_safely() {
    let base_wb = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
    let base_wb_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
    let sheet_with_2_tables = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
           xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Header</t></is></c></row></sheetData>
  <tableParts count="2">
    <tablePart r:id="rIdT1"/>
    <tablePart r:id="rIdT2"/>
  </tableParts>
</worksheet>"#;
    let sheet_rels_2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdT1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table1.xml"/>
  <Relationship Id="rIdT2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table2.xml"/>
</Relationships>"#;

    // 1. Truncated/corrupt table1.xml + missing table2.xml -> workbook still opens with data intact!
    let damaged_bytes = build_zip(&[
        ("xl/workbook.xml", base_wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", base_wb_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_with_2_tables.as_bytes()),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            sheet_rels_2.as_bytes(),
        ),
        ("xl/tables/table1.xml", b"<table ref=\"A1:B2\"><unclosed"),
    ]);
    let wb = parse_bytes(
        &damaged_bytes,
        Some("damaged.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();
    assert_eq!(wb.sheets[0].tables.len(), 0);
    assert_eq!(wb.sheets[0].opaque_tables.len(), 1);
    assert_eq!(
        wb.sheets[0].get_cell(0, 0).unwrap().value,
        CellValue::text("Header")
    );

    // 2. Duplicate table IDs, empty/duplicate column names, wrong column count -> repaired cleanly!
    let weird_t1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="0" name="Bad Name!" ref="A1:C2">
  <tableColumns count="1"><tableColumn id="0" name=""/></tableColumns>
</table>"#;
    let weird_t2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="Table1" ref="E1:F2">
  <tableColumns count="2"><tableColumn id="1" name="X"/><tableColumn id="1" name="x"/></tableColumns>
</table>"#;
    let repaired_bytes = build_zip(&[
        ("xl/workbook.xml", base_wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", base_wb_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_with_2_tables.as_bytes()),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            sheet_rels_2.as_bytes(),
        ),
        ("xl/tables/table1.xml", weird_t1.as_bytes()),
        ("xl/tables/table2.xml", weird_t2.as_bytes()),
    ]);
    let repaired = parse_bytes(
        &repaired_bytes,
        Some("repaired.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();
    assert_eq!(repaired.sheets[0].tables.len(), 2);
    assert_ne!(
        repaired.sheets[0].tables[0].id,
        repaired.sheets[0].tables[1].id
    );
    assert_ne!(
        repaired.sheets[0].tables[0].name.to_lowercase(),
        repaired.sheets[0].tables[1].name.to_lowercase()
    );
    assert_eq!(repaired.sheets[0].tables[0].columns.len(), 3);
    assert_eq!(repaired.sheets[0].tables[1].columns[0].name, "X");
    assert_eq!(repaired.sheets[0].tables[1].columns[1].name, "x2");

    // 3. DTD / XXE inside table XML must fail closed with SecurityLimit!
    let xxe_t1 = r#"<?xml version="1.0"?>
<!DOCTYPE foo [<!ENTITY x "boom">]>
<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="T1" ref="A1:A2"/>"#;
    let xxe_bytes = build_zip(&[
        ("xl/workbook.xml", base_wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", base_wb_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_with_2_tables.as_bytes()),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            sheet_rels_2.as_bytes(),
        ),
        ("xl/tables/table1.xml", xxe_t1.as_bytes()),
    ]);
    assert!(matches!(
        parse_bytes(&xxe_bytes, Some("xxe.xlsx"), &SecurityLimits::default()),
        Err(JadawelError::SecurityLimit(_))
    ));

    // 4. Path traversal in tablePart relationship fails closed with SecurityLimit!
    let trav_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdT1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../../../../etc/passwd"/>
</Relationships>"#;
    let trav_bytes = build_zip(&[
        ("xl/workbook.xml", base_wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", base_wb_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_with_2_tables.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", trav_rels.as_bytes()),
    ]);
    assert!(matches!(
        parse_bytes(&trav_bytes, Some("trav.xlsx"), &SecurityLimits::default()),
        Err(JadawelError::SecurityLimit(_))
    ));

    // 5. Enforces max_tables_per_sheet and max_table_columns!
    let limits_tbl = SecurityLimits {
        max_tables_per_sheet: 1,
        ..Default::default()
    };
    assert!(matches!(
        parse_bytes(&repaired_bytes, Some("lim.xlsx"), &limits_tbl),
        Err(JadawelError::SecurityLimit(_))
    ));
    let limits_col = SecurityLimits {
        max_table_columns: 2,
        ..Default::default()
    };
    assert!(matches!(
        parse_bytes(&repaired_bytes, Some("limcol.xlsx"), &limits_col),
        Err(JadawelError::SecurityLimit(_))
    ));
}

#[test]
fn ods_filter_rows_are_reversible_but_collapsed_rows_stay_hidden() {
    let content = r#"<office:document-content
      xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
      xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
      xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
      <office:body><office:spreadsheet>
        <table:table table:name="Data">
          <table:table-row><table:table-cell office:value-type="string"><text:p>Name</text:p></table:table-cell></table:table-row>
          <table:table-row table:visibility="filter"><table:table-cell office:value-type="string"><text:p>و</text:p></table:table-cell></table:table-row>
          <table:table-row table:visibility="collapse"><table:table-cell office:value-type="string"><text:p>ن</text:p></table:table-cell></table:table-row>
          <table:table-row><table:table-cell office:value-type="string"><text:p>ب</text:p></table:table-cell></table:table-row>
          <table:table-row table:visibility="filter" table:number-rows-repeated="3"/>
        </table:table>
        <table:database-ranges>
          <table:database-range table:name="Names" table:target-range-address="Data.A1:Data.A6" table:display-filter-buttons="true">
            <table:filter><table:filter-condition table:field-number="0" table:operator="&gt;" table:value="م"/></table:filter>
          </table:database-range>
        </table:database-ranges>
      </office:spreadsheet></office:body>
    </office:document-content>"#;
    let bytes = build_zip(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let mut s = EditSession::open(&bytes, Some("filter.ods"), &SecurityLimits::default()).unwrap();
    let hidden = |s: &EditSession| {
        (0..7)
            .filter(|&r| s.workbook().sheets[0].is_row_hidden(r))
            .collect::<Vec<_>>()
    };
    assert_eq!(hidden(&s), [1, 2, 4, 5, 6]);
    assert!(s.workbook().sheets[0].has_filter());
    s.clear_filter(0).unwrap();
    assert_eq!(hidden(&s), [2, 6]);
    assert!(s.undo());
    assert_eq!(hidden(&s), [1, 2, 4, 5, 6]);
    s.reapply_filter(0).unwrap();
    assert_eq!(hidden(&s), [2, 3, 4, 5, 6]);
    s.clear_filter(0).unwrap();
    assert_eq!(hidden(&s), [2, 6]);
    assert!(!s.workbook().sheets[0].has_filter());
    assert!(s.undo() && s.redo());
    assert_eq!(hidden(&s), [2, 6]);
}

#[test]
fn ods_parses_database_ranges_and_reports_ods_table_loss_warning() {
    let content = r##"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
    xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
    xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
    xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">
  <office:automatic-styles>
    <style:style style:name="ceHdr" style:family="table-cell">
      <style:table-cell-properties fo:background-color="#224488"/>
      <style:text-properties fo:font-weight="bold" fo:color="#FFFFFF"/>
    </style:style>
  </office:automatic-styles>
  <office:body>
    <office:spreadsheet>
      <table:table table:name="Sheet1">
        <table:table-row>
          <table:table-cell office:value-type="string" table:style-name="ceHdr"><text:p>Name</text:p></table:table-cell>
          <table:table-cell office:value-type="string" table:style-name="ceHdr"><text:p>Score</text:p></table:table-cell>
        </table:table-row>
        <table:table-row>
          <table:table-cell office:value-type="string"><text:p>Alice</text:p></table:table-cell>
          <table:table-cell office:value-type="float" office:value="95"><text:p>95</text:p></table:table-cell>
        </table:table-row>
      </table:table>
      <table:database-ranges>
        <table:database-range table:name="ScoresTable" table:target-range-address="Sheet1.A1:Sheet1.B2" table:contains-header="true" table:display-filter-buttons="true"/>
      </table:database-ranges>
    </office:spreadsheet>
  </office:body>
</office:document-content>"##;

    let ods_bytes = build_zip(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let wb = parse_bytes(&ods_bytes, Some("scores.ods"), &SecurityLimits::default()).unwrap();
    assert_eq!(wb.sheets[0].tables.len(), 1);
    let tbl = &wb.sheets[0].tables[0];
    assert_eq!(tbl.name, "ScoresTable");
    assert_eq!(tbl.range, MergedRange::clamped(0, 0, 1, 1));
    assert!(tbl.header_row);
    assert!(tbl.autofilter.is_some());
    assert_eq!(
        tbl.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Name", "Score"]
    );
    // Direct ODS cell style is preserved!
    let hdr_style = effective_cell_style(&wb, &wb.sheets[0], 0, 0);
    assert_eq!(
        hdr_style.fill.background,
        Some(Color::rgb(0x22, 0x44, 0x88))
    );
    assert!(hdr_style.font.bold);

    // ODS loss warning reports table loss in both English and Arabic.
    assert!(!ods_table_loss_warning(&wb, false).is_empty());
    assert!(!ods_table_loss_warning(&wb, true).is_empty());

    let plain = EditSession::new_blank(false);
    assert!(ods_table_loss_warning(plain.workbook(), false).is_empty());
}

#[test]
fn openpyxl_absolute_table_rel_targets_and_round_trip() {
    // Mirrors openpyxl 3.1's exact OOXML layout, including absolute `/xl/tables/table1.xml`
    // relationship targets, `inlineStr` cells, and structured `SUBTOTAL(109,[Total])`.
    let wb_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Sales" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="/xl/worksheets/sheet1.xml"/>
</Relationships>"#;
    let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Region</t></is></c>
      <c r="B1" t="inlineStr"><is><t>Total</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>North</t></is></c>
      <c r="B2" t="n"><v>150</v></c>
    </row>
    <row r="3">
      <c r="A3" t="inlineStr"><is><t>Total</t></is></c>
      <c r="B3"><f>SUBTOTAL(109,[Total])</f><v>150</v></c>
    </row>
  </sheetData>
  <tableParts count="1"><tablePart xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" r:id="rId1"/></tableParts>
</worksheet>"#;
    let sheet_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="/xl/tables/table1.xml" Id="rId1"/>
</Relationships>"#;
    let table_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<table id="1" name="SalesTable" displayName="SalesTable" ref="A1:B3" headerRowCount="1" totalsRowCount="1" xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <autoFilter ref="A1:B2"/>
  <tableColumns count="2">
    <tableColumn id="1" name="Region"/>
    <tableColumn id="2" name="Total"/>
  </tableColumns>
  <tableStyleInfo name="TableStyleMedium9" showFirstColumn="1" showLastColumn="1" showRowStripes="1" showColumnStripes="0"/>
</table>"#;

    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", sheet_rels.as_bytes()),
        ("xl/tables/table1.xml", table_xml.as_bytes()),
    ]);
    let wb = parse_bytes(&bytes, Some("openpyxl.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(wb.sheets[0].tables.len(), 1);
    let tbl = &wb.sheets[0].tables[0];
    assert_eq!(tbl.name, "SalesTable");
    assert_eq!(tbl.style_id.as_deref(), Some("TableStyleMedium9"));
    assert!(
        tbl.header_row && tbl.total_row && tbl.banded_rows && tbl.first_column && tbl.last_column
    );
    assert_eq!(
        wb.sheets[0].get_cell(2, 1).unwrap().formula.as_deref(),
        Some("SUBTOTAL(109,[Total])")
    );

    // Optional live round-trip when JADAWEL_TEST_READ_XLSX / JADAWEL_TEST_WRITE_XLSX are set
    // for bidirectional external reader verification (e.g. openpyxl).
    let out = if let Ok(in_path) = std::env::var("JADAWEL_TEST_READ_XLSX") {
        let in_bytes = std::fs::read(&in_path).unwrap();
        let ext_wb = parse_bytes(&in_bytes, Some(&in_path), &SecurityLimits::default()).unwrap();
        assert!(ext_wb.sheets.iter().any(|s| !s.tables.is_empty()));
        let ext_out = write_xlsx(&ext_wb).unwrap();
        let ext_reopened =
            parse_bytes(&ext_out, Some("ext_out.xlsx"), &SecurityLimits::default()).unwrap();
        for (a, b) in ext_wb.sheets.iter().zip(ext_reopened.sheets.iter()) {
            assert_eq!(a.tables, b.tables);
            assert_eq!(a.right_to_left, b.right_to_left);
        }
        ext_out
    } else {
        write_xlsx(&wb).unwrap()
    };
    if let Ok(path) = std::env::var("JADAWEL_TEST_WRITE_XLSX") {
        std::fs::write(&path, &out).unwrap();
    }
    let out_self = write_xlsx(&wb).unwrap();
    let reopened = parse_bytes(&out_self, Some("out.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(reopened.sheets[0].tables, wb.sheets[0].tables);
}

#[test]
fn programmatic_table_syncs_missing_and_numeric_header_cells_on_save() {
    let mut wb = Workbook::new("sync", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Sheet1");
    // Put a numeric value in A1 and leave B1 missing; table has header_row = true.
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(2025.0),
            ..Default::default()
        },
    );
    sheet.tables.push(jadawel_core::Table {
        id: 1,
        name: "Annual".into(),
        display_name: "Annual".into(),
        range: MergedRange::clamped(0, 0, 2, 1),
        header_row: true,
        total_row: false,
        totals_row_shown: false,
        banded_rows: true,
        banded_columns: true,
        first_column: false,
        last_column: false,
        style_id: Some("TableStyleLight15".into()),
        columns: vec![
            jadawel_core::TableColumn::new(1, "2025"),
            jadawel_core::TableColumn::new(2, "Revenue"),
        ],
        autofilter: None,
        header_row_dxf_id: None,
        data_dxf_id: None,
        totals_row_dxf_id: None,
        table_border_dxf_id: None,
        header_row_border_dxf_id: None,
        totals_row_border_dxf_id: None,
        sort_state_xml: None,
        raw_part: None,
        dirty: false,
    });
    wb.sheets.push(sheet);

    // Banded columns apply column stripe fill on col 0 and not col 1.
    let c0 = effective_cell_style(&wb, &wb.sheets[0], 1, 0);
    let c1 = effective_cell_style(&wb, &wb.sheets[0], 1, 1);
    assert!(c0.fill.background.is_some());
    assert!(c1.fill.background.is_some()); // banded_rows also stripes row 1!
    let r2c0 = effective_cell_style(&wb, &wb.sheets[0], 2, 0);
    let r2c1 = effective_cell_style(&wb, &wb.sheets[0], 2, 1);
    assert!(r2c0.fill.background.is_some()); // col 0 is firstColumnStripe
    assert_eq!(r2c1.fill.background, None); // col 1 unstriped on row 2

    let bytes = write_xlsx(&wb).unwrap();
    let reopened = parse_bytes(&bytes, Some("sync.xlsx"), &SecurityLimits::default()).unwrap();
    // Both header cells were written as strings matching `<tableColumn name="..."/>`!
    assert_eq!(
        reopened.sheets[0].get_cell(0, 0).unwrap().value,
        CellValue::text("2025")
    );
    assert_eq!(
        reopened.sheets[0].get_cell(0, 1).unwrap().value,
        CellValue::text("Revenue")
    );
}

#[test]
fn table_extend_blocked_by_merge_and_row_deletion_edge_cases() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "A").unwrap();
    s.set_cell_input(0, 0, 1, "B").unwrap();
    s.set_cell_input(0, 1, 0, "1").unwrap();
    s.set_cell_input(0, 1, 1, "2").unwrap();
    let tid = s
        .create_table(0, 0, 0, 1, 1, TableCreateOptions::default())
        .unwrap();

    // Place a merged cell right below the table on row 2.
    s.merge_cells(0, 2, 0, 2, 1).unwrap();
    // Typing in (2, 0) succeeds normally but must NOT extend the table over the merge!
    s.set_cell_input(0, 2, 0, "Note").unwrap();
    assert_eq!(
        s.workbook().sheets[0].table_by_id(tid).unwrap().range,
        MergedRange::clamped(0, 0, 1, 1)
    );
    assert_eq!(
        s.workbook().sheets[0].get_cell(2, 0).unwrap().value,
        CellValue::text("Note")
    );

    // Deleting the header row disables header_row & autofilter while keeping data row!
    s.delete_rows(0, 0, 1).unwrap();
    let tbl = s.workbook().sheets[0].table_by_id(tid).unwrap();
    assert!(!tbl.header_row);
    assert!(tbl.autofilter.is_none());
    assert_eq!(tbl.range, MergedRange::clamped(0, 0, 0, 1));
    assert_eq!(
        s.workbook().sheets[0].get_cell(0, 0).unwrap().value,
        CellValue::Number(1.0)
    );

    // Deleting the last remaining row removes the table; undo restores it!
    s.delete_rows(0, 0, 1).unwrap();
    assert!(s.workbook().sheets[0].tables.is_empty());
    assert!(s.undo());
    assert_eq!(s.workbook().sheets[0].tables.len(), 1);
    assert!(s.undo());
    assert!(s.workbook().sheets[0].table_by_id(tid).unwrap().header_row);
}

#[test]
fn table_security_limits_cover_dxf_custom_styles_autofilter_and_external_rels() {
    let base_wb = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
    let base_wb_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
    let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
           xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheetData/>
  <tableParts count="1"><tablePart r:id="rIdT1"/></tableParts>
</worksheet>"#;

    // 1. External tablePart rel is ignored cleanly.
    let ext_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdT1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="https://evil.example/t.xml" TargetMode="External"/>
</Relationships>"#;
    let ext_zip = build_zip(&[
        ("xl/workbook.xml", base_wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", base_wb_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", ext_rels.as_bytes()),
    ]);
    let wb = parse_bytes(&ext_zip, Some("extrel.xlsx"), &SecurityLimits::default()).unwrap();
    assert!(wb.sheets[0].tables.is_empty());

    // 2. Oversized `<autoFilter>` payload fails closed with SecurityLimit!
    let big_filter = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="T1" ref="A1:A2">
  <autoFilter ref="A1:A2"><filterColumn colId="0"><filters><filter val="{}"/></filters></filterColumn></autoFilter>
  <tableColumns count="1"><tableColumn id="1" name="C1"/></tableColumns>
</table>"#,
        "A".repeat(70_000)
    );
    let rels_t1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdT1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table1.xml"/>
</Relationships>"#;
    let big_af_zip = build_zip(&[
        ("xl/workbook.xml", base_wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", base_wb_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", rels_t1.as_bytes()),
        ("xl/tables/table1.xml", big_filter.as_bytes()),
    ]);
    assert!(matches!(
        parse_bytes(&big_af_zip, Some("bigaf.xlsx"), &SecurityLimits::default()),
        Err(JadawelError::SecurityLimit(_))
    ));

    // 3. `max_dxf_records` and `max_custom_table_styles` enforced.
    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dxfs count="2"><dxf><font><b/></font></dxf><dxf><font><i/></font></dxf></dxfs>
  <tableStyles count="2">
    <tableStyle name="S1" count="1"><tableStyleElement type="headerRow" dxfId="0"/></tableStyle>
    <tableStyle name="S2" count="1"><tableStyleElement type="headerRow" dxfId="1"/></tableStyle>
  </tableStyles>
</styleSheet>"#;
    let styles_zip = build_zip(&[
        ("xl/workbook.xml", base_wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", base_wb_rels.as_bytes()),
        ("xl/styles.xml", styles_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", b"<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData/></worksheet>"),
    ]);
    assert!(matches!(
        parse_bytes(
            &styles_zip,
            Some("dxf.xlsx"),
            &SecurityLimits {
                max_dxf_records: 1,
                ..Default::default()
            }
        ),
        Err(JadawelError::SecurityLimit(_))
    ));
    assert!(matches!(
        parse_bytes(
            &styles_zip,
            Some("ts.xlsx"),
            &SecurityLimits {
                max_custom_table_styles: 1,
                ..Default::default()
            }
        ),
        Err(JadawelError::SecurityLimit(_))
    ));
}
