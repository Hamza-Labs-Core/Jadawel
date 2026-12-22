use jadawel_core::{parse_bytes, write_xlsx, SecurityLimits};
use std::io::{Cursor, Read};
fn part(bytes: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut text = String::new();
    zip.by_name(name)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}
#[test]
fn review_samples() {
    let Some(dir) = std::env::var_os("WORKBOOK_SAMPLES") else {
        return;
    };
    for name in ["features.xlsx", "protected.xlsx"] {
        let bytes = std::fs::read(std::path::Path::new(&dir).join(name)).unwrap();
        let book = parse_bytes(&bytes, Some(name), &SecurityLimits::default()).unwrap();
        let out = write_xlsx(&book).unwrap();
        let xml = part(&out, "xl/workbook.xml");
        assert!(xml.contains("state=\"hidden\""), "{xml}");
        assert!(xml.contains("localSheetId=\"0\""));
        for path in ["docProps/core.xml", "docProps/app.xml"] {
            assert_eq!(part(&bytes, path), part(&out, path));
        }
        if name == "protected.xlsx" {
            let protection = |data: &[u8]| {
                let sheet = part(data, "xl/worksheets/sheet1.xml");
                let doc = roxmltree::Document::parse(&sheet).unwrap();
                doc.descendants()
                    .find(|n| n.has_tag_name("sheetProtection"))
                    .unwrap()
                    .attributes()
                    .map(|a| (a.name().to_owned(), a.value().to_owned()))
                    .collect::<std::collections::BTreeMap<_, _>>()
            };
            assert_eq!(protection(&bytes), protection(&out));
        }
    }
}
#[test]
fn hidden_sheets_and_local_names_follow_their_sheet() {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, xml: &str| {
        use std::io::Write;
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    };
    add(
        "xl/workbook.xml",
        r#"<workbook><sheets><sheet name="Old"/><sheet name="Public"/><sheet name="Private" state="hidden"/><sheet name="Secret" state="veryHidden"/></sheets>
    <definedNames><definedName name="Area" localSheetId="2">Private!$A$1</definedName><definedName name="Area" localSheetId="3">Secret!$B$2</definedName><definedName name="Area">Public!$C$3</definedName></definedNames></workbook>"#,
    );
    for index in 1..=4 {
        add(
            &format!("xl/worksheets/sheet{index}.xml"),
            r#"<worksheet><sheetData/><sheetProtection sheet="0" password="ABCD" selectLockedCells="1" objects="0"/></worksheet>"#,
        );
    }
    add(
        "docProps/core.xml",
        r#"<properties><title>PLAN123</title></properties>"#,
    );
    let bytes = zip.finish().unwrap().into_inner();
    let mut book = parse_bytes(&bytes, Some("file.xlsx"), &SecurityLimits::default()).unwrap();
    book.sheets.remove(0);
    let out = write_xlsx(&book).unwrap();
    let xml = part(&out, "xl/workbook.xml");
    let doc = roxmltree::Document::parse(&xml).unwrap();
    for (name, state, index, address) in [
        ("Private", "hidden", "1", "Private!$A$1"),
        ("Secret", "veryHidden", "2", "Secret!$B$2"),
    ] {
        assert!(doc.descendants().any(|n| n.has_tag_name("sheet")
            && n.attribute("name") == Some(name)
            && n.attribute("state") == Some(state)));
        assert!(doc.descendants().any(|n| n.has_tag_name("definedName")
            && n.attribute("localSheetId") == Some(index)
            && n.text() == Some(address)));
    }
    assert!(xml.contains("Public!$C$3"));
    assert_eq!(
        part(&out, "docProps/core.xml"),
        part(&bytes, "docProps/core.xml")
    );
    assert!(part(&out, "_rels/.rels").contains("docProps/core.xml"));
    assert!(part(&out, "[Content_Types].xml").contains("/docProps/core.xml"));
    assert!(part(&out, "xl/worksheets/sheet3.xml").contains(
        r#"<sheetProtection sheet="0" password="ABCD" selectLockedCells="1" objects="0"/>"#
    ));
}
