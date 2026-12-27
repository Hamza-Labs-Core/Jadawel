// SPDX-License-Identifier: MPL-2.0
//! Functions for texts. Most of the texts and results are those that Microsoft has in the
//! description of each function.
use jadawel_core::typing::Region;
use jadawel_core::{model::CellValue, parse_bytes, EditSession, SecurityLimits};
use std::time::{Duration, Instant};

mod cells;
use cells::*;

/// A computer that writes `1,234.5`, and one that writes `1.234,5`.
const POINT: Region = Region {
    dates: None,
    has_decimal_comma: Some(false),
    thousands: Some(','),
};
const COMMA: Region = Region {
    dates: None,
    has_decimal_comma: Some(true),
    thousands: Some('.'),
};

/// What a formula shows beside some texts in A1, A2 and so on.
fn result(texts: &[&str], formula: &str) -> String {
    result_in(POINT, texts, formula)
}

fn result_in(region: Region, texts: &[&str], formula: &str) -> String {
    let mut s = session(&[]);
    s.set_region(region);
    for (row, text) in (1..).zip(texts) {
        put(&mut s, &format!("A{row}"), &format!("'{text}"));
    }
    put(&mut s, "H1", &format!("={formula}"));
    shown(&s, "H1")
}

fn check(cases: &[(&str, &str)]) {
    for (formula, wanted) in cases {
        assert_eq!(result(&[], formula), *wanted, "{formula}");
    }
}

/// What the cells of a range show, with `;` between the rows.
fn region(s: &EditSession, range: &str) -> String {
    let r = at(range);
    let row = |row: u32| {
        let cells = (r.start_col..=r.end_col).map(|col| {
            let letter = char::from(b'A' + col as u8);
            shown(s, &format!("{letter}{}", row + 1))
        });
        cells.collect::<Vec<_>>().join(",")
    };
    let rows: Vec<String> = (r.start_row..=r.end_row).map(row).collect();
    rows.join(";")
}

/// The cells that a formula in C1 fills.
fn filled(text: &str, formula: &str, range: &str) -> String {
    let mut s = session(&[]);
    put(&mut s, "A1", &format!("'{text}"));
    put(&mut s, "C1", &format!("={formula}"));
    region(&s, range)
}

#[test]
fn results_are_those_of_excel() {
    check(&[
        ("REPLACE(\"abcdefghijk\",6,5,\"*\")", "abcde*k"),
        ("REPLACE(\"2009\",3,2,\"10\")", "2010"),
        ("REPLACE(\"123456\",1,3,\"@\")", "@456"),
        ("PROPER(\"this is a TITLE\")", "This Is A Title"),
        ("PROPER(\"2-way street\")", "2-Way Street"),
        ("PROPER(\"76BudGet\")", "76Budget"),
        (
            "CLEAN(CHAR(9)&\"Monthly report\"&CHAR(10))",
            "Monthly report",
        ),
        ("CHAR(65)", "A"),
        ("CODE(\"A\")", "65"),
        ("UNICHAR(66)", "B"),
        ("UNICHAR(0)", "#VALUE!"),
        ("UNICHAR(55296)", "#N/A"),
        ("UNICODE(\"B\")", "66"),
        ("FIXED(1234.567,1)", "1,234.6"),
        ("FIXED(1234.567,-1)", "1,230"),
        ("FIXED(-1234.567,-1,TRUE)", "-1230"),
        ("FIXED(44.332)", "44.33"),
        ("NUMBERVALUE(\"2.500,27\",\",\",\".\")", "2500.27"),
        ("NUMBERVALUE(\"1 234,5\",\",\",\" \")", "1234.5"),
        ("NUMBERVALUE(\"3.5%\")", "0.035"),
        ("NUMBERVALUE(\"9%%\")", "0.0009"),
        ("NUMBERVALUE(\" 3 000  \")", "3000"),
        ("NUMBERVALUE(\"\")", "0"),
        ("NUMBERVALUE(\"1.2.3\")", "#VALUE!"),
        ("NUMBERVALUE(\"1.2,3\")", "#VALUE!"),
        ("VALUETOTEXT(1234.01234,0)", "1234.01234"),
        ("VALUETOTEXT(\"Hello\",0)", "Hello"),
        ("VALUETOTEXT(\"Hello\",1)", "\"Hello\""),
        ("VALUETOTEXT(TRUE,1)", "TRUE"),
        ("VALUETOTEXT(1,2)", "#VALUE!"),
        ("T(\"Rainfall\")&T(19)&T(TRUE)", "Rainfall"),
        ("SEARCH(\"e\",\"Statements\",6)", "7"),
        ("SEARCH(\"margin\",\"Profit Margin\")", "8"),
        ("FIND(\"M\",\"Miriam McGovern\")", "1"),
        ("FIND(\"M\",\"Miriam McGovern\",3)", "8"),
        (
            "SUBSTITUTE(\"Quarter 1, 2008\",\"1\",\"2\",1)",
            "Quarter 2, 2008",
        ),
        (
            "SUBSTITUTE(\"Quarter 1, 2011\",\"1\",\"2\",3)",
            "Quarter 1, 2012",
        ),
        ("LENB(\"abc\")", "3"),
        ("LEFTB(\"Sale Price\",4)", "Sale"),
    ]);
}

#[test]
fn text_before_and_after_a_mark_is_that_of_excel() {
    let hood = "Little red Riding Hood's red hood";
    for (text, formula, wanted) in [
        (
            "Little Red Riding Hood's red hood",
            "TEXTBEFORE(A1,\"Red\")",
            "Little ",
        ),
        (hood, "TEXTBEFORE(A1,\"Red\")", "#N/A"),
        (
            hood,
            "TEXTBEFORE(A1,\"red\",2)",
            "Little red Riding Hood's ",
        ),
        (hood, "TEXTBEFORE(A1,\"red\",-2)", "Little "),
        (hood, "TEXTBEFORE(A1,\"red\",3)", "#N/A"),
        (hood, "TEXTBEFORE(A1,\"RED\",,1)", "Little "),
        (hood, "TEXTAFTER(A1,\"red\",2)", " hood"),
        (hood, "TEXTAFTER(A1,\"red\",-2)", " Riding Hood's red hood"),
        (hood, "TEXTAFTER(A1,\"basket\")", "#N/A"),
        (hood, "TEXTAFTER(A1,\"basket\",,,,\"none\")", "none"),
        (hood, "TEXTAFTER(A1,\"red\",0)", "#VALUE!"),
        (hood, "TEXTAFTER(A1,\"red\",99)", "#VALUE!"),
        (
            hood,
            "TEXTAFTER(A1,{\"Hood\",\"Riding\"})",
            " Hood's red hood",
        ),
        ("Marcus Aurelius", "TEXTBEFORE(A1,\" \",,,1)", "Marcus"),
        ("Socrates", "TEXTBEFORE(A1,\" \",,,0)", "#N/A"),
        ("Socrates", "TEXTBEFORE(A1,\" \",,,1)", "Socrates"),
        ("Socrates", "TEXTAFTER(A1,\" \",,,1)", ""),
        ("Immanuel Kant", "TEXTAFTER(A1,\" \",,,1)", "Kant"),
        ("abc", "TEXTBEFORE(A1,\"\")", ""),
        ("abc", "TEXTBEFORE(A1,\"\",-1)", "abc"),
        ("abc", "TEXTAFTER(A1,\"\")", "abc"),
        ("abc", "TEXTAFTER(A1,\"\",-1)", ""),
    ] {
        assert_eq!(result(&[text], formula), wanted, "{formula} of {text}");
    }
}

#[test]
fn a_text_is_split_across_and_down() {
    let no_try = "Do. Or do not. There is no try. -Anonymous";
    for (text, formula, range, wanted) in [
        (
            "Dakota Lennon Sanchez",
            "TEXTSPLIT(A1,\" \")",
            "C1:F1",
            "Dakota,Lennon,Sanchez,",
        ),
        (
            "1,2,3;4,5,6",
            "TEXTSPLIT(A1,\",\",\";\")",
            "C1:E2",
            "1,2,3;4,5,6",
        ),
        (
            no_try,
            "TEXTSPLIT(A1,\".\")",
            "C1:F1",
            "Do, Or do not, There is no try, -Anonymous",
        ),
        (
            no_try,
            "TEXTSPLIT(A1,{\".\",\"-\"})",
            "C1:G1",
            "Do, Or do not, There is no try, ,Anonymous",
        ),
        (
            no_try,
            "TEXTSPLIT(A1,,{\".\",\"-\"},TRUE)",
            "C1:C6",
            "Do; Or do not; There is no try; ;Anonymous;",
        ),
        (
            no_try,
            "TEXTSPLIT(A1,\" \",\".\",TRUE)",
            "C1:F4",
            "Do,#N/A,#N/A,#N/A;Or,do,not,#N/A;There,is,no,try;-Anonymous,#N/A,#N/A,#N/A",
        ),
        (
            "a,b;c",
            "TEXTSPLIT(A1,\",\",\";\",,,\"-\")",
            "C1:D2",
            "a,b;c,-",
        ),
        ("aXbxc", "TEXTSPLIT(A1,\"x\",,,1)", "C1:E1", "a,b,c"),
        ("a,,b", "TEXTSPLIT(A1,\",\")", "C1:E1", "a,,b"),
        ("a,,b", "TEXTSPLIT(A1,\",\",,TRUE)", "C1:E1", "a,b,"),
    ] {
        assert_eq!(filled(text, formula, range), wanted, "{formula}");
    }
}

#[test]
fn a_split_text_follows_its_cell_and_the_file() {
    let mut s = session(&[
        ("A1", "a b c"),
        ("C1", "=TEXTSPLIT(A1,\" \")"),
        ("C2", "=SUM(LEN(C1#))"),
    ]);
    assert_eq!(region(&s, "C1:F1"), "a,b,c,");
    assert_eq!(shown(&s, "C2"), "3");
    put(&mut s, "A1", "one two");
    assert_eq!(region(&s, "C1:F1"), "one,two,,");
    let bytes = saved(&s);
    let wb = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "A1", "x y z");
    assert_eq!(region(&s, "C1:F1"), "x,y,z,");
}

#[test]
fn cells_become_one_text() {
    let mut s = session(&[
        ("A2", "TRUE"),
        ("B2", "=1/0"),
        ("A3", "1234.01234"),
        ("B3", "Seattle"),
        ("A4", "Hello"),
        ("B4", "say \"hi\""),
        ("D1", "=ARRAYTOTEXT(A2:B4,0)"),
        ("D2", "=ARRAYTOTEXT(A2:B4,1)"),
        ("D3", "=ARRAYTOTEXT(A2:B4,2)"),
    ]);
    assert_eq!(
        shown(&s, "D1"),
        "TRUE, #DIV/0!, 1234.01234, Seattle, Hello, say \"hi\""
    );
    assert_eq!(
        shown(&s, "D2"),
        "{TRUE,#DIV/0!;1234.01234,\"Seattle\";\"Hello\",\"say \"\"hi\"\"\"}"
    );
    assert_eq!(shown(&s, "D3"), "#VALUE!");
    // How a blank cell is written is not described.
    put(&mut s, "D4", "=ARRAYTOTEXT(A5:B5)");
    assert_eq!(shown(&s, "D4"), "#UNKNOWN!");
}

#[test]
fn patterns_find_and_replace() {
    let names = "SoniaBrown";
    for (text, formula, wanted) in [
        ("alfalfa", "REGEXTEST(A1,\"a\")", "TRUE"),
        ("alfalfa", "REGEXTEST(A1,\"[A-Z]\")", "FALSE"),
        ("alfalfa", "REGEXTEST(A1,\"[A-Z]\",1)", "TRUE"),
        (
            "(378) 555-4195",
            r#"REGEXTEST(A1,"^\([0-9]{3}\) [0-9]{3}-[0-9]{4}$")"#,
            "TRUE",
        ),
        (
            "+1(878) 555-8622",
            r#"REGEXTEST(A1,"^\([0-9]{3}\) [0-9]{3}-[0-9]{4}$")"#,
            "FALSE",
        ),
        ("DylanWilliams", "REGEXEXTRACT(A1,\"[A-Z][a-z]+\")", "Dylan"),
        ("DylanWilliams", "REGEXEXTRACT(A1,\"[0-9]+\")", "#N/A"),
        (
            "order 4711 of May",
            r#"REGEXEXTRACT(A1,"order (\d+)",2)"#,
            "4711",
        ),
        (
            "order 4711 of May",
            r#"VALUE(REGEXEXTRACT(A1,"\d+"))+1"#,
            "4712",
        ),
        (
            "Sonia Rees(378) 555-4195",
            "REGEXREPLACE(A1,\"[0-9]+-\",\"***-\")",
            "Sonia Rees(378) ***-4195",
        ),
        (
            names,
            "REGEXREPLACE(A1,\"([A-Z][a-z]+)([A-Z][a-z]+)\",\"$2, $1\")",
            "Brown, Sonia",
        ),
        ("a1b2c3", "REGEXREPLACE(A1,\"[0-9]\",\"-\",2)", "a1b-c3"),
        ("a1b2c3", "REGEXREPLACE(A1,\"[0-9]\",\"-\",-1)", "a1b2c-"),
        ("abc", "REGEXREPLACE(A1,\"[0-9]\",\"-\")", "abc"),
        ("هاتف 0501234567", r#"REGEXEXTRACT(A1,"\d+")"#, "0501234567"),
    ] {
        assert_eq!(result(&[text], formula), wanted, "{formula} of {text}");
    }
}

/// Microsoft does not say where they go. Two others do: "Multiple matches are returned in an
/// array that spills to the right" (<https://exceljet.net/functions/regexextract-function>),
/// and "in the adjacent cells"
/// (<https://www.ablebits.com/office-addins-blog/excel-regexextract-function/>).
#[test]
fn all_matches_of_a_pattern_are_beside_each_other() {
    let formula = "REGEXEXTRACT(A1,\"[A-Z][a-z]+\",1)";
    let found = filled("DylanWilliams", formula, "C1:E2");
    assert_eq!(found, "Dylan,Williams,;,,");
}

/// The signs that are left out are those of the computer.
#[test]
fn numbers_in_texts_have_the_signs_of_the_region() {
    let swiss = Region {
        thousands: Some('’'),
        ..POINT
    };
    let french = Region {
        thousands: Some('\u{202f}'),
        ..COMMA
    };
    let unknown = Region::default();
    for (region, formula, wanted) in [
        (POINT, r#"VALUE(" 1,234.5 ")"#, "1234.5"),
        (COMMA, r#"VALUE("1.234,5")"#, "1234,5"),
        (COMMA, r#"VALUE("١٢,٥%")"#, "0,125"),
        (COMMA, r#""۱,۵"+1"#, "2,5"),
        (COMMA, r#"--"1,5""#, "1,5"),
        (COMMA, r#"+"1,5""#, "1,5"),
        (COMMA, r#"-"1,5""#, "-1,5"),
        (COMMA, r#""1,5"^2"#, "2,25"),
        (COMMA, r#"SUM("1,5";2)"#, "3,5"),
        (COMMA, r#"TEXT("1,5";"0,00")"#, "1,50"),
        (POINT, r#""1,234.5"*2-1"#, "2468"),
        (french, "VALUE(\"1\u{202f}234,5\")", "1234,5"),
        (french, "\"1\u{202f}234,5\"/2", "617,25"),
        (french, "\"\u{202f}123\"+1", "#UNKNOWN!"),
        (POINT, "\"1\u{a0}234\"+1", "#UNKNOWN!"),
        (POINT, "\"12\u{a0}\"+1", "#UNKNOWN!"),
        (unknown, r#"VALUE("1.5")"#, "#UNKNOWN!"),
        (unknown, r#"IFERROR("1,5"+1,0)"#, "#UNKNOWN!"),
        (unknown, r#"--"1.5""#, "#UNKNOWN!"),
        (unknown, r#"VALUE("15%")"#, "0.15"),
        (unknown, r#""15"+1.5"#, "16.5"),
        (POINT, r##"TEXT(1234.5,"#,##0.0")"##, "1,234.5"),
        (COMMA, r##"TEXT(1234,5;"#.##0,0")"##, "1.234,5"),
        (french, "TEXT(1234,5;\"#\u{202f}##0,0\")", "1\u{202f}234,5"),
        (unknown, r##"TEXT(1234.5,"#,##0.0")"##, "#UNKNOWN!"),
        (unknown, r#"TEXT(12,"000")"#, "012"),
        (POINT, "NUMBERVALUE(\"1,5\")", "15"),
        (COMMA, "NUMBERVALUE(\"1,5\")", "1,5"),
        (COMMA, "NUMBERVALUE(\"1.234,5\")", "1234,5"),
        (french, "NUMBERVALUE(\"1\u{202f}234,5\")", "1234,5"),
        (unknown, "NUMBERVALUE(\"1,5\")", "#UNKNOWN!"),
        (unknown, "NUMBERVALUE(\"15%\")", "0.15"),
        (unknown, "NUMBERVALUE(\"2.500,27\",\",\",\".\")", "2500.27"),
        (COMMA, "FIXED(1234567/1000;1)", "1.234,6"),
        (swiss, "FIXED(1234.567,1)", "1’234.6"),
        (french, "FIXED(1234567/1000;1)", "1\u{202f}234,6"),
        (unknown, "FIXED(1234.567,1)", "#UNKNOWN!"),
        (unknown, "FIXED(1234.567,0)", "#UNKNOWN!"),
        (unknown, "FIXED(1234.567,0,TRUE)", "1235"),
        (unknown, "FIXED(12.6,0)", "13"),
    ] {
        assert_eq!(result_in(region, &[], formula), wanted, "{formula}");
    }
}

/// Each of these ran far longer than a formula may.
#[test]
fn many_matches_in_a_long_text_end_in_time() {
    for formula in [
        "LEN(REGEXREPLACE(REPT(\"A\",32767),\".*[^A-Z]|[A-Z]\",\"x\"))",
        "LEN(REGEXREPLACE(REPT(\"A\",32767),\".*[^A-Z]|[A-Z]\",\"x\",-1))",
        "COLUMNS(REGEXEXTRACT(REPT(\"A\",32767),\".*[^A-Z]|[A-Z]\",1))",
    ] {
        let start = Instant::now();
        let shown = result(&[], formula);
        let taken = start.elapsed();
        assert!(taken < Duration::from_secs(8), "{formula} took {taken:?}");
        // A fast computer may work it out.
        assert!(
            ["#LIMIT!", "32767"].contains(&&*shown),
            "{formula}: {shown}"
        );
    }
    // One search alone would be too long.
    let formula = "REGEXTEST(REPT(\"a\",32767),\"[a-z]{1000}b\")";
    assert_eq!(result(&[], formula), "#LIMIT!");
}

/// What Excel's file format has for letters that XML does not allow.
#[test]
fn letters_without_a_place_in_xml_come_back_from_a_file() {
    let s = session(&[
        ("A1", "=\"a\"&CHAR(1)&\"b\""),
        ("A2", "=CHAR(8)&CHAR(13)&CHAR(10)"),
        ("A3", "'_x0001_ and _x005F_"),
        ("A4", "=REPLACE(A3,1,0,\"\")"),
        ("A5", "plain_text"),
    ]);
    let bytes = saved(&s);
    let part = |name: &str| {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        let mut out = String::new();
        std::io::Read::read_to_string(&mut zip.by_name(name).unwrap(), &mut out).unwrap();
        out
    };
    let cells = part("xl/worksheets/sheet1.xml");
    assert!(cells.contains("<v>a_x0001_b</v>"), "{cells}");
    assert!(cells.contains("<v>_x0008__x000D_\n</v>"), "{cells}");
    let strings = part("xl/sharedStrings.xml");
    let escaped = "_x005F_x0001_ and _x005F_x005F_";
    assert!(strings.contains(escaped), "{strings}");
    assert!(strings.contains("plain_text"), "{strings}");
    let open =
        |bytes: &[u8]| parse_bytes(bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let mut again = EditSession::from_workbook(open(&bytes));
    for cell in ["A1", "A2", "A3", "A4", "A5"] {
        assert_eq!(value(&again, cell), value(&s, cell), "{cell}");
    }
    // Saved once more after a change, with the strings that the file has already.
    put(&mut again, "B1", "new");
    let last = EditSession::from_workbook(open(&saved(&again)));
    for cell in ["A1", "A2", "A3", "A4", "A5"] {
        assert_eq!(value(&last, cell), value(&s, cell), "{cell}");
    }
}

/// Each of these depends on something that Microsoft does not describe.
#[test]
fn what_is_not_described_is_not_known() {
    for formula in [
        "REGEXTEST(\"abc\",\"a(?=b)\")",
        "REGEXTEST(\"abc\",\"(\")",
        "REGEXREPLACE(\"abc\",\"x*\",\"-\")",
        "REGEXREPLACE(\"abc\",\"b\",\"\\n\")",
        "REGEXREPLACE(\"abc\",\"b\",\"$1\")",
        "REGEXEXTRACT(\"محمد\",\"\\w+\")",
        "REGEXEXTRACT(\"ab\",\"(a)(b)\",2)",
        "REGEXREPLACE(\"10 m²\",\"\\W\",\"\")",
        "REGEXEXTRACT(\"مُحَمَّد\",\"\\w+\")",
        "FIND(\"\",\"abc\",4)",
        "SEARCH(\"\",\"abc\",9)",
        "SEARCH(\"*\",\"abc\",4)",
        "SEARCH(\"**\",\"abc\",4)",
        "VALUE(\"5\"&CHAR(160))",
        "CODE(\"é\")",
        "CHAR(200)",
        "UPPER(\"straße\")",
        "VALUE(\"$5\")",
        "VALUE(\"1,2\")",
        "FIXED(-0.001)",
        "ARRAYTOTEXT(1,1)",
        "TEXTSPLIT(\"a, b\",{\",\",\", \"})",
        "TEXTSPLIT(\"\",\",\")",
        "TEXTBEFORE(\"\",\",\")",
    ] {
        assert_eq!(result(&[], formula), "#UNKNOWN!", "{formula}");
    }
}

/// An emoji is one letter or two. The workbook says which, as Excel has had it since 2025.
#[test]
fn an_emoji_only_matters_where_letters_are_counted() {
    for (formula, wanted) in [
        ("LEN(A1)", "#UNKNOWN!"),
        ("LEFT(A1,2)", "ab"),
        ("LEFT(A1,3)", "#UNKNOWN!"),
        ("LEFT(A1,99)", "ab😀cd"),
        ("RIGHT(A1,2)", "cd"),
        ("RIGHT(A1,3)", "#UNKNOWN!"),
        ("MID(A1,2,1)", "b"),
        ("MID(A1,4,1)", "#UNKNOWN!"),
        ("FIND(\"b\",A1)", "2"),
        ("FIND(\"c\",A1)", "#UNKNOWN!"),
        ("FIND(\"x\",A1)", "#VALUE!"),
        ("REPLACE(A1,1,1,\"x\")", "xb😀cd"),
        ("SUBSTITUTE(A1,\"c\",\"x\")", "ab😀xd"),
        ("UNICODE(MID(A1,1,99))", "97"),
    ] {
        assert_eq!(result(&["ab😀cd"], formula), wanted, "{formula}");
    }
    assert_eq!(result(&["😀"], "UNICODE(A1)"), "128512");
    assert_eq!(result(&[], "UNICHAR(128512)"), "😀");
}

/// Vowel marks and joined letters are letters of their own in Excel too.
#[test]
fn arabic_is_counted_and_cut_by_its_letters() {
    for (formula, wanted) in [
        ("LEN(A1)", "9"),
        ("LEFT(A1,2)", "مُ"),
        ("RIGHT(A1,2)", "دٌ"),
        ("MID(A1,3,2)", "حَ"),
        ("PROPER(A1)", "مُحَمَّدٌ"),
        ("UPPER(A1)", "مُحَمَّدٌ"),
        ("REPLACE(A1,1,2,\"\")", "حَمَّدٌ"),
        ("SUBSTITUTE(A1,UNICHAR(1617),\"\")", "مُحَمَدٌ"),
        ("UNICODE(A1)", "1605"),
    ] {
        assert_eq!(result(&["مُحَمَّدٌ"], formula), wanted, "{formula}");
    }
    let words = filled("تفاح، موز، تين", "TEXTSPLIT(A1,\"، \")", "C1:E1");
    assert_eq!(words, "تفاح,موز,تين");
}

/// These had a wrong result without a word.
#[test]
fn errors_and_counts_are_not_passed_over() {
    check(&[
        ("LEN(1/0)", "#DIV/0!"),
        ("UPPER(NA())", "#N/A"),
        ("EXACT(NA(),\"#N/A\")", "#N/A"),
        ("TEXT(NA(),\"0\")", "#N/A"),
        ("TEXTJOIN(NA(),TRUE,1,2)", "#N/A"),
        ("LEFT(\"abc\",\"x\")", "#VALUE!"),
        ("LEFT(\"abc\",-1)", "#VALUE!"),
        ("RIGHT(\"abc\",-1)", "#VALUE!"),
        ("RIGHT(\"abc\",0)", ""),
        ("FIND(\"a\",\"abc\",0)", "#VALUE!"),
        ("FIND(\"\",\"abc\",3)", "3"),
        ("FIND(\"\",\"\")", "1"),
        ("SUBSTITUTE(\"aaa\",\"a\",\"b\",0)", "#VALUE!"),
        ("SUBSTITUTE(\"aaa\",\"a\",\"b\",9)", "aaa"),
        ("SEARCH(\"b?d\",\"abcd\")", "2"),
        ("SEARCH(\"*d\",\"abcd\")", "1"),
        ("SEARCH(\"~?\",\"ab?\")", "3"),
        ("LEN(TRIM(\"  a   b  \"))", "3"),
        // Only plain spaces are removed.
        ("LEN(TRIM(UNICHAR(160)&\"a\"))", "2"),
        ("VALUE(\"5%\")", "0.05"),
        ("VALUE(\"1,234.5\")", "1234.5"),
        ("VALUE(\"abc\")", "#VALUE!"),
        ("REPT(\"ab\",2.9)", "abab"),
        ("REPT(\"\",1E9)", ""),
    ]);
}

#[test]
fn a_list_of_texts_gives_a_list_of_results() {
    let s = session(&[
        ("A1", "ab-1"),
        ("A2", "cd-2"),
        ("C1", "=TEXTBEFORE(A1:A2,\"-\")"),
        ("D1", "=REGEXEXTRACT(A1:A2,\"[0-9]\")"),
        ("E1", "=REPLACE(A1:A2,1,1,\"x\")"),
        ("F1", "=SUMPRODUCT(LEN(A1:A2))"),
    ]);
    assert_eq!(region(&s, "C1:E2"), "ab,1,xb-1;cd,2,xd-2");
    assert_eq!(value(&s, "F1"), CellValue::Number(8.));
}

#[test]
fn width_currency_and_arabic_byte_functions() {
    check(&[
        ("DBCS(\"A1! س\")", "Ａ１！　س"),
        ("ASC(\"Ａ１！　س\")", "A1! س"),
        ("DBCS(\"ｶﾞｯﾂﾎﾟｰｽﾞ\")", "ガッツポーズ"),
        ("ASC(\"ガッツポーズ\")", "ｶﾞｯﾂﾎﾟｰｽﾞ"),
        ("ASC(DBCS(\"أَهْلًا 123\"))", "أَهْلًا 123"),
        ("DBCS(1/0)", "#DIV/0!"),
        ("DOLLAR(-1234.567)", "($1,234.57)"),
        ("DOLLAR(1250,-2)", "$1,300"),
        ("DOLLAR(1,128)", "#VALUE!"),
        ("DOLLAR(1/0)", "#DIV/0!"),
        ("BAHTTEXT(0)", "ศูนย์บาทถ้วน"),
        ("BAHTTEXT(0.05)", "ห้าสตางค์"),
        ("BAHTTEXT(-21.11)", "ลบยี่สิบเอ็ดบาทสิบเอ็ดสตางค์"),
        ("BAHTTEXT(1234)", "หนึ่งพันสองร้อยสามสิบสี่บาทถ้วน"),
        ("BAHTTEXT(999999.999)", "หนึ่งล้านบาทถ้วน"),
        ("BAHTTEXT(1/0)", "#DIV/0!"),
        ("LENB(\"é\")", "1"),
        ("LENB(\"مُدُن\")", "5"),
        ("LEFTB(\"مُدُن\",2)", "مُ"),
        ("RIGHTB(\"مُدُن\",1)", "ن"),
        ("MIDB(\"مُدُن\",3,2)", "دُ"),
        ("REPLACEB(\"مُدُن\",3,2,\"ز\")", "مُزن"),
        ("FINDB(\"د\",\"مُدُن\")", "3"),
        ("SEARCHB(\"ن\",\"مُدُن\")", "5"),
        ("PHONETIC(\"abc\")", "#VALUE!"),
    ]);
    assert_eq!(result_in(COMMA, &[], "DOLLAR(1234,56;2)"), "$1.234,56");
    assert_eq!(result(&["علي", "Mona"], "PHONETIC(A1:A2)"), "علي Mona");
}

#[test]
fn modern_and_legacy_text_calls_survive_xlsx() {
    let mut s = session(&[("A1", "س:ABC")]);
    s.set_region(POINT);
    let cases = [
        ("B1", "=DBCS(TEXTAFTER(A1,\":\"))", "ＡＢＣ"),
        ("B2", "=ASC(B1)", "ABC"),
        ("B3", "=PHONETIC(A1)", "س:ABC"),
        ("B4", "=BAHTTEXT(11)", "สิบเอ็ดบาทถ้วน"),
        ("B5", "=DOLLAR(12,0)", "$12"),
        ("B6", "=TEXTBEFORE(A1,\":\")", "س"),
        ("B7", "=UNICHAR(1580)", "ج"),
    ];
    for (cell, formula, expected) in cases {
        put(&mut s, cell, formula);
        assert_eq!(shown(&s, cell), expected, "{formula}");
    }
    let bytes = saved(&s);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let mut xml = String::new();
    std::io::Read::read_to_string(
        &mut zip.by_name("xl/worksheets/sheet1.xml").unwrap(),
        &mut xml,
    )
    .unwrap();
    for name in ["TEXTBEFORE", "TEXTAFTER", "UNICHAR"] {
        assert!(xml.contains(&format!("_xlfn.{name}(")), "{xml}");
    }
    for name in ["PHONETIC", "BAHTTEXT", "DOLLAR", "ASC"] {
        assert!(
            xml.contains(&format!("{name}(")) && !xml.contains(&format!("_xlfn.{name}(")),
            "{xml}"
        );
    }
    let wb = parse_bytes(&bytes, Some("text.xlsx"), &SecurityLimits::default()).unwrap();
    let mut again = EditSession::from_workbook(wb);
    again.set_region(POINT);
    for (cell, _, expected) in cases {
        assert_eq!(shown(&again, cell), expected, "{cell}");
    }
    put(&mut again, "A1", "ج:XYZ");
    assert_eq!(shown(&again, "B1"), "ＸＹＺ");
    assert_eq!(shown(&again, "B3"), "ج:XYZ");
}

#[test]
fn regional_arithmetic_on_a_range() {
    let mut s = session(&[]);
    s.set_region(COMMA);
    put(&mut s, "A1", "'1,5");
    put(&mut s, "A2", "'1.234,5");
    put(&mut s, "C1", "=--(A1:A2)+1");
    assert_eq!(region(&s, "C1:C2"), "2,5;1235,5");
}
