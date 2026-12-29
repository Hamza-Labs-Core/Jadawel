// SPDX-License-Identifier: MPL-2.0
//! What conditional formatting makes of the cells of a file.
use std::sync::Arc;
use std::time::{Duration, Instant};

use jadawel_core::layout::{DisplayCommand, GridLayout, Viewport};
use jadawel_core::model::{Cell, CellValue, Color};
use jadawel_core::rules::{Look, Shape};
use jadawel_core::{EditSession, MetricTextMeasurer};

mod package;
use package::{Package, ARABIC, SALES};

const RED: Color = Color::rgb(255, 199, 206);
const GREEN: Color = Color::rgb(198, 239, 206);

/// The formats of the rules: a red fill with bold text, a green fill, and one for numbers.
const FORMATS: &str = r#"<dxfs count="3"><dxf><font><b/><color rgb="FF9C0006"/></font><fill><patternFill><bgColor rgb="FFFFC7CE"/></patternFill></fill></dxf><dxf><font><color rgb="FF006100"/></font><fill><patternFill><bgColor rgb="FFC6EFCE"/></patternFill></fill></dxf><dxf><numFmt numFmtId="170" formatCode="0.0&quot; km&quot;"/></dxf></dxfs>"#;

/// Rules for a part of the first sheet, where A is 1 to 10 and B is 10 to 100.
fn file(blocks: &[(&str, &str)]) -> Package {
    let xml: String = blocks
        .iter()
        .map(|(area, rules)| {
            format!(r#"<conditionalFormatting sqref="{area}">{rules}</conditionalFormatting>"#)
        })
        .collect();
    Package::new()
        .replace("xl/styles.xml", r#"<dxfs count="0"/>"#, FORMATS)
        .after(SALES, "</sheetData>", &xml)
}

fn open(package: &Package) -> EditSession {
    EditSession::open(&package.bytes(), Some("a.xlsx"), &Default::default()).unwrap()
}

fn rules(area: &str, rules: &str) -> EditSession {
    open(&file(&[(area, rules)]))
}

fn put(s: &mut EditSession, cell: &str, text: &str) {
    let (row, col) = place(cell);
    s.set_cell_input(0, row, col, text).unwrap();
}

fn place(cell: &str) -> (u32, u32) {
    let area = jadawel_core::model::parse_range_ref(cell).unwrap();
    (area.start_row, area.start_col)
}

fn look(s: &mut EditSession, cell: &str) -> Option<Arc<Look>> {
    let rules = s.rules(0)?;
    rules.look(s.workbook(), place(cell))
}

fn fill(s: &mut EditSession, cell: &str) -> Option<Color> {
    look(s, cell)?.format.fill_color
}

/// The rows of column A or B that have a fill.
fn filled(s: &mut EditSession, column: &str) -> Vec<u32> {
    let has_fill = |row: &u32| fill(s, &format!("{column}{row}")).is_some();
    (1..=10).filter(has_fill).collect()
}

fn cell_is(operator: &str, formulas: &[&str]) -> String {
    let formulas: String = formulas
        .iter()
        .map(|f| format!("<formula>{f}</formula>"))
        .collect();
    format!(
        r#"<cfRule type="cellIs" dxfId="0" priority="1" operator="{operator}">{formulas}</cfRule>"#
    )
}

#[test]
fn values_are_compared() {
    for (operator, formulas, expected) in [
        ("greaterThan", &["8"][..], &[9, 10][..]),
        ("greaterThanOrEqual", &["8"], &[8, 9, 10]),
        ("lessThan", &["3"], &[1, 2]),
        ("lessThanOrEqual", &["3"], &[1, 2, 3]),
        ("equal", &["4"], &[4]),
        ("notEqual", &["4"], &[1, 2, 3, 5, 6, 7, 8, 9, 10]),
        ("between", &["4", "6"], &[4, 5, 6]),
        ("notBetween", &["2", "9"], &[1, 10]),
        ("equal", &["$B$1/2"], &[5]),
        // The limits are the wrong way round, and there is no such comparison.
        ("between", &["6", "4"], &[]),
        ("near", &["6"], &[]),
    ] {
        let mut s = rules("A1:A10", &cell_is(operator, formulas));
        assert_eq!(filled(&mut s, "A"), expected, "{operator} {formulas:?}");
    }
}

#[test]
fn a_relative_name_is_based_on_each_formatted_cell() {
    let rule = r#"<cfRule type="expression" dxfId="0" priority="1"><formula>Beside&gt;75</formula></cfRule>"#;
    let mut wb = rules("A3:A10", rule).workbook().clone();
    wb.defined_names.insert("Beside".into(), "B1".into());
    let mut s = EditSession::from_workbook(wb);
    assert_eq!(filled(&mut s, "A"), [8, 9, 10]);
    put(&mut s, "B4", "80");
    put(&mut s, "B9", "0");
    assert_eq!(filled(&mut s, "A"), [4, 8, 10]);
}

#[test]
fn a_formula_is_worked_out_for_each_cell() {
    let rule = |formula: &str| {
        format!(
            r#"<cfRule type="expression" dxfId="0" priority="1"><formula>{formula}</formula></cfRule>"#
        )
    };
    for (formula, expected) in [
        ("MOD(A1,2)=0", &[2, 4, 6, 8, 10][..]),
        ("$B1&gt;75", &[8, 9, 10]),
        ("A1=MAX($A$1:$A$10)", &[10]),
        ("COUNTIF($A$1:$A$10,\"&gt;\"&amp;A1)&lt;2", &[9, 10]),
        ("ROW()=3", &[3]),
        ("1/0", &[]),
        ("NOSUCHTHING(A1)", &[]),
        ("\"yes\"", &[]),
    ] {
        let mut s = rules("A1:A10", &rule(formula));
        assert_eq!(filled(&mut s, "A"), expected, "{formula}");
    }
    // The first cell of the area is the one that the formula is for.
    let mut s = rules("A3:A10", &rule("A3=5"));
    assert_eq!(filled(&mut s, "A"), [5]);
    // Programs do not agree which one it is here.
    let mut s = rules("A3:A5 B1:B2", &rule("A3&gt;0"));
    assert!(filled(&mut s, "A").is_empty());
}

#[test]
fn an_edit_changes_what_a_rule_shows() {
    let mut s = rules("A1:A10", &cell_is("greaterThan", &["$B$1"]));
    assert!(filled(&mut s, "A").is_empty());
    put(&mut s, "B1", "7");
    assert_eq!(filled(&mut s, "A"), [8, 9, 10]);
    put(&mut s, "A1", "20");
    assert_eq!(filled(&mut s, "A"), [1, 8, 9, 10]);
    assert!(s.undo());
    assert_eq!(filled(&mut s, "A"), [8, 9, 10]);
    s.insert_rows(0, 0, 1).unwrap();
    assert_eq!(filled(&mut s, "A"), [9, 10]);
    assert!(fill(&mut s, "A11").is_some());
}

#[test]
fn ranks_and_averages_need_the_whole_range() {
    for (rule, expected) in [
        (r#"type="top10" rank="3""#, &[8, 9, 10][..]),
        (r#"type="top10" rank="2" bottom="1""#, &[1, 2]),
        (r#"type="top10" rank="25" percent="1""#, &[9, 10]),
        (r#"type="top10" rank="5" percent="1""#, &[10]),
        (r#"type="aboveAverage""#, &[6, 7, 8, 9, 10]),
        (r#"type="aboveAverage" aboveAverage="0""#, &[1, 2, 3, 4, 5]),
        (r#"type="aboveAverage" stdDev="1""#, &[9, 10]),
    ] {
        let rule = format!(r#"<cfRule {rule} dxfId="0" priority="1"/>"#);
        let mut s = rules("A1:A10", &rule);
        assert_eq!(filled(&mut s, "A"), expected, "{rule}");
        // An error is somewhere in that order, but nobody knows where.
        put(&mut s, "A5", "=1/0");
        assert!(filled(&mut s, "A").is_empty(), "{rule}");
    }
    let rule = r#"<cfRule type="top10" rank="1" dxfId="0" priority="1"/>"#;
    let mut s = rules("A1:A10", rule);
    put(&mut s, "A2", "10");
    assert_eq!(filled(&mut s, "A"), [2, 10]);
}

#[test]
fn values_that_are_there_twice_are_found() {
    let rule = |kind: &str| format!(r#"<cfRule type="{kind}" dxfId="0" priority="1"/>"#);
    for (kind, expected) in [
        ("duplicateValues", &[1, 2, 5, 6][..]),
        ("uniqueValues", &[7, 8, 9, 10]),
    ] {
        let mut s = rules("A1:A10", &rule(kind));
        for (cell, text) in [
            ("A1", "Dates"),
            ("A2", "dates"),
            ("A3", ""),
            ("A4", ""),
            ("A5", "6"),
        ] {
            put(&mut s, cell, text);
        }
        assert_eq!(filled(&mut s, "A"), expected, "{kind}");
        // A text that looks like a number: nobody knows whether it is one here.
        put(&mut s, "A9", "'10");
        let left = |row: &u32| ![9, 10].contains(row);
        let expected: Vec<u32> = expected.iter().copied().filter(left).collect();
        assert_eq!(filled(&mut s, "A"), expected, "{kind}");
    }
}

#[test]
fn the_first_rule_wins_and_can_stop_the_others() {
    let two = |first: &str, second: &str, stop: &str| {
        format!(
            r#"<cfRule type="expression" dxfId="1" priority="2"><formula>{second}</formula></cfRule><cfRule type="expression" dxfId="0" priority="1"{stop}><formula>{first}</formula></cfRule>"#
        )
    };
    let mut s = rules("A1:A10", &two("A1&gt;5", "A1&gt;3", ""));
    let fills = [3, 4, 6].map(|row| fill(&mut s, &format!("A{row}")));
    assert_eq!(fills, [None, Some(GREEN), Some(RED)]);
    // The second one still gives what the first one leaves open.
    let distance =
        r#"<cfRule type="expression" dxfId="2" priority="2"><formula>TRUE</formula></cfRule>"#;
    let first =
        |stop: &str| cell_is("greaterThan", &["5"]).replace("<cfRule", &format!("<cfRule{stop}"));
    let mut s = rules("A1:A10", &(first("") + distance));
    let seen = look(&mut s, "A6").unwrap();
    assert_eq!(seen.format.fill_color, Some(RED));
    assert_eq!(seen.format.num_fmt_code.as_deref(), Some("0.0\" km\""));
    let mut s = rules("A1:A10", &(first(r#" stopIfTrue="1""#) + distance));
    assert_eq!(look(&mut s, "A6").unwrap().format.num_fmt_code, None);
    assert!(look(&mut s, "A5").unwrap().format.num_fmt_code.is_some());
    // Nobody knows whether an unknown rule would win, so the ones after it draw nothing.
    let mut s = rules("A1:A10", &two("NOSUCHTHING(A1)", "A1&gt;3", ""));
    assert!(filled(&mut s, "A").is_empty());
    let mut s = rules("A1:A10", &two("A1&gt;8", "NOSUCHTHING(A1)", ""));
    assert_eq!(filled(&mut s, "A"), [9, 10]);
}

fn scale(points: &str, colors: &[&str]) -> String {
    let colors: String = colors
        .iter()
        .map(|c| format!(r#"<color rgb="FF{c}"/>"#))
        .collect();
    format!(
        r#"<cfRule type="colorScale" priority="1"><colorScale>{points}{colors}</colorScale></cfRule>"#
    )
}

#[test]
fn a_color_scale_mixes_its_colors() {
    let two = r#"<cfvo type="min"/><cfvo type="max"/>"#;
    let mut s = rules("A1:A10", &scale(two, &["000000", "5A0AFF"]));
    assert_eq!(fill(&mut s, "A1"), Some(Color::rgb(0, 0, 0)));
    assert_eq!(fill(&mut s, "A4"), Some(Color::rgb(30, 3, 85)));
    assert_eq!(fill(&mut s, "A10"), Some(Color::rgb(90, 10, 255)));
    put(&mut s, "A4", "word");
    assert_eq!(fill(&mut s, "A4"), None);
    let three = r#"<cfvo type="num" val="2"/><cfvo type="percentile" val="50"/><cfvo type="percent" val="100"/>"#;
    let mut s = rules("A1:A10", &scale(three, &["FF0000", "00FF00", "0000FF"]));
    assert_eq!(fill(&mut s, "A1"), Some(Color::rgb(255, 0, 0)));
    assert_eq!(fill(&mut s, "A10"), Some(Color::rgb(0, 0, 255)));
    let middle = fill(&mut s, "A6").unwrap();
    assert!(middle.g > 200 && middle.r == 0, "{middle:?}");
    // The points are the wrong way round.
    let wrong = r#"<cfvo type="num" val="9"/><cfvo type="num" val="2"/>"#;
    let mut s = rules("A1:A10", &scale(wrong, &["000000", "FFFFFF"]));
    assert!(filled(&mut s, "A").is_empty());
}

const OLD_BAR: &str = r#"<cfRule type="dataBar" priority="1"><dataBar><cfvo type="min"/><cfvo type="max"/><color rgb="FF638EC6"/></dataBar><extLst><ext uri="{B025F937-C7B1-47D3-B67F-A62EFF666E3E}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:id>{11111111-2222-3333-4444-555555555555}</x14:id></ext></extLst></cfRule>"#;

fn newer(rules: &str, area: &str) -> String {
    format!(
        r#"<extLst><ext uri="{{78C0D931-6437-407d-A8EE-F0AAD7539E65}}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:conditionalFormattings><x14:conditionalFormatting xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main">{rules}<xm:sqref>{area}</xm:sqref></x14:conditionalFormatting></x14:conditionalFormattings></ext></extLst>"#
    )
}

#[test]
fn a_bar_is_as_long_as_its_value() {
    let blue = Color::rgb(99, 142, 198);
    let mut s = rules("A1:A10", OLD_BAR);
    let ends = |s: &mut EditSession, cell: &str| {
        let bar = look(s, cell).unwrap().bar.unwrap();
        (bar.from, bar.to, bar.color, bar.axis.is_some())
    };
    assert_eq!(ends(&mut s, "A1"), (0., 0.1, blue, false));
    assert_eq!(ends(&mut s, "A10"), (0., 0.9, blue, false));

    // The newer form of the same rule knows what is below zero.
    let bar = r#"<x14:cfRule type="dataBar" id="{11111111-2222-3333-4444-555555555555}"><x14:dataBar minLength="0" maxLength="100" gradient="0"><x14:cfvo type="autoMin"/><x14:cfvo type="autoMax"/><x14:negativeFillColor rgb="FFFF0000"/><x14:axisColor rgb="FF000000"/></x14:dataBar></x14:cfRule>"#;
    let package = file(&[("A1:A10", OLD_BAR)]).before(SALES, "</worksheet>", &newer(bar, "A1:A10"));
    let mut s = open(&package);
    assert_eq!(ends(&mut s, "A5"), (0., 0.5, blue, false));
    put(&mut s, "A1", "-10");
    assert_eq!(ends(&mut s, "A1"), (0.5, 0., Color::rgb(255, 0, 0), true));
    assert_eq!(ends(&mut s, "A5"), (0.5, 0.75, blue, true));
    assert!(!look(&mut s, "A5").unwrap().bar.unwrap().fades);
    // Without lengths of its own, it is as long as the older one.
    let short = bar.replace(r#" minLength="0" maxLength="100""#, "");
    let package =
        file(&[("A1:A10", OLD_BAR)]).before(SALES, "</worksheet>", &newer(&short, "A1:A10"));
    let mut s = open(&package);
    assert_eq!(ends(&mut s, "A10"), (0., 0.9, blue, false));
}

#[test]
fn icons_follow_their_limits() {
    let icons = |set: &str, attributes: &str, limits: &[u32]| {
        let limits: String = limits
            .iter()
            .map(|limit| format!(r#"<cfvo type="percent" val="{limit}"/>"#))
            .collect();
        format!(
            r#"<cfRule type="iconSet" priority="1"><iconSet iconSet="{set}"{attributes}>{limits}</iconSet></cfRule>"#
        )
    };
    let place =
        |s: &mut EditSession, row: u32| look(s, &format!("A{row}")).unwrap().icon.unwrap().place;
    let mut s = rules("A1:A10", &icons("3Arrows", "", &[0, 33, 67]));
    let places: Vec<u8> = (1..=10).map(|row| place(&mut s, row).0).collect();
    assert_eq!(places, [1, 1, 1, 2, 2, 2, 2, 3, 3, 3]);
    let shape = |s: &mut EditSession, cell: &str| look(s, cell).unwrap().icon.unwrap().shape;
    assert_eq!(shape(&mut s, "A1"), Shape::Arrow(180));
    assert_eq!(shape(&mut s, "A10"), Shape::Arrow(0));
    let reversed = icons("3Arrows", r#" reverse="1" showValue="0""#, &[0, 33, 67]);
    let mut s = rules("A1:A10", &reversed);
    assert_eq!(shape(&mut s, "A1"), Shape::Arrow(0));
    assert!(look(&mut s, "A1").unwrap().hides_value);
    // Every set that files can name has an icon in each place.
    for (set, count) in [
        ("3ArrowsGray", 3),
        ("3Flags", 3),
        ("3TrafficLights1", 3),
        ("3TrafficLights2", 3),
        ("3Signs", 3),
        ("3Symbols", 3),
        ("3Symbols2", 3),
        ("4Arrows", 4),
        ("4ArrowsGray", 4),
        ("4RedToBlack", 4),
        ("4Rating", 4),
        ("4TrafficLights", 4),
        ("5Arrows", 5),
        ("5ArrowsGray", 5),
        ("5Rating", 5),
        ("5Quarters", 5),
    ] {
        let limits: Vec<u32> = (0..count).map(|n| n * 100 / count).collect();
        let mut s = rules("A1:A10", &icons(set, "", &limits));
        assert_eq!(place(&mut s, 1), (1, count as u8), "{set}");
        assert_eq!(place(&mut s, 10), (count as u8, count as u8), "{set}");
    }
    let mut s = rules("A1:A10", &icons("3Hearts", "", &[0, 33, 67]));
    assert!(look(&mut s, "A1").is_none());
}

/// Rules that only newer programs write, with their format inside.
#[test]
fn a_newer_rule_can_read_another_sheet() {
    let rule = r#"<x14:cfRule type="expression" priority="1" id="{1}"><xm:f>A1&gt;'المبيعات'!$A$8</xm:f><x14:dxf><fill><patternFill><bgColor rgb="FFC6EFCE"/></patternFill></fill></x14:dxf></x14:cfRule>"#;
    let package = Package::new().before(SALES, "</worksheet>", &newer(rule, "A1:A10"));
    let mut s = open(&package);
    assert_eq!(filled(&mut s, "A"), [9, 10]);
    assert_eq!(fill(&mut s, "A9"), Some(GREEN));
}

/// What was not worked out for sure gives no color, whatever the rule.
#[test]
fn an_unknown_result_has_no_color() {
    let mut s = rules("A1:A10", &cell_is("notEqual", &["4"]));
    put(&mut s, "A2", "=NOSUCHTHING(1)");
    put(&mut s, "A3", "=A2");
    assert_eq!(filled(&mut s, "A"), [1, 5, 6, 7, 8, 9, 10]);
    let rule = r#"<cfRule type="aboveAverage" dxfId="0" priority="1"/>"#;
    let mut s = rules("A1:A10", rule);
    put(&mut s, "A2", "=NOSUCHTHING(1)");
    assert!(filled(&mut s, "A").is_empty());
}

fn commands(s: &mut EditSession, sheet: usize) -> Vec<DisplayCommand> {
    let rules = s.rules(sheet);
    let book = s.workbook();
    let mut layout = GridLayout::for_sheet(&book.sheets[sheet]);
    layout.set_rules(rules);
    let sheet = &book.sheets[sheet];
    let list = layout.build_display_list(book, sheet, &Viewport::default(), &MetricTextMeasurer);
    list.commands
}

#[test]
fn a_rule_colors_the_text_of_an_error() {
    let errors = r#"<cfRule type="containsErrors" dxfId="0" priority="1"><formula>ISERROR(A1)</formula></cfRule>"#;
    let mut s = rules("A1:A5", errors);
    put(&mut s, "A2", "=1/0");
    put(&mut s, "A7", "=1/0");
    let commands = commands(&mut s, 0);
    let colors = commands.iter().filter_map(|c| match c {
        DisplayCommand::DrawText { text, color, .. } if text == "#DIV/0!" => Some(color.unwrap()),
        _ => None,
    });
    let colors: Vec<Color> = colors.collect();
    // Without a rule or a color in the file, an error is red.
    assert_eq!(colors, [Color::rgb(156, 0, 6), Color::rgb(185, 28, 28)]);
}

#[test]
fn a_fill_that_cannot_be_shown_hides_the_later_rules_too() {
    let both = cell_is("greaterThan", &["8"])
        + &cell_is("greaterThan", &["6"]).replace(r#""0" priority="1""#, r#""1" priority="2""#);
    let mut s = rules("A1:A10", &both);
    assert_eq!(filled(&mut s, "A"), [7, 8, 9, 10]);
    let plain = r#"<patternFill><bgColor rgb="FFFFC7CE"/></patternFill>"#;
    for fill in [
        r#"<gradientFill degree="90"><stop position="0"><color rgb="FFFFFFFF"/></stop><stop position="1"><color rgb="FFFF0000"/></stop></gradientFill>"#,
        r#"<patternFill patternType="lightUp"><fgColor rgb="FFFF0000"/><bgColor rgb="FFFFC7CE"/></patternFill>"#,
    ] {
        let package = file(&[("A1:A10", &both)]).replace("xl/styles.xml", plain, fill);
        assert_eq!(filled(&mut open(&package), "A"), [7, 8], "{fill}");
    }
}

#[test]
fn a_text_knows_of_a_fill_that_is_not_drawn() {
    let gradient = r#"<fill><gradientFill degree="90"><stop position="0"><color rgb="FF102040"/></stop><stop position="1"><color rgb="FF204080"/></stop></gradientFill></fill>"#;
    let dots = r#"<fill><patternFill patternType="lightUp"/></fill>"#;
    let plain =
        r#"<fill><patternFill patternType="solid"><fgColor rgb="FF102040"/></patternFill></fill>"#;
    let bar = file(&[("A1:A10", OLD_BAR)]);
    for (package, fill, expected) in [
        (Package::new(), gradient, true),
        (Package::new(), dots, true),
        (Package::new(), plain, false),
        (bar, plain, true),
    ] {
        let styles = "xl/styles.xml";
        let package = package
            .before(styles, "</fills>", fill)
            .before(
                styles,
                "</cellXfs>",
                r#"<xf numFmtId="0" fontId="0" fillId="2" borderId="0" xfId="0" applyFill="1"/>"#,
            )
            .replace(SALES, r#"<c r="A2">"#, r#"<c r="A2" s="1">"#);
        let mut s = open(&package);
        let commands = commands(&mut s, 0);
        let found = commands.iter().find_map(|c| match c {
            DisplayCommand::DrawText {
                text, other_fill, ..
            } if text == "2" => Some(*other_fill),
            _ => None,
        });
        assert_eq!(found, Some(expected), "{fill}");
    }
}

#[test]
fn the_page_shows_what_the_rules_say() {
    let mut s = rules(
        "A1:A10",
        &(cell_is("greaterThan", &["8"])
            + r#"<cfRule type="expression" dxfId="2" priority="2"><formula>A1=2</formula></cfRule>"#),
    );
    let drawn = commands(&mut s, 0);
    let red = drawn
        .iter()
        .filter(|c| matches!(c, DisplayCommand::FillRect { color, .. } if *color == RED));
    assert_eq!(red.count(), 2);
    let text = |wanted: &str| {
        drawn.iter().find_map(|c| match c {
            DisplayCommand::DrawText {
                text,
                style,
                color,
                by_rule,
                ..
            } if text == wanted => Some((style.bold, *color, *by_rule)),
            _ => None,
        })
    };
    assert_eq!(text("9"), Some((true, Some(Color::rgb(156, 0, 6)), true)));
    assert_eq!(text("8"), Some((false, None, false)));
    assert_eq!(text("2.0 km"), Some((false, None, false)));
}

/// On a sheet from right to left, bars grow to the left and icons are on the right.
#[test]
fn negative_bars_reverse_the_gradient_on_rtl_sheets() {
    for (sheet, rtl) in [(0, false), (1, true)] {
        let mut s = open(&Package::new());
        s.set_cell_input(sheet, 0, 0, "-5").unwrap();
        let mut test = jadawel_core::rules::RuleTest::bar(Color::rgb(1, 2, 3));
        if let jadawel_core::rules::RuleTest::Bar { fades, .. } = &mut test {
            *fades = true;
        }
        let spec = jadawel_core::rules::RuleSpec {
            test,
            format: Default::default(),
            stop: false,
        };
        s.add_format_rule(
            sheet,
            &jadawel_core::read_rule_areas("A1:A10").unwrap(),
            &spec,
        )
        .unwrap();
        let drawn = commands(&mut s, sheet);
        assert!(drawn.iter().any(|c| matches!(c, DisplayCommand::DrawBar { pale_left: Some(left), color, .. } if *left != rtl && *color == Color::rgb(255,0,0))));
    }
}

#[test]
fn bars_and_icons_follow_the_sheet() {
    let icons = r#"<cfRule type="iconSet" priority="2"><iconSet><cfvo type="percent" val="0"/><cfvo type="percent" val="33"/><cfvo type="percent" val="67"/></iconSet></cfRule>"#;
    for (path, sheet) in [(SALES, 0), (ARABIC, 1)] {
        let xml = format!(
            r#"<conditionalFormatting sqref="A1:A10">{OLD_BAR}{icons}</conditionalFormatting>"#
        );
        let mut s = open(&Package::new().after(path, "</sheetData>", &xml));
        let is_rtl = s.workbook().sheets[sheet].right_to_left;
        assert_eq!(is_rtl, sheet == 1);
        let drawn = commands(&mut s, sheet);
        let bars: Vec<_> = drawn
            .iter()
            .filter_map(|c| match c {
                DisplayCommand::DrawBar {
                    rect, pale_left, ..
                } => Some((*rect, *pale_left)),
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 10);
        let (first, last) = (bars[0].0, bars[9].0);
        assert!(first.w < last.w);
        match is_rtl {
            true => assert!((first.right() - last.right()).abs() < 0.01),
            false => assert!((first.x - last.x).abs() < 0.01),
        }
        assert!(bars.iter().all(|(_, pale_left)| *pale_left == Some(is_rtl)));
        let icons = drawn.iter().filter_map(|c| match c {
            DisplayCommand::DrawIcon { rect, .. } => Some(*rect),
            _ => None,
        });
        let icons: Vec<_> = icons.collect();
        assert_eq!(icons.len(), 10);
        let near = match is_rtl {
            true => icons[0].x > last.x + last.w / 2.0,
            false => icons[0].x < last.x + last.w / 2.0,
        };
        assert!(near, "{icons:?} {last:?}");
    }
}

/// A save keeps the rules as they are, whether they were shown or not.
#[test]
fn showing_the_rules_does_not_change_the_file() {
    let package = file(&[
        ("A1:A10", OLD_BAR),
        ("B1:B10", &cell_is("lessThan", &["30"])),
    ]);
    let mut s = open(&package);
    assert_eq!(filled(&mut s, "B"), [1, 2]);
    put(&mut s, "A1", "4");
    let saved = Package::read(&jadawel_core::write_xlsx(s.workbook()).unwrap());
    let rules = |package: &Package| {
        let text = package.text(SALES).to_owned();
        text[text.find("<conditionalFormatting").unwrap()..].to_owned()
    };
    assert_eq!(rules(&saved), rules(&package));
}

/// 100,000 rows, a rule of each kind for all of them, and one that is far too slow.
#[test]
fn a_large_sheet_stays_fast() {
    let all = "A1:A1048576";
    let two = r#"<cfvo type="min"/><cfvo type="max"/>"#;
    let slow = r#"<cfRule type="expression" dxfId="0" priority="1"><formula>SUMPRODUCT(($A$1:$A$100000=A1)*($B$1:$B$100000&gt;A1))&gt;1</formula></cfRule>"#;
    let quick = [
        (all, scale(two, &["FFFFFF", "638EC6"]).replace("priority=\"1\"", "priority=\"5\"")),
        (all, r#"<cfRule type="top10" rank="10" percent="1" dxfId="0" priority="2"/>"#.into()),
        (all, r#"<cfRule type="aboveAverage" dxfId="2" priority="3"/>"#.into()),
        (all, r#"<cfRule type="expression" dxfId="0" priority="4"><formula>COUNTIF($A:$A,A1)&gt;1</formula></cfRule>"#.into()),
    ];
    for with_slow in [false, true] {
        let mut blocks: Vec<(&str, &str)> = quick.iter().map(|(a, r)| (*a, &**r)).collect();
        if with_slow {
            blocks.push(("B1:B1048576", slow));
        }
        let mut book = open(&file(&blocks)).workbook().clone();
        for row in 0..100_000 {
            for col in 0..2 {
                let cell = Cell {
                    value: CellValue::Number(f64::from(row * 2 + col)),
                    ..Cell::default()
                };
                book.sheets[0].set_cell(row, col, cell);
            }
        }
        let mut s = EditSession::from_workbook(book);
        let start = Instant::now();
        let drawn = commands(&mut s, 0);
        let first = start.elapsed();
        assert!(first < Duration::from_secs(12), "{first:?}");
        let fills = |c: &&DisplayCommand| matches!(c, DisplayCommand::FillRect { .. });
        // Without optimization there may not be enough time for every rule.
        assert!(cfg!(debug_assertions) || drawn.iter().any(|c| fills(&c)));
        // Nothing changed, so nothing is worked out again.
        let start = Instant::now();
        assert_eq!(commands(&mut s, 0), drawn);
        let again = start.elapsed();
        assert!(again < Duration::from_millis(500), "{again:?}");
        eprintln!("rules on 100,000 rows, slow rule {with_slow}: {first:?}, then {again:?}");
    }
}
