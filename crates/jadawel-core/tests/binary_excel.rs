// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{parse_bytes, write_xlsx, CellValue, SecurityLimits, SourceFormat};

// Same three cells from xlwt and SheetJS (C1 replaced with a BrtFmlaNum).
const XLS: &[u8] = include_bytes!("fixtures/data.xls");
const XLSB: &[u8] = include_bytes!("fixtures/data.xlsb");
#[test]
fn binary_to_excel() {
    for (data, kind) in [(XLS, SourceFormat::Xls), (XLSB, SourceFormat::Xlsb)] {
        let limits = SecurityLimits::default();
        let wb = parse_bytes(data, None, &limits).unwrap();
        assert_eq!(wb.source_format, kind);
        assert_eq!(wb.sheets[0].comments[&(0, 0)].as_ref(), "Note");
        let saved = write_xlsx(&wb).unwrap();
        if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                std::path::Path::new(&dir).join(format!("binary-{kind:?}.xlsx")),
                &saved,
            )
            .unwrap();
        }
        let copy = parse_bytes(&saved, Some("copy.xlsx"), &limits).unwrap();
        for book in [&wb, &copy] {
            let sheet = &book.sheets[0];
            assert!(sheet.right_to_left);
            assert!(sheet.has_comments);
            assert!(book
                .cell_comment(0, 0, 0)
                .is_some_and(|note| note.contains("Note")));
            assert_eq!(
                sheet
                    .get_cell(0, 0)
                    .unwrap()
                    .hyperlink
                    .as_ref()
                    .unwrap()
                    .target
                    .as_ref(),
                "https://example.org/"
            );
            assert_eq!(sheet.get_cell(0, 0).unwrap().value, CellValue::text("سلام"));
            assert_eq!(sheet.formatted_cell_text(0, 1, book), "2.00");
            assert_eq!(
                sheet.get_cell(0, 2).unwrap().formula.as_deref(),
                Some("B1+1")
            );
            assert!(sheet.merged_range_at(1, 1).is_some());
        }
    }
}
#[test]
fn arabic_codepage() {
    let book = parse_bytes(
        include_bytes!("fixtures/arabic.xls"),
        None,
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        book.sheets[0].get_cell(0, 0).unwrap().value,
        CellValue::text("سلام")
    );
}
#[test]
fn binary_limits_and_mutation_smoke() {
    for (name, data) in [("a.xls", XLS), ("a.xlsb", XLSB)] {
        for limits in [
            SecurityLimits {
                max_materialized_cells: 1,
                ..Default::default()
            },
            SecurityLimits {
                max_input_bytes: 8,
                ..Default::default()
            },
            SecurityLimits {
                max_materialized_bytes: 1,
                ..Default::default()
            },
            SecurityLimits {
                max_merged_cells: 0,
                ..Default::default()
            },
        ] {
            assert!(parse_bytes(data, Some(name), &limits).is_err());
        }
        for n in [0, 1, 8, 100, 512] {
            assert!(parse_bytes(&data[..n], Some(name), &Default::default()).is_err());
        }
        for i in (0..data.len()).step_by(41) {
            let mut bad = data.to_vec();
            bad[i] ^= 255;
            let _ = parse_bytes(&bad, Some(name), &Default::default());
        }
    }
}

#[test]
fn cyclic_workbook_stream_is_refused() {
    let mut data = XLS.to_vec();
    // Sector zero starts the Workbook stream. Make its FAT entry point to itself.
    let fat = usize::from(data[76]);
    let start = (fat + 1) * 512;
    data[start..start + 4].fill(0);
    assert!(parse_bytes(&data, None, &Default::default()).is_err());
}
