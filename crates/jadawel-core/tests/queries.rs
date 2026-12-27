// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{edit::queries::Import, write_ods, write_xlsx, EditSession, SecurityLimits};
use std::io::{Cursor, Read};

fn csv(bytes: &[u8]) -> Import {
    let mut data = Import::new("C:/A&B.csv".into(), String::new(), false);
    data.append("data.csv", bytes).unwrap();
    data
}
fn part(bytes: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut xml = String::new();
    zip.by_name(name).unwrap().read_to_string(&mut xml).unwrap();
    xml
}

#[test]
fn text_query_survives_save_edit_and_refresh_without_source_access() {
    let mut session = EditSession::new_blank(false);
    let i = session
        .import_data(csv(b"name,value\nA,1\nB,2"), false)
        .unwrap();
    let bytes = write_xlsx(session.workbook()).unwrap();
    let xml = part(&bytes, "xl/connections.xml");
    assert!(xml.contains("A&amp;B.csv"));
    assert!(xml.contains("refreshOnLoad=\"0\""));
    assert!(part(&bytes, "xl/queryTables/queryTable1.xml").contains("connectionId=\"1\""));
    assert!(part(&bytes, "xl/worksheets/_rels/sheet2.xml.rels").contains("queryTable1.xml"));
    assert!(part(&bytes, "xl/_rels/workbook.xml.rels").contains("connections.xml"));
    let mut reopened =
        EditSession::open(&bytes, Some("cache.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(reopened.workbook().sheets[i].query().unwrap().rows, 2);
    reopened
        .refresh_data(vec![(i, csv(b"name,value\nC,3"))])
        .unwrap();
    assert!(reopened.workbook().sheets[i].get_cell(2, 1).is_none());
    let updated = write_xlsx(reopened.workbook()).unwrap();
    assert_eq!(part(&updated, "xl/connections.xml"), xml);
    assert!(reopened.undo());
    assert_eq!(reopened.workbook().sheets[i].query().unwrap().rows, 2);
}

#[test]
fn arabic_headers_and_mixed_values() {
    let text = "الاسم,القيمة\nسارة A,42";
    let mut samples = vec![
        text.as_bytes().to_vec(),
        format!("\u{feff}{text}").into_bytes(),
        encoding_rs::WINDOWS_1256.encode(text).0.into_owned(),
    ];
    for prefix in ["", "\u{feff}"] {
        let s = format!("{prefix}{text}");
        samples.push(s.encode_utf16().flat_map(u16::to_le_bytes).collect());
        samples.push(s.encode_utf16().flat_map(u16::to_be_bytes).collect());
    }
    for bytes in samples {
        let mut session = EditSession::new_blank(false);
        let i = session.import_data(csv(&bytes), false).unwrap();
        let s = &session.workbook().sheets[i];
        assert!(s.right_to_left);
        assert_eq!(s.get_cell(0, 0).unwrap().value.to_plain_string(), "الاسم");
        assert_eq!(s.get_cell(1, 0).unwrap().value.to_plain_string(), "سارة A");
    }
}

#[test]
fn folder_aligns_headers_and_rejects_schema_drift() {
    let mut data = Import::new("C:/folder".into(), String::new(), true);
    data.append("a.csv", b"name,value\nA,1").unwrap();
    data.append("b.tsv", b"value\tname\n2\tB").unwrap();
    assert!(data.append("c.csv", b"name,total\nC,3").is_err());
    let mut s = EditSession::new_blank(false);
    let i = s.import_data(data, false).unwrap();
    assert_eq!(
        s.workbook().sheets[i]
            .get_cell(2, 0)
            .unwrap()
            .value
            .to_plain_string(),
        "B"
    );
    assert!(s.undo());
    assert_eq!(s.workbook().sheets.len(), 1);
}

#[test]
fn pick_a_named_sheet_from_either_package() {
    let mut s = EditSession::new_blank(false);
    let i = s.add_sheet("Sales", true).unwrap();
    s.set_cell_input(i, 0, 0, "City").unwrap();
    s.set_cell_input(i, 1, 0, "مكة").unwrap();
    for (name, bytes) in [
        ("source.xlsx", write_xlsx(s.workbook()).unwrap()),
        ("source.ods", write_ods(s.workbook()).unwrap()),
    ] {
        let mut data = Import::new(name.into(), "Sales".into(), false);
        data.append(name, &bytes).unwrap();
        let mut dest = EditSession::new_blank(false);
        let j = dest.import_data(data, false).unwrap();
        assert_eq!(
            dest.workbook().sheets[j]
                .get_cell(1, 0)
                .unwrap()
                .value
                .to_plain_string(),
            "مكة"
        );
    }
}

#[test]
fn selects_table_and_rolls_back_a_batch_with_an_invalid_destination() {
    let mut source = EditSession::new_blank(false);
    source.set_cell_input(0, 2, 1, "Product").unwrap();
    source.set_cell_input(0, 3, 1, "Tea").unwrap();
    source
        .create_table(
            0,
            2,
            1,
            3,
            1,
            jadawel_core::table::TableCreateOptions {
                name: Some("Orders".into()),
                header_row: true,
                ..Default::default()
            },
        )
        .unwrap();
    let mut data = Import::new("sales.xlsx".into(), "Orders".into(), false);
    data.append("sales.xlsx", &write_xlsx(source.workbook()).unwrap())
        .unwrap();
    let mut dest = EditSession::new_blank(false);
    let i = dest.import_data(data, false).unwrap();
    assert_eq!(
        dest.workbook().sheets[i]
            .get_cell(1, 0)
            .unwrap()
            .value
            .to_plain_string(),
        "Tea"
    );
    let j = dest.import_data(csv(b"name,value\nA,1"), false).unwrap();
    assert!(dest
        .refresh_data(vec![
            (j, csv(b"name,value\nB,2")),
            (i, csv(b"name,value\nC,3"))
        ])
        .is_err());
    assert_eq!(
        dest.workbook().sheets[j]
            .get_cell(1, 0)
            .unwrap()
            .value
            .to_plain_string(),
        "A"
    );
}
