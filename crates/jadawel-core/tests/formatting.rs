//! Fonts, borders, alignment and number formats: editing, undo, and what a saved file keeps.
use jadawel_core::edit::{font_size, shown_borders, BorderPatch, StylePatch, CELL_FORMATS_MESSAGE};
use jadawel_core::layout::{DisplayCommand, Viewport};
use jadawel_core::model::{
    BorderEdge, BorderLineStyle, Borders, CellValue, Color, ColumnSpec, HorizontalAlign,
    MergedRange, VerticalAlign,
};
use jadawel_core::write::write_xlsx;
use jadawel_core::{parse_bytes, CellStyle, EditSession, GridLayout, SecurityLimits, Workbook};

const RED: Color = Color::rgb(200, 0, 0);

fn edge(style: BorderLineStyle) -> BorderEdge {
    BorderEdge {
        style,
        color: Some(RED),
    }
}

fn range(r1: u32, c1: u32, r2: u32, c2: u32) -> MergedRange {
    MergedRange::clamped(r1, c1, r2, c2)
}

fn style(s: &EditSession, row: u32, col: u32) -> &CellStyle {
    let book = s.workbook();
    let id = book.sheets[0]
        .get_cell(row, col)
        .map_or(0, |cell| cell.style_id);
    book.style(id)
}

fn borders(s: &EditSession, row: u32, col: u32) -> Borders {
    style(s, row, col).borders
}

/// Which sides have a line: left, right, top, bottom.
fn sides(s: &EditSession, row: u32, col: u32) -> [bool; 4] {
    let b = borders(s, row, col);
    [b.left, b.right, b.top, b.bottom].map(|e| e.style != BorderLineStyle::None)
}

fn reopen(book: &Workbook) -> Workbook {
    let bytes = write_xlsx(book).unwrap();
    // CI checks these files with the validator of the Open XML SDK.
    if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
        let test = std::thread::current().name().unwrap_or("test").to_owned();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(std::path::Path::new(&dir).join(test + ".xlsx"), &bytes).unwrap();
    }
    parse_bytes(&bytes, Some("copy.xlsx"), &SecurityLimits::default()).unwrap()
}

#[test]
fn borders_go_around_and_between_cells_in_one_undo_step() {
    let mut s = EditSession::new_blank(false);
    let thin = edge(BorderLineStyle::Thin);
    s.set_range_borders(0, range(1, 1, 3, 3), &BorderPatch::outside(thin))
        .unwrap();
    assert_eq!(sides(&s, 1, 1), [true, false, true, false]);
    assert_eq!(sides(&s, 2, 2), [false; 4]);
    assert_eq!(sides(&s, 3, 3), [false, true, false, true]);
    s.set_range_borders(0, range(1, 1, 3, 3), &BorderPatch::inside(thin))
        .unwrap();
    assert_eq!(sides(&s, 1, 1), [true; 4]);
    assert_eq!(sides(&s, 2, 2), [true; 4]);
    assert!(s.undo());
    assert_eq!(sides(&s, 2, 2), [false; 4]);
    assert!(s.redo());
    s.set_range_borders(0, range(1, 1, 3, 3), &BorderPatch::none())
        .unwrap();
    for (r, c) in [(1, 1), (2, 2), (3, 3)] {
        assert_eq!(sides(&s, r, c), [false; 4]);
    }
    for _ in 0..3 {
        assert!(s.undo());
    }
    assert!(s.workbook().sheets[0].cells.is_empty());
}

#[test]
fn a_new_line_replaces_the_one_of_the_neighbour() {
    let mut s = EditSession::new_blank(false);
    s.set_range_borders(
        0,
        range(0, 0, 0, 0),
        &BorderPatch::all(edge(BorderLineStyle::Thick)),
    )
    .unwrap();
    // The line between A1 and A2 is gone, not only the half that A2 has.
    s.set_range_borders(0, range(1, 0, 1, 0), &BorderPatch::none())
        .unwrap();
    assert_eq!(sides(&s, 0, 0), [true, true, true, false]);
    // A cell shows the line of its neighbour as its own.
    let book = s.workbook();
    let shown = shown_borders(book, &book.sheets[0], 0, 1);
    assert_eq!(shown.left.style, BorderLineStyle::Thick);
    assert_eq!(shown.right.style, BorderLineStyle::None);
}

#[test]
fn left_and_right_are_the_sides_on_the_screen() {
    let mut s = EditSession::new_blank(true);
    let left = BorderPatch {
        left: Some(edge(BorderLineStyle::Thin)),
        ..BorderPatch::default()
    };
    s.set_range_borders(0, range(0, 0, 0, 2), &left).unwrap();
    // C is the leftmost column of an Arabic sheet.
    let book = s.workbook();
    for (col, expected) in [(0, false), (1, false), (2, true)] {
        let shown = shown_borders(book, &book.sheets[0], 0, col).left.style;
        assert_eq!(shown != BorderLineStyle::None, expected, "column {col}");
    }
}

#[test]
fn merged_cells_get_one_outline() {
    let mut s = EditSession::new_blank(false);
    s.merge_cells(0, 1, 1, 2, 3).unwrap();
    // Only the first cell is selected, and the whole merged cell gets the lines.
    let thin = edge(BorderLineStyle::Thin);
    s.set_range_borders(0, range(1, 1, 1, 1), &BorderPatch::all(thin))
        .unwrap();
    assert_eq!(sides(&s, 1, 1), [true, false, true, false]);
    assert_eq!(sides(&s, 1, 2), [false, false, true, false]);
    assert_eq!(sides(&s, 2, 3), [false, true, false, true]);
    // Four lines are drawn, around the whole.
    let book = s.workbook();
    let sheet = &book.sheets[0];
    let layout = GridLayout::for_sheet(sheet);
    let renderer = jadawel_core::text::MetricTextMeasurer;
    let list = layout.build_display_list(book, sheet, &Viewport::default(), &renderer);
    let lines = list
        .commands
        .iter()
        .filter(|c| matches!(c, DisplayCommand::StrokeLine { .. }))
        .count();
    assert_eq!(lines, 4);
}

#[test]
fn rows_that_a_filter_hides_keep_their_format() {
    let mut s = EditSession::new_blank(false);
    for (r, text) in ["Kind", "a", "b", "a"].iter().enumerate() {
        s.set_cell_input(0, r as u32, 0, text).unwrap();
    }
    s.filter_values(0, range(0, 0, 3, 0), 0, ["a".to_string()].into())
        .unwrap();
    let thin = edge(BorderLineStyle::Thin);
    s.set_range_borders(0, range(1, 0, 3, 0), &BorderPatch::outside(thin))
        .unwrap();
    let patch = StylePatch {
        underline: Some(true),
        font_size_pt: Some(30.0),
        ..StylePatch::default()
    };
    s.set_range_style(0, 1, 0, 3, 0, &patch).unwrap();
    assert_eq!(sides(&s, 2, 0), [false; 4]);
    assert!(!style(&s, 2, 0).font.underline);
    assert!(style(&s, 3, 0).font.underline);
    assert_eq!(sides(&s, 1, 0), [true, true, true, false]);
    assert_eq!(sides(&s, 3, 0), [true, true, false, true]);
    s.clear_filter(0).unwrap();
    let sheet = &s.workbook().sheets[0];
    assert!(sheet.row_height_px(1) > 45.0);
    assert_eq!(sheet.row_height_px(2), sheet.default_row_height_px);
}

#[test]
fn everything_in_the_pane_survives_a_saved_file() {
    let mut s = EditSession::new_blank(true);
    s.set_cell_input(0, 0, 0, "46071.5").unwrap();
    let patch = StylePatch {
        bold: Some(true),
        underline: Some(true),
        strikethrough: Some(true),
        font_family: Some("Traditional Arabic".into()),
        font_size_pt: Some(10.5),
        text_color: Some(Some(Color::rgb(29, 78, 216))),
        fill_color: Some(Some(Color::rgb(236, 253, 245))),
        horizontal_align: Some(HorizontalAlign::Right),
        vertical_align: Some(VerticalAlign::Center),
        indent: Some(3),
        num_fmt_id: Some(0),
        num_fmt_code: Some(Some("[$-1170000]yyyy-mm-dd".into())),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
    let kinds = [
        BorderLineStyle::Hair,
        BorderLineStyle::Dotted,
        BorderLineStyle::Dashed,
        BorderLineStyle::Thin,
        BorderLineStyle::Medium,
        BorderLineStyle::Thick,
        BorderLineStyle::Double,
    ];
    for (i, kind) in kinds.into_iter().enumerate() {
        let row = 2 * i as u32;
        s.set_range_borders(0, range(row, 0, row, 0), &BorderPatch::all(edge(kind)))
            .unwrap();
    }
    let book = reopen(s.workbook());
    let kept = |row: u32| {
        let cell = book.sheets[0].get_cell(row, 0).unwrap();
        book.style(cell.style_id).clone()
    };
    let before = style(&s, 0, 0);
    let after = kept(0);
    assert_eq!(after.font.family, before.font.family);
    assert_eq!(after.font.size_pt, 10.5);
    assert!(after.font.bold && after.font.underline && after.font.strikethrough);
    assert_eq!(after.font.color, before.font.color);
    assert_eq!(after.fill, before.fill);
    assert_eq!(after.alignment, before.alignment);
    let cell = book.sheets[0].get_cell(0, 0).unwrap();
    assert_eq!(
        book.format_cell_value(&cell.value, cell.style_id),
        "1447-09-01"
    );
    for (i, kind) in kinds.into_iter().enumerate() {
        let b = kept(2 * i as u32).borders;
        for side in [b.left, b.right, b.top, b.bottom] {
            assert_eq!(side, edge(kind));
        }
    }
}

#[test]
fn sizes_are_those_of_excel() {
    assert_eq!(font_size(10.4), Some(10.5));
    assert_eq!(font_size(1.0), Some(1.0));
    assert_eq!(font_size(409.0), Some(409.0));
    for wrong in [0.0, 0.5, 409.5, -3.0, f32::NAN, f32::INFINITY] {
        assert_eq!(font_size(wrong), None, "{wrong}");
    }
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "Title").unwrap();
    let size = |points| StylePatch {
        font_size_pt: Some(points),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 0, 0, 0, &size(200.0)).unwrap();
    let tall = s.workbook().sheets[0].row_height_px(0);
    assert!(tall > 300.0, "{tall}");
    let copy = reopen(s.workbook());
    let id = copy.sheets[0].get_cell(0, 0).unwrap().style_id;
    assert_eq!(copy.style(id).font.size_pt, 200.0);
    // One undo takes back the size and the height. A smaller size leaves a row alone.
    assert!(s.undo());
    let sheet = &s.workbook().sheets[0];
    assert_eq!(sheet.row_height_px(0), sheet.default_row_height_px);
    s.set_row_height(0, 0, 12.0).unwrap();
    s.set_range_style(0, 0, 0, 0, 0, &size(8.0)).unwrap();
    assert_eq!(s.workbook().sheets[0].row_height_px(0), 12.0);
}

#[test]
fn a_code_that_excel_refuses_changes_nothing() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "5").unwrap();
    let revision = s.revision();
    for code in ["[[[", "0 [Blau]", "\"open", ""] {
        let patch = StylePatch {
            num_fmt_code: Some(Some(code.into())),
            ..StylePatch::default()
        };
        assert!(s.set_range_style(0, 0, 0, 0, 0, &patch).is_err(), "{code}");
    }
    assert_eq!(s.revision(), revision);
}

#[test]
fn cells_for_text_keep_what_is_typed() {
    let mut s = EditSession::new_blank(false);
    let patch = StylePatch {
        num_fmt_id: Some(0),
        num_fmt_code: Some(Some("@".into())),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
    s.set_cell_input(0, 0, 0, "00966500000000").unwrap();
    let copy = reopen(s.workbook());
    let cell = copy.sheets[0].get_cell(0, 0).unwrap();
    assert_eq!(cell.value, CellValue::text("00966500000000"));
}

#[test]
fn an_empty_cell_starts_with_the_format_of_its_column() {
    let mut s = EditSession::new_blank(false);
    let mut book = s.workbook().clone();
    let mut bold = book.style(0).clone();
    bold.font.bold = true;
    let id = book.add_style(bold);
    book.sheets[0].columns.insert(
        2,
        ColumnSpec {
            default_style_id: Some(id),
            ..ColumnSpec::default()
        },
    );
    s = EditSession::from_workbook(book);
    let patch = StylePatch {
        italic: Some(true),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 2, 0, 3, &patch).unwrap();
    assert!(style(&s, 0, 2).font.bold && style(&s, 0, 2).font.italic);
    assert!(!style(&s, 0, 3).font.bold && style(&s, 0, 3).font.italic);
}

#[test]
fn a_text_cell_keeps_a_typed_formula_as_text() {
    let mut s = EditSession::new_blank(false);
    let text = StylePatch {
        num_fmt_code: Some(Some("@".into())),
        ..StylePatch::default()
    };
    s.set_cell_input(0, 0, 1, "=1+1").unwrap();
    s.set_range_style(0, 0, 0, 0, 1, &text).unwrap();
    s.set_cell_input(0, 0, 0, "=1+1").unwrap();
    let cell = |s: &EditSession, col| s.workbook().sheets[0].get_cell(0, col).unwrap().clone();
    assert_eq!(cell(&s, 0).formula, None);
    assert_eq!(cell(&s, 0).value, CellValue::text("=1+1"));
    // One that is a formula already can still be changed.
    s.set_cell_input(0, 0, 1, "=1+2").unwrap();
    assert_eq!(cell(&s, 1).formula.as_deref(), Some("1+2"));

    let bytes = write_xlsx(s.workbook()).unwrap();
    let book = parse_bytes(&bytes, Some("t.xlsx"), &SecurityLimits::default()).unwrap();
    let again = book.sheets[0].get_cell(0, 0).unwrap();
    assert_eq!(
        (&again.formula, &again.value),
        (&None, &CellValue::text("=1+1"))
    );
}

#[test]
fn a_workbook_gets_no_more_formats_than_excel_can_keep() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "x").unwrap();
    let mut book = s.workbook().clone();
    while book.styles.len() < 64_000 {
        let mut style = book.styles[0].clone();
        style.num_fmt_code = Some(format!("0\"{}\"", book.styles.len()).into());
        book.styles.push(style);
    }
    let mut s = EditSession::from_workbook(book);
    let bold = StylePatch {
        bold: Some(true),
        ..StylePatch::default()
    };
    let whole = jadawel_core::model::MAX_EXCEL_ROWS - 1;
    for end in [0, whole] {
        let error = s.set_range_style(0, 0, 0, end, 0, &bold).unwrap_err();
        assert!(error.to_string().contains(CELL_FORMATS_MESSAGE));
    }
    assert_eq!(s.workbook().styles.len(), 64_000);
    assert_eq!(s.workbook().sheets[0].get_cell(0, 0).unwrap().style_id, 0);
    // A format that is there already can still be used.
    let first = StylePatch {
        num_fmt_code: Some(Some("0\"1000\"".into())),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 0, 0, 0, &first).unwrap();
    assert_eq!(s.workbook().styles.len(), 64_000);
    assert_eq!(
        s.workbook().sheets[0].get_cell(0, 0).unwrap().style_id,
        1000
    );
}

#[test]
fn months_are_dates_and_minutes_are_not() {
    use jadawel_core::numfmt::is_calendar_date;
    for code in [
        "mmm",
        "mmmm",
        "yyyy",
        "d/m",
        "yyyy-mm-dd hh:mm",
        "[$-409]mmm",
    ] {
        assert!(is_calendar_date(code), "{code}");
    }
    for code in [
        "mm:ss",
        "[mm]",
        "h:mm \"day\"",
        "General",
        "0.00",
        "@",
        "h AM/PM",
    ] {
        assert!(!is_calendar_date(code), "{code}");
    }
}

#[test]
fn merge_across_is_atomic_even_when_the_last_row_overlaps() {
    let mut s = EditSession::new_blank(true);
    for r in 0..3 {
        s.set_cell_input(0, r, 0, "عنوان").unwrap();
    }
    let area = range(0, 0, 2, 3);
    s.merge_cells(0, 2, 2, 2, 4).unwrap();
    assert!(s.merge_across(0, area).is_err());
    assert_eq!(s.workbook().sheets[0].merged_cells.len(), 1);
    assert!(s.undo());
    s.as_one_step(|edit| {
        edit.merge_across(0, area)?;
        edit.set_range_style(
            0,
            0,
            0,
            2,
            3,
            &StylePatch {
                vertical_align: Some(VerticalAlign::Top),
                reading_order: Some(2),
                text_rotation: Some(-45),
                indent: Some(2),
                ..Default::default()
            },
        )
    })
    .unwrap();
    let book = reopen(s.workbook());
    assert_eq!(
        book.sheets[0].merged_cells,
        [range(0, 0, 0, 3), range(1, 0, 1, 3), range(2, 0, 2, 3)]
    );
    assert!(s.undo());
    assert!(s.workbook().sheets[0].merged_cells.is_empty());
    assert_eq!(style(&s, 0, 0).alignment.text_rotation, 0);
    assert!(s.redo());
    assert_eq!(style(&s, 2, 0).alignment.text_rotation, -45);
    assert_eq!(s.workbook().sheets[0].merged_cells.len(), 3);
}

#[test]
fn cell_reading_order_and_angles_survive_export_independently_of_the_sheet() {
    let mut s = EditSession::new_blank(false);
    for (r, angle) in [0, 45, -45, 90, -90, 255, 23].into_iter().enumerate() {
        let r = r as u32;
        s.set_cell_input(0, r, 0, "تقرير ABC").unwrap();
        s.set_range_style(
            0,
            r,
            0,
            r,
            1,
            &StylePatch {
                horizontal_align: Some(HorizontalAlign::CenterContinuous),
                vertical_align: Some(VerticalAlign::Center),
                text_rotation: Some(angle),
                shrink_to_fit: Some(true),
                reading_order: Some((r % 3) as u8),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let book = reopen(s.workbook());
    let bytes = jadawel_core::write_ods(s.workbook()).unwrap();
    let ods = parse_bytes(&bytes, Some("copy.ods"), &SecurityLimits::default()).unwrap();
    assert!(!ods.sheets[0].right_to_left);
    assert!(book.sheets[0].merged_cells.is_empty());
    for r in 0..7 {
        let a = style(&s, r, 0).alignment;
        let cell = book.sheets[0].get_cell(r, 0).unwrap();
        assert_eq!(book.style(cell.style_id).alignment, a);
        let cell = ods.sheets[0].get_cell(r, 0).unwrap();
        assert_eq!(
            ods.style(cell.style_id).alignment.reading_order,
            a.reading_order
        );
    }
}

#[test]
fn indent_follows_each_cell_even_with_a_shared_initial_style() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "تقرير").unwrap();
    s.set_cell_input(0, 0, 1, "Total").unwrap();
    s.set_range_style(
        0,
        0,
        0,
        0,
        1,
        &StylePatch {
            indent: Some(2),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(style(&s, 0, 0).alignment.horizontal, HorizontalAlign::Right);
    assert_eq!(style(&s, 0, 1).alignment.horizontal, HorizontalAlign::Left);
    s.set_range_style(
        0,
        0,
        0,
        0,
        1,
        &StylePatch {
            indent: Some(3),
            reading_order: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(style(&s, 0, 0).alignment.horizontal, HorizontalAlign::Left);
}
