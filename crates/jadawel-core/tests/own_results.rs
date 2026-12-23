// SPDX-License-Identifier: MPL-2.0
//! A saved file says which results Jadawel worked out, so that they do not count as those of
//! Excel after it is opened again.
use jadawel_core::{write_xlsx, EditSession};

mod cells;
mod package;
use cells::*;
use package::Package;

const LIST: &str = "xl/jadawelResults.xml";
const UNKNOWN: &str = "#UNKNOWN!";
const SUM: &str = "=SUMIFS(A1:A3,B1:B3,\"x\")";

/// A saved workbook with a sum of 6 in E1. Nobody knows the sum if A3 is `TRUE`.
fn summed() -> Vec<u8> {
    let mut s = session(&[
        ("A1", "1"),
        ("A2", "2"),
        ("A3", "3"),
        ("B1", "x"),
        ("B2", "x"),
        ("B3", "x"),
    ]);
    put(&mut s, "E1", SUM);
    assert_eq!(shown(&s, "E1"), "6");
    bytes(&s)
}

fn bytes(s: &EditSession) -> Vec<u8> {
    write_xlsx(s.workbook()).unwrap()
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("a.xlsx"), &Default::default()).unwrap()
}

#[test]
fn a_number_worked_out_before_saving_does_not_stay() {
    let mut s = open(&summed());
    assert_eq!(shown(&s, "E1"), "6");
    put(&mut s, "A3", "TRUE");
    assert_eq!(shown(&s, "E1"), UNKNOWN);
    // Nor after the next file.
    let mut s = open(&bytes(&s));
    assert_eq!(shown(&s, "E1"), UNKNOWN);
    put(&mut s, "A3", "4");
    assert_eq!(shown(&s, "E1"), "7");
    let mut s = open(&bytes(&s));
    put(&mut s, "A3", "TRUE");
    assert_eq!(shown(&s, "E1"), UNKNOWN);
}

/// Excel worked out everything if it saved the file, even if it took the list along.
#[test]
fn the_list_does_not_count_once_another_program_saved_the_file() {
    let saved = Package::read_all(&summed());
    let written = open(&saved.bytes());
    let mut changed = saved.clone();
    let book = changed.text("xl/workbook.xml").to_owned() + "<!-- -->";
    changed.parts.insert("xl/workbook.xml".into(), book.into());
    let mut more = saved;
    more.parts
        .insert("docProps/new.xml".into(), b"<a/>".to_vec());
    for (mut s, stays) in [
        (written, false),
        (open(&changed.bytes()), true),
        (open(&more.bytes()), true),
    ] {
        put(&mut s, "A3", "TRUE");
        assert_eq!(shown(&s, "E1"), if stays { "6" } else { UNKNOWN });
    }
}

#[test]
fn a_file_has_one_list_and_keeps_it_as_it_is() {
    let first = summed();
    let s = open(&first);
    assert!(bytes(&s) == first, "nobody changed anything");
    let mut s = s;
    put(&mut s, "A3", "TRUE");
    put(&mut s, "E3", "=A1+A2");
    let second = Package::read_all(&bytes(&s));
    let list = second.text(LIST);
    let cells = "<cells ref=\"E3\"/><cells error=\"#UNKNOWN!\" ref=\"E1\"/>";
    assert!(list.contains(cells), "{list}");
    for path in ["[Content_Types].xml", "xl/_rels/workbook.xml.rels"] {
        let count = second.text(path).matches("jadawelResults.xml").count();
        assert_eq!(count, 1, "{path}");
    }
    put(&mut s, "E1", "");
    put(&mut s, "E3", "");
    let third = Package::read_all(&bytes(&s));
    assert!(!third.parts.contains_key(LIST));
    for path in ["[Content_Types].xml", "xl/_rels/workbook.xml.rels"] {
        assert!(!third.text(path).contains("jadawelResults.xml"), "{path}");
    }
}

/// Our own errors come back, and a `#VALUE!` that is right stays one.
#[test]
fn errors_come_back_as_they_were() {
    let mut s = session(&[("A1", "x"), ("C1", "=C2"), ("C2", "=C1"), ("D1", "=A1*2")]);
    let before = ["C1", "D1"].map(|cell| shown(&s, cell));
    assert_eq!(before[1], "#VALUE!");
    let again = open(&bytes(&s));
    assert_eq!(["C1", "D1"].map(|cell| shown(&again, cell)), before);
    // Also when nothing is worked out, as in the viewer.
    put(&mut s, "A3", "TRUE");
    put(&mut s, "B3", "x");
    put(&mut s, "E1", SUM);
    let wb = jadawel_core::parse_bytes(&bytes(&s), Some("a.xlsx"), &Default::default()).unwrap();
    let cell = wb.sheets[0].get_cell(0, 4).unwrap();
    assert_eq!(wb.format_cell_value(&cell.value, cell.style_id), UNKNOWN);
}
