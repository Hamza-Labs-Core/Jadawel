// SPDX-License-Identifier: MPL-2.0
//! Formulas with a link to another workbook, or to several sheets at once: the result that
//! Excel saved stays, on the screen and in the file.
use jadawel_core::edit::HELD_MESSAGE;
use jadawel_core::{write_xlsx, EditSession};

mod cells;
mod package;
use cells::*;
use package::{Package, MAIN, REL, SALES};

/// A file with these cells in the row below the numbers, from A20 on.
fn file(cells: &str, names: &str) -> Package {
    let mut package = Package::new().before(
        SALES,
        "</sheetData>",
        &format!(r#"<row r="20">{cells}</row>"#),
    );
    if !names.is_empty() {
        package = package.after(
            "xl/workbook.xml",
            "</sheets>",
            &format!("<definedNames>{names}</definedNames>"),
        );
    }
    package
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("a.xlsx"), &Default::default()).unwrap()
}

fn saved(s: &EditSession) -> Vec<u8> {
    write_xlsx(s.workbook()).unwrap()
}

const FORMULAS: &[&str] = &[
    "[1]Data!$B$2",
    "[1]Data!$B$2*2+A1",
    "'[1]My data'!B2",
    "'[1]البيانات'!B2",
    "SUM([1]Data!$B$2:$B$40)",
    "SUM('[1]My data'!B2:B40,A1)",
    "SUM('[1]My data'!B:B)",
    "SUMIFS([1]Data!$B$2:$B$9,[1]Data!$A$2:$A$9,A1)",
    "COUNTIF([1]Data!$A$2:$A$9,A1)",
    "VLOOKUP(A1,[1]Data!$A$2:$C$9,3,FALSE)",
    "INDEX([1]Data!$A$2:$C$9,A1,2)",
    "MATCH(A1,'[1]My data'!A:A,0)",
    "SUMPRODUCT([1]Data!$A$2:$A$9*[1]Data!$B$2:$B$9)",
    "SUBTOTAL(9,[1]Data!$B$2:$B$9)",
    "IFERROR([1]Data!$B$2,0)",
    "IF(ISERROR([1]Data!$B$2),0,1)",
    "IF(ISNUMBER([1]Data!$B$2),5,6)",
    "COUNT([1]Data!$B$2:$B$9)",
    "ROWS([1]Data!$B$2:$B$9)",
    "ROW([1]Data!$B$2)",
    "COLUMNS('[1]My data'!B2:D2)",
    "ISREF([1]Data!$B$2)",
    "SUM(OFFSET([1]Data!$B$2,0,0,2,1))",
    r"'C:\path\[book.xlsx]S'!A1",
    "[1]!Rate*A1",
    "Rate*A1",
    "SUM(Prices)",
    "INDEX(Prices,2)",
    // Several sheets at once.
    "SUM('Jan 1:Mar 3'!B2)",
    "SUM('Jan 1:Mar 3'!B2:C9)",
    "AVERAGE('Jan 1:Mar 3'!B2,A1)",
    "SUM(Quarter)",
    "SUM(Jan:Mar!B2)",
    "IFERROR(SUM(Jan:Mar!B2),0)",
];

const NAMES: &str = "<definedName name=\"Rate\">[1]Data!$B$1</definedName>\
    <definedName name=\"Prices\">'[1]My data'!$B$2:$B$9</definedName>\
    <definedName name=\"Quarter\">'Jan 1:Mar 3'!$B$2:$B$9</definedName>";

#[test]
fn the_result_of_the_file_stays_after_an_edit_and_in_the_saved_file() {
    for formula in FORMULAS {
        let cells = format!(
            r#"<c r="A20"><f>{formula}</f><v>1234.5</v></c><c r="B20"><f>A20*2</f><v>2469</v></c>"#
        );
        let mut s = open(&file(&cells, NAMES).bytes());
        for typed in ["7", "8"] {
            put(&mut s, "A1", typed);
            assert_eq!(shown(&s, "A20"), "1234.5", "{formula}");
            assert_eq!(shown(&s, "B20"), "2469", "{formula}");
        }
        let bytes = saved(&s);
        let sheet = Package::read(&bytes);
        let sheet = sheet.text(SALES);
        assert!(sheet.contains("<v>1234.5</v>"), "{formula}: {sheet}");
        assert!(!sheet.contains("#REF!"), "{formula}: {sheet}");
        let mut s = open(&bytes);
        put(&mut s, "A1", "9");
        assert_eq!(shown(&s, "A20"), "1234.5", "{formula}");
        assert_eq!(shown(&s, "A1"), "9", "{formula}");
    }
}

#[test]
fn texts_and_errors_of_the_file_stay_too() {
    let cells = r#"<c r="A20" t="str"><f>[1]Data!A1</f><v>Riyadh</v></c><c r="B20" t="e"><f>[1]Data!A2</f><v>#N/A</v></c><c r="C20" t="b"><f>[1]Data!A3</f><v>1</v></c>"#;
    let mut s = open(&file(cells, "").bytes());
    put(&mut s, "A1", "7");
    let found = ["A20", "B20", "C20"].map(|cell| shown(&s, cell));
    assert_eq!(found, ["Riyadh", "#N/A", "TRUE"]);
}

/// The formula that is typed to get this cell.
fn edited(s: &EditSession, cell: &str) -> String {
    let at = at(cell);
    let cell = s.workbook().sheets[0].get_cell(at.start_row, at.start_col);
    s.workbook().input_text(cell.unwrap())
}

#[test]
fn cells_that_share_a_formula_keep_their_own_results() {
    let cells = r#"<c r="A20"><f t="shared" ref="A20:B20" si="0">[1]Data!B2*2</f><v>7.5</v></c><c r="B20"><f t="shared" si="0"/><v>8.5</v></c>"#;
    let mut s = open(&file(cells, "").bytes());
    put(&mut s, "A1", "7");
    assert_eq!(["A20", "B20"].map(|cell| shown(&s, cell)), ["7.5", "8.5"]);
    let package = Package::read(&saved(&s));
    let sheet = package.text(SALES);
    assert!(sheet.contains("<v>7.5</v>") && sheet.contains("<v>8.5</v>"));
    assert!(!sheet.contains("#REF!"), "{sheet}");
}

#[test]
fn a_rule_with_a_link_and_the_list_of_links_stay_in_the_file() {
    let part = "xl/externalLinks/externalLink1.xml";
    let list = r#"<externalReferences><externalReference r:id="rId9"/></externalReferences>"#;
    let link = format!(
        r#"<externalLink xmlns="{MAIN}" xmlns:r="{REL}"><externalBook r:id="rId1"><sheetNames><sheetName val="Data"/></sheetNames></externalBook></externalLink>"#
    );
    let rule = r#"<conditionalFormatting sqref="A1:A10"><cfRule type="expression" priority="1"><formula>[1]Data!$B$2&gt;A1</formula></cfRule></conditionalFormatting>"#;
    let bytes = file(r#"<c r="A20"><f>[1]Data!B2</f><v>1234.5</v></c>"#, "")
        .after(SALES, "</sheetData>", rule)
        .after("xl/workbook.xml", "</sheets>", list)
        .part(part, "externalLink", link.clone())
        .link(
            "xl/workbook.xml",
            "rId9",
            "externalLink",
            "externalLinks/externalLink1.xml",
        )
        .link(
            part,
            "rId1",
            "externalLinkPath",
            "https://example.com/Prices.xlsx",
        )
        .bytes();
    let mut s = open(&bytes);
    put(&mut s, "A1", "7");
    let (before, after) = (Package::read(&bytes), Package::read(&saved(&s)));
    assert_eq!(after.text(part), link);
    let links = "xl/externalLinks/_rels/externalLink1.xml.rels";
    assert_eq!(after.text(links), before.text(links));
    assert!(after.text("xl/workbook.xml").contains(list));
    let targets = after.text("xl/_rels/workbook.xml.rels");
    assert!(
        targets.contains("externalLinks/externalLink1.xml"),
        "{targets}"
    );
    let sheet = after.text(SALES);
    assert!(
        sheet.contains("<formula>[1]Data!$B$2&gt;A1</formula>"),
        "{sheet}"
    );
    assert!(sheet.contains("<v>1234.5</v>"), "{sheet}");
}

#[test]
fn each_cell_of_an_older_array_formula_stays() {
    let cells = r#"<c r="A20"><f t="array" ref="A20:C20">[1]Data!A1:C1*2</f><v>2</v></c><c r="B20"><v>4</v></c><c r="C20"><v>6</v></c>"#;
    let mut s = open(&file(cells, "").bytes());
    put(&mut s, "A1", "7");
    let found = ["A20", "B20", "C20"].map(|cell| shown(&s, cell));
    assert_eq!(found, ["2", "4", "6"]);
}

/// What does not need the link has a result like any other formula.
#[test]
fn a_formula_that_does_not_need_the_link_is_worked_out() {
    let cells = r#"<c r="A20"><f>IF(A1&gt;5,A1*2,[1]Data!A1)</f><v>3</v></c>"#;
    let mut s = open(&file(cells, "").bytes());
    put(&mut s, "A1", "7");
    assert_eq!(shown(&s, "A20"), "14");
}

#[test]
fn a_new_link_has_no_result_and_a_missing_sheet_is_still_an_error() {
    let mut s = session(&[("A1", "1")]);
    put(&mut s, "B1", "=[1]Data!A1+1");
    assert_eq!(shown(&s, "B1"), "#UNKNOWN!");
    for typed in [
        "=SUM('Jan 1:Mar 3'!A1)",
        "=SUM(Jan:Mar!B2)",
        "=SUM(Jan:Mar!B2:C9)",
        "=IFERROR(SUM(Jan:Mar!B2),0)",
    ] {
        put(&mut s, "B1", typed);
        assert_eq!(shown(&s, "B1"), "#UNKNOWN!", "{typed}");
        assert_eq!(edited(&s, "B1"), typed);
    }
    // Excel puts names in quotes that could be cells or numbers.
    for (typed, kept) in [
        ("=SUM(Q1:Q4!B2)", "=SUM('Q1:Q4'!B2)"),
        ("=SUM(2024:2026!B2)", "=SUM('2024:2026'!B2)"),
    ] {
        put(&mut s, "B1", typed);
        assert_eq!(shown(&s, "B1"), "#UNKNOWN!", "{typed}");
        assert_eq!(edited(&s, "B1"), kept);
    }
    put(&mut s, "B1", "=Nowhere!A1+1");
    assert_eq!(shown(&s, "B1"), "#REF!");
}

#[test]
fn arabic_source_and_cached_numbers_survive_edit_refresh_and_save() {
    let part = "xl/externalLinks/externalLink7.xml";
    let rels = "xl/externalLinks/_rels/externalLink7.xml.rels";
    let xml = format!(
        r#"<externalLink xmlns="{MAIN}" xmlns:r="{REL}"><externalBook r:id="rId1"><sheetNames><sheetName val="Data"/></sheetNames><sheetDataSet><sheetData sheetId="0"><row r="1"><cell r="A1" t="n"><v>12</v></cell></row></sheetData></sheetDataSet></externalBook></externalLink>"#
    );
    let bytes = file(r#"<c r="A20"><f>[1]Data!A1+A1</f><v>99</v></c>"#, "")
        .after(
            "xl/workbook.xml",
            "</sheets>",
            r#"<externalReferences><externalReference r:id="rId9"/></externalReferences>"#,
        )
        .part(part, "externalLink", xml.clone())
        .link(
            "xl/workbook.xml",
            "rId9",
            "externalLink",
            "externalLinks/externalLink7.xml",
        )
        .link(
            part,
            "rId1",
            "externalLinkPath",
            "file:///tmp/%D8%B3%D8%B9%D8%B1.xlsx",
        )
        .bytes();
    let mut s = open(&bytes);
    put(&mut s, "A1", "7");
    assert_eq!(shown(&s, "A20"), "19");
    assert_eq!(
        s.workbook().linked_files(),
        ["/tmp/\u{633}\u{639}\u{631}.xlsx"]
    );
    let after = Package::read(&saved(&s));
    assert_eq!(after.text(part), xml);
    assert_eq!(after.text(rels), Package::read(&bytes).text(rels));
    assert!(after.text("[Content_Types].xml").contains(part));
    let mut rebuilt = s.workbook().clone();
    rebuilt.forget_source();
    let saved_again = write_xlsx(&rebuilt).unwrap();
    let package = Package::read(&saved_again);
    assert_eq!(package.text(part), xml);
    assert_eq!(package.text(rels), after.text(rels));
    let mut reopened = open(&saved_again);
    put(&mut reopened, "A1", "8");
    assert_eq!(shown(&reopened, "A20"), "20");
    assert_eq!(
        reopened.workbook().linked_files(),
        s.workbook().linked_files()
    );
    put(&mut reopened, "B20", "=SUM('[1]Data'!A1:A1)");
    assert_eq!(shown(&reopened, "B20"), "12");
    let mut source = session(&[("A1", "20")]);
    source.rename_sheet(0, "Data").unwrap();
    // Nothing changes while a host holds the workbook.
    let before = (s.revision(), s.can_undo(), saved(&s));
    s.hold_edits(true);
    let refused = s.update_link(0, source.workbook()).unwrap_err();
    assert!(refused.to_string().contains(HELD_MESSAGE), "{refused}");
    assert_eq!(shown(&s, "A20"), "19");
    assert!(before == (s.revision(), s.can_undo(), saved(&s)));
    s.hold_edits(false);
    s.update_link(0, source.workbook()).unwrap();
    assert_eq!(shown(&open(&saved(&s)), "A20"), "27");
}
