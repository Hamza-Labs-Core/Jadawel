#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

use jadawel_core::layout::{DisplayCommand, GridLayout, SelectionRange, Viewport};
use jadawel_core::model::{
    Cell, CellValue, FreezePanes, MergedRange, Sheet, SourceFormat, Workbook,
};
use jadawel_core::MetricTextMeasurer;

#[test]
fn million_row_sparse_sheet_opens_and_layouts_instantly() {
    let mut wb = Workbook::new("Huge", SourceFormat::Xlsx);
    let mut s = Sheet::new("BigData");
    s.freeze_panes = FreezePanes {
        frozen_rows: 1,
        frozen_cols: 1,
    };
    s.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text("Header".into()),
            ..Default::default()
        },
    );
    s.set_cell(
        999_999,
        0,
        Cell {
            value: CellValue::Text("Row 1,000,000".into()),
            ..Default::default()
        },
    );
    s.set_cell(
        999_999,
        1,
        Cell {
            value: CellValue::Number(42.0),
            ..Default::default()
        },
    );
    wb.sheets.push(s);

    #[cfg(not(target_arch = "wasm32"))]
    let t0 = Instant::now();
    let layout = GridLayout::for_sheet(&wb.sheets[0]);
    let target_y = layout.row_offset(999_990);
    let vp = Viewport {
        width: 1024.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: target_y,
        zoom: 1.0,
        show_headers: true,
        selection: Some(SelectionRange::single(999_999, 0)),
        ..Viewport::default()
    };
    let dl = layout.build_display_list(&wb, &wb.sheets[0], &vp, &MetricTextMeasurer);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let elapsed = t0.elapsed();

        assert!(
            elapsed.as_millis() < 200,
            "1M-row virtualized layout took {elapsed:?}"
        );
    }
    assert!(dl.visible_row_range.0 >= 999_985);
    assert!(dl.visible_row_range.1 <= 1_000_000);
    assert!(
        dl.commands.len() < 2_000,
        "only visible cells emitted, got {}",
        dl.commands.len()
    );

    // Verify Row 1,000,000 text and frozen header both appear in the display list!
    let texts: Vec<&str> = dl
        .commands
        .iter()
        .filter_map(|c| match c {
            DisplayCommand::DrawText { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(texts.contains(&"Header"));
    assert!(texts.contains(&"Row 1,000,000"));
    assert!(texts.contains(&"42"));
}

#[test]
fn rtl_layout_mirrors_columns_and_hit_tests_accurately() {
    let mut wb = Workbook::new("RTL", SourceFormat::Xlsx);
    let mut s = Sheet::new("عربي");
    s.right_to_left = true;
    s.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text("العمود أ".into()),
            ..Default::default()
        },
    );
    s.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Text("العمود ب".into()),
            ..Default::default()
        },
    );
    s.merged_cells.push(MergedRange {
        start_row: 2,
        start_col: 0,
        end_row: 2,
        end_col: 2,
    });
    wb.sheets.push(s);

    let layout = GridLayout::for_sheet(&wb.sheets[0]);
    let vp = Viewport {
        width: 800.0,
        height: 400.0,
        ..Default::default()
    };
    let dl = layout.build_display_list(&wb, &wb.sheets[0], &vp, &MetricTextMeasurer);
    assert!(dl.right_to_left);

    // Find X coordinates of col A and col B: in RTL, col A must have larger X than col B!
    let mut x_a = None;
    let mut x_b = None;
    for cmd in &dl.commands {
        if let DisplayCommand::DrawText { rect, text, .. } = cmd {
            if text == "العمود أ" {
                x_a = Some(rect.x);
            } else if text == "العمود ب" {
                x_b = Some(rect.x);
            }
        }
    }
    assert!(
        x_a.unwrap() > x_b.unwrap(),
        "RTL col A ({x_a:?}) should be right of col B ({x_b:?})"
    );

    // Hit-test the center of col A cell -> must return (0, 0)
    let hit = layout.hit_test(x_a.unwrap() + 10.0, dl.header_row_height + 10.0, &vp);
    assert_eq!(hit, Some((0, 0)));

    // TSV export & find
    let tsv = wb.sheets[0].range_to_tsv(0, 0, 0, 1, &wb);
    assert_eq!(tsv, "العمود أ\tالعمود ب");
    let hits = wb.sheets[0].find_cells("العمود ب", &wb);
    assert_eq!(hits, vec![(0, 1)]);
}

#[test]
fn all_selected_areas_are_marked() {
    let mut wb = Workbook::new("Areas", SourceFormat::Xlsx);
    wb.sheets.push(Sheet::new("Sheet1"));
    let layout = GridLayout::for_sheet(&wb.sheets[0]);
    let marked = |more: Vec<SelectionRange>, selection: Option<SelectionRange>| {
        let view = Viewport {
            width: 1024.0,
            height: 600.0,
            selection,
            more,
            ..Viewport::default()
        };
        let list = layout.build_display_list(&wb, &wb.sheets[0], &view, &MetricTextMeasurer);
        let is_mark = |c: &&DisplayCommand| matches!(c, DisplayCommand::DrawSelectionFill { .. });
        list.commands.iter().filter(is_mark).count()
    };
    let active = Some(SelectionRange::single(0, 0));
    let one = marked(Vec::new(), active);
    let more = vec![SelectionRange::single(3, 2), SelectionRange::single(5, 1)];
    assert_eq!(marked(more.clone(), active), one + 2);
    // Without a visible cell nothing is selected.
    assert_eq!(marked(more, None), 0);
}
