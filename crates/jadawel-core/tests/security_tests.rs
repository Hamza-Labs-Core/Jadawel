use std::io::Write;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use jadawel_core::security::{parse_xml_safe, sanitize_zip_path};
use jadawel_core::{parse_bytes, JadawelError, SecurityLimits};

fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cur = std::io::Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cur);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }
    cur.into_inner()
}

#[test]
fn rejects_zip_path_traversal() {
    assert!(sanitize_zip_path("../evil.xml").is_err());
    assert!(sanitize_zip_path("xl/../../etc/passwd").is_err());
    assert!(sanitize_zip_path("/abs/path.xml").is_err());
    assert!(sanitize_zip_path("C:\\Windows\\system32").is_err());
    assert_eq!(
        sanitize_zip_path("xl/workbook.xml").unwrap(),
        "xl/workbook.xml"
    );
}

#[test]
fn rejects_zip_bomb_compression_ratio_and_uncompressed_limit() {
    // 1 MiB of zeros compresses to ~1 KiB (ratio > 1000x!)
    let bomb_payload = vec![b'A'; 1024 * 1024];
    let zip_bytes = make_zip(&[
        (
            "xl/workbook.xml",
            b"<workbook><sheets><sheet name=\"S1\" sheetId=\"1\"/></sheets></workbook>",
        ),
        ("xl/worksheets/sheet1.xml", &bomb_payload),
    ]);

    let limits = SecurityLimits::default();
    let err = parse_bytes(&zip_bytes, Some("bomb.xlsx"), &limits).unwrap_err();
    assert!(matches!(err, JadawelError::SecurityLimit(_)), "got {err:?}");
}

#[test]
fn rejects_zip_entry_count_limit() {
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 0..30 {
        entries.push((format!("f{i}.txt"), b"x".to_vec()));
    }
    let refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let zip_bytes = make_zip(&refs);

    let limits = SecurityLimits {
        max_zip_entries: 10,
        ..Default::default()
    };
    let err = parse_bytes(&zip_bytes, Some("many.xlsx"), &limits).unwrap_err();
    assert!(matches!(err, JadawelError::SecurityLimit(_)));
}

#[test]
fn rejects_xml_entity_expansion_and_deep_nesting() {
    let billion_laughs = r#"<?xml version="1.0"?>
<!DOCTYPE lolz [
 <!ENTITY lol "lol">
 <!ENTITY lol2 "&lol;&lol;&lol;&lol;&lol;">
]>
<workbook>&lol2;</workbook>"#;

    let limits = SecurityLimits::default();
    let err = parse_xml_safe("test.xml", billion_laughs, &limits).unwrap_err();
    assert!(matches!(err, JadawelError::SecurityLimit(_)));

    let deep = format!("{}x{}", "<a>".repeat(200), "</a>".repeat(200));
    let err2 = parse_xml_safe("deep.xml", &deep, &limits).unwrap_err();
    assert!(matches!(err2, JadawelError::SecurityLimit(_)));
}

#[test]
fn enforces_materialized_cell_cap_and_never_panics_on_garbage() {
    let mut csv = String::new();
    for r in 0..100 {
        csv.push_str(&format!("{r},a,b,c\n"));
    }
    let limits = SecurityLimits {
        max_materialized_cells: 50,
        ..Default::default()
    };
    let err = parse_bytes(csv.as_bytes(), Some("big.csv"), &limits).unwrap_err();
    assert!(matches!(err, JadawelError::SecurityLimit(_)));

    // Garbage / truncated ZIP bytes must return Err and never panic
    let corrupt_zip = b"PK\x03\x04\x14\x00\x00\x00corrupt_truncated_bytes";
    let res = parse_bytes(corrupt_zip, Some("bad.xlsx"), &SecurityLimits::default());
    assert!(res.is_err());
}
