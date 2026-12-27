// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    formula::audit::{self, Target},
    model::MergedRange,
    parse_bytes, write_xlsx, Cell, CellError, CellValue, DisplayCommand, GridLayout,
    MetricTextMeasurer, SecurityLimits, Sheet, SourceFormat, Viewport, Workbook,
};

fn formula(text: &str, value: CellValue) -> Cell {
    Cell {
        formula: Some(text.into()),
        value,
        ..Default::default()
    }
}
fn book() -> Workbook {
    let mut wb = Workbook::new("Audit", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Summary");
    sheet.set_cell(0, 0, formula("B1+2*3", CellValue::Number(10.)));
    sheet.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(4.),
            ..Default::default()
        },
    );
    sheet.set_cell(
        1,
        0,
        formula("SUM('سعر البيع'!$B$2:$C$4)+B1+B1", CellValue::Number(8.)),
    );
    wb.sheets = vec![sheet, Sheet::new("سعر البيع")];
    wb
}

#[test]
fn both_directions_keep_ranges_and_scope() {
    let mut wb = book();
    let target = Target {
        sheet: 1,
        area: MergedRange::clamped(1, 1, 3, 2),
    };
    assert_eq!(
        audit::precedents(&wb, (0, 1, 0)),
        [target, Target::cell((0, 0, 1))]
    );
    for cell in [(1, 1, 1), (1, 2, 2), (1, 3, 2)] {
        assert_eq!(audit::dependents(&wb, cell), [Target::cell((0, 1, 0))]);
    }
    assert!(audit::dependents(&wb, (1, 4, 2)).is_empty());
    wb.defined_names
        .insert("Price".into(), "'سعر البيع'!$B$2:$C$4".into());
    wb.sheets[0].set_cell(2, 0, formula("SUM(Price)", CellValue::Number(0.)));
    assert_eq!(audit::precedents(&wb, (0, 2, 0)), [target]);
}

#[test]
fn step_order_uses_real_evaluator_and_skips_dead_branch() {
    let mut wb = book();
    let steps = audit::steps(&wb, (0, 0, 0));
    assert_eq!(steps, ["B1 → 4", "(2 * 3) → 6", "(B1 + (2 * 3)) → 10"]);
    assert!(audit::steps(&wb, (0, 0, 1)).is_empty());
    wb.sheets[0].set_cell(2, 0, formula("IF(TRUE,2+3,1/0)", CellValue::Number(5.)));
    let steps = audit::steps(&wb, (0, 2, 0));
    assert!(steps.last().unwrap().ends_with("→ 5"));
    assert!(!steps.iter().any(|s| s.contains("#DIV/0!")));
}

#[test]
fn check_cached_errors_and_cycles_without_rewriting_cached_results() {
    let mut wb = book();
    let errors = [
        CellError::Div0,
        CellError::Value,
        CellError::Ref,
        CellError::Name,
        CellError::Na,
        CellError::Num,
        CellError::Null,
        CellError::Spill,
        CellError::Calc,
    ];
    for (i, err) in errors.iter().enumerate() {
        wb.sheets[1].set_cell(i as u32, 5, formula(err.as_str(), CellValue::Error(*err)));
    }
    wb.sheets[1].set_cell(0, 0, formula("A2", CellValue::Number(8.)));
    wb.sheets[1].set_cell(1, 0, formula("A1", CellValue::Number(8.)));
    wb.sheets[1].set_cell(
        2,
        0,
        Cell {
            value: CellValue::Error(CellError::Value),
            ..Default::default()
        },
    );
    let found = audit::check(&wb, false);
    for (i, err) in errors.iter().enumerate() {
        assert!(found.contains(&((1, i as u32, 5), *err)));
    }
    assert!(!found.iter().any(|(at, _)| *at == (1, 2, 0)));
    assert_eq!(
        audit::check(&wb, true),
        [
            ((1, 0, 0), CellError::Circular),
            ((1, 1, 0), CellError::Circular)
        ]
    );
    assert_eq!(
        wb.sheets[1].get_cell(0, 0).unwrap().value,
        CellValue::Number(8.)
    );
}

#[test]
fn traced_centers_round_trip_through_hit_testing_at_zoom_and_scroll() {
    let mut wb = book();
    let vp = Viewport {
        width: 980.,
        height: 640.,
        zoom: 1.5,
        scroll_x: 13.,
        scroll_y: 7.,
        ..Default::default()
    };
    let area = MergedRange::clamped(3, 2, 3, 2);
    let mut xs = Vec::new();
    for rtl in [false, true] {
        wb.sheets[0].right_to_left = rtl;
        let layout = GridLayout::for_editor(&wb.sheets[0]);
        let rect = layout.audit_rect(area, &vp);
        let x = rect.x + rect.w / 2.;
        let y = rect.y + rect.h / 2.;
        assert_eq!(layout.hit_test(x, y, &vp), Some((3, 2)));
        xs.push(x);
    }
    assert!((xs[0] + xs[1] - vp.width).abs() < 0.01);
}

#[test]
fn showing_formulas_respects_hidden_cells_and_does_not_change_xlsx() {
    let mut wb = book();
    let mut layout = GridLayout::for_editor(&wb.sheets[0]);
    let visible = |wb: &Workbook, l: &GridLayout| {
        let dl = l.build_display_list(
            wb,
            &wb.sheets[0],
            &Viewport {
                width: 800.,
                height: 480.,
                ..Default::default()
            },
            &MetricTextMeasurer,
        );
        dl.commands
            .iter()
            .any(|cmd| matches!(cmd,DisplayCommand::DrawText{text,..} if text=="=B1+2*3"))
    };
    assert!(!visible(&wb, &layout));
    layout.show_formulas = true;
    assert!(visible(&wb, &layout));
    let bytes = write_xlsx(&wb).unwrap();
    let again = parse_bytes(&bytes, Some("audit.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(
        again.sheets[0].get_cell(0, 0).unwrap().formula.as_deref(),
        Some("B1+2*3")
    );
    wb.sheets[0].protected = true;
    wb.styles[0].hidden_formula = true;
    assert!(!visible(&wb, &layout));
    assert!(audit::steps(&wb, (0, 0, 0)).is_empty());
    assert!(audit::precedents(&wb, (0, 0, 0)).is_empty());
}
