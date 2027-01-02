// SPDX-License-Identifier: MPL-2.0
//! Formulas with results in several cells, in OpenDocument files: those that fill the cells that
//! they need, those with a fixed size, and files that another program changed or damaged.
use jadawel_core::edit::StylePatch;
use jadawel_core::model::{Cell, CellError, CellValue, MergedRange, RichTextRun, Workbook};
use jadawel_core::parser::check_saved;
use jadawel_core::{parse_bytes, write_fods, write_ods, write_ots, EditSession, SecurityLimits};

use sha2::{Digest, Sha256};

mod cells;
mod package;
use cells::*;
use package::Package;

const FORMATS: [&str; 3] = ["ods", "ots", "fods"];
/// The mark of a formula that fills the cells that it needs, and the attributes of any array.
const MARK: &str = "jadawel:spill";
const ROWS: &str = "table:number-matrix-rows-spanned";
const COLS: &str = "table:number-matrix-columns-spanned";

/// 3, 9 and 5 in B2:B4 and ten times as much beside them, and a formula in F1.
fn book(first: &str, formula: &str) -> EditSession {
    let mut s = session(&[
        ("B2", "3"),
        ("C2", "30"),
        ("B3", "9"),
        ("C3", "90"),
        ("B4", "5"),
        ("C4", "50"),
    ]);
    put(&mut s, "A1", first);
    put(&mut s, "F1", formula);
    s
}

fn opened(bytes: &[u8], format: &str, limits: &SecurityLimits) -> EditSession {
    let name = format!("again.{format}");
    EditSession::from_workbook(parse_bytes(bytes, Some(&name), limits).unwrap())
}

fn written(wb: &Workbook, format: &str) -> Vec<u8> {
    let bytes = match format {
        "ods" => write_ods(wb),
        "ots" => write_ots(wb),
        _ => write_fods(wb),
    };
    bytes.unwrap()
}

fn again(wb: &Workbook, format: &str) -> EditSession {
    opened(&written(wb, format), format, &SecurityLimits::default())
}

/// The same after another program changed the cells in the file.
fn changed(wb: &Workbook, format: &str, change: impl Fn(&str) -> String) -> EditSession {
    let bytes = rewritten(&written(wb, format), format, change);
    opened(&bytes, format, &SecurityLimits::default())
}

fn rewritten(bytes: &[u8], format: &str, change: impl Fn(&str) -> String) -> Vec<u8> {
    if format == "fods" {
        return change(std::str::from_utf8(bytes).unwrap()).into_bytes();
    }
    let mut file = Package::read_all(bytes);
    let xml = change(file.text("content.xml"));
    file.parts.insert("content.xml".into(), xml.into());
    file.bytes()
}

/// A file that somebody can change here.
fn flat(s: &EditSession) -> String {
    String::from_utf8(write_fods(s.workbook()).unwrap()).unwrap()
}

fn open_flat(xml: &str) -> EditSession {
    opened(xml.as_bytes(), "fods", &SecurityLimits::default())
}

/// What F1:H4 shows, without the empty edges.
fn filled(s: &EditSession) -> String {
    let rows = (1..=4).map(|row| {
        let cells = ["F", "G", "H"].map(|col| shown(s, &format!("{col}{row}")));
        cells.join(",").trim_end_matches(',').to_owned()
    });
    let rows: Vec<String> = rows.collect();
    rows.join("|").trim_end_matches('|').to_owned()
}

fn cell_of<'a>(s: &'a EditSession, cell: &str) -> &'a Cell {
    let c = at(cell);
    let cell = s.workbook().sheets[0].get_cell(c.start_row, c.start_col);
    cell.unwrap()
}

/// Whether a formula fills the cells that it needs, and the cells that it has now.
fn state(s: &EditSession, cell: &str) -> (bool, Option<MergedRange>) {
    let cell = cell_of(s, cell);
    (cell.spill.is_some(), cell.array_range)
}

/// Where the value of the first attribute with this name is.
fn attribute(xml: &str, name: &str) -> std::ops::Range<usize> {
    let start = xml.find(&format!(" {name}=\"")).unwrap() + name.len() + 3;
    start..start + xml[start..].find('"').unwrap()
}

fn with(xml: &str, name: &str, value: &str) -> String {
    let mut xml = xml.to_owned();
    xml.replace_range(attribute(&xml, name), value);
    xml
}

fn without(xml: &str, name: &str) -> String {
    let value = attribute(xml, name);
    let start = value.start - name.len() - 3;
    format!("{}{}", &xml[..start], &xml[value.end + 1..])
}

/// The formula in F1 with the size of an array as well, which is never written beside a mark.
fn with_size(xml: &str, rows: &str, cols: &str) -> String {
    let end = attribute(xml, MARK).end + 1;
    let (before, after) = xml.split_at(end);
    format!("{before} {COLS}=\"{cols}\" {ROWS}=\"{rows}\"{after}")
}

/// Put something in the place of the first `old` after the formula in F1.
fn after_formula(xml: &str, old: &str, new: &str) -> String {
    let start = attribute(xml, MARK).end;
    let start = start + xml[start..].find("</table:table-row>").unwrap();
    format!("{}{}", &xml[..start], xml[start..].replacen(old, new, 1))
}

/// What a formula shows for 2 and for 0 in A1, also after each of several saves.
fn grows_and_shrinks(cases: &[(&str, &str, &str)]) {
    for &(text, one, all) in cases {
        for format in FORMATS {
            for (first, begin) in [("2", one), ("0", all)] {
                let mut s = again(book(first, text).workbook(), format);
                let what = format!("{text} in {format} from {first}");
                assert_eq!(format!("={}", formula(&s, "F1")), text, "{what}");
                assert_eq!(filled(&s), begin, "{what}");
                assert!(state(&s, "F1").0, "{what}");
                for (value, wanted) in [("0", all), ("2", one), ("0", all), ("2", one)] {
                    put(&mut s, "A1", value);
                    assert_eq!(filled(&s), wanted, "{what} for {value}");
                    assert_eq!(s.recalc_report().unsupported_cells, 0, "{what}");
                    // And once more from each state.
                    s = again(s.workbook(), format);
                    assert_eq!(filled(&s), wanted, "{what} for {value} again");
                }
            }
        }
    }
}

#[test]
fn a_result_grows_and_shrinks_after_each_format() {
    grows_and_shrinks(&[
        ("=INDEX(B2:B4,A1)", "9", "3|9|5"),
        ("=INDEX(B2:C4,2,A1)", "90", "9,90"),
        ("=INDEX(B2:C4,A1,A1)", "90", "3,30|9,90|5,50"),
        ("=LET(r,B2:B4,i,A1+0,INDEX(r,i)*2)", "18", "6|18|10"),
        ("=IFERROR(INDEX(B2:B4,A1),\"none; [x]\")", "9", "3|9|5"),
        // Errors that are results.
        ("=INDEX({1;#N/A},A1)", "#N/A", "1|#N/A"),
        (
            "=INDEX({#DIV/0!;#VALUE!;#NUM!},A1)",
            "#VALUE!",
            "#DIV/0!|#VALUE!|#NUM!",
        ),
    ]);
}

/// The rows of a list that is written in a formula stay rows, and its columns stay columns.
#[test]
fn a_list_keeps_its_rows_and_columns_in_each_format() {
    grows_and_shrinks(&[
        ("=INDEX({3;9;5},A1)", "9", "3|9|5"),
        ("=INDEX({3,9,5},A1)", "9", "3,9,5"),
        ("=INDEX({3,30;9,90;5,50},A1,2)", "90", "30|90|50"),
        ("=INDEX({3,30;9,90;5,50},A1,A1)", "90", "3,30|9,90|5,50"),
        (
            "=INDEX({\"a;b\",\"c|d\";\"{e;f}\",\"g\"\"h;|i\"},A1,A1)",
            "g\"h;|i",
            "a;b,c|d|{e;f},g\"h;|i",
        ),
        (
            "=LET(i,A1+0,INDEX({3;9;5},i)*SUM({1,2;3,4},MAX({0;-1},0))/10)",
            "9",
            "3|9|5",
        ),
    ]);
    let xml = flat(&book("0", "=INDEX({3,30;9,90;5,50},A1,2)"));
    assert!(xml.contains("of:=INDEX({3;30|9;90|5;50};[.A1];2)"));
}

#[test]
fn a_formula_without_room_fills_its_cells_when_it_gets_some() {
    for format in FORMATS {
        for first in ["0", "2"] {
            let mut s = book(first, "=INDEX(B2:B4,A1)");
            put(&mut s, "A1", "2");
            put(&mut s, "F2", "keep");
            put(&mut s, "A1", first);
            let before = filled(&s);
            let mut s = again(s.workbook(), format);
            assert_eq!(filled(&s), before, "{format}");
            assert_eq!(state(&s, "F1"), (true, None), "{format}");
            put(&mut s, "A1", "0");
            assert_eq!(filled(&s), "#SPILL!|keep", "{format}");
            put(&mut s, "F2", "");
            assert_eq!(filled(&s), "3|9|5", "{format}");
        }
    }
}

/// All kinds of values come back as the ones that were there.
#[test]
fn every_kind_of_result_is_known_again() {
    for values in [
        [
            "  two  spaces ",
            "=\"a\"&CHAR(10)&\"b\"&CHAR(9)&\"c\"",
            "TRUE",
        ],
        ["=NA()", "=1/0", "=\"#n/a\""],
        ["=\"\"", "=1/3", "-1E-9"],
        ["=\"<&>\"&CHAR(1)", "نص", "1E+300"],
    ] {
        for format in FORMATS {
            let mut s = book("0", "=INDEX(B2:B4,A1)");
            for (cell, value) in ["B2", "B3", "B4"].into_iter().zip(values) {
                put(&mut s, cell, value);
            }
            let mut s = again(s.workbook(), format);
            let what = format!("{values:?} in {format}");
            assert_eq!(state(&s, "F1"), (true, Some(at("F1:F3"))), "{what}");
            put(&mut s, "A1", "2");
            assert_eq!(column(&s, "F", 2..=3), ["", ""], "{what}");
        }
    }
    // A date is another number in the file if it has parts of a microsecond.
    let mut s = book("0", "=INDEX(B2:B4,A1)");
    let date = StylePatch {
        num_fmt_code: Some(Some("yyyy-mm-dd".into())),
        ..StylePatch::default()
    };
    restyle(&mut s, "F1:F3", date);
    for (cell, value) in [("B2", "46000"), ("B3", "46000.123456789"), ("B4", "0.3")] {
        put(&mut s, cell, value);
    }
    for format in FORMATS {
        let mut s = again(s.workbook(), format);
        assert_eq!(state(&s, "F1"), (true, Some(at("F1:F3"))), "{format}");
        put(&mut s, "A1", "1");
        assert_eq!(column(&s, "F", 2..=3), ["", ""], "{format}");
    }
}

/// A file has days and no serial numbers, and here it is read as a book from 1900.
#[test]
fn dates_of_a_book_from_1904_are_known_again() {
    let mut wb = book("0", "").workbook().clone();
    wb.date_1904 = true;
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "B4", "5.25");
    put(&mut s, "F1", "=INDEX(B2:B4,A1)");
    for range in ["B2:B4", "F1:F3"] {
        let date = StylePatch {
            num_fmt_code: Some(Some("yyyy-mm-dd".into())),
            ..StylePatch::default()
        };
        restyle(&mut s, range, date);
    }
    // One of them has a link as well.
    s.set_hyperlink(0, 2, 5, Some("https://example.org/"), "")
        .unwrap();
    let days = "1904-01-04|1904-01-10|1904-01-06";
    assert_eq!(filled(&s), days);
    for format in FORMATS {
        let mut s = again(s.workbook(), format);
        for value in ["2", "0", "2"] {
            let all = Some(at("F1:F3"));
            if value == "2" {
                assert_eq!(filled(&s), days, "{format}");
                assert_eq!(state(&s, "F1"), (true, all), "{format}");
            }
            put(&mut s, "A1", value);
            let wanted = if value == "0" { days } else { "1904-01-10" };
            assert_eq!(filled(&s), wanted, "{format} for {value}");
            s = again(s.workbook(), format);
            assert_eq!(filled(&s), wanted, "{format} for {value} again");
        }
    }
}

/// A link on a result changes nothing about the cells of the formula.
#[test]
fn a_result_with_a_link_is_known_again() {
    for target in [
        "https://example.org/a?b=1&c=2",
        "mailto:someone@example.org",
        "B2",
        "#B2:C3",
        "'Other.Sheet'!B2",
    ] {
        for format in FORMATS {
            let mut s = book("0", "=INDEX(B2:B4,A1)");
            if target.contains('!') {
                s.add_sheet("Other.Sheet", false).unwrap();
            }
            s.set_hyperlink(0, 1, 5, Some(target), "").unwrap();
            assert_eq!(filled(&s), "3|9|5", "{target}");
            for value in ["2", "0", "2"] {
                s = again(s.workbook(), format);
                let what = format!("{target} in {format} for {value}");
                assert!(state(&s, "F1").0, "{what}");
                put(&mut s, "A1", value);
                let wanted = if value == "0" { "3|9|5" } else { "9" };
                assert_eq!(filled(&s), wanted, "{what}");
            }
        }
    }
    // The text of a link is the value, whatever kind it has.
    for value in [
        "  two  spaces ",
        "=\"a\"&CHAR(10)&\"<b>\"&CHAR(1)",
        "TRUE",
        "=1/0",
        "=\"#n/a\"",
        "=\"\"",
        "=1/3",
    ] {
        for format in FORMATS {
            let mut s = book("0", "=INDEX(B2:B4,A1)");
            put(&mut s, "B3", value);
            s.set_hyperlink(0, 1, 5, Some("https://example.org/"), "")
                .unwrap();
            let mut s = again(s.workbook(), format);
            let what = format!("{value} in {format}");
            assert_eq!(state(&s, "F1"), (true, Some(at("F1:F3"))), "{what}");
            put(&mut s, "A1", "1");
            assert_eq!(column(&s, "F", 1..=3), ["3", "", ""], "{what}");
        }
    }
}

/// A link that another program added, changed or took away is its own, and so is the value there.
#[test]
fn a_changed_link_belongs_to_the_one_who_changed_it() {
    let mut s = book("0", "=INDEX(B2:B4,A1)");
    s.set_hyperlink(0, 1, 5, Some("https://example.org/"), "")
        .unwrap();
    let xml = flat(&s);
    let link = |target: &str, text: &str| {
        format!(r#"<text:a xlink:type="simple" xlink:href="{target}">{text}</text:a>"#)
    };
    let old = link("https://example.org/", "9");
    let added = format!(
        "office:value=\"5\"><text:p>{}</text:p></table:table-cell>",
        link("https://example.org/", "5")
    );
    assert_eq!(state(&open_flat(&xml), "F1"), (true, Some(at("F1:F3"))));
    for (old, new) in [
        (old.as_str(), link("https://example.com/", "9")),
        (old.as_str(), link("#B2", "9")),
        (old.as_str(), link("https://example.org/", "nine")),
        (old.as_str(), "9".to_owned()),
        ("office:value=\"5\"/>", added),
    ] {
        let changed = after_formula(&xml, old, &new);
        assert_ne!(changed, xml, "{new}");
        let mut s = open_flat(&changed);
        assert_eq!(state(&s, "F1"), (true, None), "{new}");
        put(&mut s, "A1", "2");
        assert_eq!(filled(&s), "9|9|5", "{new}");
        put(&mut s, "A1", "0");
        assert_eq!(filled(&s), "#SPILL!|9|5", "{new}");
    }
}

/// `#B2` is a cell of this book and `B2` is a file beside it, but a cell has B2 for both of them. So
/// what the file has decides whose the link is.
#[test]
fn a_link_with_another_address_belongs_to_the_one_who_wrote_it() {
    let mut first = book("0", "=INDEX(B2:B4,A1)");
    first.add_sheet("Other.Sheet", false).unwrap();
    let name = first.workbook().sheets[0].name.to_string();
    let here = format!("{name}!B2");
    let here_in_file = format!("#{name}.B2");
    let here_with_sign = format!("#{name}!B2");
    let other = "'Other.Sheet'!B2";
    let other_in_file = "#'Other.Sheet'.B2";
    let page = "https://example.org/a.b";
    let (here, here_in_file) = (here.as_str(), here_in_file.as_str());
    // The link, what the file has for it, what somebody writes there, and whether a cell has the
    // same for both.
    for (target, old, new, is_same) in [
        ("B2", "#B2", "B2", true),
        ("#B2", "#B2", "B2", true),
        ("#B2:C3", "#B2:C3", "B2:C3", true),
        (here, here_in_file, here, true),
        (here, here_in_file, here_with_sign.as_str(), true),
        (other, other_in_file, other, true),
        ("B2", "#B2", "#B3", false),
        ("B2", "#B2", here_in_file, false),
        (other, other_in_file, "#'Other.Sheet'.B3", false),
        (page, page, "https://example.org/a.B", false),
        (page, page, "#https://example.org/a.b", false),
        (
            "mailto:one@example.org",
            "mailto:one@example.org",
            "mailto:two@example.org",
            false,
        ),
    ] {
        let mut s = EditSession::from_workbook(first.workbook().clone());
        s.set_hyperlink(0, 1, 5, Some(target), "").unwrap();
        for format in FORMATS {
            let with_address = |new: &str| {
                changed(s.workbook(), format, |xml| {
                    let address = |text: &str| format!("xlink:href=\"{text}\"");
                    let changed = after_formula(xml, &address(old), &address(new));
                    assert!(xml.contains(&address(old)), "{old} in {format}");
                    assert_eq!(changed == xml, new == old, "{new} in {format}");
                    changed
                })
            };
            let there =
                |s: &EditSession| cell_of(s, "F2").hyperlink.as_ref().unwrap().target.clone();
            let before = there(&with_address(old));
            for (new, is_ours) in [(old, true), (new, false)] {
                let what = format!("{new} for {old} in {format}");
                let mut s = with_address(new);
                assert_eq!(there(&s) == before, is_ours || is_same, "{what}");
                let range = is_ours.then(|| at("F1:F3"));
                assert_eq!(state(&s, "F1"), (true, range), "{what}");
                assert_eq!(filled(&s), "3|9|5", "{what}");
                for input in ["2", "0", "2", "0"] {
                    put(&mut s, "A1", input);
                    let (wanted, range) = match (input, is_ours) {
                        ("2", true) => ("9", None),
                        ("2", false) => ("9|9|5", None),
                        (_, true) => ("3|9|5", range),
                        (_, false) => ("#SPILL!|9|5", None),
                    };
                    let what = format!("{what} for {input}");
                    for _ in 0..2 {
                        s = again(s.workbook(), format);
                        assert_eq!(filled(&s), wanted, "{what}");
                        assert_eq!(state(&s, "F1").1, range, "{what}");
                        assert!(state(&s, "F1").0, "{what}");
                    }
                }
            }
        }
    }
}

/// What a formula does with a cell in which somebody wrote `new` in the place of `old`, when it gives
/// one value and when it gives all, also after each of several saves.
fn check_owner(value: &str, target: Option<&str>, old: &str, new: &str, is_ours: bool) {
    let mut s = book("0", "=INDEX(B2:B4,A1)");
    put(&mut s, "B3", value);
    if target.is_some() {
        s.set_hyperlink(0, 1, 5, target, "").unwrap();
    }
    for format in FORMATS {
        let what = format!("{new} in {format}");
        let bytes = rewritten(&written(s.workbook(), format), format, |xml| {
            let changed = after_formula(xml, old, new);
            assert_eq!(changed == xml, old == new, "{what}");
            changed
        });
        // What checks a large file counts the same text.
        least_text(&bytes, format);
        let mut s = opened(&bytes, format, &SecurityLimits::default());
        let all = is_ours.then(|| at("F1:F3"));
        assert_eq!(state(&s, "F1"), (true, all), "{what}");
        assert_eq!(filled(&s), format!("3|{value}|5"), "{what}");
        let link_of = |s: &EditSession| {
            let link = cell_of(s, "F2").hyperlink.as_ref();
            // An empty one is saved as `#`.
            link.map(|link| link.target.trim_start_matches('#').to_owned())
        };
        let there = link_of(&s);
        for input in ["2", "0", "2", "0"] {
            put(&mut s, "A1", input);
            let (wanted, range) = match (input, is_ours) {
                ("2", true) => (value.to_owned(), None),
                ("2", false) => (format!("{value}|{value}|5"), None),
                (_, true) => (format!("3|{value}|5"), all),
                (_, false) => (format!("#SPILL!|{value}|5"), None),
            };
            let what = format!("{what} for {input}");
            for _ in 0..2 {
                s = again(s.workbook(), format);
                assert_eq!(filled(&s), wanted, "{what}");
                assert_eq!(state(&s, "F1"), (true, range), "{what}");
                if !is_ours {
                    // Only the first link was read, and that one stays.
                    assert_eq!(link_of(&s), there, "{what}");
                }
            }
        }
    }
}

/// A cell has one link here, and a number has no other text. So what somebody adds in the file cannot
/// be seen in the cell, but it is theirs, and the cell with it.
#[test]
fn a_cell_with_more_than_its_value_and_link_belongs_to_the_one_who_wrote_it() {
    let link = |target: &str, text: &str| {
        format!(r#"<text:a xlink:type="simple" xlink:href="{target}">{text}</text:a>"#)
    };
    let line = |text: &str| format!("<text:p>{text}</text:p>");
    let own = link("#B2", "9");
    let more = link("https://example.org/", "Details");
    let (whole, details) = (line(&own), line(&more));
    let kept = whole.as_str();
    let no_address = r#"<text:a xlink:type="simple">Details</text:a>"#;
    let list = format!("<text:list><text:list-item>{details}</text:list-item></text:list>");
    let number = |text: &str| format!("office:value=\"9\">{text}</table:table-cell>");
    let plain = r#"office:value="9"/>"#;
    let text = r#"office:value-type="string"><text:p>nine</text:p>"#;
    let told =
        |lines: &str| format!(r#"office:value-type="string" office:string-value="nine">{lines}"#);
    let nine = line("nine");
    // The value, its link, what the file has, what somebody writes there, and whether the cell is
    // still that of the formula.
    for (value, target, old, new, is_ours) in [
        ("9", Some("B2"), kept, whole.clone(), true),
        (
            "9",
            Some("B2"),
            kept,
            line(&format!("<text:span>{own}</text:span>")),
            true,
        ),
        ("9", Some("B2"), kept, format!("{whole}{details}"), false),
        ("9", Some("B2"), kept, format!("{details}{whole}"), false),
        ("9", Some("B2"), kept, line(&format!("{own}{more}")), false),
        ("9", Some("B2"), kept, line(&format!("{more}{own}")), false),
        (
            "9",
            Some("B2"),
            kept,
            line(&format!("<text:span>{own}{more}</text:span>")),
            false,
        ),
        // The first one leads nowhere, and the second one is the link of the cell.
        (
            "9",
            Some("B2"),
            kept,
            line(&format!("{no_address}{own}")),
            false,
        ),
        (
            "9",
            Some("B2"),
            kept,
            format!("{}{whole}", line(no_address)),
            false,
        ),
        (
            "9",
            Some("B2"),
            kept,
            format!("{}{whole}", line(&link("", "Details"))),
            false,
        ),
        (
            "9",
            Some("B2"),
            kept,
            format!("{whole}{}", line(&link("", "Details"))),
            false,
        ),
        // The same link twice, and something that is no link.
        ("9", Some("B2"), kept, format!("{whole}{whole}"), false),
        (
            "9",
            Some("B2"),
            kept,
            format!("{whole}{}", line("checked")),
            false,
        ),
        (
            "9",
            Some("B2"),
            kept,
            line(&format!("{own} checked")),
            false,
        ),
        ("9", Some("B2"), kept, format!("{whole}{list}"), false),
        // Without a link of its own. Other programs write how a number is shown.
        ("9", None, plain, number(&line("9")), true),
        (
            "9",
            None,
            plain,
            number(&format!("{}{}", line("9"), line("checked"))),
            false,
        ),
        ("9", None, plain, number(&line(no_address)), false),
        ("9", None, plain, number(&list), false),
        // The paragraphs are the text, if the file does not say it once more.
        ("nine", None, text, told(&nine), true),
        ("nine", None, text, told(&format!("{nine}{details}")), false),
        ("nine", None, text, told(&line("nine, checked")), false),
        ("nine", None, text, format!("{text}{list}"), false),
    ] {
        check_owner(value, target, old, &new, is_ours);
    }
}

/// A link that is not for the whole value is one that somebody changed, however deep it is in the
/// paragraph and wherever the rest is. What is only around the link changes nothing.
#[test]
fn a_link_for_a_part_of_a_value_belongs_to_the_one_who_wrote_it() {
    let link =
        |text: &str| format!(r##"<text:a xlink:type="simple" xlink:href="#B2">{text}</text:a>"##);
    let span = |text: &str| format!("<text:span>{text}</text:span>");
    let line = |text: &str| format!("<text:p>{text}</text:p>");
    let deep = |text: &str| (0..20).fold(text.to_owned(), |text, _| span(&text));
    let (all, nine, zero) = (link("90"), link("9"), link("0"));
    let kept = line(&all);
    for (new, is_ours) in [
        // The link is there for the whole value.
        (all.clone(), true),
        (span(&all), true),
        (deep(&all), true),
        (link(&span("90")), true),
        (link(&format!("{}{}", span("9"), span("0"))), true),
        (span(&link(&format!("{}0", deep("9")))), true),
        (span(&format!("<!-- 1 -->{all}<!-- 2 -->")), true),
        // Some of the value is before or after it.
        (format!("{nine}0"), false),
        (format!("9{zero}"), false),
        (span(&format!("{nine}0")), false),
        (span(&format!("9{zero}")), false),
        (format!("{}0", span(&nine)), false),
        (format!("9{}", span(&zero)), false),
        (span(&format!("{}0", span(&nine))), false),
        (span(&format!("9{}", span(&zero))), false),
        (span(&format!("{}{}", span(&nine), span("0"))), false),
        (span(&format!("{}{}", span("9"), span(&zero))), false),
        (span(&format!("{}0", deep(&nine))), false),
        (deep(&format!("{}0", deep(&nine))), false),
        (deep(&format!("9{}", deep(&zero))), false),
        (span(&format!("{}0", link(&span("9")))), false),
        // And here it is something that is no letter.
        (span(&format!("{all}<text:s/>")), false),
        (span(&format!("<text:s text:c=\"3\"/>{all}")), false),
        (span(&format!("{all}<text:tab/>")), false),
        (span(&format!("<text:tab/>{all}")), false),
        (span(&format!("{all}<text:line-break/>")), false),
        (span(&format!("<text:line-break/>{all}")), false),
        (span(&format!("{} ", span(&all))), false),
        (span(&format!("{}{}", span(&all), span("<text:s/>"))), false),
        (deep(&format!("{}<text:tab/>", deep(&all))), false),
    ] {
        check_owner("90", Some("B2"), &kept, &line(&new), is_ours);
    }
}

/// The text of a link is what is in the link, and not what is beside it in a span.
#[test]
fn a_link_in_a_span_has_its_own_text() {
    let mut s = book("0", "=INDEX(B2:B4,A1)");
    put(&mut s, "B3", "90");
    s.set_hyperlink(0, 1, 5, Some("B2"), "").unwrap();
    for (inside, outside, wanted) in [
        ("9", "0", "9"),
        ("<text:span>9</text:span>", "0", "9"),
        ("9<text:s/><text:span>x</text:span>", "0", "9 x"),
        ("90", "", "90"),
    ] {
        for format in FORMATS {
            let s = changed(s.workbook(), format, |xml| {
                let changed = after_formula(xml, "<text:p><text:a", "<text:p><text:span><text:a");
                let end = format!("{inside}</text:a>{outside}</text:span></text:p>");
                let changed = after_formula(&changed, "90</text:a></text:p>", &end);
                assert!(changed.contains(&end), "{inside} in {format}");
                changed
            });
            let link = cell_of(&s, "F2").hyperlink.as_ref().unwrap();
            let what = format!("{inside} and {outside} in {format}");
            assert_eq!(link.display.as_deref(), Some(wanted), "{what}");
            assert_eq!(value(&s, "F2"), CellValue::Number(90.), "{what}");
        }
    }
}

/// A day after the year 9999 beside it does not make such a link one of the formula.
#[test]
fn a_link_for_a_part_of_a_value_stays_beside_a_late_day() {
    let mut wb = book("0", "").workbook().clone();
    wb.date_1904 = true;
    let mut first = EditSession::from_workbook(wb);
    put(&mut first, "B3", "90");
    put(&mut first, "B4", "2957004.5");
    put(&mut first, "F1", "=INDEX(B2:B4,A1)");
    for range in ["B4", "F3"] {
        let style = StylePatch {
            num_fmt_code: Some(Some("yyyy-mm-dd".into())),
            ..StylePatch::default()
        };
        restyle(&mut first, range, style);
    }
    first.set_hyperlink(0, 1, 5, Some("B2"), "").unwrap();
    let old = "90</text:a></text:p>";
    for (new, is_ours) in [(old, true), ("9</text:a>0</text:span></text:p>", false)] {
        for format in FORMATS {
            let what = format!("{new} in {format}");
            let mut s = changed(first.workbook(), format, |xml| {
                assert!(xml.contains("+10000-01-01T12:00:00"), "{what}");
                if is_ours {
                    return xml.to_owned();
                }
                let changed = after_formula(xml, "<text:p><text:a", "<text:p><text:span><text:a");
                let changed = after_formula(&changed, old, new);
                assert!(changed.contains(new), "{what}");
                changed
            });
            let day = value(&s, "F3");
            assert!(matches!(day, CellValue::Number(_)), "{what}: {day:?}");
            let all = is_ours.then(|| at("F1:F3"));
            assert_eq!(state(&s, "F1"), (true, all), "{what}");
            for input in ["2", "0", "2", "0"] {
                put(&mut s, "A1", input);
                let (wanted, range) = match (input, is_ours) {
                    ("2", true) => ([CellValue::Empty, CellValue::Empty], None),
                    (_, true) => ([CellValue::Number(90.), day.clone()], all),
                    (_, false) => ([CellValue::Number(90.), day.clone()], None),
                };
                for _ in 0..2 {
                    s = again(s.workbook(), format);
                    let found = ["F2", "F3"].map(|cell| value(&s, cell));
                    assert_eq!(found, wanted, "{what} for {input}");
                    assert_eq!(state(&s, "F1"), (true, range), "{what} for {input}");
                }
            }
        }
    }
}

/// A book from 1904 has days after the year 9999. The file has them with a sign, and here they are
/// numbers that no day has.
#[test]
fn a_day_after_the_year_9999_is_known_again() {
    let old = "+10000-01-01T12:00:00.000000";
    let mut wb = book("0", "").workbook().clone();
    wb.date_1904 = true;
    let mut first = EditSession::from_workbook(wb);
    put(&mut first, "B3", "2957004.5");
    put(&mut first, "F1", "=INDEX(B2:B4,A1)");
    for range in ["B2:B4", "F1:F3"] {
        let style = StylePatch {
            num_fmt_code: Some(Some("yyyy-mm-dd".into())),
            ..StylePatch::default()
        };
        restyle(&mut first, range, style);
    }
    for (new, is_ours) in [(old, true), ("+10000-01-01T12:00:00.000001", false)] {
        for format in FORMATS {
            let what = format!("{new} in {format}");
            let mut s = changed(first.workbook(), format, |xml| {
                assert!(xml.contains(old), "{what}");
                after_formula(xml, old, new)
            });
            let day = value(&s, "F2");
            assert!(matches!(day, CellValue::Number(_)), "{what}: {day:?}");
            let all = is_ours.then(|| at("F1:F3"));
            assert_eq!(state(&s, "F1"), (true, all), "{what}");
            for input in ["2", "0", "2", "0"] {
                put(&mut s, "A1", input);
                let (wanted, range) = match (input, is_ours) {
                    ("2", true) => (CellValue::Empty, None),
                    (_, true) => (day.clone(), all),
                    (_, false) => (day.clone(), None),
                };
                for _ in 0..2 {
                    s = again(s.workbook(), format);
                    assert_eq!(value(&s, "F2"), wanted, "{what} for {input}");
                    assert_eq!(state(&s, "F1"), (true, range), "{what} for {input}");
                }
            }
        }
    }
}

/// The smallest limit for text that a file opens with. What looks at a file after it was saved has
/// the same one.
fn least_text(bytes: &[u8], format: &str) -> usize {
    let name = format!("again.{format}");
    let opens = |most: usize| {
        let limits = SecurityLimits {
            max_materialized_bytes: most,
            ..SecurityLimits::default()
        };
        let is_read = parse_bytes(bytes, Some(&name), &limits).is_ok();
        // With so many cells it only counts them.
        let is_checked = check_saved(bytes, &name, usize::MAX, &limits).is_ok();
        assert_eq!(is_read, is_checked, "{most} in {format}");
        is_read
    };
    let (mut low, mut high) = (0, 1_000_000);
    assert!(opens(high), "{format}");
    while low < high {
        let middle = (low + high) / 2;
        if opens(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// What is taken down after a mark has a fixed size for each cell, or is counted as text anyway. So
/// a file with many days and links that are no results needs as much with a mark as without one.
#[test]
fn days_and_links_after_a_mark_have_the_limit_of_the_saved_file() {
    let mut s = book("0", "=INDEX(B2:B4,A1)");
    for row in 1..=200 {
        put(&mut s, &format!("J{row}"), &format!("{}.5", 46_000 + row));
    }
    let style = StylePatch {
        num_fmt_code: Some(Some("yyyy-mm-dd".into())),
        ..StylePatch::default()
    };
    restyle(&mut s, "J1:J200", style);
    s.set_hyperlink(0, 1, 5, Some("B2"), "").unwrap();
    for row in 0..50 {
        let col = at("K1").start_col;
        s.set_hyperlink(0, row, col, Some("https://example.org/"), "")
            .unwrap();
    }
    for format in FORMATS {
        let bytes = written(s.workbook(), format);
        let plain = rewritten(&bytes, format, |xml| {
            assert_eq!(xml.matches("office:date-value=").count(), 200, "{format}");
            without(xml, MARK)
        });
        let least = least_text(&bytes, format);
        // The addresses of the links are in it.
        assert!(least > 50 * "https://example.org/".len(), "{format}");
        assert_eq!(least, least_text(&plain, format), "{format}");
        // And with no more than that the results are known.
        let limits = SecurityLimits {
            max_materialized_bytes: least,
            ..SecurityLimits::default()
        };
        let mut s = opened(&bytes, format, &limits);
        assert_eq!(state(&s, "F1"), (true, Some(at("F1:F3"))), "{format}");
        put(&mut s, "A1", "2");
        assert_eq!(filled(&s), "9", "{format}");
    }
}

/// A note beside a result is no part of it.
#[test]
fn a_note_stays_when_a_result_goes() {
    let mut s = book("0", "=INDEX(B2:B4,A1)");
    s.set_comment(0, 1, 5, Some("mine")).unwrap();
    let mut s = again(s.workbook(), "ods");
    put(&mut s, "A1", "2");
    assert_eq!(filled(&s), "9");
    let note = s.workbook().sheets[0].comments.get(&(1, 5));
    assert_eq!(note.map(|note| &**note), Some("mine"));
}

/// An array with a size that somebody chose keeps it, and has no mark of ours.
#[test]
fn a_fixed_array_keeps_its_size() {
    for (formula, range) in [
        ("INDEX(B2:B4,A1)", "F1:F3"),
        ("B2:C3*A1", "F1:G2"),
        ("SUM(B2:B4*C2:C4)", "F1"),
        ("{1,2;3,4}*A1", "F1:G2"),
        ("INDEX({3;9;5},A1)", "F1:F3"),
    ] {
        let mut wb = book("0", "").workbook().clone();
        let cell = Cell {
            formula: Some(formula.into()),
            array_range: Some(at(range)),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(0, 5, cell);
        let mut s = EditSession::from_workbook(wb);
        put(&mut s, "A1", "1");
        let xml = flat(&s);
        assert!(!xml.contains(MARK), "{formula}");
        assert!(xml.contains(ROWS) && xml.contains(COLS), "{formula}");
        for format in FORMATS {
            // The same as with a file of Excel.
            let mut excel = EditSession::from_workbook(reopened(s.workbook()));
            let mut open = again(s.workbook(), format);
            for value in ["2", "0", "1"] {
                put(&mut excel, "A1", value);
                put(&mut open, "A1", value);
                let what = format!("{formula} in {format} for {value}");
                assert_eq!(filled(&open), filled(&excel), "{what}");
                assert_eq!(state(&open, "F1"), (false, Some(at(range))), "{what}");
            }
        }
    }
}

/// An ordinary formula gets nothing, whatever its value is.
#[test]
fn an_ordinary_formula_has_no_marks() {
    for formula in ["=SUM(B2:B4)", "=INDEX(B2:B4,2)"] {
        let xml = flat(&book("0", formula));
        for name in [MARK, ROWS, COLS] {
            assert!(!xml.contains(name), "{formula}: {name}");
        }
        assert_eq!(state(&open_flat(&xml), "F1"), (false, None), "{formula}");
    }
}

/// What another program put in the cells stays, whatever the formula does.
#[test]
fn a_changed_result_belongs_to_the_one_who_changed_it() {
    let xml = flat(&book("0", "=INDEX(B2:B4,A1)"));
    let value = "office:value=\"9\"";
    for (new, text) in [
        ("office:value=\"77\"", "77"),
        ("office:value=\"9\" table:formula=\"of:=4+5\"", "9"),
    ] {
        let mut s = open_flat(&after_formula(&xml, value, new));
        assert_eq!(state(&s, "F1"), (true, None), "{new}");
        assert_eq!(filled(&s), format!("3|{text}|5"), "{new}");
        put(&mut s, "A1", "2");
        assert_eq!(filled(&s), format!("9|{text}|5"), "{new}");
        put(&mut s, "A1", "0");
        assert_eq!(filled(&s), format!("#SPILL!|{text}|5"), "{new}");
        put(&mut s, "F2", "");
        put(&mut s, "F3", "");
        assert_eq!(filled(&s), "3|9|5", "{new}");
    }
    // A cell that was emptied is a change as well.
    let empty = after_formula(&xml, "office:value-type=\"float\" office:value=\"9\"", "");
    let mut s = open_flat(&empty);
    assert_eq!(state(&s, "F1"), (true, None));
    put(&mut s, "A1", "2");
    assert_eq!(filled(&s), "9||5");
}

/// Without a type a text is only a text, also if it has the letters of an error.
#[test]
fn a_text_like_an_error_belongs_to_the_one_who_wrote_it() {
    const TARGET: &str = "https://example.org/";
    for is_linked in [false, true] {
        let mut s = book("0", "=INDEX({1;#N/A},A1)");
        if is_linked {
            s.set_hyperlink(0, 1, 5, Some(TARGET), "").unwrap();
        }
        let first = s;
        // The cell with the error, which is the first one after the formula.
        let replaced = |xml: &str, attributes: &str, text: &str| {
            let text = if is_linked {
                format!(r#"<text:a xlink:type="simple" xlink:href="{TARGET}">{text}</text:a>"#)
            } else {
                text.to_owned()
            };
            let row = attribute(xml, MARK).end;
            let row = row + xml[row..].find("</table:table-row>").unwrap();
            let error = row + xml[row..].find("#N/A").unwrap();
            let start = xml[..error].rfind("<table:table-cell").unwrap();
            let end = error + xml[error..].find("</table:table-cell>").unwrap();
            format!(
                "{}<table:table-cell{attributes}><text:p>{text}</text:p>{}",
                &xml[..start],
                &xml[end..]
            )
        };
        for format in FORMATS {
            for text in ["#N/A", "#n/a"] {
                let what = format!("{text} in {format}, link {is_linked}");
                let mut s = changed(first.workbook(), format, |xml| replaced(xml, "", text));
                assert_eq!(value(&s, "F2"), CellValue::Text(text.into()), "{what}");
                assert_eq!(state(&s, "F1"), (true, None), "{what}");
                put(&mut s, "A1", "1");
                assert_eq!(filled(&s), format!("1|{text}"), "{what}");
                // It is still no result after another save. There it is an error, as any text like
                // one is.
                s = again(s.workbook(), format);
                put(&mut s, "A1", "0");
                assert_eq!(filled(&s), "#SPILL!|#N/A", "{what}");

                // With its type it is an error. It is the one that was there if it has the same
                // letters, and nobody can tell who wrote those.
                let typed = r#" office:value-type="string""#;
                let mut s = changed(first.workbook(), format, |xml| replaced(xml, typed, text));
                assert_eq!(value(&s, "F2"), CellValue::Error(CellError::Na), "{what}");
                let is_same = text == "#N/A";
                let range = is_same.then(|| at("F1:F2"));
                assert_eq!(state(&s, "F1"), (true, range), "{what}");
                put(&mut s, "A1", "1");
                let wanted = if is_same { "1" } else { "1|#N/A" };
                assert_eq!(filled(&s), wanted, "{what}");
            }
        }
    }
}

/// An error that somebody typed with other letters is an error here, and still theirs. It is also
/// theirs in the next file, where it has the same letters as any other.
#[test]
fn an_error_with_other_letters_belongs_to_the_one_who_wrote_it() {
    let list = "=INDEX({1;#N/A},A1)";
    for (formula, old, attributes, text, is_ours) in [
        (list, "#N/A", r##" office:string-value="#n/a""##, "", false),
        (
            list,
            "#N/A",
            r##" office:string-value="#n/a""##,
            "#N/A",
            false,
        ),
        (list, "#N/A", r##" office:string-value=" #N/A""##, "", false),
        (list, "#N/A", "", "#N/a", false),
        (list, "#N/A", "", "#N/A<text:s/>", false),
        // The result of the formula is a text.
        ("=INDEX({1;\"#n/a\"},A1)", "#n/a", "", "#N/A", false),
        ("=INDEX({1;\"#n/a\"},A1)", "#n/a", "", "#n/a", true),
        // The same letters as before.
        (list, "#N/A", r##" office:string-value="#N/A""##, "", true),
        (list, "#N/A", "", "#N/A", true),
    ] {
        let first = book("0", formula);
        let typed = format!(r#" office:value-type="string"{attributes}"#);
        for format in FORMATS {
            let what = format!("{formula}:{attributes} {text} in {format}");
            let mut s = changed(first.workbook(), format, |xml| {
                let row = attribute(xml, MARK).end;
                let row = row + xml[row..].find("</table:table-row>").unwrap();
                let error = row + xml[row..].find(old).unwrap();
                let start = xml[..error].rfind("<table:table-cell").unwrap();
                let end = error + xml[error..].find("</table:table-cell>").unwrap();
                let (before, after) = (&xml[..start], &xml[end..]);
                format!("{before}<table:table-cell{typed}><text:p>{text}</text:p>{after}")
            });
            assert_eq!(value(&s, "F2"), CellValue::Error(CellError::Na), "{what}");
            let range = is_ours.then(|| at("F1:F2"));
            assert_eq!(state(&s, "F1"), (true, range), "{what}");
            let one = if is_ours { "1" } else { "1|#N/A" };
            put(&mut s, "A1", "1");
            assert_eq!(filled(&s), one, "{what}");
            for _ in 0..2 {
                s = again(s.workbook(), format);
                assert_eq!(filled(&s), one, "{what} again");
                assert_eq!(state(&s, "F1"), (true, None), "{what} again");
                put(&mut s, "A1", "0");
                put(&mut s, "A1", "1");
                assert_eq!(filled(&s), one, "{what} again");
            }
            // Without it the formula has its cells again, and gives them back.
            put(&mut s, "F2", "");
            put(&mut s, "A1", "0");
            assert_eq!(state(&s, "F1").1, Some(at("F1:F2")), "{what}");
            s = again(s.workbook(), format);
            put(&mut s, "A1", "1");
            assert_eq!(filled(&s), "1", "{what}");
        }
    }
}

/// An array that somebody made in the cells of a formula has them, also if it begins outside of
/// them and comes later in the file. One with something wrong gets none, and then nobody does.
#[test]
fn an_array_with_a_fixed_size_comes_before_a_mark() {
    let mut first = book("0", "=INDEX(B2:B4,A1)");
    put(&mut first, "E2", "8");
    for (attributes, range) in [
        (format!(r#" {COLS}="2" {ROWS}="1""#), Some("E2:F2")),
        // It goes over F3 too.
        (format!(r#" {COLS}="2" {ROWS}="2""#), Some("E2:F3")),
        // One has a damaged mark, and the other one leaves the sheet.
        (format!(r#" {COLS}="2" {ROWS}="1" {MARK}="5 x""#), None),
        (format!(r#" {COLS}="2" {ROWS}="9999999""#), None),
        (format!(r#" {COLS}="3" {ROWS}="1""#), Some("E2:G2")),
    ] {
        for format in FORMATS {
            let what = format!("{attributes} in {format}");
            let mut s = changed(first.workbook(), format, |xml| {
                let old = r#" office:value-type="float" office:value="8""#;
                let new = format!(r#" table:formula="of:={{8;9}}"{attributes}{old}"#);
                let changed = after_formula(xml, old, &new);
                assert_ne!(changed, xml, "{what}");
                changed
            });
            assert_eq!(state(&s, "E2"), (false, range.map(at)), "{what}");
            assert_eq!(state(&s, "F1"), (true, None), "{what}");
            assert_eq!(value(&s, "F2"), CellValue::Number(9.), "{what}");
            put(&mut s, "A1", "2");
            for _ in 0..2 {
                assert_eq!(shown(&s, "F1"), "9", "{what}");
                assert_eq!(value(&s, "F2"), CellValue::Number(9.), "{what}");
                s = again(s.workbook(), format);
                assert_eq!(state(&s, "E2"), (false, range.map(at)), "{what} again");
                assert_eq!(state(&s, "F1"), (true, None), "{what} again");
            }
            put(&mut s, "A1", "0");
            assert_eq!(shown(&s, "F1"), "#SPILL!", "{what}");
            assert_eq!(value(&s, "F2"), CellValue::Number(9.), "{what}");
        }
    }
    // Beside each other both have their cells.
    for format in FORMATS {
        let mut s = changed(first.workbook(), format, |xml| {
            let old = r#" office:value-type="float" office:value="8""#;
            let new = format!(r#" table:formula="of:=[.B2]+5" {COLS}="1" {ROWS}="2"{old}"#);
            after_formula(xml, old, &new)
        });
        assert_eq!(state(&s, "E2"), (false, Some(at("E2:E3"))), "{format}");
        assert_eq!(state(&s, "F1"), (true, Some(at("F1:F3"))), "{format}");
        put(&mut s, "A1", "2");
        assert_eq!(filled(&s), "9", "{format}");
    }
}

/// Every formula has its mark or the size of its array in the file, and never both.
fn says_one(wb: &Workbook, is_fixed: bool, what: &str) {
    for format in FORMATS {
        changed(wb, format, |xml| {
            let has = |name: &str| xml.contains(&format!(" {name}=\""));
            let found = [MARK, ROWS, COLS].map(has);
            assert_eq!(found, [!is_fixed, is_fixed, is_fixed], "{what} in {format}");
            xml.to_owned()
        });
    }
}

/// Somebody made an array of a formula from here in another program, which left our mark. The array
/// keeps the cells that it says, whatever the mark has.
#[test]
fn a_fixed_size_in_the_cell_of_a_mark_comes_first() {
    for (text, first, size, range) in [
        ("INDEX({3;9;5},A1)", "0", ("3", "1"), "F1:F3"),
        ("INDEX(B2:B4,A1)", "0", ("3", "1"), "F1:F3"),
        // It has other cells than the formula had.
        ("INDEX({3;9;5},A1)", "0", ("2", "1"), "F1:F2"),
        ("INDEX({3;9;5},A1)", "0", ("4", "2"), "F1:G4"),
        ("INDEX({3;9;5},A1)", "0", ("1", "1"), "F1"),
        // The mark is that of one cell.
        ("INDEX({3;9;5},A1)", "2", ("3", "1"), "F1:F3"),
        ("INDEX({3;9;5},A1)", "2", ("1", "1"), "F1"),
    ] {
        let dynamic = book(first, &format!("={text}"));
        says_one(dynamic.workbook(), false, text);
        // The same array as it is made here, with what is left below it.
        let mut wb = book(first, "").workbook().clone();
        let end = at(range).end_row;
        for (row, value) in [(1, 9.), (2, 5.)] {
            if first == "0" && row > end {
                let value = CellValue::Number(value);
                wb.sheets[0].set_cell(
                    row,
                    5,
                    Cell {
                        value,
                        ..Cell::default()
                    },
                );
            }
        }
        let cell = Cell {
            formula: Some(text.into()),
            array_range: Some(at(range)),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(0, 5, cell);
        for format in FORMATS {
            let what = format!("{text} from {first}, {range} in {format}");
            let mut same = EditSession::from_workbook(wb.clone());
            let mut s = changed(dynamic.workbook(), format, |xml| {
                with_size(xml, size.0, size.1)
            });
            let fixed = (false, Some(at(range)));
            assert_eq!(state(&s, "F1"), fixed, "{what}");
            for value in ["1", "2", "0", "2"] {
                put(&mut same, "A1", value);
                put(&mut s, "A1", value);
                assert_eq!(filled(&s), filled(&same), "{what} for {value}");
                // A zero gives all of the list to the cells of the array.
                let all = match (value, range) {
                    ("0", "F1:F3") => Some("3|9|5"),
                    ("2", "F1:F3") => Some("9|9|9"),
                    _ => None,
                };
                if let Some(all) = all {
                    assert_eq!(filled(&s), all, "{what} for {value}");
                    assert_eq!(s.recalc_report().unsupported_cells, 0, "{what}");
                }
                assert_eq!(state(&s, "F1"), fixed, "{what} for {value}");
                says_one(s.workbook(), true, &what);
                s = again(s.workbook(), format);
                assert_eq!(filled(&s), filled(&same), "{what} for {value} again");
                assert_eq!(state(&s, "F1"), fixed, "{what} for {value} again");
            }
        }
    }
    // Also where the formula has no room.
    let mut s = book("2", "=INDEX(B2:B4,A1)");
    put(&mut s, "F2", "keep");
    put(&mut s, "A1", "0");
    assert_eq!(filled(&s), "#SPILL!|keep");
    says_one(s.workbook(), false, "without room");
}

/// Another program can write the same number as something else, such as a day. That is no result of
/// the formula, and stays. What is written as before belongs to the formula.
#[test]
fn a_result_of_another_kind_belongs_to_the_one_who_wrote_it() {
    const FLOAT: &str = r#"office:value-type="float" office:value="9""#;
    const DAY: &str = r#"office:value-type="date" office:date-value="1900-01-09""#;
    const NOON: &str = r#"office:value-type="date" office:date-value="1900-01-09T12:00:00.000000""#;
    const TRUE: &str = r#"office:value-type="boolean" office:boolean-value="true""#;
    const TEXT: &str = r#"office:value-type="string""#;
    let date = "yyyy-mm-dd";
    for (input, code, old, new, is_ours) in [
        ("9", "", FLOAT, FLOAT, true),
        (
            "9",
            "",
            FLOAT,
            r#"office:value="9" office:value-type="float""#,
            true,
        ),
        ("9", "", FLOAT, DAY, false),
        (
            "9",
            "",
            FLOAT,
            r#"office:value-type="percentage" office:value="9""#,
            false,
        ),
        (
            "9",
            "",
            FLOAT,
            r#"office:value-type="currency" office:currency="EUR" office:value="9""#,
            false,
        ),
        (
            "9",
            "",
            FLOAT,
            r#"office:value-type="float" office:value="9.0""#,
            false,
        ),
        // Here these formats are written as plain numbers, and come back.
        ("9", "0%", FLOAT, FLOAT, true),
        ("9", "0%", FLOAT, DAY, false),
        ("9", "$0.00", FLOAT, FLOAT, true),
        ("9", "hh:mm", FLOAT, FLOAT, true),
        ("9", date, DAY, DAY, true),
        ("9", date, DAY, FLOAT, false),
        (
            "9",
            date,
            DAY,
            r#"office:value-type="date" office:date-value="1900-01-09T00:00:00""#,
            false,
        ),
        ("9.5", date, NOON, NOON, true),
        (
            "9.5",
            date,
            NOON,
            r#"office:value-type="date" office:date-value="1900-01-09T12:00:00""#,
            false,
        ),
        (
            "9.5",
            date,
            NOON,
            r#"office:value-type="float" office:value="9.5""#,
            false,
        ),
        ("TRUE", "", TRUE, TRUE, true),
        (
            "TRUE",
            "",
            TRUE,
            r#"office:value-type="boolean" office:boolean-value="1""#,
            false,
        ),
        (
            "TRUE",
            "",
            TRUE,
            r#"office:value-type="float" office:value="1""#,
            false,
        ),
        ("two", "", TEXT, TEXT, true),
        ("two", "", TEXT, "", false),
        (
            "two",
            "",
            TEXT,
            r#"office:value-type="time" office:time-value="PT2H""#,
            false,
        ),
    ] {
        let mut first = book("0", "=INDEX(B2:B4,A1)");
        put(&mut first, "B3", input);
        if !code.is_empty() {
            let style = StylePatch {
                num_fmt_code: Some(Some(code.into())),
                ..StylePatch::default()
            };
            restyle(&mut first, "F1:F3", style);
        }
        for format in FORMATS {
            let what = format!("{input} as {code}, {new} in {format}");
            let mut s = changed(first.workbook(), format, |xml| {
                assert!(xml.contains(old), "{what}");
                after_formula(xml, old, new)
            });
            let all = at("F1:F3");
            assert_eq!(state(&s, "F1"), (true, is_ours.then_some(all)), "{what}");
            let there = [value(&s, "F2"), value(&s, "F3")];
            assert_ne!(there[0], CellValue::Empty, "{what}");
            let wanted = match is_ours {
                true => [CellValue::Empty, CellValue::Empty],
                false => there.clone(),
            };
            put(&mut s, "A1", "2");
            for _ in 0..2 {
                assert_eq!([value(&s, "F2"), value(&s, "F3")], wanted, "{what}");
                assert_eq!(state(&s, "F1"), (true, None), "{what}");
                s = again(s.workbook(), format);
            }
            put(&mut s, "A1", "0");
            for _ in 0..2 {
                assert_eq!([value(&s, "F2"), value(&s, "F3")], there, "{what}");
                assert_eq!(state(&s, "F1"), (true, is_ours.then_some(all)), "{what}");
                assert_eq!(shown(&s, "F1") == "#SPILL!", !is_ours, "{what}");
                s = again(s.workbook(), format);
            }
        }
    }
}

/// In a book from 1904 a day has another number in the file than here, and it is that one which
/// somebody can write in its place.
#[test]
fn a_number_in_the_place_of_a_day_from_1904_stays() {
    let mut wb = book("0", "").workbook().clone();
    wb.date_1904 = true;
    let mut first = EditSession::from_workbook(wb);
    put(&mut first, "F1", "=INDEX(B2:B4,A1)");
    let style = StylePatch {
        num_fmt_code: Some(Some("yyyy-mm-dd".into())),
        ..StylePatch::default()
    };
    restyle(&mut first, "F1:F3", style);
    for format in FORMATS {
        let plain = again(first.workbook(), format);
        assert_eq!(state(&plain, "F1"), (true, Some(at("F1:F3"))), "{format}");
        let CellValue::Number(day) = value(&plain, "F2") else {
            panic!("no day in {format}");
        };
        let mut s = changed(first.workbook(), format, |xml| {
            let old = r#"office:value-type="date" office:date-value="1904-01-10""#;
            assert!(xml.contains(old), "{format}");
            let new = format!(r#"office:value-type="float" office:value="{day}""#);
            after_formula(xml, old, &new)
        });
        assert_eq!(state(&s, "F1"), (true, None), "{format}");
        put(&mut s, "A1", "2");
        for _ in 0..2 {
            assert_eq!(value(&s, "F2"), CellValue::Number(day), "{format}");
            s = again(s.workbook(), format);
        }
    }
}

fn put_on(s: &mut EditSession, sheet: usize, cell: &str, input: &str) {
    let c = at(cell);
    s.set_cell_input(sheet, c.start_row, c.start_col, input)
        .unwrap();
}

/// What [`state`] says about F1 of a sheet, and the values in F1:F3.
fn on(s: &EditSession, sheet: usize) -> ((bool, Option<MergedRange>), [CellValue; 3]) {
    let sheet = &s.workbook().sheets[sheet];
    let cell = sheet.get_cell(0, 5).unwrap();
    let value = |row| {
        sheet
            .get_cell(row, 5)
            .map_or(CellValue::Empty, |cell| cell.value.clone())
    };
    (
        (cell.spill.is_some(), cell.array_range),
        [0, 1, 2].map(value),
    )
}

/// The results are those of one sheet. A formula that was copied to the same cell of another one
/// does not get what is there, also if it is the same.
#[test]
fn a_mark_counts_only_on_its_own_sheet() {
    let numbers = |all: [f64; 3]| all.map(CellValue::Number);
    let one = |n: f64| [CellValue::Number(n), CellValue::Empty, CellValue::Empty];
    let ours = (true, Some(at("F1:F3")));
    let mut first = book("0", "=INDEX({3;9;5},A1)");
    first.add_sheet("Two", false).unwrap();
    for (cell, input) in [("A1", "0"), ("F1", "777"), ("F2", "9"), ("F3", "5")] {
        put_on(&mut first, 1, cell, input);
    }
    for format in FORMATS {
        let mut s = changed(first.workbook(), format, |xml| {
            let mark = attribute(xml, MARK);
            let start = xml[..mark.start].rfind("<table:table-cell").unwrap();
            let end = mark.end + xml[mark.end..].find("/>").unwrap();
            let other = xml.find("office:value=\"777\"").unwrap();
            let from = xml[..other].rfind("<table:table-cell").unwrap();
            let to = other + xml[other..].find("/>").unwrap();
            format!("{}{}{}", &xml[..from], &xml[start..end], &xml[to..])
        });
        assert_eq!(on(&s, 0), (ours, numbers([3., 9., 5.])), "{format}");
        assert_eq!(on(&s, 1), ((true, None), numbers([3., 9., 5.])), "{format}");
        put_on(&mut s, 1, "A1", "2");
        for _ in 0..2 {
            let all = numbers([9., 9., 5.]);
            assert_eq!(on(&s, 1), ((true, None), all), "{format}");
            s = again(s.workbook(), format);
        }
        put_on(&mut s, 0, "A1", "2");
        assert_eq!(on(&s, 0).1, one(9.), "{format}");
        put_on(&mut s, 1, "A1", "1");
        assert_eq!(on(&s, 1).1, numbers([3., 9., 5.]), "{format}");
        // With room it has cells of its own, and they are known again there.
        for cell in ["F2", "F3"] {
            put_on(&mut s, 1, cell, "");
        }
        put_on(&mut s, 1, "A1", "0");
        s = again(s.workbook(), format);
        assert_eq!(on(&s, 1), (ours, numbers([3., 9., 5.])), "{format}");
        put_on(&mut s, 1, "A1", "1");
        assert_eq!(on(&s, 1).1, one(3.), "{format}");
    }
}

/// A sheet is known by its name. Another order changes nothing, and another name from here is saved
/// with the results. After another program gave it a name nobody knows whose the cells are.
#[test]
fn a_sheet_is_known_by_its_name() {
    let numbers = |all: [f64; 3]| all.map(CellValue::Number);
    let one = [CellValue::Number(9.), CellValue::Empty, CellValue::Empty];
    let ours = (true, Some(at("F1:F3")));
    for name in ["Sales", "R&D \"<2>\"", "المبيعات", "It's 5"] {
        let mut first = book("0", "=INDEX({3;9;5},A1)");
        first.add_sheet("Two", false).unwrap();
        first.rename_sheet(0, name).unwrap();
        for format in FORMATS {
            let what = format!("{name} in {format}");
            let mut s = again(first.workbook(), format);
            assert_eq!(on(&s, 0), (ours, numbers([3., 9., 5.])), "{what}");
            // Another name and another place from here.
            s.rename_sheet(0, "Other").unwrap();
            s.move_sheet(0, 1).unwrap();
            let mut s = again(s.workbook(), format);
            assert_eq!(on(&s, 1), (ours, numbers([3., 9., 5.])), "{what}");
            put_on(&mut s, 1, "A1", "2");
            assert_eq!(on(&s, 1).1, one, "{what}");

            // Another program changes the order.
            let mut s = changed(first.workbook(), format, |xml| {
                let start = xml.find("<table:table table:name=").unwrap();
                let end = "</table:table>";
                let middle = start + xml[start..].find(end).unwrap() + end.len();
                let last = middle + xml[middle..].find(end).unwrap() + end.len();
                let (a, b) = (&xml[start..middle], &xml[middle..last]);
                format!("{}{b}{a}{}", &xml[..start], &xml[last..])
            });
            assert_eq!(s.workbook().sheets[1].name, name, "{what}");
            assert_eq!(on(&s, 1), (ours, numbers([3., 9., 5.])), "{what}");
            put_on(&mut s, 1, "A1", "2");
            assert_eq!(on(&s, 1).1, one, "{what}");

            // It changes the name, leaves it out, or gives it to both.
            for new in [" table:name=\"Else\"", "", " table:name=\"two\""] {
                let mut s = changed(first.workbook(), format, |xml| {
                    let start = xml.find("<table:table table:name=").unwrap() + 12;
                    let value = start + attribute(&xml[start..], "table:name").end + 1;
                    format!("{}{new}{}", &xml[..start], &xml[value..])
                });
                let what = format!("{what}, now{new}");
                assert_eq!(on(&s, 0), ((true, None), numbers([3., 9., 5.])), "{what}");
                put_on(&mut s, 0, "A1", "2");
                assert_eq!(on(&s, 0).1, numbers([9., 9., 5.]), "{what}");
                let s = again(s.workbook(), format);
                assert_eq!(on(&s, 0), ((true, None), numbers([9., 9., 5.])), "{what}");
            }
        }
    }
}

/// Files with the first four kinds of marks were only made before a release. Some have columns where
/// the formula had rows, some do not say which sheet it was, and some do not tell a day from its
/// number or a link to a cell from one to a file, so nobody knows whose the cells are. They stay as
/// they are.
#[test]
fn a_mark_from_before_a_release_takes_no_cells() {
    let versions = |format| ["1", "2", "3", "4"].map(|version| (format, version));
    for (format, version) in FORMATS.into_iter().flat_map(versions) {
        for has_size in [false, true] {
            for columns in [false, true] {
                let s = book("0", "=INDEX({3;9;5},A1)");
                let mut s = changed(s.workbook(), format, |xml| {
                    let mark = &xml[attribute(xml, MARK)];
                    let old = format!("{version}{}", mark.strip_prefix('5').unwrap());
                    let mut xml = with(xml, MARK, &old);
                    if has_size {
                        xml = with_size(&xml, "3", "1");
                    }
                    if columns {
                        xml = xml.replacen("{3|9|5}", "{3;9;5}", 1);
                    }
                    xml
                });
                let what = format!("{version} in {format}, size {has_size}, columns {columns}");
                assert_eq!(state(&s, "F1"), (false, None), "{what}");
                assert_eq!(filled(&s), "3|9|5", "{what}");
                put(&mut s, "A1", "2");
                assert_eq!(filled(&s), "9|9|5", "{what}");
                let s = again(s.workbook(), format);
                assert_eq!(filled(&s), "9|9|5", "{what}");
            }
        }
    }
}

/// The last part of a mark for numbers in F2 and F3 beside a formula in F1. It is made as the files
/// with a 3 had it, with this byte before a number in F2.
fn results_of_3(sheet: &str, kind: u8, numbers: [&str; 2]) -> String {
    results_before(sheet, &[(kind, numbers[0]), (2, numbers[1])])
}

/// The same for all that F2 and F3 have, each with its byte.
fn results_before(sheet: &str, parts: &[(u8, &str)]) -> String {
    let place = Sha256::new()
        .chain_update(b"sheet\0")
        .chain_update(sheet.as_bytes())
        .finalize();
    let mut hash = Sha256::new();
    hash.update(b"results\0");
    hash.update(&place[..16]);
    for number in [0_u32, 5, 3, 1] {
        hash.update(number.to_le_bytes());
    }
    for (kind, text) in parts {
        hash.update([*kind]);
        hash.update((text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
    }
    let hash = hash.finalize();
    hash[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Some files with a 3 had the number of a day in the hash as if it was written as a number. So a
/// number that somebody wrote in its place looked like the result, and was deleted with it.
#[test]
fn a_number_in_the_place_of_a_day_from_before_a_release_stays() {
    const FLOAT: &str = r#"office:value-type="float" office:value="9""#;
    const DAY: &str = r#"office:value-type="date" office:date-value="1900-01-09""#;
    let all = Some(at("F1:F3"));
    let plain = book("0", "=INDEX({3;9;5},A1)");
    let sheet = plain.workbook().sheets[0].name.to_string();
    let before = results_of_3(&sheet, 2, ["9", "5"]);
    // Plain numbers are still hashed in the same way, so this is what those files had.
    let xml = flat(&plain);
    assert!(xml[attribute(&xml, MARK)].ends_with(&before));

    let mut first = book("0", "=INDEX({3;9;5},A1)");
    let style = StylePatch {
        num_fmt_code: Some(Some("yyyy-mm-dd".into())),
        ..StylePatch::default()
    };
    restyle(&mut first, "F2", style);
    // Later ones with a 3 had another byte before a day.
    let later = results_of_3(&sheet, 6, ["9", "5"]);
    for format in FORMATS {
        let with_mark = |version: &str, results: &str, new: &str| {
            changed(first.workbook(), format, |xml| {
                let mark = &xml[attribute(xml, MARK)];
                let formula = mark.split(' ').nth(3).unwrap();
                let mark = format!("{version} 3 1 {formula} {results}");
                let xml = with(xml, MARK, &mark);
                let changed = after_formula(&xml, DAY, new);
                assert_eq!(changed == xml, new == DAY, "{new} in {format}");
                changed
            })
        };
        // Only the number of the mark keeps the old hash from taking what somebody wrote.
        assert_eq!(state(&with_mark("5", &before, FLOAT), "F1"), (true, all));
        for (results, new) in [
            (&before, FLOAT),
            (&before, DAY),
            (&later, FLOAT),
            (&later, DAY),
        ] {
            let what = format!("{results} and {new} in {format}");
            let mut s = with_mark("3", results, new);
            assert_eq!(state(&s, "F1"), (false, None), "{what}");
            for input in ["2", "0", "2"] {
                put(&mut s, "A1", input);
                for _ in 0..2 {
                    assert_eq!(value(&s, "F2"), CellValue::Number(9.), "{what}");
                    assert_eq!(value(&s, "F3"), CellValue::Number(5.), "{what}");
                    s = again(s.workbook(), format);
                }
            }
        }
        // A file of today gives the day back to the formula, and not a number in its place.
        for (new, is_ours) in [(DAY, true), (FLOAT, false)] {
            let what = format!("{new} in {format}");
            let mut s = changed(first.workbook(), format, |xml| after_formula(xml, DAY, new));
            let range = all.filter(|_| is_ours);
            assert_eq!(state(&s, "F1"), (true, range), "{what}");
            put(&mut s, "A1", "2");
            let wanted = match is_ours {
                true => [CellValue::Empty, CellValue::Empty],
                false => [CellValue::Number(9.), CellValue::Number(5.)],
            };
            for _ in 0..2 {
                assert_eq!([value(&s, "F2"), value(&s, "F3")], wanted, "{what}");
                s = again(s.workbook(), format);
            }
        }
    }
}

/// Files with a 4 had the same hash for a link to B2 and for one to a file with that name.
#[test]
fn a_link_from_before_a_release_stays_with_its_value() {
    let mut first = book("0", "=INDEX({3;9;5},A1)");
    first.set_hyperlink(0, 1, 5, Some("B2"), "").unwrap();
    let sheet = first.workbook().sheets[0].name.to_string();
    let before = results_before(&sheet, &[(2, "9"), (4, "B2"), (4, "9"), (2, "5")]);
    for format in FORMATS {
        for version in ["4", "5"] {
            for address in ["#B2", "B2"] {
                let what = format!("{version} and {address} in {format}");
                let mut s = changed(first.workbook(), format, |xml| {
                    let mark = &xml[attribute(xml, MARK)];
                    let formula = mark.split(' ').nth(3).unwrap();
                    let xml = with(xml, MARK, &format!("{version} 3 1 {formula} {before}"));
                    assert!(xml.contains("xlink:href=\"#B2\""), "{what}");
                    let new = format!("xlink:href=\"{address}\"");
                    after_formula(&xml, "xlink:href=\"#B2\"", &new)
                });
                assert_eq!(state(&s, "F1"), (version == "5", None), "{what}");
                put(&mut s, "A1", "2");
                for _ in 0..2 {
                    assert_eq!(filled(&s), "9|9|5", "{what}");
                    s = again(s.workbook(), format);
                }
            }
        }
    }
}

/// Times that are close to each other have the same number here. Another one in the file is still
/// not the result of the formula, also in a book from 1904.
#[test]
fn another_time_with_the_same_number_belongs_to_the_one_who_wrote_it() {
    let date = |text: &str| format!(r#"office:value-type="date" office:date-value="{text}""#);
    let all = at("F1:F3");
    for (number, old, new) in [
        (182_623., "2400-01-01", "2400-01-01"),
        (182_623., "2400-01-01", "2400-01-01T00:00:00.000001"),
        (
            182_623.5,
            "2400-01-01T12:00:00.000000",
            "2400-01-01T12:00:00.000000",
        ),
        (
            182_623.5,
            "2400-01-01T12:00:00.000000",
            "2400-01-01T12:00:00.000001",
        ),
    ] {
        for date_1904 in [false, true] {
            let mut wb = book("0", "").workbook().clone();
            wb.date_1904 = date_1904;
            let mut first = EditSession::from_workbook(wb);
            // The same day has another number there.
            let input = if date_1904 { number - 1_462. } else { number };
            put(&mut first, "B3", &input.to_string());
            put(&mut first, "F1", "=INDEX(B2:B4,A1)");
            for range in ["B2:B4", "F1:F3"] {
                let style = StylePatch {
                    num_fmt_code: Some(Some("yyyy-mm-dd".into())),
                    ..StylePatch::default()
                };
                restyle(&mut first, range, style);
            }
            let is_ours = old == new;
            for format in FORMATS {
                let what = format!("{new} for {old} in {format}, 1904: {date_1904}");
                let mut s = changed(first.workbook(), format, |xml| {
                    let changed = after_formula(xml, &date(old), &date(new));
                    assert!(xml.contains(&date(old)), "{what}");
                    assert_eq!(changed == xml, is_ours, "{what}");
                    changed
                });
                // It is the same number with both of them.
                assert_eq!(value(&s, "F2"), CellValue::Number(number), "{what}");
                let range = is_ours.then_some(all);
                assert_eq!(state(&s, "F1"), (true, range), "{what}");
                let there = [value(&s, "F2"), value(&s, "F3")];
                let wanted = match is_ours {
                    true => [CellValue::Empty, CellValue::Empty],
                    false => there.clone(),
                };
                put(&mut s, "A1", "2");
                for _ in 0..2 {
                    assert_eq!([value(&s, "F2"), value(&s, "F3")], wanted, "{what}");
                    assert_eq!(state(&s, "F1"), (true, None), "{what}");
                    s = again(s.workbook(), format);
                }
                put(&mut s, "A1", "0");
                for _ in 0..2 {
                    assert_eq!([value(&s, "F2"), value(&s, "F3")], there, "{what}");
                    assert_eq!(state(&s, "F1"), (true, range), "{what}");
                    assert_eq!(shown(&s, "F1") == "#SPILL!", !is_ours, "{what}");
                    s = again(s.workbook(), format);
                }
            }
        }
    }
}

/// The formula is another one now, so its mark says nothing.
#[test]
fn a_changed_formula_is_an_ordinary_one() {
    let xml = flat(&book("0", "=INDEX(B2:B4,A1)"));
    let changed = xml.replacen(":.B4];[.A1]", ":.B4];[.A2]", 1);
    assert_ne!(changed, xml);
    let mut s = open_flat(&changed);
    assert_eq!(formula(&s, "F1"), "INDEX(B2:B4,A2)");
    assert_eq!(state(&s, "F1"), (false, None));
    put(&mut s, "A2", "2");
    assert_eq!(filled(&s), "9|9|5");
}

/// A mark that moved with its formula does not fit the cells there.
#[test]
fn results_in_another_place_are_not_taken() {
    let xml = flat(&book("0", "=INDEX($B$2:$B$4,$A$1)"));
    let row = "<table:table-row><table:table-cell/></table:table-row>";
    let first = xml.find("<table:table-row").unwrap();
    let mut s = open_flat(&format!("{}{row}{}", &xml[..first], &xml[first..]));
    assert_eq!(state(&s, "F2"), (true, None));
    assert_eq!(column(&s, "F", 2..=4), ["3", "9", "5"]);
    put(&mut s, "A1", "1");
    assert_eq!(column(&s, "F", 3..=4), ["9", "5"]);
}

#[test]
fn a_program_can_leave_out_what_it_does_not_know() {
    for first in ["0", "2"] {
        // Nothing says that it is an array, as nobody could tell it from a real one.
        let xml = flat(&book(first, "=INDEX(B2:B4,A1)"));
        assert!(!xml.contains(ROWS) && !xml.contains(COLS), "{first}");
    }
    let xml = flat(&book("0", "=INDEX(B2:B4,A1)"));
    let mut s = open_flat(&xml);
    assert_eq!(state(&s, "F1"), (true, Some(at("F1:F3"))));
    put(&mut s, "A1", "2");
    assert_eq!(filled(&s), "9");
    // Without our mark the numbers are as good as typed, also those that somebody did type.
    let edited = after_formula(&xml, "office:value=\"9\"", "office:value=\"77\"");
    for (xml, second) in [(&xml, "9"), (&edited, "77")] {
        let mut s = open_flat(&without(xml, MARK));
        assert_eq!(state(&s, "F1"), (false, None), "{second}");
        assert_eq!(filled(&s), format!("3|{second}|5"));
        put(&mut s, "B3", "8");
        assert_eq!(column(&s, "F", 2..=3), [second, "5"]);
        put(&mut s, "A1", "2");
        assert_eq!(filled(&s), format!("8|{second}|5"));
        s.recalculate_in_place_with_date(None).unwrap();
        assert_eq!(filled(&s), format!("8|{second}|5"));
    }
}

#[test]
fn a_damaged_mark_takes_no_cells() {
    let xml = flat(&book("0", "=INDEX(B2:B4,A1)"));
    let mark = &xml[attribute(&xml, MARK)];
    let [version, rows, cols, formula, results] =
        mark.split(' ').collect::<Vec<_>>().try_into().unwrap();
    assert_eq!([version, rows, cols], ["5", "3", "1"]);
    let long = "1".repeat(200);
    let marks = [
        String::new(),
        "5".to_owned(),
        long.clone(),
        format!("6 3 1 {formula} {results}"),
        format!("4 3 1 {formula} {results}"),
        format!("5 0 1 {formula} {results}"),
        format!("5 +3 1 {formula} {results}"),
        format!("5 -3 1 {formula} {results}"),
        format!("5 4294967299 1 {formula} {results}"),
        format!("5 3 1 {formula}"),
        format!("5 3 1 {formula} -"),
        format!("5 1 1 {formula} {results}"),
        format!("5 3 1 {formula} {results} 1"),
        format!("5  3 1 {formula} {results}"),
        format!("5 3 1 {} {results}", &formula[1..]),
        format!("5 3 1 ع{} {results}", &formula[2..]),
        mark.to_uppercase() + "G",
    ];
    // This one can be read, and is that of another formula.
    let foreign = format!("5 3 1 {results} {formula}");
    for mark in marks.iter().chain([&foreign]) {
        let mut s = open_flat(&with(&xml, MARK, mark));
        assert_eq!(state(&s, "F1"), (false, None), "{mark}");
        assert_eq!(filled(&s), "3|9|5", "{mark}");
        put(&mut s, "A1", "2");
        assert_eq!(filled(&s), "9|9|5", "{mark}");
    }
    // The results are not the ones that it was made for, or not as many. The formula still fills
    // the cells that it needs, and none of these is its own.
    let others = [
        format!("5 3 1 {formula} {formula}"),
        format!("5 2 1 {formula} {results}"),
        format!("5 4 1 {formula} {results}"),
        format!("5 3 2 {formula} {results}"),
        format!("5 1 3 {formula} {results}"),
    ];
    for mark in &others {
        let mut s = open_flat(&with(&xml, MARK, mark));
        assert_eq!(state(&s, "F1"), (true, None), "{mark}");
        // It neither takes them away nor writes over them, also not after the next file.
        for _ in 0..2 {
            for (value, wanted) in [("2", "9|9|5"), ("0", "#SPILL!|9|5"), ("2", "9|9|5")] {
                put(&mut s, "A1", value);
                assert_eq!(filled(&s), wanted, "{mark} for {value}");
                assert_eq!(state(&s, "F1"), (true, None), "{mark} for {value}");
            }
            s = again(s.workbook(), "fods");
            assert_eq!(state(&s, "F1"), (true, None), "{mark} again");
        }
        // Once they are gone, the formula fills them and has them as its own.
        put(&mut s, "F2", "");
        put(&mut s, "F3", "");
        put(&mut s, "A1", "0");
        assert_eq!(filled(&s), "3|9|5", "{mark}");
        assert_eq!(state(&s, "F1"), (true, Some(at("F1:F3"))), "{mark}");
    }
    // The size of an array counts if it is one, with our mark and without it.
    let xml = with_size(&xml, "3", "1");
    assert_eq!(state(&open_flat(&xml), "F1"), (false, Some(at("F1:F3"))));
    for value in ["2", "0", "-3", "", "x", "4294967299", long.as_str()] {
        let fixed = (value == "2").then(|| at("F1:F2"));
        let s = open_flat(&with(&xml, ROWS, value));
        assert_eq!(state(&s, "F1"), (false, fixed), "{value}");
        let s = open_flat(&without(&with(&xml, ROWS, value), MARK));
        assert_eq!(state(&s, "F1"), (false, fixed), "{value}");
    }
    // It also does if the mark is not that of what is there.
    for mark in others.iter().chain([&foreign]) {
        let s = open_flat(&with(&xml, MARK, mark));
        assert_eq!(state(&s, "F1"), (false, Some(at("F1:F3"))), "{mark}");
    }
    // Beside a mark that nobody can read it is not certain.
    for mark in &marks {
        let s = open_flat(&with(&xml, MARK, mark));
        assert_eq!(state(&s, "F1"), (false, None), "{mark}");
    }
    let s = open_flat(&without(&without(&xml, ROWS), MARK));
    assert_eq!(state(&s, "F1"), (false, None));
}

/// Rows with these cells, as another program writes them.
fn foreign(rows: &str) -> String {
    format!(
        r#"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:mimetype="application/vnd.oasis.opendocument.spreadsheet"><office:body><office:spreadsheet><table:table table:name="One">{rows}</table:table></office:spreadsheet></office:body></office:document>"#
    )
}

fn array(rows: u32, cols: u32) -> String {
    format!(
        r#"<table:table-cell table:formula="of:=[.H1]*2" {COLS}="{cols}" {ROWS}="{rows}" office:value-type="float" office:value="1"/>"#
    )
}

fn row(cells: &str) -> String {
    format!("<table:table-row>{cells}</table:table-row>")
}

const NOTHING: &str = "<table:table-cell/>";
const ONE: &str = r#"<table:table-cell office:value-type="float" office:value="1"/>"#;

#[test]
fn arrays_that_meet_something_else_take_no_cells() {
    let arrays = |rows: String, limits: &SecurityLimits| {
        let s = opened(foreign(&rows).as_bytes(), "fods", limits);
        let cells = s.workbook().sheets[0].cells.busy();
        let cells = cells.filter(|(_, cell)| cell.formula.is_some());
        cells
            .map(|(_, cell)| cell.array_range)
            .collect::<Vec<Option<MergedRange>>>()
    };
    let limits = SecurityLimits::default();
    let three = array(3, 1);
    // Alone it has them.
    let alone = row(&three) + &row(ONE) + &row(ONE);
    assert_eq!(arrays(alone, &limits), [Some(at("A1:A3"))]);
    // The first one of two that cross each other has them.
    let crossing = row(&format!("{NOTHING}{three}")) + &row(&format!("{}{ONE}{ONE}", array(1, 3)));
    assert_eq!(arrays(crossing, &limits), [Some(at("B1:B3")), None]);
    // Two beside each other do not meet.
    let beside = row(&format!("{three}{three}")) + &row(&format!("{ONE}{ONE}"));
    assert_eq!(
        arrays(beside, &limits),
        [Some(at("A1:A3")), Some(at("B1:B3"))]
    );
    // Another formula is in the way, and that one has nobody in its own.
    let inside = row(&three) + &row(ONE) + &row(&array(2, 1));
    assert_eq!(arrays(inside, &limits), [None, Some(at("A3:A4"))]);
    let merged = r#"<table:table-cell table:number-columns-spanned="2"/>"#;
    assert_eq!(arrays(row(&three) + &row(merged), &limits), [None]);
    // Copies, and one that leaves the sheet.
    let twice = r#"<table:table-cell table:number-columns-repeated="2""#;
    let copies = three.replace("<table:table-cell", twice);
    assert_eq!(arrays(row(&copies), &limits), [None, None]);
    let twice = r#"<table:table-row table:number-rows-repeated="2""#;
    let rows = row(&three).replace("<table:table-row", twice);
    assert_eq!(arrays(rows, &limits), [None, None]);
    assert_eq!(arrays(row(&array(1_048_577, 1)), &limits), [None]);
    assert_eq!(arrays(row(&array(1_000, 1_000)), &limits), [None]);

    // What was looked at in vain counts as well.
    let few = SecurityLimits {
        max_materialized_cells: 2_500,
        ..SecurityLimits::default()
    };
    let big = array(1_000, 1);
    let free = row(&format!("{big}{three}"));
    let ranges = [Some(at("A1:A1000")), Some(at("B1:B3"))];
    assert_eq!(arrays(free, &few), ranges);
    let blocked =
        row(&format!("{big}{big}{big}")) + &row(&format!("{}{}", array(1, 1), array(1, 1)));
    let one = |cell: &str| Some(at(cell));
    assert_eq!(
        arrays(blocked, &few),
        [None, None, None, one("A2"), one("B2")]
    );
}

/// A mark of ours is checked with the same limit.
#[test]
fn a_mark_without_room_to_check_it_takes_no_cells() {
    let mut s = session(&[]);
    for cell in ["F1", "G1", "H1"] {
        put(&mut s, cell, "=SEQUENCE(100)");
    }
    let xml = flat(&s);
    let ranges = ["F1:F100", "G1:G100", "H1:H100"].map(|range| Some(at(range)));
    // There are 300 cells, and the last one of these has no room left.
    let few = SecurityLimits {
        max_materialized_cells: 350,
        ..SecurityLimits::default()
    };
    for (limits, last) in [(SecurityLimits::default(), ranges[2]), (few, None)] {
        let s = opened(xml.as_bytes(), "fods", &limits);
        assert_eq!(state(&s, "F1"), (true, ranges[0]));
        assert_eq!(state(&s, "G1"), (true, ranges[1]));
        assert_eq!(state(&s, "H1"), (true, last));
        assert_eq!(shown(&s, "H100"), "100");
    }
}

/// The one who saves has the same limit, and then the file does not say whose the last cells are.
#[test]
fn results_without_room_to_look_at_them_are_saved_as_values() {
    let mut s = session(&[]);
    for cell in ["F1", "G1", "H1"] {
        put(&mut s, cell, "=SEQUENCE(A1)");
    }
    put(&mut s, "A1", "100");
    let few = SecurityLimits {
        max_materialized_cells: 350,
        ..SecurityLimits::default()
    };
    let s = opened(&saved(&s), "xlsx", &few);
    assert_eq!(state(&s, "H1"), (true, Some(at("H1:H100"))));
    for format in FORMATS {
        let mut s = again(s.workbook(), format);
        assert_eq!(state(&s, "G1"), (true, Some(at("G1:G100"))), "{format}");
        assert_eq!(state(&s, "H1"), (true, None), "{format}");
        put(&mut s, "A1", "2");
        assert_eq!(column(&s, "G", 2..=3), ["2", ""], "{format}");
        assert_eq!(column(&s, "H", 2..=3), ["2", "3"], "{format}");
    }
}

/// A long text or link that there is no room for is not paid for and takes nothing from the
/// results after it, however many formulas give the same one.
#[test]
fn repeated_long_results_without_room_leave_it_to_the_others() {
    // As long as a link can be. There is room for one of them and not for two.
    let address = format!("https://example.org/{}", "a".repeat(2_028));
    assert_eq!(address.len(), 2_048);
    for (text, link, room) in [
        ("=REPT(\"long \",6400)", None, 1_100),
        ("x", Some(address.as_str()), 90),
        ("=REPT(\"long \",3200)", Some("https://example.org/"), 1_100),
    ] {
        let mut s = session(&[("A1", "0"), ("B2", "3"), ("B3", text)]);
        let all = ["D1", "E1", "F1", "G1"];
        for cell in all {
            put(&mut s, cell, "=INDEX($B$2:$B$3,$A$1)");
            if link.is_some() {
                s.set_hyperlink(0, 1, at(cell).start_col, link, "").unwrap();
            }
        }
        put(&mut s, "H1", "=SEQUENCE(A1+2)");
        let few = SecurityLimits {
            max_materialized_cells: room,
            ..SecurityLimits::default()
        };
        let long = shown(&s, "B3");
        let check = |s: &mut EditSession, what: &str| {
            assert_eq!(state(s, "D1"), (true, Some(at("D1:D2"))), "{what}");
            for cell in &all[1..] {
                assert_eq!(state(s, cell), (true, None), "{what}: {cell}");
            }
            assert_eq!(state(s, "H1"), (true, Some(at("H1:H2"))), "{what}");
            // Those that are not known to be results stay.
            put(s, "A1", "1");
            assert_eq!(shown(s, "D2"), "", "{what}");
            for cell in ["E2", "F2", "G2"] {
                assert_eq!(shown(s, cell), long, "{what}: {cell}");
            }
            assert_eq!(column(s, "H", 1..=3), ["1", "2", "3"], "{what}");
        };
        let what = format!("{} letters, link {}", long.len(), link.is_some());
        // The one who reads has no room, or the one who saves.
        let mut read = opened(flat(&s).as_bytes(), "fods", &few);
        check(&mut read, &format!("{what}, read"));
        let small = opened(&saved(&s), "xlsx", &few);
        for format in FORMATS {
            let mut s = again(small.workbook(), format);
            check(&mut s, &format!("{what}, saved as {format}"));
        }
    }
}

/// The parts of a text with several looks are work as well, also if they are empty. That is paid
/// for each formula, and the one who reads has no such parts and never less room.
#[test]
fn repeated_results_with_many_empty_parts_have_a_limit() {
    let run = |text: &str| RichTextRun {
        text: text.into(),
        font: None,
    };
    let parts: Vec<RichTextRun> = std::iter::once(run("x"))
        .chain((1..1_000).map(|_| run("")))
        .collect();
    let few = SecurityLimits {
        max_materialized_cells: 1_100,
        ..SecurityLimits::default()
    };
    for is_linked in [false, true] {
        let mut s = session(&[("A1", "0"), ("B2", "3"), ("B3", "x")]);
        for cell in ["D1", "E1", "F1"] {
            put(&mut s, cell, "=INDEX($B$2:$B$3,$A$1)");
        }
        put(&mut s, "H1", "=SEQUENCE(A1+2)");
        for (limits, has_room) in [(&few, false), (&SecurityLimits::default(), true)] {
            let mut s = opened(&saved(&s), "xlsx", limits);
            if is_linked {
                for cell in ["D2", "E2", "F2"] {
                    let col = at(cell).start_col;
                    s.set_hyperlink(0, 1, col, Some("https://example.org/"), "")
                        .unwrap();
                }
            }
            let mut wb = s.workbook().clone();
            for cell in ["D2", "E2", "F2"] {
                let rich = Cell {
                    value: CellValue::RichText(parts.as_slice().into()),
                    ..cell_of(&s, cell).clone()
                };
                wb.sheets[0].set_cell(1, at(cell).start_col, rich);
            }
            for format in FORMATS {
                let what = format!("{format}, link {is_linked}, room {has_room}");
                let mut s = opened(&written(&wb, format), format, &few);
                assert_eq!(state(&s, "D1"), (true, Some(at("D1:D2"))), "{what}");
                let range = |range: &str| has_room.then(|| at(range));
                assert_eq!(state(&s, "E1"), (true, range("E1:E2")), "{what}");
                assert_eq!(state(&s, "F1"), (true, range("F1:F2")), "{what}");
                // This one is small, and the ones before it took nothing that they did not get.
                assert_eq!(state(&s, "H1"), (true, Some(at("H1:H2"))), "{what}");
                put(&mut s, "A1", "1");
                assert_eq!(shown(&s, "D2"), "", "{what}");
                let left = if has_room { "" } else { "x" };
                assert_eq!(shown(&s, "E2"), left, "{what}");
                assert_eq!(shown(&s, "F2"), left, "{what}");
            }
        }
    }
}
