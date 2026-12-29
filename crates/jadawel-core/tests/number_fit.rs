//! A part of a number is never drawn: it is rounded, or `####` takes its place.
use jadawel_core::edit::StylePatch;
use jadawel_core::layout::{DisplayCommand, DisplayList, Viewport};
use jadawel_core::model::MergedRange;
use jadawel_core::rules::{RuleSpec, RuleTest};
use jadawel_core::table::DxfStyle;
use jadawel_core::text::{MetricTextMeasurer, TextMeasurer};
use jadawel_core::{EditSession, GridLayout, Sheet, SourceFormat, Workbook};
use std::sync::Arc;

fn session(rtl: bool) -> EditSession {
    let mut wb = Workbook::new("a", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Sheet1");
    sheet.right_to_left = rtl;
    wb.sheets = vec![sheet];
    let mut s = EditSession::from_workbook(wb);
    s.set_text_measurer(Arc::new(MetricTextMeasurer));
    s
}

fn frame(s: &mut EditSession, zoom: f32) -> DisplayList {
    let rules = s.rules(0);
    let book = s.workbook();
    let mut layout = GridLayout::for_sheet(&book.sheets[0]);
    layout.set_rules(rules);
    let view = Viewport {
        zoom,
        width: 1200.0,
        ..Viewport::default()
    };
    layout.build_display_list(book, &book.sheets[0], &view, &MetricTextMeasurer)
}

/// The texts of a frame. Each is checked: it is inside of what is drawn of its cell.
fn texts(s: &mut EditSession, zoom: f32) -> Vec<String> {
    let list = frame(s, zoom);
    let mut texts = Vec::new();
    for command in &list.commands {
        if let DisplayCommand::DrawText {
            rect,
            clip_rect,
            text,
            style,
            ..
        } = command
        {
            let width = MetricTextMeasurer.measure(text, style, None).width;
            // The renderer keeps five pixels free on both sides.
            assert!(width <= rect.w - 10.0 + 0.01, "{text} at {zoom}");
            let (left, right) = (rect.x + 5.0, rect.right() - 5.0);
            assert!(
                left >= clip_rect.x - 0.01 && right <= clip_rect.right() + 0.01,
                "{text} at {zoom}: {rect:?} {clip_rect:?}"
            );
            texts.push(text.clone());
        }
    }
    texts
}

fn format(s: &mut EditSession, row: u32, col: u32, code: &str) {
    let patch = StylePatch {
        num_fmt_code: Some(Some(code.into())),
        ..StylePatch::default()
    };
    s.set_range_style(0, row, col, row, col, &patch).unwrap();
}

#[test]
fn a_number_is_whole_rounded_or_not_there() {
    for rtl in [false, true] {
        let mut s = session(rtl);
        for (row, code) in ["General", "#,##0.00", "dd/mm/yyyy"]
            .into_iter()
            .enumerate()
        {
            s.set_cell_input(0, row as u32, 1, "46387.125").unwrap();
            format(&mut s, row as u32, 1, code);
        }
        for width in 20..=120 {
            s.set_col_widths(0, 1..=1, width as f32).unwrap();
            for zoom in [0.5, 1.0, 1.75, 4.0] {
                let texts = texts(&mut s, zoom);
                assert_eq!(texts.len(), 3);
                let is_cut = |text: &str| text.chars().all(|c| c == '#');
                let general = ["46387.125", "46387.13", "46387.1", "46387", "5E+04"];
                assert!(
                    general.contains(&texts[0].as_str()) || is_cut(&texts[0]),
                    "{texts:?}"
                );
                assert!(texts[1] == "46,387.13" || is_cut(&texts[1]), "{texts:?}");
                assert!(texts[2] == "31/12/2026" || is_cut(&texts[2]), "{texts:?}");
                let cut = texts.iter().filter(|text| is_cut(text)).count();
                assert_eq!(frame(&mut s, zoom).cut_numbers.len(), cut);
                match width {
                    20 => assert_eq!(cut, 3),
                    120 => assert_eq!(cut, 0),
                    _ => {}
                }
            }
        }
    }
}

/// With these formats the text is the same as without one. A rounded number would still say
/// something that the format does not.
#[test]
fn a_number_with_a_format_is_never_rounded() {
    let numbers = [("0", "123456789"), ("0.00", "12.34")];
    let mut s = session(false);
    for (row, (code, number)) in numbers.into_iter().enumerate() {
        for col in 0..3 {
            s.set_cell_input(0, row as u32, col, number).unwrap();
        }
        // The first has its own format, the second gets it from a rule.
        format(&mut s, row as u32, 0, code);
        let rule = RuleSpec {
            test: RuleTest::Formula("TRUE".into()),
            format: DxfStyle {
                num_fmt_code: Some(code.into()),
                ..DxfStyle::default()
            },
            stop: false,
        };
        let area = MergedRange::clamped(row as u32, 1, row as u32, 1);
        s.add_format_rule(0, &[area], &rule).unwrap();
    }
    let mut rounded = [false; 2];
    for width in 20..=100 {
        s.set_col_widths(0, 0..=2, width as f32).unwrap();
        for zoom in [0.5, 1.0, 1.75, 4.0] {
            let texts = texts(&mut s, zoom);
            assert_eq!(texts.len(), 6);
            for (row, (code, number)) in numbers.into_iter().enumerate() {
                let is_cut = |text: &str| text.chars().all(|c| c == '#');
                let cells = &texts[row * 3..row * 3 + 3];
                for text in &cells[..2] {
                    assert!(text == number || is_cut(text), "{code}, {width}: {text}");
                }
                rounded[row] |= cells[2] != number && !is_cut(&cells[2]);
            }
        }
    }
    assert_eq!(rounded, [true; 2]);
}

/// The cells beside it are empty, and still the number stays in its own.
#[test]
fn a_number_does_not_run_into_the_next_cell_but_a_text_does() {
    let mut s = session(false);
    format(&mut s, 0, 1, "#,##0.00");
    s.set_cell_input(0, 0, 1, "1234567.5").unwrap();
    s.set_cell_input(0, 1, 1, "A text that is wider than its column")
        .unwrap();
    s.set_col_widths(0, 1..=1, 50.0).unwrap();
    let list = frame(&mut s, 1.0);
    assert_eq!(list.cut_numbers, [(0, 1)]);
    let clips = list.commands.iter().filter_map(|c| match c {
        DisplayCommand::DrawText { clip_rect, .. } => Some(clip_rect.w),
        _ => None,
    });
    let clips: Vec<f32> = clips.collect();
    assert!(clips[0] <= 50.0 && clips[1] > 100.0, "{clips:?}");
}

#[test]
fn a_merged_cell_uses_all_of_its_columns() {
    let mut s = session(true);
    format(&mut s, 0, 0, "#,##0.00");
    s.set_cell_input(0, 0, 0, "1234567.5").unwrap();
    s.set_col_widths(0, 0..=2, 40.0).unwrap();
    assert_eq!(frame(&mut s, 1.0).cut_numbers, [(0, 0)]);
    s.merge_cells(0, 0, 0, 0, 2).unwrap();
    assert_eq!(texts(&mut s, 1.0), ["1,234,567.50"]);
    s.set_col_widths(0, 0..=2, 20.0).unwrap();
    assert_eq!(frame(&mut s, 1.0).cut_numbers, [(0, 0)]);
}

/// What the note of such a cell recommends has to help.
#[test]
fn a_fitted_column_shows_every_number() {
    let mut s = session(false);
    for (row, (code, number)) in [
        ("General", "0.123456789"),
        ("#,##0.00", "-9876543.21"),
        ("dddd, d mmmm yyyy", "46387"),
        ("0%", "12345"),
    ]
    .into_iter()
    .enumerate()
    {
        format(&mut s, row as u32, 0, code);
        s.set_cell_input(0, row as u32, 0, number).unwrap();
    }
    let wrapped = StylePatch {
        wrap_text: Some(true),
        ..StylePatch::default()
    };
    s.set_range_style(0, 1, 0, 1, 0, &wrapped).unwrap();
    // An icon takes a part of the room.
    let rule = RuleSpec {
        test: RuleTest::icons("3TrafficLights1"),
        format: DxfStyle::default(),
        stop: false,
    };
    let area = MergedRange::clamped(0, 0, 3, 0);
    s.add_format_rule(0, &[area], &rule).unwrap();
    s.set_col_widths(0, 0..=0, 25.0).unwrap();
    assert_eq!(frame(&mut s, 1.0).cut_numbers.len(), 4);
    s.fit_cols(0, 0..=0).unwrap();
    let list = frame(&mut s, 1.0);
    assert!(list.cut_numbers.is_empty(), "{:?}", list.cut_numbers);
    let icons = list.commands.iter();
    let icons = icons.filter(|c| matches!(c, DisplayCommand::DrawIcon { .. }));
    assert_eq!(icons.count(), 4);
    let texts = texts(&mut s, 1.0);
    assert!(texts.contains(&"-9,876,543.21".to_owned()), "{texts:?}");
}

#[test]
fn a_column_grows_for_a_long_number_that_is_typed() {
    let mut s = session(false);
    let width = |s: &EditSession, col: u32| s.workbook().sheets[0].col_width_px(col);
    let usual = width(&s, 0);
    s.set_cell_input(0, 0, 0, "12345678901").unwrap();
    assert!(width(&s, 0) > usual);
    assert_eq!(texts(&mut s, 1.0), ["12345678901"]);
    assert!(s.undo());
    assert_eq!(width(&s, 0), usual);
    // Decimals are rounded instead.
    s.set_cell_input(0, 0, 1, "3.14159265358").unwrap();
    assert_eq!(width(&s, 1), usual);
    assert!(texts(&mut s, 1.0)[0].starts_with("3.14"));
}

#[test]
fn pasted_numbers_grow_only_automatic_columns_in_the_paste_step() {
    use jadawel_core::{model::MergedRange, Clip, PasteMode};
    let mut s = session(false);
    let width = |s: &EditSession, col: u32| s.workbook().sheets[0].col_width_px(col);
    let usual = width(&s, 0);
    s.set_col_width(0, 1, 40.).unwrap();
    let clip =
        Clip::from_text("1\t12345678901\tlong text that overflows\n12345678901\t2\tmore").unwrap();
    s.paste(0, MergedRange::clamped(0, 0, 0, 0), &clip, PasteMode::All)
        .unwrap();
    assert!(width(&s, 0) > usual);
    assert_eq!((width(&s, 1), width(&s, 2)), (40., usual));
    assert!(s.undo());
    assert_eq!(width(&s, 0), usual);
    assert!(s.workbook().sheets[0].get_cell(1, 0).is_none());
    assert!(s.redo());
    assert!(width(&s, 0) > usual);
}

#[test]
fn pasted_formulas_and_merged_numbers_leave_the_column_alone() {
    use jadawel_core::{Clip, PasteMode};
    let mut s = session(false);
    let width = s.workbook().sheets[0].col_width_px(0);
    s.merge_cells(0, 0, 0, 0, 1).unwrap();
    s.paste(
        0,
        MergedRange::clamped(0, 0, 0, 0),
        &Clip::from_text("12345678901").unwrap(),
        PasteMode::All,
    )
    .unwrap();
    assert_eq!(s.workbook().sheets[0].col_width_px(0), width);
    s.set_cell_input(0, 1, 1, "=12345678901").unwrap();
    let wb = s.workbook();
    let clip = Clip::copy(wb, &wb.sheets[0], MergedRange::clamped(1, 1, 1, 1));
    s.paste(0, MergedRange::clamped(1, 0, 1, 0), &clip, PasteMode::All)
        .unwrap();
    assert_eq!(s.workbook().sheets[0].col_width_px(0), width);
}
