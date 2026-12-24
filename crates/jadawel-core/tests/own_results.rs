// SPDX-License-Identifier: MPL-2.0
//! A saved file says which results Jadawel worked out, so that they do not count as those of
//! Excel after it is opened again.
use jadawel_core::{write_xlsx, EditSession};

mod cells;
mod package;
use cells::*;
use package::{list_parts, Package, REL, RESULTS};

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
    let list = second.text(&list_parts(1)[0]);
    let cells = "<cells ref=\"E3\"/><cells error=\"UNKNOWN\" ref=\"E1\"/>";
    assert!(list.contains(cells), "{list}");
    let custom = |package: &Package| {
        let parts = package.parts.iter();
        let texts = parts.map(|(path, data)| {
            let is_own = path.starts_with("customXml/");
            usize::from(is_own)
                + String::from_utf8_lossy(data)
                    .matches("customXml/item")
                    .count()
        });
        texts.sum::<usize>()
    };
    // Three parts, one type and one link.
    assert_eq!(custom(&second), 5);
    put(&mut s, "E1", "");
    put(&mut s, "E3", "");
    let third = Package::read_all(&bytes(&s));
    assert_eq!(custom(&third), 0);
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

/// The names, types and links are those that the format has for data of other programs.
#[test]
fn the_list_is_an_ordinary_custom_xml_part() {
    let types = "application/vnd.openxmlformats-officedocument.customXmlProperties+xml";
    let own = "<project xmlns=\"urn:x\">مشروع</project>";
    let link =
        format!(r#"<Relationship Id="rId1" Type="{REL}/customXmlProps" Target="itemProps1.xml"/>"#);
    let mut package = Package::new()
        .part("customXml/item1.xml", "application/xml", own)
        .part("customXml/itemProps1.xml", types, "<a xmlns=\"urn:y\"/>")
        .link(
            "xl/workbook.xml",
            "rId7",
            "customXml",
            "../customXml/item1.xml",
        );
    let links = package.text("xl/_rels/workbook.xml.rels");
    let start = &links[..links.find("<Relationship ").unwrap()];
    let links = format!("{start}{link}</Relationships>");
    let path = "customXml/_rels/item1.xml.rels";
    package.parts.insert(path.into(), links.into());

    let mut s = open(&package.bytes());
    put(&mut s, "E1", "=A1+A2");
    let first = bytes(&s);
    let mut again = open(&first);
    put(&mut again, "E2", "=A1+A2");
    for saved in [first, bytes(&again)] {
        let saved = Package::read_all(&saved);
        // What was there before is as it was, and the list comes after it.
        for part in list_parts(1) {
            assert_eq!(saved.text(&part), package.text(&part), "{part}");
        }
        assert_eq!(saved.list(), Some(2));
        let [_, properties, links] = list_parts(2);
        let text = saved.text(&properties);
        let doc = roxmltree::Document::parse(text).unwrap();
        let root = doc.root_element();
        let space = "http://schemas.openxmlformats.org/officeDocument/2006/customXml";
        assert!(root.has_tag_name((space, "datastoreItem")), "{text}");
        let id = root.attribute((space, "itemID")).unwrap();
        assert!(
            id.len() == 38 && id.starts_with('{') && id.ends_with('}'),
            "{id}"
        );
        let schema = doc
            .descendants()
            .find(|n| n.has_tag_name((space, "schemaRef")));
        assert_eq!(schema.unwrap().attribute((space, "uri")), Some(RESULTS));
        assert!(saved
            .text(&links)
            .contains(&link.replace("Props1", "Props2")));

        let text = saved.text("[Content_Types].xml");
        let new = format!(r#"<Override PartName="/{properties}" ContentType="{types}"/>"#);
        assert_eq!(text.matches(&new).count(), 1, "{text}");
        assert!(text.contains(r#"<Default Extension="xml" ContentType="application/xml"/>"#));
        let text = saved.text("xl/_rels/workbook.xml.rels");
        for (kind, target) in [("customXml", 1), ("customXml", 2)] {
            let end = format!(r#" Type="{REL}/{kind}" Target="../customXml/item{target}.xml"/>"#);
            assert_eq!(text.matches(&end).count(), 1, "{text}");
        }
        let doc = roxmltree::Document::parse(text).unwrap();
        let ids = doc.descendants().filter_map(|n| n.attribute("Id"));
        let count = ids.clone().count();
        assert_eq!(ids.collect::<std::collections::BTreeSet<_>>().len(), count);
    }
}

/// Only what others put there is lost when the file has to be written new.
#[test]
fn the_list_itself_is_never_lost() {
    let saved = Package::read_all(&summed());
    let lost = |package: &Package| {
        let mut wb = open(&package.bytes()).workbook().clone();
        wb.forget_source();
        let lost = jadawel_core::losses::losses_on_save(&wb).into_iter();
        lost.map(|loss| loss.kind).collect::<Vec<_>>()
    };
    assert_eq!(saved.list(), Some(1));
    assert_eq!(lost(&saved), []);
    let other = saved.part("customXml/item7.xml", "application/xml", "<x/>");
    assert_eq!(lost(&other), [jadawel_core::losses::LossKind::CustomXml]);
}
