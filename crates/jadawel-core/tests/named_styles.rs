// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{styles::GALLERY, write::write_xlsx, EditSession, SecurityLimits};

#[test]
fn gallery_and_custom_history() {
    let mut edit = EditSession::new_blank(false);
    assert_eq!(GALLERY.len(), 21);
    let input = edit.style_patch("Input").unwrap();
    edit.set_range_style(0, 0, 0, 0, 1, &input).unwrap();
    edit.define_style("Costs", 1, false).unwrap();
    let custom = edit.style_patch("Costs").unwrap();
    edit.set_range_style(0, 1, 0, 1, 0, &custom).unwrap();
    let id = edit.workbook().sheets[0].get_cell(1, 0).unwrap().style_id;
    assert!(edit.workbook().style(id).fill.background.is_some());
    edit.define_style("Costs", 0, true).unwrap();
    assert!(edit.workbook().style(id).fill.background.is_none());
    edit.delete_style("Costs").unwrap();
    assert!(edit.style_patch("Costs").is_err());
    assert!(edit.undo());
    assert!(edit.style_patch("Costs").is_ok());
    assert!(edit.undo());
    assert!(edit.workbook().style(id).fill.background.is_some());
    assert!(edit.redo());
    assert!(edit.workbook().style(id).fill.background.is_none());
}

#[test]
fn linked_styles_follow_theme_across_saves() {
    let mut edit = EditSession::new_blank(true);
    let accent = edit.style_patch("Accent 1").unwrap();
    edit.set_range_style(0, 0, 0, 0, 0, &accent).unwrap();
    edit.define_style("نتيجة", 1, false).unwrap();
    let input = edit.style_patch("Input").unwrap();
    edit.set_range_style(0, 1, 0, 1, 0, &input).unwrap();
    let fixed = edit.workbook().styles[2].fill.background;
    for palette in [1, 2] {
        edit.set_theme(palette, palette).unwrap();
        let bytes = write_xlsx(edit.workbook()).unwrap();
        edit = EditSession::open(&bytes, Some("book.xlsx"), &SecurityLimits::default()).unwrap();
        let wb = edit.workbook();
        assert_eq!(wb.theme_pair, palette);
        assert_eq!(wb.styles[2].fill.background, fixed);
        assert_eq!(
            &*wb.styles[1].font.family,
            jadawel_core::styles::PAIRS[palette].1
        );
        assert_eq!(wb.styles[1].fill.background, Some(wb.theme_colors[4]));
        assert!(edit.style_patch("نتيجة").is_ok());
    }
}

fn part(bytes: &[u8], path: &str) -> String {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut xml = String::new();
    zip.by_name(path).unwrap().read_to_string(&mut xml).unwrap();
    roxmltree::Document::parse(&xml).unwrap();
    xml
}

#[test]
fn excel_style_records_and_arabic_fonts_survive_edits() {
    let mut edit = EditSession::new_blank(false);
    for (pair, (_, _, arab)) in jadawel_core::styles::PAIRS.iter().enumerate() {
        edit.set_theme(pair, pair).unwrap();
        let patch = edit.style_patch("Heading 1").unwrap();
        edit.set_range_style(0, 1, 1, 1, 1, &patch).unwrap();
        let name = "R&D";
        edit.define_style(name, 1, pair != 0).unwrap();
        let bytes = write_xlsx(edit.workbook()).unwrap();
        let theme = part(&bytes, "xl/theme/theme1.xml");
        assert_eq!(
            theme
                .matches(&format!(r#"script="Arab" typeface="{arab}""#))
                .count(),
            2
        );
        assert!(part(&bytes, "xl/_rels/workbook.xml.rels").contains("theme/theme1.xml"));
        assert!(part(&bytes, "[Content_Types].xml").contains("theme/theme1.xml"));
        let xml = part(&bytes, "xl/styles.xml");
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let definitions = doc
            .descendants()
            .find(|n| n.has_tag_name("cellStyleXfs"))
            .unwrap();
        let names = doc
            .descendants()
            .find(|n| n.has_tag_name("cellStyles"))
            .unwrap();
        assert_eq!(definitions.attribute("count"), names.attribute("count"));
        assert!(names.children().any(|n| n.attribute("name") == Some(name)));
        edit = EditSession::open(&bytes, Some("book.xlsx"), &SecurityLimits::default()).unwrap();
    }
    edit.delete_style("R&D").unwrap();
    let bytes = write_xlsx(edit.workbook()).unwrap();
    assert!(!part(&bytes, "xl/styles.xml").contains("R&amp;D"));
}
