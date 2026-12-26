// SPDX-License-Identifier: MPL-2.0
//! Regions where `1,5` is one and a half: what is typed and shown there, and that the file
//! has the standard signs.
use jadawel_core::edit::ReplaceIn;
use jadawel_core::model::Color;
use jadawel_core::model::FindOptions;
use jadawel_core::rules::{Compare, Limit, ReadyLook, RuleSpec, RuleTest};
use jadawel_core::table::DxfStyle;
use jadawel_core::typing::{Region, COMMA_MESSAGE};
use jadawel_core::{CellError, CellValue, Clip, EditSession, PasteMode, TableCreateOptions};

mod cells;
use cells::*;

fn german() -> Region {
    Region {
        has_decimal_comma: Some(true),
        thousands: Some('.'),
        ..Default::default()
    }
}

fn book(cells: &[(&str, &str)]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.set_region(german());
    for (cell, input) in cells {
        put(&mut s, cell, input);
    }
    s
}

fn typed(s: &EditSession, cell: &str) -> String {
    let c = at(cell);
    let cell = s.workbook().sheets[0].get_cell(c.start_row, c.start_col);
    s.workbook().input_text(cell.unwrap())
}

#[test]
fn numbers_are_typed_and_shown_with_a_comma() {
    for (text, number, looks, draft) in [
        ("1,5", 1.5, "1,5", "1,5"),
        ("-0,25", -0.25, "-0,25", "-0,25"),
        ("1.234", 1234., "1.234", "1234"),
        ("1.234,56", 1234.56, "1.234,56", "1234,56"),
        ("12,5%", 0.125, "12,50%", "12,5%"),
        ("42", 42., "42", "42"),
    ] {
        let s = book(&[("A1", text)]);
        assert_eq!(value(&s, "A1"), CellValue::Number(number), "{text}");
        assert_eq!(shown(&s, "A1"), looks, "{text}");
        assert_eq!(typed(&s, "A1"), draft, "{text}");
        // Typed again, it is the same number.
        let mut again = book(&[("A1", text)]);
        put(&mut again, "A1", draft);
        assert_eq!(value(&again, "A1"), CellValue::Number(number), "{draft}");
    }
}

#[test]
fn only_the_number_in_a_format_changes() {
    let wb = book(&[]);
    let show = |code: &str, n: f64| {
        let value = CellValue::Number(n);
        wb.workbook().format_with_code(&value, code).text
    };
    assert_eq!(
        show("#,##0.00\" approx. a,b\"", 1234.5),
        "1.234,50 approx. a,b"
    );
    assert_eq!(show("0.00E+00", 12345.), "1,23E+04");
    assert_eq!(show("General\" kg.\"", 1.5), "1,5 kg.");
    assert_eq!(show("dd.mm.yyyy", 46_387.), "31.12.2026");
    // Millions, with the comma of the file as the sign for it.
    assert_eq!(show("0.0,,", 1_500_000.), "1,5");
}

#[test]
fn formulas_have_a_semicolon_and_the_file_has_a_comma() {
    let mut s = book(&[
        ("A1", "2,345"),
        ("B1", "=ROUND(A1;1)+0,5"),
        ("C1", "=SUM({1,5\\2;3\\4})"),
    ]);
    assert_eq!(formula(&s, "B1"), "ROUND(A1,1)+0.5");
    assert_eq!(formula(&s, "C1"), "SUM({1.5,2;3,4})");
    assert_eq!(typed(&s, "B1"), "=ROUND(A1;1)+0,5");
    assert_eq!(typed(&s, "C1"), "=SUM({1,5\\2;3\\4})");
    assert_eq!(value(&s, "B1"), CellValue::Number(2.8));
    assert_eq!(value(&s, "C1"), CellValue::Number(10.5));
    // Saved and read again, it is the same workbook.
    let file = reopened(s.workbook());
    let cell = file.sheets[0].get_cell(0, 1).unwrap();
    assert_eq!(cell.formula.as_deref(), Some("ROUND(A1,1)+0.5"));
    // `1.5` is not guessed, and the cell stays as it was.
    let error = s.set_cell_input(0, 0, 1, "=A1*1.5").unwrap_err();
    assert!(error.to_string().contains(COMMA_MESSAGE), "{error}");
    assert_eq!(formula(&s, "B1"), "ROUND(A1,1)+0.5");
}

/// Formulas from a book or a web page often have commas between the arguments.
#[test]
fn a_comma_after_a_cell_stands_between_arguments() {
    let mut s = book(&[
        ("A1", "2,345"),
        ("A2", "1"),
        ("B1", "=ROUND(A1,2)"),
        ("B2", "=ROUND(SUM(A1:A2),2)"),
        ("B3", "=EDATE(A2,3)"),
        ("B4", "=ROUND(,5;0)"),
    ]);
    assert_eq!(formula(&s, "B1"), "ROUND(A1,2)");
    assert_eq!(formula(&s, "B2"), "ROUND(SUM(A1:A2),2)");
    assert_eq!(formula(&s, "B3"), "EDATE(A2,3)");
    assert_eq!(formula(&s, "B4"), "ROUND(.5,0)");
    assert_eq!(value(&s, "B4"), CellValue::Number(1.));
    let clip = Clip::from_text("=EOMONTH(A2,0)\n").unwrap();
    paste(&mut s, "B5", &clip);
    assert_eq!(formula(&s, "B5"), "EOMONTH(A2,0)");
    // Two arguments or three: nobody knows, so it is not guessed.
    let error = s.set_cell_input(0, 5, 1, "=SUM(A1,5,2)").unwrap_err();
    assert!(error.to_string().contains(COMMA_MESSAGE), "{error}");
}

#[test]
fn a_condition_with_a_comma_is_not_counted_wrong() {
    let cells = [("A1", "1,5"), ("A2", "2,5"), ("A3", "Feige, rot")];
    let unknown = CellValue::Error(CellError::Unknown);
    for (typed, wanted) in [
        ("=COUNTIF(A1:A9;\">1,5\")", unknown.clone()),
        ("=COUNTIFS(A1:A9;\">1,5\")", unknown.clone()),
        ("=SUMIF(A1:A9;\">1,5\")", unknown.clone()),
        ("=AVERAGEIF(A1:A9;\">1,5\")", unknown.clone()),
        ("=COUNTIF(A1:A9;\"1,5\")", unknown),
        // No number here can be meant.
        ("=COUNTIF(A1:A9;\"7,5\")", CellValue::Number(0.)),
        ("=COUNTIF(A1:A9;\"feige, rot\")", CellValue::Number(1.)),
        ("=COUNTIF(A1:A9;\">1.5\")", CellValue::Number(1.)),
        ("=COUNTIF(A1:A9;\">\"&A1)", CellValue::Number(1.)),
    ] {
        let mut s = book(&cells);
        put(&mut s, "C1", typed);
        assert_eq!(value(&s, "C1"), wanted, "{typed}");
    }
}

#[test]
fn numbers_are_typed_as_they_are_shown() {
    let french = Region {
        thousands: Some('\u{202f}'),
        ..german()
    };
    let swiss = Region {
        has_decimal_comma: Some(false),
        thousands: Some('’'),
        ..Default::default()
    };
    let cases = [
        (french, "١٬٢٣٤٫٥", "1\u{a0}234,50"),
        (swiss, "1'234.5", "1’234.50"),
    ];
    for (region, text, looks) in cases {
        let mut s = EditSession::new_blank(false);
        s.set_region(region);
        put(&mut s, "A1", text);
        put(&mut s, "A2", looks);
        paste(&mut s, "A3", &Clip::from_text(looks).unwrap());
        for cell in ["A1", "A2", "A3"] {
            assert_eq!(value(&s, cell), CellValue::Number(1234.5), "{cell} {text}");
        }
        for cell in ["A1", "A2"] {
            assert_eq!(shown(&s, cell), looks, "{cell} {text}");
        }
    }
}

#[test]
fn a_number_in_a_table_header_looks_as_in_a_cell() {
    let mut s = book(&[("A1", "Zahl"), ("A2", "1"), ("C1", "1,5")]);
    s.create_table(0, 0, 0, 1, 0, TableCreateOptions::default())
        .unwrap();
    let clip = copy(&s, "C1");
    paste(&mut s, "A1", &clip);
    assert_eq!(value(&s, "A1"), CellValue::text("1,5"));
}

#[test]
fn replacing_reads_what_it_shows() {
    let mut s = book(&[("A1", "1,5"), ("A2", "=ROUND(1,25;1)")]);
    let options = FindOptions {
        formulas: true,
        ..Default::default()
    };
    s.replace("1,", "2,", options, ReplaceIn::Sheet(0)).unwrap();
    assert_eq!(value(&s, "A1"), CellValue::Number(2.5));
    assert_eq!(formula(&s, "A2"), "ROUND(2.25,1)");
}

#[test]
fn pasted_text_is_read_like_typed_text() {
    let mut s = book(&[]);
    let clip = Clip::from_text("1,5\t1.234,5\t1.5\t=ROUND(1,25;1)\n").unwrap();
    s.paste(0, at("A1"), &clip, PasteMode::All).unwrap();
    assert_eq!(value(&s, "A1"), CellValue::Number(1.5));
    assert_eq!(value(&s, "B1"), CellValue::Number(1234.5));
    assert_eq!(value(&s, "C1"), CellValue::text("1.5"));
    assert_eq!(formula(&s, "D1"), "ROUND(1.25,1)");
    // The way out has the same signs.
    let clip = copy(&s, "A1:B1");
    let html = clip.to_html(s.workbook(), "a");
    assert!(html.contains(">1,5<"), "{html}");
}

#[test]
fn rules_have_the_signs_too() {
    let mut s = book(&[("A1", "1,5"), ("A2", "2,5")]);
    let spec = |test| RuleSpec {
        test,
        format: ReadyLook::RedFillDarkText.format(),
        stop: false,
    };
    let above = RuleTest::Compare(Compare::Greater, "1,75".into(), String::new());
    let formula = RuleTest::Formula("=ROUND(A1;1)>1,5".into());
    for test in [&above, &formula] {
        let spec = spec(test.clone());
        s.add_format_rule(0, &[at("A1:A2")], &spec).unwrap();
    }
    let rules = s.format_rules(0);
    assert_eq!(rules[1].spec.test, above);
    assert_eq!(rules[0].spec.test, formula);
    let bytes = jadawel_core::write_xlsx(s.workbook()).unwrap();
    let mut read = EditSession::open(&bytes, Some("a.xlsx"), &Default::default()).unwrap();
    // Without a region the same rules have the standard signs.
    let tests = |s: &EditSession| -> Vec<RuleTest> {
        s.format_rules(0).into_iter().map(|r| r.spec.test).collect()
    };
    let standard = RuleTest::Compare(Compare::Greater, "1.75".into(), String::new());
    let wanted = [RuleTest::Formula("=ROUND(A1,1)>1.5".into()), standard];
    assert_eq!(tests(&read), wanted);
    read.set_region(german());
    assert_eq!(tests(&read), [formula, above]);
}

#[test]
fn shares_in_rules_have_the_signs_too() {
    let mut s = book(&[("A1", "1"), ("A2", "2")]);
    let scale = RuleTest::Scale(vec![
        (Limit::Percent("12,5".into()), Color::rgb(1, 2, 3)),
        (Limit::Percentile("87,5".into()), Color::rgb(4, 5, 6)),
    ]);
    let spec = RuleSpec {
        test: scale.clone(),
        format: DxfStyle::default(),
        stop: false,
    };
    s.add_format_rule(0, &[at("A1:A2")], &spec).unwrap();
    assert_eq!(s.format_rules(0)[0].spec.test, scale);
    // What is read can be written again.
    let clip = copy(&s, "A1");
    assert_eq!(paste(&mut s, "C1", &clip).rules_left, 0);
    assert!(s.format_rules(0).iter().all(|rule| rule.spec.test == scale));
    s.set_region(Region::default());
    let standard = Limit::Percent("12.5".into());
    let RuleTest::Scale(points) = &s.format_rules(0)[0].spec.test else {
        panic!("not a scale");
    };
    assert_eq!(points[0].0, standard);
}

#[test]
fn a_filter_keeps_the_values_of_the_file() {
    let mut s = book(&[("A1", "Zahl"), ("A2", "1,5"), ("A3", "2,5")]);
    filter(&mut s, "A1:A3", 0, &["1.5"]);
    let hidden = |s: &EditSession, row| s.workbook().sheets[0].filtered_out(row);
    assert!(!hidden(&s, 1) && hidden(&s, 2));
    // The same file in another region.
    s.set_region(Region::default());
    assert_eq!(shown(&s, "A2"), "1.5");
    assert!(!hidden(&s, 1) && hidden(&s, 2));
}

#[test]
fn custom_grouping_is_read_in_numbers_and_percentages() {
    let mut s = EditSession::new_blank(true);
    s.set_region(Region {
        thousands: Some('_'),
        ..german()
    });
    put(&mut s, "A1", "1_234,5");
    assert_eq!(value(&s, "A1"), CellValue::Number(1234.5));
    put(&mut s, "A2", "1_250,5%");
    assert_eq!(value(&s, "A2"), CellValue::Number(12.505));
}

#[test]
fn comma_csv_is_explicit_and_preserves_identifiers_and_text() {
    use jadawel_core::parser::parse_bytes_with_csv_region;
    let read = |bytes: &[u8], name: &str, region| {
        let wb =
            parse_bytes_with_csv_region(bytes, Some(name), &Default::default(), region).unwrap();
        EditSession::from_workbook(wb)
    };
    let standard = read(b"1.234,5", "data.csv", None);
    assert_eq!(value(&standard, "A1"), CellValue::Number(1.234));
    assert_eq!(value(&standard, "B1"), CellValue::Number(5.));
    let local = read(
        "1.234,5;١٢٫٥٪;0012;9007199254740993;1.5;\"a;b\";=1+1;1,5e2".as_bytes(),
        "data.CSV",
        Some(german()),
    );
    assert_eq!(value(&local, "A1"), CellValue::Number(1234.5));
    assert_eq!(value(&local, "B1"), CellValue::Number(0.125));
    for (cell, text) in [
        ("C1", "0012"),
        ("D1", "9007199254740993"),
        ("E1", "1.5"),
        ("F1", "a;b"),
        ("G1", "=1+1"),
    ] {
        assert_eq!(value(&local, cell), CellValue::Text(text.into()));
    }
    assert_eq!(value(&local, "H1"), CellValue::Number(150.));
    let french = Region {
        thousands: Some('\u{202f}'),
        ..german()
    };
    let tsv = read("1\u{202f}234,5\t-0,5".as_bytes(), "data.tsv", Some(french));
    assert_eq!(value(&tsv, "A1"), CellValue::Number(1234.5));
    assert_eq!(value(&tsv, "B1"), CellValue::Number(-0.5));
}

#[test]
fn comma_export_round_trips_without_changing_the_standard_export() {
    use jadawel_core::{write_delimited, CsvExportOptions};
    let s = book(&[
        ("A1", "-1,5"),
        ("B1", "12,5%"),
        ("C1", "'=1+1"),
        ("D1", "a;b"),
    ]);
    for (name, delimiter) in [("data.csv", b';'), ("data.tsv", b'\t')] {
        let output = write_delimited(
            s.workbook(),
            0,
            CsvExportOptions {
                delimiter,
                decimal_comma: true,
                neutralize_formula_injection: true,
                utf8_bom: false,
                ..Default::default()
            },
        )
        .unwrap();
        let text = std::str::from_utf8(&output).unwrap();
        assert!(text.starts_with("-1,5"));
        assert!(text.contains("12,50%"));
        assert!(text.contains("'=1+1"));
        let wb = jadawel_core::parser::parse_bytes_with_csv_region(
            &output,
            Some(name),
            &Default::default(),
            Some(german()),
        )
        .unwrap();
        let again = EditSession::from_workbook(wb);
        for cell in ["A1", "B1", "D1"] {
            assert_eq!(value(&again, cell), value(&s, cell));
        }
    }
    let bytes = write_delimited(s.workbook(), 0, CsvExportOptions::default()).unwrap();
    assert!(std::str::from_utf8(&bytes).unwrap().contains("-1.5,12.50%"));
}
