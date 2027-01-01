// SPDX-License-Identifier: MPL-2.0
//! A save starts from the opened file: what nobody touched stays as it was, byte for byte,
//! and what cannot stay right is left out and named.
mod package;

use std::collections::{BTreeMap, BTreeSet};

use jadawel_core::edit::{BorderPatch, TableSetup, PIVOT_MESSAGE};
use jadawel_core::losses::{
    losses_on_save, losses_on_save_as, sheets_macros_may_miss, LossKind as K,
};
use jadawel_core::model::{BorderEdge, BorderLineStyle, CellValue, Color, MergedRange};
use jadawel_core::table_looks::{Layout, Look};
use jadawel_core::{
    write_excel, write_xlsx, CellInput, CivilDate, Clip, EditSession, ExcelKind, PasteMode,
    StylePatch, Workbook,
};
use package::{Package, ARABIC, ARABIC_NAME, MAIN, REL, SALES};

const BOOK: &str = "xl/workbook.xml";
const STYLES: &str = "xl/styles.xml";
const STRINGS: &str = "xl/sharedStrings.xml";
const X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const XM: &str = "http://schemas.microsoft.com/office/excel/2006/main";

fn open_bytes(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("book.xlsx"), &Default::default()).unwrap()
}

fn open(package: &Package) -> EditSession {
    open_bytes(&package.bytes())
}

/// Save and check that the new file is whole. `name` is the name of the pair of files that
/// the Open XML SDK checks in CI.
fn save(name: &str, before: &Package, session: &EditSession) -> Package {
    save_as(name, before, session, ExcelKind::Xlsx)
}

fn save_as(name: &str, before: &Package, session: &EditSession, kind: ExcelKind) -> Package {
    let bytes = write_excel(session.workbook(), kind).unwrap();
    if let Some(folder) = std::env::var_os("JADAWEL_KEEP_DIR") {
        let folder = std::path::PathBuf::from(folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{name}.before.xlsx")), before.bytes()).unwrap();
        std::fs::write(folder.join(format!("{name}.after.xlsx")), &bytes).unwrap();
    }
    let after = Package::read(&bytes);
    let old = broken(before);
    let new: Vec<_> = broken(&after)
        .into_iter()
        .filter(|problem| !old.contains(problem))
        .collect();
    assert!(new.is_empty(), "{name}: {new:#?}");
    let again = open_bytes(&bytes);
    assert_eq!(
        cells(session.workbook()),
        cells(again.workbook()),
        "{name}: cells"
    );
    assert_eq!(
        losses_as(&again, kind),
        [],
        "{name}: nothing is left to lose"
    );
    after
}

fn losses(session: &EditSession) -> Vec<(K, Vec<usize>)> {
    losses_on_save(session.workbook())
        .into_iter()
        .map(|loss| (loss.kind, loss.sheets))
        .collect()
}

/// Everything in the cells that a user can see.
fn cells(wb: &Workbook) -> Vec<String> {
    let mut found = Vec::new();
    for sheet in &wb.sheets {
        found.push(format!("{} {:?}", sheet.name, sheet.merged_cells));
        for (at, cell) in &sheet.cells {
            if cell.value.is_empty() && cell.formula.is_none() && cell.style_id == 0 {
                continue;
            }
            let style = wb.style(cell.style_id);
            found.push(format!(
                "{at:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
                cell.value,
                cell.formula
                    .as_deref()
                    .map(jadawel_core::formula::shown_formula),
                style.font,
                style.fill,
                style.borders,
                style.alignment,
                style.num_fmt_code
            ));
        }
    }
    found
}

/// Links to parts that are not there, parts without a type, ids without a link and XML
/// that cannot be read.
fn broken(package: &Package) -> BTreeSet<String> {
    let mut problems = BTreeSet::new();
    let names: BTreeSet<String> = package.parts.keys().map(|p| p.to_lowercase()).collect();
    let types = roxmltree::Document::parse(package.text("[Content_Types].xml")).unwrap();
    let mut known = BTreeSet::new();
    let mut extensions = BTreeSet::new();
    for node in types.root_element().children().filter(|n| n.is_element()) {
        if let Some(part) = node.attribute("PartName") {
            let part = part.trim_start_matches('/').to_lowercase();
            if !names.contains(&part) {
                problems.insert(format!("type for missing {part}"));
            }
            if !known.insert(part.clone()) {
                problems.insert(format!("two types for {part}"));
            }
        } else if let Some(extension) = node.attribute("Extension") {
            extensions.insert(extension.to_lowercase());
        }
    }
    for (path, data) in &package.parts {
        let lower = path.to_lowercase();
        let extension = lower.rsplit('.').next().unwrap();
        if path != "[Content_Types].xml"
            && !known.contains(&lower)
            && !extensions.contains(extension)
        {
            problems.insert(format!("no type for {path}"));
        }
        if !matches!(extension, "xml" | "rels" | "vml") {
            continue;
        }
        let text = String::from_utf8_lossy(data);
        let text = text.trim_start_matches('\u{feff}');
        let Ok(doc) = roxmltree::Document::parse(text) else {
            problems.insert(format!("{path} is not XML"));
            continue;
        };
        if extension == "rels" {
            let owner = path.replace("_rels/", "").replace(".rels", "");
            if !owner.is_empty() && !names.contains(&owner.to_lowercase()) {
                problems.insert(format!("links of missing {owner}"));
            }
            let folder = owner.rsplit_once('/').map_or("", |(folder, _)| folder);
            let mut ids = BTreeSet::new();
            for node in doc.root_element().children().filter(|n| n.is_element()) {
                let id = node.attribute("Id").unwrap();
                if !ids.insert(id.to_owned()) {
                    problems.insert(format!("{path} has two {id}"));
                }
                if node.attribute("TargetMode") == Some("External") {
                    continue;
                }
                let target = node.attribute("Target").unwrap();
                let target = jadawel_core::security::resolve_ooxml_target(folder, target).unwrap();
                if !names.contains(&target.to_lowercase()) {
                    problems.insert(format!("{path} leads to missing {target}"));
                }
            }
            continue;
        }
        let rules = doc
            .descendants()
            .filter(|n| n.tag_name().name() == "cfRule");
        let mut priorities = BTreeSet::new();
        for priority in rules.filter_map(|n| n.attribute("priority")) {
            if !priorities.insert(priority) {
                problems.insert(format!("{path} has two rules with priority {priority}"));
            }
        }
        let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
        let links = package.parts.get(&format!("{folder}/_rels/{file}.rels"));
        let links = links.map_or(String::new(), |l| String::from_utf8_lossy(l).into_owned());
        for attribute in doc.descendants().flat_map(|n| n.attributes()) {
            let id = attribute.value();
            if attribute.namespace() == Some(REL)
                && !id.is_empty()
                && !links.contains(&format!("\"{id}\""))
            {
                problems.insert(format!("{path} uses missing {id}"));
            }
        }
    }
    problems
}

/// Names of the parts that differ, with `-` or `+` if they are in one file only.
fn differences(before: &Package, after: &Package) -> Vec<String> {
    let mut found = Vec::new();
    for (path, data) in &before.parts {
        match after.parts.get(path) {
            None => found.push(format!("-{path}")),
            Some(new) if new != data => found.push(path.clone()),
            Some(_) => {}
        }
    }
    let new = after
        .parts
        .keys()
        .filter(|p| !before.parts.contains_key(*p));
    found.extend(new.map(|path| format!("+{path}")));
    found.sort();
    found
}

/// The elements of a part from the first to the last, without those in the cells.
fn elements(package: &Package, path: &str) -> Vec<String> {
    let doc = roxmltree::Document::parse(package.text(path)).unwrap();
    doc.descendants()
        .filter(|n| n.is_element())
        .filter(|n| {
            !n.ancestors()
                .skip(1)
                .any(|a| a.has_tag_name((MAIN, "sheetData")))
        })
        .map(|n| {
            let mut attributes: Vec<_> = n
                .attributes()
                .map(|a| format!("{}={}", a.name(), a.value()))
                .collect();
            attributes.sort();
            format!("{} {}", n.tag_name().name(), attributes.join(" "))
        })
        .collect()
}

/// Every kind of element that a sheet can have, in the order of the schema.
fn full() -> Package {
    let start = r#"<sheetPr codeName="Blad"><tabColor theme="4" tint="0.4"/><outlinePr summaryBelow="0"/><pageSetUpPr fitToPage="1"/></sheetPr><dimension ref="A1:B10"/>"#;
    let end = format!(
        r##"<sheetCalcPr fullCalcOnLoad="1"/><sheetProtection sheet="0" formatCells="0"/><protectedRanges><protectedRange sqref="A1:A2" name="Team"/></protectedRanges><scenarios current="0"><scenario name="Best" count="1"><inputCells r="A1" val="5"/></scenario></scenarios><customSheetViews><customSheetView guid="{{11111111-1111-1111-1111-111111111111}}"><selection activeCell="A1" sqref="A1"/></customSheetView></customSheetViews><mergeCells count="1"><mergeCell ref="D1:E1"/></mergeCells><phoneticPr fontId="0" type="noConversion"/><conditionalFormatting sqref="A1:A10"><cfRule type="cellIs" dxfId="1" priority="1" operator="greaterThan"><formula>5</formula></cfRule></conditionalFormatting><conditionalFormatting sqref="B1:B10"><cfRule type="colorScale" priority="2"><colorScale><cfvo type="min"/><cfvo type="max"/><color rgb="FFFFFFFF"/><color rgb="FFFF0000"/></colorScale></cfRule></conditionalFormatting><dataValidations count="1"><dataValidation type="list" allowBlank="1" sqref="A1"><formula1>"نعم,لا"</formula1></dataValidation></dataValidations><hyperlinks><hyperlink ref="A3" r:id="rId9" tooltip="Go"/><hyperlink ref="A4" location="Sales!A1" display="x"/></hyperlinks><printOptions gridLines="1"/><pageMargins left="1" right="1" top="1" bottom="1" header="0.3" footer="0.3"/><pageSetup paperSize="9" orientation="landscape" r:id="rId1"/><headerFooter><oddHeader>&amp;Cتقرير</oddHeader></headerFooter><rowBreaks count="1" manualBreakCount="1"><brk id="4" max="16383" man="1"/></rowBreaks><colBreaks count="1" manualBreakCount="1"><brk id="1" max="1048575" man="1"/></colBreaks><cellWatches><cellWatch r="A1"/></cellWatches><ignoredErrors><ignoredError sqref="A1" numberStoredAsText="1"/></ignoredErrors><legacyDrawing r:id="rId2"/><extLst><ext uri="{{05C60535-1F16-4fd2-B633-F4F36F0B64E0}}" xmlns:x14="{X14}"><x14:sparklineGroups xmlns:xm="{XM}"><x14:sparklineGroup><x14:colorSeries rgb="FF376092"/><x14:sparklines><x14:sparkline><xm:f>'{ARABIC_NAME}'!A1:B1</xm:f><xm:sqref>F1</xm:sqref></x14:sparkline></x14:sparklines></x14:sparklineGroup></x14:sparklineGroups></ext></extLst>"##
    );
    let vml = r##"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:shape id="_x0000_s1025" type="#_x0000_t202"><x:ClientData ObjectType="Note"><x:Row>0</x:Row><x:Column>0</x:Column></x:ClientData></v:shape></xml>"##;
    Package::new()
        .before(ARABIC, "<sheetViews>", start)
        .after(ARABIC, "</sheetData>", &end)
        .part(
            "xl/printerSettings/printerSettings1.bin",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.printerSettings",
            vec![1, 2, 3, 0],
        )
        .part(
            "xl/drawings/vmlDrawing1.vml",
            "application/vnd.openxmlformats-officedocument.vmlDrawing",
            vml,
        )
        .part(
            "xl/comments1.xml",
            "comments",
            format!(
                r#"<comments xmlns="{MAIN}"><authors><author>Team</author></authors><commentList><comment ref="A1" authorId="0"><text><t>ملاحظة</t></text></comment></commentList></comments>"#
            ),
        )
        .link(
            ARABIC,
            "rId1",
            "printerSettings",
            "../printerSettings/printerSettings1.bin",
        )
        .link(ARABIC, "rId2", "vmlDrawing", "../drawings/vmlDrawing1.vml")
        .link(ARABIC, "rId3", "comments", "../comments1.xml")
        .link(ARABIC, "rId9", "hyperlink", "https://example.com/a")
        .replace(
            STYLES,
            r#"<dxfs count="0"/>"#,
            r#"<dxfs count="2"><dxf><font><b/></font></dxf><dxf><font><color rgb="FF9C0006"/></font></dxf></dxfs>"#,
        )
}

/// The full workbook with parts that belong to all of it.
fn everything() -> Package {
    full()
        .part(
            "xl/theme/theme1.xml",
            "application/vnd.openxmlformats-officedocument.theme+xml",
            r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="X"/>"#,
        )
        .link(BOOK, "rId8", "theme", "theme/theme1.xml")
        .part(
            "customXml/item1.xml",
            "application/xml",
            "<project xmlns=\"urn:x\">مشروع</project>",
        )
        .part("somewhere/else.bin", "application/octet-stream", vec![7, 8])
        .after(BOOK, "</sheets>", &format!(r#"<definedNames><definedName name="_xlnm.Print_Area" localSheetId="1">'{ARABIC_NAME}'!$A$1:$B$5</definedName><definedName name="Net" comment="After tax" hidden="1">Sales!$B$2</definedName></definedNames><calcPr calcId="191029" calcMode="manual"/>"#))
        .before(BOOK, "<sheets>", r#"<fileVersion appName="xl" lastEdited="7"/><workbookPr defaultThemeVersion="1"/><bookViews><workbookView xWindow="10" yWindow="20" windowWidth="300" windowHeight="200" activeTab="1"/></bookViews>"#)
}

#[test]
fn an_unedited_file_is_saved_byte_for_byte() {
    for (name, package) in [
        ("plain", Package::new()),
        ("full", full()),
        ("everything", everything()),
    ] {
        let mut session = open(&package);
        if name == "everything" {
            let a1 = MergedRange::clamped(0, 0, 0, 0);
            assert_eq!(
                session.metadata_cells(1, &[a1], jadawel_core::SpecialMetadata::Comments),
                Ok(vec![a1])
            );
            assert!(!session.is_dirty());
        }
        assert_eq!(losses(&session), [], "{name}");
        let saved = save(name, &package, &session);
        assert_eq!(differences(&package, &saved), [""; 0], "{name}");
    }
}

#[test]
fn an_edit_changes_its_own_sheet_only_and_keeps_every_element_in_its_place() {
    let package = everything();
    let mut session = open(&package);
    session.set_cell_input(1, 1, 1, "77").unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("edited", &package, &session);
    assert_eq!(differences(&package, &saved), [BOOK, ARABIC]);
    assert_eq!(elements(&package, ARABIC), elements(&saved, ARABIC));
    assert!(saved.text(ARABIC).contains("<v>77</v>"));
    assert!(saved.text(BOOK).contains(r#"calcMode="manual""#));
    assert!(saved.text(BOOK).contains(r#"fullCalcOnLoad="1""#));

    assert!(session.undo());
    let saved = save("undone", &package, &session);
    assert_eq!(differences(&package, &saved), [""; 0]);
}

/// What Ctrl+S would ask about after an edit: nothing, and the file has it.
fn saved_without_a_question(name: &str, edit: impl FnOnce(&mut EditSession)) -> Package {
    let package = everything();
    let mut session = open(&package);
    edit(&mut session);
    assert!(session.is_dirty(), "{name}");
    assert_eq!(losses(&session), [], "{name}");
    let saved = save(name, &package, &session);
    let gone: Vec<String> = elements(&package, ARABIC)
        .into_iter()
        // These have the sizes and the used area.
        .filter(|element| {
            let name = element.split(' ').next().unwrap_or_default();
            !matches!(name, "sheetFormatPr" | "col" | "dimension")
        })
        .filter(|element| !elements(&saved, ARABIC).contains(element))
        .collect();
    assert_eq!(gone, [""; 0], "{name}");
    saved
}

#[test]
fn formats_are_saved_without_a_question() {
    let saved = saved_without_a_question("formats", |session| {
        let line = BorderEdge {
            style: BorderLineStyle::Double,
            color: Some(Color::rgb(200, 0, 0)),
        };
        let cells = MergedRange::clamped(0, 0, 9, 1);
        session
            .set_range_borders(1, cells, &BorderPatch::outside(line))
            .unwrap();
        let look = StylePatch {
            font_size_pt: Some(10.5),
            text_color: Some(Some(Color::rgb(1, 2, 3))),
            fill_color: Some(Some(Color::rgb(4, 5, 6))),
            num_fmt_id: Some(164),
            num_fmt_code: Some(Some("0.000".into())),
            ..Default::default()
        };
        session.set_range_style(1, 0, 0, 9, 1, &look).unwrap();
    });
    for xml in ["FF010203", "FF040506", "0.000", "double"] {
        assert!(saved.text(STYLES).contains(xml), "{xml}");
    }
}

#[test]
fn sizes_and_hidden_rows_are_saved_without_a_question() {
    let saved = saved_without_a_question("sizes", |session| {
        session.set_col_widths(1, 0..=2, 200.0).unwrap();
        session.set_row_heights(1, 0..=1, 60.0).unwrap();
        session.hide_rows(1, 20..=1_048_575).unwrap();
        session.hide_cols(1, 5..=5).unwrap();
    });
    assert!(saved.text(ARABIC).contains("customHeight=\"1\""));
    assert!(saved.text(ARABIC).contains("zeroHeight=\"1\""));
}

#[test]
fn a_table_and_its_style_are_saved_without_a_question() {
    let look = Look {
        hue: 2,
        layout: Layout::Strong,
    };
    let saved = saved_without_a_question("table", |session| {
        let setup = TableSetup {
            name: "Branches".into(),
            header_row: true,
            total_row: true,
            banded_rows: true,
            banded_columns: false,
            first_column: false,
            last_column: false,
            style: Some(look.style_name()),
            total_label: "الإجمالي".into(),
        };
        let cells = MergedRange::clamped(11, 6, 14, 8);
        session.format_as_table(1, cells, &setup).unwrap();
    });
    assert!(saved.text(STYLES).contains(&look.style_name()));
    assert!(elements(&saved, ARABIC)
        .iter()
        .any(|element| element.starts_with("tablePart ")));
}

#[test]
fn a_result_in_many_cells_is_saved_without_a_question() {
    let saved = saved_without_a_question("result", |session| {
        session
            .set_cell_input(1, 11, 6, "=SORT(A1:B10,1,-1)")
            .unwrap();
        // The fixture uses manual calculation. F9 establishes the spill range.
        assert!(session.workbook().needs_calculation);
        session.recalculate_with_date(None).unwrap();
        assert!(!session.workbook().needs_calculation);
    });
    let cell = r#"cm="1"><f t="array" ref="G12:H21">_xlfn._xlws.SORT("#;
    assert!(saved.text(ARABIC).contains(cell));
}

#[test]
fn a_new_format_keeps_what_the_old_one_had_besides() {
    let package = Package::new()
        .format(
            ARABIC,
            r#"<u val="double"/><vertAlign val="superscript"/><sz val="11"/><color theme="1"/><name val="Calibri"/><family val="2"/><scheme val="minor"/>"#,
            r#"<patternFill patternType="darkGrid"><fgColor rgb="FF00FF00"/></patternFill>"#,
            r#"<border diagonalUp="1"><left style="mediumDashDot"><color auto="1"/></left><right/><top/><bottom/><diagonal style="thin"/></border>"#,
            r#"<alignment horizontal="centerContinuous" shrinkToFit="1"/><protection locked="0" hidden="1"/>"#,
        );
    let mut session = open(&package);
    let bold = StylePatch {
        bold: Some(true),
        wrap_text: Some(true),
        ..Default::default()
    };
    session.set_range_style(1, 0, 0, 0, 0, &bold).unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("format", &package, &session);
    let styles = saved.text(STYLES);
    let doc = roxmltree::Document::parse(styles).unwrap();
    let list = |name| {
        let node = doc.descendants().find(|n| n.has_tag_name((MAIN, name)));
        let node = node.unwrap();
        let items: Vec<_> = node.children().filter(|n| n.is_element()).collect();
        assert_eq!(node.attribute("count"), Some(&*items.len().to_string()));
        items
    };
    let format = *list("cellXfs").last().unwrap();
    let at = |name: &str| format.attribute(name).unwrap().parse::<usize>().unwrap();
    // The fill and the border are the same ones, so nothing is added there.
    assert_eq!((at("fillId"), at("borderId")), (2, 1));
    assert_eq!((list("fills").len(), list("borders").len()), (3, 2));
    let font = list("fonts")[at("fontId")];
    let names: Vec<_> = font.children().map(|n| n.tag_name().name()).collect();
    assert_eq!(
        names,
        [
            "b",
            "u",
            "vertAlign",
            "sz",
            "color",
            "name",
            "family",
            "scheme"
        ]
    );
    let xml = &styles[format.range()];
    for part in [
        r#"horizontal="centerContinuous""#,
        r#"shrinkToFit="1""#,
        r#"wrapText="1""#,
        r#"<protection locked="0" hidden="1"/>"#,
        r#"xfId="0""#,
    ] {
        assert!(xml.contains(part), "{part} in {xml}");
    }
    assert_eq!(
        differences(&package, &saved),
        [STYLES, BOOK, ARABIC],
        "only what changed"
    );
}

#[test]
fn new_colours_and_number_formats_are_added_after_the_old_ones() {
    let package = Package::new().before(
        STYLES,
        "<fonts ",
        r#"<numFmts count="1"><numFmt numFmtId="170" formatCode="0.000"/></numFmts>"#,
    );
    let mut session = open(&package);
    let patch = StylePatch {
        fill_color: Some(Some(Color::from_hex("FF112233").unwrap())),
        num_fmt_id: Some(164),
        num_fmt_code: Some(Some("#,##0.0".into())),
        ..Default::default()
    };
    session.set_range_style(0, 0, 0, 1, 1, &patch).unwrap();
    let saved = save("number-format", &package, &session);
    let styles = saved.text(STYLES);
    assert!(styles.contains(r#"numFmtId="170" formatCode="0.000""#));
    assert!(styles.contains(r##"numFmtId="171" formatCode="#,##0.0""##));
    assert!(styles.contains("FF112233"));
}

fn with_strings() -> Package {
    let strings = format!(
        r#"<sst xmlns="{MAIN}" count="3" uniqueCount="3"><si><t>secret</t></si><si><r><t>m</t></r><r><rPr><vertAlign val="superscript"/></rPr><t>2</t></r></si><si><t>東京</t><rPh sb="0" eb="2"><t>とうきょう</t></rPh></si></sst>"#
    );
    let cell = |at: &str, index: u8| format!(r#"<c r="{at}" t="s"><v>{index}</v></c>"#);
    Package::new()
        .part(STRINGS, "sharedStrings", strings)
        .link(BOOK, "rId7", "sharedStrings", "sharedStrings.xml")
        .replace(ARABIC, r#"<c r="A1"><v>1</v></c>"#, &cell("A1", 0))
        .replace(ARABIC, r#"<c r="A2"><v>2</v></c>"#, &cell("A2", 1))
        .replace(ARABIC, r#"<c r="A3"><v>3</v></c>"#, &cell("A3", 2))
}

#[test]
fn text_effects_stay_and_deleted_text_does_not() {
    let package = with_strings();
    let mut session = open(&package);
    session.set_cell_input(1, 0, 0, "عام").unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("strings", &package, &session);
    let strings = saved.text(STRINGS);
    assert!(!strings.contains("secret"), "{strings}");
    assert!(strings.contains("عام"));
    assert!(strings.contains("vertAlign") && strings.contains("とうきょう"));
}

/// What an edit loses that saving the opened file would not.
fn new_losses(package: &Package, session: &EditSession) -> Vec<(K, Vec<usize>)> {
    let old = losses(&open(package));
    let mut new = losses(session);
    new.retain(|loss| !old.contains(loss));
    new
}

fn first_cell() -> MergedRange {
    MergedRange {
        start_row: 0,
        start_col: 0,
        end_row: 0,
        end_col: 0,
    }
}

#[test]
fn what_points_to_cells_follows_them_and_comes_back() {
    let package = everything();
    let original = losses(&open(&package));
    type Edit = fn(&mut EditSession);
    type Case = (&'static str, Edit, [&'static str; 9], (u32, u32));
    // The places of: both rules, the list of answers, the breaks between rows and columns,
    // the cells of the small chart, itself, the protected cells and the note.
    let edits: [Case; 4] = [
        (
            "row",
            |s| {
                s.insert_rows(1, 0, 1).unwrap();
            },
            [
                "A2:A11", "B2:B11", "A2", "5", "1", "A2:B2", "F2", "A2:A3", "A2",
            ],
            (1, 0),
        ),
        (
            "no-row",
            |s| {
                s.delete_rows(1, 1, 1).unwrap();
            },
            ["A1:A9", "B1:B9", "A1", "3", "1", "A1:B1", "F1", "A1", "A1"],
            (0, 0),
        ),
        (
            "column",
            |s| {
                s.insert_cols(1, 0, 1).unwrap();
            },
            [
                "B1:B10", "C1:C10", "B1", "4", "2", "B1:C1", "G1", "B1:B2", "B1",
            ],
            (0, 1),
        ),
        (
            "cut",
            |s| {
                s.move_range(1, first_cell(), 1, (30, 6)).unwrap();
            },
            [
                "A2:A10 G31",
                "B1:B10",
                "G31",
                "4",
                "1",
                "A1:B1",
                "F1",
                "A2 G31",
                "G31",
            ],
            (30, 6),
        ),
    ];
    for (name, edit, places, (row, col)) in edits {
        let mut session = open(&package);
        edit(&mut session);
        let here = MergedRange::clamped(row, col, row, col);
        assert_eq!(
            session.metadata_cells(1, &[here], jadawel_core::SpecialMetadata::Comments),
            Ok(vec![here]),
            "{name}"
        );
        // Saved views have their own filters, breaks and selections, and nobody knows what
        // the strange part in this file points to.
        assert_eq!(
            new_losses(&package, &session),
            [(K::CustomViews, vec![1]), (K::Other, vec![])],
            "{name}"
        );
        let saved = save(&format!("moved-{name}"), &package, &session);
        let sheet = saved.text(ARABIC).replace("&apos;", "'");
        let [first, second, answers, row_break, col_break, chart, at, guarded, note] = places;
        for kept in [
            format!(r#"<conditionalFormatting sqref="{first}">"#),
            format!(r#"<conditionalFormatting sqref="{second}">"#),
            format!(r#"<dataValidation type="list" allowBlank="1" sqref="{answers}">"#),
            format!(r#"<brk id="{row_break}" max="16383" man="1"/>"#),
            format!(r#"<brk id="{col_break}" max="1048575" man="1"/>"#),
            format!("<xm:f>'{ARABIC_NAME}'!{chart}</xm:f>"),
            format!("<xm:sqref>{at}</xm:sqref>"),
            format!(r#"<protectedRange sqref="{guarded}" name="Team"/>"#),
            format!(r#"<inputCells r="{note}" val="5"/>"#),
            format!(r#"<cellWatch r="{note}"/>"#),
            format!(r#"<ignoredError sqref="{note}" numberStoredAsText="1"/>"#),
            "<legacyDrawing ".into(),
            "<pageMargins ".into(),
            "<oddHeader>".into(),
        ] {
            assert!(sheet.contains(&kept), "{name}: {kept}\n{sheet}");
        }
        assert!(!sheet.contains("customSheetView"), "{name}");
        let comments = saved.text("xl/comments1.xml");
        assert!(
            comments.contains(&format!(r#"<comment ref="{note}""#)),
            "{name}: {comments}"
        );
        let drawing = saved.text("xl/drawings/vmlDrawing1.vml");
        let place = format!("<x:Row>{row}</x:Row><x:Column>{col}</x:Column>");
        assert!(drawing.contains(&place), "{name}: {drawing}");
        assert_eq!(saved.text(SALES), package.text(SALES), "{name}");

        assert!(session.undo());
        assert_eq!(losses(&session), original);
        let saved = save(&format!("moved-back-{name}"), &package, &session);
        assert_eq!(differences(&package, &saved), [""; 0], "{name}");
        assert!(session.redo());
        let saved = save(&format!("moved-again-{name}"), &package, &session);
        assert!(saved.text(ARABIC).contains(&format!(r#"sqref="{first}""#)));
    }
}

#[test]
fn what_belongs_to_deleted_cells_goes_with_them() {
    let package = everything();
    let mut session = open(&package);
    session.delete_rows(1, 0, 1).unwrap();
    // A scenario without one of its cells would give other results.
    let mut lost = new_losses(&package, &session);
    lost.sort_by_key(|(kind, _)| *kind != K::Scenarios);
    assert_eq!(
        lost,
        [
            (K::Scenarios, vec![1]),
            (K::CustomViews, vec![1]),
            (K::Other, vec![])
        ]
    );
    let saved = save("without-cells", &package, &session);
    let sheet = saved.text(ARABIC);
    for gone in ["dataValidation", "sparkline", "cellWatch", "ignoredError"] {
        assert!(!sheet.contains(gone), "{gone}");
    }
    assert!(sheet.contains(r#"<conditionalFormatting sqref="A1:A9">"#));
    assert!(!saved.text("xl/comments1.xml").contains("<comment "));
}

/// A bar in each cell, whose newer half has a limit in `D5`.
fn with_bars() -> Package {
    let id = "{22222222-2222-2222-2222-222222222222}";
    let end = format!(
        r#"<conditionalFormatting sqref="A1:A10"><cfRule type="dataBar" priority="1"><dataBar><cfvo type="min"/><cfvo type="max"/><color rgb="FF638EC6"/></dataBar><extLst><ext uri="{{B025F937-C7B1-47D3-B67F-A62EFF666E3E}}" xmlns:x14="{X14}"><x14:id>{id}</x14:id></ext></extLst></cfRule></conditionalFormatting><extLst><ext uri="{{78C0D931-6437-407d-A8EE-F0AAD7539E65}}" xmlns:x14="{X14}"><x14:conditionalFormattings><x14:conditionalFormatting xmlns:xm="{XM}"><x14:cfRule type="dataBar" id="{id}"><x14:dataBar minLength="0" maxLength="100"><x14:cfvo type="num"><xm:f>$D$5</xm:f></x14:cfvo><x14:cfvo type="autoMax"/></x14:dataBar></x14:cfRule><xm:sqref>A1:A10</xm:sqref></x14:conditionalFormatting></x14:conditionalFormattings></ext></extLst>"#
    );
    Package::new().after(ARABIC, "</sheetData>", &end)
}

#[test]
fn both_halves_of_a_rule_stay_together() {
    let package = with_bars();
    let mut session = open(&package);
    session.insert_rows(1, 0, 2).unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("bars", &package, &session);
    let sheet = saved.text(ARABIC);
    assert!(sheet.contains(r#"<conditionalFormatting sqref="A3:A12">"#));
    assert!(sheet.contains("<xm:sqref>A3:A12</xm:sqref>") && sheet.contains("<xm:f>$D$7</xm:f>"));

    // The limit is gone, and half a rule would look different.
    let mut session = open(&package);
    session.delete_rows(1, 4, 1).unwrap();
    assert_eq!(losses(&session), [(K::ConditionalFormatting, vec![1])]);
    let saved = save("no-bars", &package, &session);
    let sheet = saved.text(ARABIC);
    assert!(!sheet.contains("onditionalFormatting"), "{sheet}");
}

#[test]
fn text_effects_follow_their_cells() {
    let package = with_strings();
    let mut session = open(&package);
    session.insert_rows(1, 1, 1).unwrap();
    session.sort_rows(1, 0, 10, 0, true).unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("moved-strings", &package, &session);
    let strings = saved.text(STRINGS);
    assert!(strings.contains("vertAlign") && strings.contains("とうきょう"));
}

#[test]
fn sorting_moves_cells_too() {
    let end = r#"<protectedRanges><protectedRange sqref="A3" name="Team"/></protectedRanges><dataValidations count="2"><dataValidation type="whole" sqref="B2"><formula1>5</formula1></dataValidation><dataValidation type="whole" sqref="A1:A10"><formula1>7</formula1></dataValidation></dataValidations>"#;
    let package = Package::new().after(ARABIC, "</sheetData>", end);
    let mut session = open(&package);
    session.sort_rows(1, 0, 9, 0, true).unwrap();
    assert_eq!(
        losses(&session),
        [(K::DataValidation, vec![1]), (K::ProtectedRanges, vec![1])]
    );
    let saved = save("sorted", &package, &session);
    let sheet = saved.text(ARABIC);
    // What is the same for all sorted rows stays right.
    assert!(sheet.contains(
        r#"<dataValidations count="1"><dataValidation type="whole" sqref="A1:A10"><formula1>7<"#
    ));
    assert_eq!(sheet.matches("sqref").count(), 1);
    assert!(session.undo());
    let saved = save("unsorted", &package, &session);
    assert_eq!(differences(&package, &saved), [""; 0]);
}

#[test]
fn a_rule_follows_the_sheet_that_it_names() {
    let rule = r#"<dataValidations count="1"><dataValidation type="list" sqref="A1"><formula1>Sales!$A$1:$A$3</formula1></dataValidation></dataValidations>"#;
    let package = Package::new().after(ARABIC, "</sheetData>", rule);
    let mut session = open(&package);
    session.rename_sheet(0, "دخل 2026").unwrap();
    session.insert_rows(0, 0, 1).unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("renamed", &package, &session);
    let sheet = saved.text(ARABIC).replace("&apos;", "'");
    assert!(
        sheet.contains("<formula1>'دخل 2026'!$A$2:$A$4</formula1>"),
        "{sheet}"
    );
    assert!(saved.text(BOOK).contains(r#"name="دخل 2026" sheetId="1""#));
    assert!(session.undo() && session.undo());
    let saved = save("not-renamed", &package, &session);
    assert_eq!(differences(&package, &saved), [""; 0]);

    session.delete_sheet(0).unwrap();
    assert_eq!(losses(&session), [(K::DataValidation, vec![0])]);
    let saved = save("deleted-source", &package, &session);
    assert!(!saved.text(ARABIC).contains("dataValidation"));
}

#[test]
fn sheets_can_be_deleted_added_and_copied() {
    let package = everything();
    let mut session = open(&package);
    session.delete_sheet(0).unwrap();
    let saved = save("deleted", &package, &session);
    assert!(!saved.parts.contains_key(SALES));
    let book = saved.text(BOOK);
    assert!(book.contains(r#"localSheetId="0""#), "{book}");
    assert!(book.contains(r#"activeTab="0""#), "{book}");
    assert!(saved.text(ARABIC).contains("<conditionalFormatting"));

    let mut session = open(&package);
    session.add_sheet("ورقة", true).unwrap();
    session.set_cell_input(2, 0, 0, "جديد").unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("added", &package, &session);
    let changed = differences(&package, &saved);
    assert_eq!(saved.text(ARABIC), package.text(ARABIC));
    assert!(changed.contains(&format!("+{STRINGS}")), "{changed:?}");
    assert!(saved.text(BOOK).contains(r#"sheetId="3""#));

    let mut session = open(&package);
    session.copy_sheet(1, None).unwrap();
    assert!(losses(&session).is_empty());
    assert!(session.missing_on_copy(2).is_empty());
    let saved = save("copied", &package, &session);
    let copy = saved
        .parts
        .keys()
        .find(|p| p.starts_with("xl/worksheets/sheet") && *p != SALES && *p != ARABIC);
    let copy = saved.text(copy.unwrap());
    assert!(copy.contains("<conditionalFormatting") && copy.contains("rightToLeft"));
    assert!(copy.contains("legacyDrawing"));
    assert_eq!(
        saved.text("xl/comments2.xml"),
        package.text("xl/comments1.xml")
    );
    assert_eq!(
        saved.text("xl/drawings/vmlDrawing2.vml"),
        package.text("xl/drawings/vmlDrawing1.vml")
    );
    // The small charts of the copy show its own cells.
    let charts = format!("<xm:f>'{ARABIC_NAME} (2)'!A1:B1</xm:f>");
    assert!(copy.replace("&apos;", "'").contains(&charts), "{copy}");
    assert_eq!(saved.text(ARABIC), package.text(ARABIC));
}

/// The part of the only sheet that the file did not have.
fn copy_in(saved: &Package) -> String {
    let is_new = |p: &&String| p.starts_with("xl/worksheets/sheet") && *p != SALES && *p != ARABIC;
    let mut parts = saved.parts.keys().filter(is_new);
    let part = parts.next().unwrap();
    assert!(parts.next().is_none());
    saved.text(part).replace("&apos;", "'")
}

#[test]
fn a_copy_also_names_what_its_original_has_lost() {
    let package = Package::new()
        .part("xl/ctrlProps/ctrlProp1.xml", "application/xml", "<x/>")
        .link(SALES, "rId40", "ctrlProp", "../ctrlProps/ctrlProp1.xml");
    let mut s = open(&package);
    s.insert_rows(0, 0, 1).unwrap();
    assert_eq!(losses(&s), [(K::Controls, vec![0])]);
    assert_eq!(s.duplicate_sheet(0).unwrap(), 1);
    assert_eq!(s.missing_on_copy(1), [K::Controls]);
}

#[test]
fn a_copy_is_printed_like_its_sheet() {
    let package = everything();
    let mut s = open(&package);
    assert_eq!(s.duplicate_sheet(1).unwrap(), 2);
    let area = |first: u32| vec![MergedRange::clamped(first, 0, first + 4, 1)];
    let check = |wb: &Workbook, row_break: u32, first: u32| {
        let (sheet, copy) = (&wb.sheets[1], &wb.sheets[2]);
        let (setup, mut of_copy) = (sheet.page_setup(), copy.page_setup());
        assert_eq!(setup.landscape, Some(true));
        assert_eq!(setup.row_breaks, [4]);
        assert_eq!(setup.col_breaks, [1]);
        assert!(setup.gridlines && setup.margins.is_some() && setup.fit.is_some());
        assert_eq!(of_copy.row_breaks, [row_break]);
        of_copy.row_breaks = vec![4];
        assert_eq!(setup, of_copy);
        assert_eq!(sheet.print_areas(), area(0));
        assert_eq!(copy.print_areas(), area(first));
    };
    check(s.workbook(), 4, 0);
    let saved = save("printed-copy", &package, &s);
    check(open(&saved).workbook(), 4, 0);
    // The rows of the copy move without those of its sheet.
    s.insert_rows(2, 0, 1).unwrap();
    check(s.workbook(), 5, 1);
    let saved = save("printed-copy-moved", &package, &s);
    check(open(&saved).workbook(), 5, 1);
}

/// Rows can move before a sheet is copied, on the copy, and on the original.
#[test]
fn a_copy_keeps_its_rules_when_rows_move() {
    let package = everything();
    let insert = |s: &mut EditSession, sheet: usize| {
        s.insert_rows(sheet, 0, 1).unwrap();
    };
    for (name, before, on_copy, on_original) in [
        ("copy-as-it-is", 0, 0, 0),
        ("copy-of-moved", 1, 0, 0),
        ("copy-then-moved", 0, 1, 0),
        ("copy-then-original-moved", 0, 0, 1),
        ("copy-of-moved-then-moved", 2, 1, 3),
    ] {
        let mut s = open(&package);
        let rules = s.format_rules(1).len();
        assert_eq!(rules, 2);
        (0..before).for_each(|_| insert(&mut s, 1));
        assert_eq!(s.duplicate_sheet(1).unwrap(), 2);
        (0..on_copy).for_each(|_| insert(&mut s, 2));
        (0..on_original).for_each(|_| insert(&mut s, 1));
        assert_eq!(s.format_rules(1).len(), rules, "{name}");
        assert_eq!(s.format_rules(2).len(), rules, "{name}");
        for (kind, sheets) in losses(&s) {
            let kept = [K::ConditionalFormatting, K::DataValidation, K::Sparklines];
            assert!(!kept.contains(&kind), "{name}: {kind:?} on {sheets:?}");
        }
        let saved = save(name, &package, &s);
        for (part, row) in [(1, before + on_original), (2, before + on_copy)] {
            let comments = saved.text(&format!("xl/comments{part}.xml"));
            assert!(
                comments.contains(&format!(r#"ref="A{}""#, row + 1)),
                "{name}: {comments}"
            );
            let drawing = saved.text(&format!("xl/drawings/vmlDrawing{part}.vml"));
            assert!(
                drawing.contains(&format!("<x:Row>{row}</x:Row>")),
                "{name}: {drawing}"
            );
        }
        let original = saved.text(ARABIC).replace("&apos;", "'");
        for (sheet, title, moved) in [
            (original, ARABIC_NAME.to_owned(), before + on_original),
            (
                copy_in(&saved),
                format!("{ARABIC_NAME} (2)"),
                before + on_copy,
            ),
        ] {
            let (first, last) = (1 + moved, 10 + moved);
            for wanted in [
                format!(r#"<conditionalFormatting sqref="A{first}:A{last}">"#),
                format!(r#"<conditionalFormatting sqref="B{first}:B{last}">"#),
                format!(r#"<dataValidation type="list" allowBlank="1" sqref="A{first}">"#),
                format!("<xm:f>'{title}'!A{first}:B{first}</xm:f><xm:sqref>F{first}</xm:sqref>"),
            ] {
                assert!(sheet.contains(&wanted), "{name}: {wanted} in {sheet}");
            }
        }
    }
}

#[test]
fn sorting_a_copy_keeps_what_is_for_all_of_its_rows() {
    let rule = r#"<conditionalFormatting sqref="A1:A10"><cfRule type="top10" priority="1" rank="3"/></conditionalFormatting><dataValidations count="1"><dataValidation type="whole" sqref="B1:B10"><formula1>7</formula1></dataValidation></dataValidations>"#;
    let package = Package::new().after(ARABIC, "</sheetData>", rule);
    let mut s = open(&package);
    s.duplicate_sheet(1).unwrap();
    s.sort_rows(2, 0, 9, 0, true).unwrap();
    assert_eq!(s.format_rules(2).len(), 1);
    assert_eq!(losses(&s), []);
    let saved = save("sorted-copy", &package, &s);
    let copy = copy_in(&saved);
    for wanted in [
        "<conditionalFormatting sqref=\"A1:A10\">",
        "sqref=\"B1:B10\">",
    ] {
        assert!(copy.contains(wanted), "{copy}");
    }
}

#[test]
fn a_list_on_a_copy_reads_the_cells_of_the_copy() {
    let list = |name: &str, rows: &str| format!("<formula1>'{name}'!{rows}</formula1>");
    let words = "<formula1>\"نعم,لا\"</formula1>";
    let package = full().replace(ARABIC, words, &list(ARABIC_NAME, "$B$1:$B$3"));
    let mut s = open(&package);
    s.duplicate_sheet(1).unwrap();
    s.insert_rows(2, 1, 1).unwrap();
    // Another one, of the copy.
    s.duplicate_sheet(2).unwrap();
    s.insert_rows(3, 1, 1).unwrap();
    s.rename_sheet(3, "May").unwrap();
    let saved = save("list-on-copies", &package, &s);
    let sheets = saved
        .parts
        .keys()
        .filter(|p| p.starts_with("xl/worksheets/sheet"));
    let sheets: String = sheets
        .map(|p| saved.text(p).replace("&apos;", "'"))
        .collect();
    for wanted in [
        list(ARABIC_NAME, "$B$1:$B$3"),
        list(&format!("{ARABIC_NAME} (2)"), "$B$1:$B$4"),
    ] {
        assert_eq!(sheets.matches(&wanted).count(), 1, "{wanted} in {sheets}");
    }
    let may = sheets.replace("'May'!", "May!");
    assert!(
        may.contains("<formula1>May!$B$1:$B$5</formula1>"),
        "{sheets}"
    );
    assert!(!losses(&s)
        .iter()
        .any(|(kind, _)| *kind == K::DataValidation));
}

#[test]
fn hidden_names_stay_hidden_on_a_copy() {
    let package = everything();
    let mut s = open(&package);
    s.duplicate_sheet(0).unwrap();
    let saved = save("hidden-names", &package, &s);
    let book = saved.text(BOOK);
    let doc = roxmltree::Document::parse(book).unwrap();
    let names = doc
        .descendants()
        .filter(|n| n.attribute("name") == Some("Net"));
    let names: Vec<_> = names
        .map(|n| (n.attribute("localSheetId"), n.attribute("hidden")))
        .collect();
    assert_eq!(names, [(None, Some("1")), (Some("1"), Some("1"))], "{book}");
}

/// The copy comes first, and has the name that the sheet has in the file.
#[test]
fn a_copy_before_its_sheet_does_not_take_its_place_in_the_file() {
    let package = full();
    let mut session = open(&package);
    let copy = session.duplicate_sheet(1).unwrap();
    session.move_sheet(copy, 1).unwrap();
    assert!(losses(&session).is_empty());
    let saved = save("copy-first", &package, &session);
    assert_eq!(saved.text(ARABIC), package.text(ARABIC));

    session.rename_sheet(2, "Before").unwrap();
    session.rename_sheet(1, ARABIC_NAME).unwrap();
    let mut alone = open(&package);
    alone.rename_sheet(1, "Before").unwrap();
    // The sheet of the file loses the same as without a copy.
    let mut with_copy = losses(&session);
    for (_, sheets) in &mut with_copy {
        sheets.retain(|&sheet| sheet != 1);
        sheets.iter_mut().for_each(|sheet| *sheet = (*sheet).min(1));
    }
    let in_sheets = |lost: Vec<(K, Vec<usize>)>| -> Vec<(K, Vec<usize>)> {
        lost.into_iter().filter(|(_, s)| !s.is_empty()).collect()
    };
    assert_eq!(in_sheets(with_copy), in_sheets(losses(&alone)));
    save("copy-with-the-old-name", &package, &session);
}

#[test]
fn links_in_cells_stay_and_follow_the_cells() {
    let package = full();
    let mut session = open(&package);
    session.set_cell_input(1, 9, 1, "1").unwrap();
    let saved = save("links", &package, &session);
    assert!(saved
        .text(ARABIC)
        .contains(r#"<hyperlink ref="A3" r:id="rId9" tooltip="Go"/>"#));

    let mut session = open(&package);
    session.insert_rows(1, 0, 1).unwrap();
    let saved = save("moved-links", &package, &session);
    let sheet = saved.text(ARABIC);
    assert!(sheet.contains(r#"ref="A4""#) && sheet.contains(r#"tooltip="Go""#));
    assert!(sheet.contains(r#"location="Sales!A1""#));
    assert!(!sheet.contains(r#"ref="A3""#));

    // The link leads to the same cell, wherever that is.
    let mut session = open(&package);
    session.insert_rows(0, 0, 1).unwrap();
    session.rename_sheet(0, "Income").unwrap();
    let saved = save("links-to-moved", &package, &session);
    let sheet = saved.text(ARABIC);
    assert!(sheet.contains(r#"location="Income!A2""#), "{sheet}");
    session.delete_sheet(0).unwrap();
    assert!(losses(&session).contains(&(K::Links, vec![0])));
    let saved = save("links-to-deleted", &package, &session);
    assert!(!saved.text(ARABIC).contains("location="));
}

const VBA: &str = "xl/vbaProject.bin";

/// The full workbook with macros, their signature and a button on the ribbon.
fn with_macros() -> Package {
    let link =
        |name: &str| format!("http://schemas.microsoft.com/office/2006/relationships/{name}");
    everything()
        .part(
            VBA,
            "application/vnd.ms-office.vbaProject",
            vec![208, 207, 17, 224],
        )
        .link(BOOK, "rId20", &link("vbaProject"), "vbaProject.bin")
        .part(
            "xl/vbaProjectSignature.bin",
            "application/vnd.ms-office.vbaProjectSignature",
            vec![1, 2],
        )
        .link(
            VBA,
            "rId1",
            &link("vbaProjectSignature"),
            "vbaProjectSignature.bin",
        )
        .replace(
            "[Content_Types].xml",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
            "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
        )
}

fn losses_as(session: &EditSession, kind: ExcelKind) -> Vec<(K, Vec<usize>)> {
    losses_on_save_as(session.workbook(), kind)
        .into_iter()
        .map(|loss| (loss.kind, loss.sheets))
        .collect()
}

#[test]
fn macros_and_signatures_are_left_out_of_an_xlsx_file() {
    let package = with_macros().part("_xmlsignatures/sig1.xml", "application/xml", "<x/>");
    let session = open(&package);
    assert_eq!(
        losses(&session),
        [(K::Macros, vec![]), (K::Signature, vec![])]
    );
    let saved = save("macros", &package, &session);
    let types = saved.text("[Content_Types].xml");
    assert!(!types.contains("macroEnabled") && !types.contains("vbaProject"));
    assert_eq!(saved.text(ARABIC), package.text(ARABIC));
    // With macros, only the signature of the whole file goes.
    assert_eq!(
        losses_as(&session, ExcelKind::Xlsm),
        [(K::Signature, vec![])]
    );
}

#[test]
fn editing_numbers_keeps_buttons_objects_and_their_previews() {
    let png = include_bytes!("../../../assets/logo.png").as_slice();
    let vml = "xl/drawings/vmlDrawing1.vml";
    let objects = r#"<picture r:id="bg"/><oleObjects><oleObject shapeId="1026" r:id="ole"><objectPr altText="Invoice" r:id="preview"><anchor><from><col>2</col><row>3</row></from><to><col>5</col><row>6</row></to></anchor></objectPr></oleObject></oleObjects><controls><control shapeId="1027" name="Print" r:id="button"/><control shapeId="1028" r:id="active"/></controls>"#;
    let button = r#"<v:shape id="_x0000_s1027"><v:imagedata o:relid="img"/><x:ClientData ObjectType="Button"><x:Anchor>1, 2, 7, 4, 3, 0, 9, 0</x:Anchor><x:FmlaMacro>[0]!Print</x:FmlaMacro></x:ClientData></v:shape>"#;
    let package = with_macros()
        .after(ARABIC, r#"<legacyDrawing r:id="rId2"/>"#, objects)
        .before(vml, "</xml>", button)
        .part("xl/media/preview.png", "image/png", png.to_vec())
        .link(vml, "img", "image", "../media/preview.png")
        .link(ARABIC, "preview", "image", "../media/preview.png")
        .link(ARABIC, "bg", "image", "../media/preview.png")
        .part(
            "xl/embeddings/object.bin",
            "application/vnd.openxmlformats-officedocument.oleObject",
            vec![0, 255],
        )
        .link(ARABIC, "ole", "oleObject", "../embeddings/object.bin")
        .part(
            "xl/ctrlProps/button.xml",
            "application/vnd.ms-excel.controlproperties+xml",
            "<formControlPr/>",
        )
        .link(ARABIC, "button", "ctrlProp", "../ctrlProps/button.xml")
        .part(
            "xl/activeX/control.xml",
            "application/vnd.ms-office.activeX+xml",
            "<ocx/>",
        )
        .link(ARABIC, "active", "control", "../activeX/control.xml")
        .part(
            "xl/activeX/control.bin",
            "application/vnd.ms-office.activeX",
            vec![0, 1, 255],
        )
        .link(
            "xl/activeX/control.xml",
            "bin",
            "activeXControlBinary",
            "control.bin",
        )
        .link(BOOK, "custom", "customXml", "../customXml/item1.xml");
    let mut session =
        EditSession::open(&package.bytes(), Some("buttons.xlsm"), &Default::default()).unwrap();
    session.set_cell_input(1, 1, 1, "42").unwrap();
    assert_eq!(losses(&session), [(K::Macros, vec![])]);
    assert!(losses_as(&session, ExcelKind::Xlsm).is_empty());
    let saved = save_as("buttons", &package, &session, ExcelKind::Xlsm);
    assert_eq!(saved.parts[VBA], package.parts[VBA]);
    assert!(saved
        .text("[Content_Types].xml")
        .contains("application/vnd.ms-excel.sheet.macroEnabled.main+xml"));
    assert_eq!(differences(&package, &saved), [BOOK, ARABIC]);
    assert!(saved.text(ARABIC).contains(objects));
    let reopened = open(&saved);
    let images = &reopened.workbook().sheets[1].images;
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].description.as_deref(), Some("Invoice"));
    assert_eq!(images[0].anchor.from_row, 3);
    assert_eq!(images[1].name, "Print");
    assert_eq!(images[1].anchor.from_row, 7);
    for image in images {
        assert_eq!(image.picture.as_ref().unwrap().bytes.as_ref(), png);
    }
}

#[test]
fn a_workbook_with_macros_stays_one() {
    let package = with_macros();
    let mut session = open(&package);
    assert_eq!(losses_as(&session, ExcelKind::Xlsm), []);
    let saved = save_as("same-macros", &package, &session, ExcelKind::Xlsm);
    assert_eq!(differences(&package, &saved), [""; 0]);

    session.set_cell_input(0, 0, 0, "4").unwrap();
    assert_eq!(losses_as(&session, ExcelKind::Xlsm), []);
    let saved = save_as("edited-macros", &package, &session, ExcelKind::Xlsm);
    assert_eq!(differences(&package, &saved), [BOOK, SALES]);
    let none: [String; 0] = [];
    assert_eq!(
        sheets_macros_may_miss(session.workbook(), ExcelKind::Xlsm),
        none
    );
}

/// A workbook whose macros have functions with names that Excel has used since.
fn with_own_functions() -> Package {
    with_macros().after(
        SALES,
        r#"<c r="B1"><v>10</v></c>"#,
        r#"<c r="C1" t="str"><f>RegexExtract(A1,1)</f><v>kept</v></c><c r="D1" t="str"><f>TextJoin(A1,B1)</f><v>kept too</v></c><c r="E1"><f>_xlfn.TEXTJOIN(",",TRUE,1,2)</f><v>0</v></c><c r="F1"><f>_xlfn.IFNA(5,1)</f><v>5</v></c>"#,
    )
    .after(BOOK, "<definedNames>", r#"<definedName name="Joined">Concat(Sales!$A$1)</definedName>"#)
}

#[test]
fn functions_of_the_macros_are_not_taken_for_those_of_excel() {
    let mut session = open(&with_own_functions());
    let cell = |session: &EditSession, sheet: usize, col| {
        let cell = session.workbook().sheets[sheet].get_cell(0, col).unwrap();
        (
            cell.value.clone(),
            cell.formula.clone().unwrap().to_string(),
        )
    };
    let text = |text: &str| CellValue::text(text);
    // Manual mode keeps the cached Excel result until F9. Macro results
    // must survive even that explicit calculation.
    session.set_cell_input(0, 0, 0, "4").unwrap();
    assert!(session.workbook().needs_calculation);
    assert_eq!(cell(&session, 0, 4).0, CellValue::Number(0.0));
    session.recalculate_with_date(None).unwrap();
    assert!(session.recalc_report().incomplete());
    assert_eq!(cell(&session, 0, 2).0, text("kept"));
    assert_eq!(cell(&session, 0, 3).0, text("kept too"));
    assert_eq!(cell(&session, 0, 4).0, text("1,2"));
    let book = session.workbook();
    assert_eq!(book.shown_formula("TextJoin(A1,B1)"), "TextJoin(A1,B1)");
    assert_eq!(book.shown_formula("_xlfn.TEXTJOIN(1)"), "_xlfn.TEXTJOIN(1)");
    assert_eq!(book.shown_formula("_xlfn.IFNA(1,2)"), "IFNA(1,2)");

    // Typed, it is the function of the macros too. Others are those of Excel.
    session
        .set_cell_input(0, 1, 2, "=TEXTJOIN(\",\",TRUE,1,2)")
        .unwrap();
    session
        .set_cell_input(0, 1, 3, "=XLOOKUP(1,A1:A2,B1:B2)")
        .unwrap();
    assert!(session.undo() && session.redo());
    session.rename_sheet(0, "Income").unwrap();
    let copy = session.copy_sheet(0, None).unwrap();
    assert_eq!(
        cell(&session, copy, 3),
        (text("kept too"), "TextJoin(A1,B1)".into())
    );

    for kind in [ExcelKind::Xlsm, ExcelKind::Xlsx] {
        let saved = Package::read(&write_excel(session.workbook(), kind).unwrap());
        assert!(saved.text(BOOK).contains(">Concat(Income!$A$1)<"));
        let sheets = saved
            .parts
            .keys()
            .filter(|p| p.starts_with("xl/worksheets/sheet"));
        let sheets = sheets.map(|path| saved.text(path));
        let sheets: Vec<_> = sheets.filter(|xml| xml.contains("RegexExtract")).collect();
        assert_eq!(sheets.len(), 2, "the sheet and its copy");
        for sheet in sheets {
            for part in [
                "<f>RegexExtract(A1,1)</f><v>kept</v>",
                "<f>TextJoin(A1,B1)</f><v>kept too</v>",
                "<f>_xlfn.TEXTJOIN(",
                "<f>_xlfn.IFNA(5,1)</f>",
                "<f>TEXTJOIN(",
                "<f>_xlfn.XLOOKUP(",
            ] {
                assert_eq!(sheet.matches(part).count(), 1, "{part} in {sheet}");
            }
        }
    }
}

#[test]
fn rules_that_call_the_macros_count_too() {
    let rule = r#"<conditionalFormatting sqref="A1"><cfRule type="expression" priority="9"><formula>Unique(A1)&gt;1</formula></cfRule></conditionalFormatting>"#;
    let types = "application/vnd.ms-office.vbaProject";
    let plain = Package::new().after(SALES, "</sheetData>", rule);
    let macros = plain.clone().part(VBA, types, vec![1]);
    for (package, file) in [
        (macros, "<f>UNIQUE(A1)</f>"),
        (plain, " ref=\"D1\">_xlfn.UNIQUE(A1)</f>"),
    ] {
        let mut session = open(&package);
        session.set_cell_input(0, 0, 3, "=UNIQUE(A1)").unwrap();
        let saved = write_excel(session.workbook(), ExcelKind::Xlsm).unwrap();
        let saved = Package::read(&saved);
        assert!(saved.text(SALES).contains(file), "{}", saved.text(SALES));
        assert!(saved.text(SALES).contains(rule));
    }
}

/// Excel does not run the macros of a file from the internet, nor those of its copy.
#[cfg(windows)]
#[test]
fn a_copy_of_a_download_is_marked_as_one() {
    let dir = std::env::temp_dir().join(format!("jadawel-mark-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mark = |name: &str| dir.join(format!("{name}:Zone.Identifier"));
    let source = dir.join("a.xlsm");
    let package = with_macros().bytes();
    std::fs::write(&source, &package).unwrap();
    let copy = |name: &str| {
        let target = dir.join(name);
        jadawel_core::write::write_bytes_atomic(&package, &target, Some(&source), false).unwrap();
        std::fs::read_to_string(mark(name)).ok()
    };
    assert_eq!(copy("b.xlsm"), None);
    let text = "[ZoneTransfer]\r\nZoneId=3\r\n";
    std::fs::write(mark("a.xlsm"), text).unwrap();
    assert_eq!(copy("c.xlsm").as_deref(), Some(text));
    assert_eq!(copy("d.csv"), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn macros_stay_when_the_sheets_that_they_may_use_are_gone() {
    let package = with_macros();
    let mut session = open(&package);
    session.rename_sheet(1, "تقرير").unwrap();
    session.copy_sheet(1, None).unwrap();
    session.delete_sheet(0).unwrap();
    let book = session.workbook();
    assert_eq!(
        sheets_macros_may_miss(book, ExcelKind::Xlsm),
        ["Sales", ARABIC_NAME]
    );
    assert!(sheets_macros_may_miss(book, ExcelKind::Xlsx).is_empty());
    let lost = losses_as(&session, ExcelKind::Xlsm);
    assert!(!lost.iter().any(|(kind, _)| *kind == K::Macros), "{lost:?}");
    let saved = save_as("macros-miss", &package, &session, ExcelKind::Xlsm);
    for part in [VBA, "xl/vbaProjectSignature.bin"] {
        assert_eq!(saved.parts[part], package.parts[part]);
    }
    // Macros know sheets by their code names, so two cannot have the same.
    let sheets = saved.parts.iter();
    let sheets = sheets.filter(|(path, _)| path.starts_with("xl/worksheets/sheet"));
    let named = sheets.filter(|(_, xml)| String::from_utf8_lossy(xml).contains("codeName"));
    assert_eq!(named.count(), 1);
    assert!(session.undo() && session.undo() && session.undo());
    assert!(sheets_macros_may_miss(session.workbook(), ExcelKind::Xlsm).is_empty());
}

#[test]
fn every_kind_of_file_has_its_own_type() {
    let new = EditSession::new_blank(true);
    let opened = open(&with_macros());
    for (kind, name) in [
        (ExcelKind::Xlsx, "spreadsheetml.sheet.main"),
        (ExcelKind::Xlsm, "sheet.macroEnabled.main"),
        (ExcelKind::Xltx, "spreadsheetml.template.main"),
        (ExcelKind::Xltm, "template.macroEnabled.main"),
    ] {
        for session in [&new, &opened] {
            let bytes = write_excel(session.workbook(), kind).unwrap();
            let saved = Package::read(&bytes);
            let types = saved.text("[Content_Types].xml");
            assert_eq!(types.matches(".main+xml").count(), 1, "{types}");
            assert!(types.contains(name), "{types}");
        }
        let saved = Package::read(&write_excel(opened.workbook(), kind).unwrap());
        assert_eq!(saved.parts.contains_key(VBA), kind.has_macros());
        let again = EditSession::open(&saved.bytes(), Some("a.xltm"), &Default::default());
        assert_eq!(again.unwrap().workbook().sheets.len(), 2);
    }
}

/// A workbook whose third sheet has macros of the kind that Excel had before Visual Basic.
fn with_macro_sheet() -> Package {
    Package::new()
        .part(
            MACRO_SHEET,
            "application/vnd.ms-excel.macrosheet+xml",
            format!(r#"<xm:macrosheet xmlns="{MAIN}" xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><sheetData><row r="1"><c r="A1"><v>7</v></c></row></sheetData></xm:macrosheet>"#),
        )
        .link(
            BOOK,
            "rId21",
            "http://schemas.microsoft.com/office/2006/relationships/xlMacrosheet",
            "macrosheets/sheet1.xml",
        )
        .before(BOOK, "</sheets>", r#"<sheet name="ماكرو" sheetId="3" r:id="rId21"/>"#)
}

const MACRO_SHEET: &str = "xl/macrosheets/sheet1.xml";

#[test]
fn a_sheet_of_old_macros_is_an_ordinary_one_in_an_xlsx_file() {
    let package = with_macro_sheet();
    let session = open(&package);
    assert_eq!(session.workbook().sheets.len(), 3);
    assert_eq!(losses(&session), [(K::Macros, vec![2])]);
    let saved = save("macro-sheet", &package, &session);
    let has_macros = saved.parts.iter().any(|(path, data)| {
        let text = String::from_utf8_lossy(data).to_lowercase();
        path.to_lowercase().contains("macro") || text.contains("macrosheet")
    });
    assert!(!has_macros, "{:?}", saved.parts.keys());
    assert_eq!(saved.text(ARABIC), package.text(ARABIC));
}

#[test]
fn a_sheet_of_old_macros_stays_in_a_file_with_macros() {
    let package = with_macro_sheet().replace(
        "[Content_Types].xml",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
        "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
    );
    let mut session = open(&package);
    assert_eq!(losses_as(&session, ExcelKind::Xlsm), []);
    let saved = save_as("same-macro-sheet", &package, &session, ExcelKind::Xlsm);
    assert_eq!(differences(&package, &saved), [""; 0]);

    // Rows move on another sheet.
    session.insert_rows(0, 0, 1).unwrap();
    assert_eq!(losses_as(&session, ExcelKind::Xlsm), []);
    let saved = save_as("macro-sheet-moved", &package, &session, ExcelKind::Xlsm);
    assert_eq!(saved.text(MACRO_SHEET), package.text(MACRO_SHEET));

    // Its own cells change, so it cannot be kept, and that is said.
    session.set_cell_input(2, 0, 0, "8").unwrap();
    assert_eq!(losses_as(&session, ExcelKind::Xlsm), [(K::Macros, vec![2])]);
    let saved = save_as("macro-sheet-typed", &package, &session, ExcelKind::Xlsm);
    assert!(!saved.parts.contains_key(MACRO_SHEET));
}

/// A pivot table of `Sales` with a slicer on the Arabic sheet. `drawing` adds its frame,
/// next to a shape.
fn sliced(drawing: bool) -> Package {
    let slicers = "http://schemas.microsoft.com/office/2007/relationships/slicer";
    let caches = "http://schemas.microsoft.com/office/2007/relationships/slicerCache";
    let package = Package::new()
        .part(
            "xl/pivotTables/pivotTable1.xml",
            "pivotTable",
            format!(r#"<pivotTableDefinition xmlns="{MAIN}" name="P" cacheId="1"><location ref="D1:E3" firstHeaderRow="1" firstDataRow="1" firstDataCol="1"/></pivotTableDefinition>"#),
        )
        .link(ARABIC, "rId1", "pivotTable", "../pivotTables/pivotTable1.xml")
        .part(
            "xl/pivotCache/pivotCacheDefinition1.xml",
            "pivotCacheDefinition",
            format!(r#"<pivotCacheDefinition xmlns="{MAIN}"><cacheSource type="worksheet"><worksheetSource ref="A1:B10" sheet="Sales"/></cacheSource></pivotCacheDefinition>"#),
        )
        .link(
            "xl/pivotTables/pivotTable1.xml",
            "rId1",
            "pivotCacheDefinition",
            "../pivotCache/pivotCacheDefinition1.xml",
        )
        .link(BOOK, "rId5", "pivotCacheDefinition", "pivotCache/pivotCacheDefinition1.xml")
        .part("xl/slicers/slicer1.xml", "application/vnd.ms-excel.slicer+xml", "<x/>")
        .link(ARABIC, "rId2", slicers, "../slicers/slicer1.xml")
        .part("xl/slicerCaches/slicerCache1.xml", "application/vnd.ms-excel.slicerCache+xml", "<x/>")
        .link(BOOK, "rId6", caches, "slicerCaches/slicerCache1.xml")
        .after(ARABIC, "</sheetData>", &format!(r#"<extLst><ext uri="{{A8765BA9-456A-4dab-B4F3-ACF838C121DE}}" xmlns:x14="{X14}"><x14:slicerList><x14:slicer r:id="rId2"/></x14:slicerList></ext></extLst>"#))
        .after(BOOK, "</sheets>", &format!(r#"<pivotCaches><pivotCache cacheId="1" r:id="rId5"/></pivotCaches><extLst><ext uri="{{BBE1A952-AA13-448e-AADC-164F8A28A991}}" xmlns:x14="{X14}"><x14:slicerCaches><x14:slicerCache r:id="rId6"/></x14:slicerCaches></ext></extLst>"#));
    if !drawing {
        return package;
    }
    let place = |column: u32, object: &str| {
        let corner = |name: &str, column: u32, row: u32| {
            format!(
                "<xdr:{name}><xdr:col>{column}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:{name}>"
            )
        };
        let (from, to) = (corner("from", column, 1), corner("to", column + 2, 9));
        format!("<xdr:twoCellAnchor>{from}{to}{object}<xdr:clientData/></xdr:twoCellAnchor>")
    };
    let slicer = r#"<xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="2" name="Region"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/drawing/2010/slicer"><sle:slicer xmlns:sle="http://schemas.microsoft.com/office/drawing/2010/slicer" name="Region"/></a:graphicData></a:graphic></xdr:graphicFrame>"#;
    let shape = r#"<xdr:sp macro="" textlink=""><xdr:nvSpPr><xdr:cNvPr id="3" name="شكل"/><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="9525" cy="9525"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:sp>"#;
    let xml = format!(
        r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">{}{}</xdr:wsDr>"#,
        place(5, slicer),
        place(9, shape)
    );
    package
        .part(
            "xl/drawings/drawing1.xml",
            "application/vnd.openxmlformats-officedocument.drawing+xml",
            xml,
        )
        .before(ARABIC, "<extLst>", r#"<drawing r:id="rId3"/>"#)
        .link(ARABIC, "rId3", "drawing", "../drawings/drawing1.xml")
}

#[test]
fn a_slicer_that_goes_leaves_no_frame_in_the_drawing() {
    let package = sliced(true);
    let mut session = open(&package);
    session.rename_sheet(0, "Income").unwrap();
    session.insert_rows(0, 20, 1).unwrap();
    let saved = save("slicer-stays", &package, &session);
    let path = "xl/drawings/drawing1.xml";
    assert_eq!(saved.text(path), package.text(path));
    assert!(saved.parts.contains_key("xl/slicers/slicer1.xml"));

    type Edit = fn(&mut EditSession);
    let edits: [(&str, Edit); 2] = [
        ("deleted", |s| s.delete_sheet(0).unwrap()),
        ("torn", |s| {
            s.insert_rows(1, 1, 1).unwrap();
        }),
    ];
    for (name, edit) in edits {
        let mut session = open(&package);
        edit(&mut session);
        let saved = save(&format!("slicer-{name}"), &package, &session);
        assert!(!saved.parts.contains_key("xl/slicers/slicer1.xml"));
        let drawing = saved.text("xl/drawings/drawing1.xml");
        assert!(!drawing.contains("sle:slicer"), "{name}: {drawing}");
        assert!(drawing.contains("شكل"), "{name}: {drawing}");
    }
}

#[test]
fn a_pivot_table_that_goes_does_not_take_the_view_along() {
    let package = sliced(false).replace(
        ARABIC,
        r#"<sheetView rightToLeft="1" workbookViewId="0"/>"#,
        r#"<sheetView rightToLeft="1" workbookViewId="0"><pivotSelection showHeader="1" r:id="rId1"><pivotArea/></pivotSelection></sheetView>"#,
    );
    let mut session = open(&package);
    session.set_cell_input(1, 0, 0, "4").unwrap();
    let saved = save("pivot-selected", &package, &session);
    assert!(saved.text(ARABIC).contains("<pivotSelection"));
    session.delete_sheet(0).unwrap();
    let saved = save("pivot-view", &package, &session);
    let sheet = saved.text(ARABIC);
    assert!(sheet.contains(r#"<sheetView rightToLeft="1""#), "{sheet}");
    assert!(!sheet.contains("pivotSelection"), "{sheet}");
}

#[test]
fn a_reference_with_numbers_for_letters_is_seen() {
    // Go writes an apostrophe as a number, and others do so with every Arabic letter.
    let name: String = ARABIC_NAME
        .chars()
        .map(|c| format!("&#x{:X};", c as u32))
        .collect();
    for (sheet, written) in [(0, "&#39;Sales&#39;"), (1, name.as_str())] {
        let rule = format!(
            r#"<conditionalFormatting sqref="A1"><cfRule type="expression" priority="1"><formula>{written}!$A$1&gt;5</formula></cfRule></conditionalFormatting>"#
        );
        let other = 1 - sheet;
        let path = [SALES, ARABIC][other];
        let package = Package::new().after(path, "</sheetData>", &rule);
        let mut session = open(&package);
        session.insert_rows(sheet, 0, 1).unwrap();
        assert_eq!(losses(&session), [], "{written}");
        let saved = save(&format!("numbers-{sheet}"), &package, &session);
        assert!(saved.text(path).contains("!$A$2&gt;5<"), "{written}");
    }
}

#[test]
fn a_formula_that_spills_still_does_when_its_source_is_renamed() {
    let package = Package::new()
        .after(
            ARABIC,
            r#"<c r="B1"><v>10</v></c>"#,
            r#"<c r="D1" cm="1"><f t="array" ref="D1">SUM(Sales!A1:A3)</f><v>6</v></c>"#,
        )
        .part(
            "xl/metadata.xml",
            "sheetMetadata",
            format!(r#"<metadata xmlns="{MAIN}"/>"#),
        )
        .link(BOOK, "rId9", "sheetMetadata", "metadata.xml");
    let mut session = open(&package);
    session.rename_sheet(0, "Income").unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("renamed-spill", &package, &session);
    let sheet = saved.text(ARABIC);
    assert!(
        sheet.contains(r#"<c r="D1" cm="1""#) && sheet.contains("Income!A1:A3"),
        "{sheet}"
    );
    session.insert_rows(0, 0, 1).unwrap();
    session.insert_rows(1, 0, 1).unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("moved-spill", &package, &session);
    let sheet = saved.text(ARABIC);
    assert!(
        sheet.contains(r#"<c r="D2" cm="1""#) && sheet.contains("Income!A2:A4"),
        "{sheet}"
    );
}

#[test]
fn a_sheet_is_found_when_its_link_is_encoded() {
    let mut package = Package::new()
        .replace(
            "xl/_rels/workbook.xml.rels",
            "worksheets/sheet1.xml",
            "worksheets/my%20sheet.xml",
        )
        .replace(
            "[Content_Types].xml",
            "worksheets/sheet1.xml",
            "worksheets/my%20sheet.xml",
        );
    let data = package.parts.remove(SALES).unwrap();
    let path = "xl/worksheets/my sheet.xml";
    package.parts.insert(path.into(), data);
    let mut session = open(&package);
    assert_eq!(losses(&session), []);
    session.set_cell_input(0, 0, 0, "77").unwrap();
    let saved = save("encoded", &package, &session);
    assert!(saved.text(path).contains("<v>77</v>"));
    assert_eq!(session.workbook().sheets[0].cells.len(), 20);

    // One that is nowhere is empty, and that is said.
    package.parts.remove(path);
    let session = open(&package);
    assert_eq!(losses(&session), [(K::Other, vec![0])]);
}

#[test]
fn pivot_results_are_read_only_even_in_empty_cells_and_after_undo() {
    let mut session = open(&sliced(false));
    let error = session.set_cell_input(1, 2, 4, "4").unwrap_err();
    assert!(error.to_string().contains("pivot table"));
    assert!(session.clear_range(1, 0, 0, 0, 3).is_err());
    let clip = Clip::from_text("1\t2").unwrap();
    assert!(session
        .paste(1, MergedRange::clamped(0, 2, 0, 2), &clip, PasteMode::All)
        .is_err());
    assert!(session.sort_rows(1, 0, 4, 0, false).is_err());
    assert!(!session.undo());
    session.insert_rows(1, 0, 4).unwrap();
    assert!(session.set_cell_input(1, 4, 3, "4").is_err());
    assert!(session.undo());
    assert!(session.set_cell_input(1, 0, 3, "4").is_err());
    session.set_cell_input(1, 4, 3, "4").unwrap();
}

#[test]
fn many_inputs_stop_at_pivot_results_and_take_everything_back() {
    let day = CivilDate::new(2026, 6, 15).unwrap();
    let at = |row, col, raw| CellInput { row, col, raw };
    let mut session = open(&sliced(false));
    session.set_cell_input(1, 20, 20, "one").unwrap();
    session.set_cell_input(1, 20, 20, "two").unwrap();
    assert!(session.undo());
    // The results are in D1:E3, and they move with their rows.
    for moved in [0, 4] {
        if moved > 0 {
            session.insert_rows(1, 0, moved).unwrap();
        }
        let area = MergedRange::clamped(moved, 3, moved + 2, 4);
        let wb = session.workbook();
        let found: Vec<_> = wb.pivot_ranges(&wb.sheets[1]).collect();
        assert_eq!(found, [area]);
        let state = |s: &EditSession| (s.revision(), s.can_undo(), s.can_redo());
        let old = state(&session);
        assert_eq!(old.2, moved == 0);
        let before = session.snapshot();
        for (row, col) in [(moved, 3), (moved + 1, 3), (moved + 2, 4)] {
            for raw in ["2", ""] {
                // The first two could go in.
                let inputs = [at(50, 50, "1"), at(moved + 3, 3, "3"), at(row, col, raw)];
                let error = session.set_cell_inputs_on(1, &inputs, day).unwrap_err();
                assert!(error.to_string().contains(PIVOT_MESSAGE), "{error}");
                assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot()));
                assert_eq!(state(&session), old);
            }
        }
    }
    // Right beside the results is fine.
    let inputs = [at(7, 3, "3"), at(4, 5, "4"), at(0, 3, "5")];
    session.set_cell_inputs_on(1, &inputs, day).unwrap();
    assert!(session.undo());
}

#[test]
fn a_table_does_not_grow_over_pivot_results_that_moved() {
    let day = CivilDate::new(2026, 6, 15).unwrap();
    let mut session = open(&sliced(false));
    session.insert_rows(1, 0, 4).unwrap();
    // The table is in C2:D4, and the results are in D5:E7.
    for (row, col, raw) in [(1, 2, "a"), (1, 3, "b"), (3, 2, "1"), (3, 3, "20%")] {
        session.set_cell_input(1, row, col, raw).unwrap();
    }
    let options = jadawel_core::TableCreateOptions::default();
    session.create_table(1, 1, 2, 3, 3, options).unwrap();
    let end = |s: &EditSession| s.workbook().sheets[1].tables[0].range.end_row;
    let beside = |s: &EditSession| s.workbook().sheets[1].get_cell(4, 3).cloned();
    let before = beside(&session);
    assert_eq!(end(&session), 3);
    for way in 0..3 {
        match way {
            0 => drop(session.set_cell_input(1, 4, 2, "7").unwrap()),
            1 => {
                let input = CellInput {
                    row: 4,
                    col: 2,
                    raw: "7",
                };
                drop(session.set_cell_inputs_on(1, &[input], day).unwrap());
            }
            _ => {
                let clip = Clip::from_text("7").unwrap();
                let area = MergedRange::clamped(4, 2, 4, 2);
                session.paste(1, area, &clip, PasteMode::All).unwrap();
            }
        }
        let typed = session.workbook().sheets[1].get_cell(4, 2).unwrap();
        assert_eq!(typed.value, CellValue::Number(7.), "{way}");
        assert_eq!(end(&session), 3, "{way}");
        assert_eq!(beside(&session), before, "{way}");
        assert!(session.undo(), "{way}");
    }
}

#[test]
fn rtl_pivot_and_timeline_follow_rows_and_columns_on_save() {
    let pivot = "xl/pivotTables/pivotTable1.xml";
    let cache = "xl/pivotCache/pivotCacheDefinition1.xml";
    let records = "xl/pivotCache/pivotCacheRecords1.xml";
    let time = "xl/timelines/timeline1.xml";
    let dates = "xl/timelineCaches/timelineCache1.xml";
    let rel = "http://schemas.microsoft.com/office/2011/relationships";
    let x15 = "http://schemas.microsoft.com/office/spreadsheetml/2010/11/main";
    let package = sliced(false)
        .before(ARABIC, "<sheetViews>", r#"<dimension ref="A1:E10"/>"#)
        .part(records, "pivotCacheRecords", format!(r#"<pivotCacheRecords xmlns="{MAIN}" count="0"/>"#))
        .link(cache, "rId1", "pivotCacheRecords", "pivotCacheRecords1.xml")
        .replace(cache, "<pivotCacheDefinition ", &format!(r#"<pivotCacheDefinition xmlns:r="{REL}" r:id="rId1" "#))
        .part(time, "application/vnd.ms-excel.timeline+xml", format!(r#"<timelines xmlns="{x15}"/>"#))
        .part(dates, "application/vnd.ms-excel.timelineCache+xml", format!(r#"<timelineCacheDefinition xmlns="{x15}"/>"#))
        .link(ARABIC, "rId3", &format!("{rel}/timeline"), "../timelines/timeline1.xml")
        .link(BOOK, "rId7", &format!("{rel}/timelineCache"), "timelineCaches/timelineCache1.xml")
        .before(ARABIC, "</extLst>", &format!(r#"<ext uri="{{7E03D99C-DC04-49d9-9315-930204A7B6E9}}" xmlns:x15="{x15}"><x15:timelineRefs><x15:timelineRef r:id="rId3"/></x15:timelineRefs></ext>"#))
        .before(BOOK, "</extLst>", &format!(r#"<ext uri="{{D0CA8CA8-9F24-4464-BF8E-62219DCF47F9}}" xmlns:x15="{x15}"><x15:timelineCacheRefs><x15:timelineCacheRef r:id="rId7"/></x15:timelineCacheRefs></ext>"#));
    let mut session = open(&package);
    session.insert_rows(1, 0, 5).unwrap();
    session.delete_rows(1, 1, 2).unwrap();
    session.delete_cols(1, 1, 1).unwrap();
    let saved = save("rtl-pivot", &package, &session);
    assert!(saved.text(pivot).contains(r#"ref="C4:D6""#));
    assert!(saved.text(ARABIC).contains(r#"rightToLeft="1""#));
    assert!(saved.text(ARABIC).contains(r#"<dimension ref="A4:D13"/>"#));
    assert!(saved.text(ARABIC).contains("timelineRefs"));
    assert!(saved.text(ARABIC).contains("slicerList"));
    assert!(saved.text(BOOK).contains("pivotCaches"));
    assert!(saved.text(BOOK).contains("slicerCaches"));
    assert!(saved
        .text("xl/worksheets/_rels/sheet2.xml.rels")
        .contains("../pivotTables/pivotTable1.xml"));
    assert!(saved.text(BOOK).contains("timelineCacheRefs"));
    for path in [
        records,
        cache,
        time,
        dates,
        "xl/slicers/slicer1.xml",
        "xl/slicerCaches/slicerCache1.xml",
        "xl/pivotTables/_rels/pivotTable1.xml.rels",
        "xl/pivotCache/_rels/pivotCacheDefinition1.xml.rels",
    ] {
        assert_eq!(saved.text(path), package.text(path));
    }
    let mut again = open(&saved);
    assert!(again.set_cell_input(1, 5, 3, "4").is_err());
    again.set_cell_input(1, 0, 3, "4").unwrap();
}

#[test]
fn slicers_go_with_their_pivot_table() {
    let package = sliced(false);
    let mut session = open(&package);
    session.set_cell_input(0, 0, 0, "4").unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("pivot", &package, &session);
    assert_eq!(differences(&package, &saved), [BOOK, SALES]);

    // The cells that the pivot table counts are elsewhere now, and so is the table.
    session.insert_rows(0, 0, 1).unwrap();
    session.insert_cols(1, 0, 2).unwrap();
    session.rename_sheet(0, "Income").unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("moved-pivot", &package, &session);
    let cache = saved.text("xl/pivotCache/pivotCacheDefinition1.xml");
    assert!(
        cache.contains(r#"<worksheetSource ref="A2:B11" sheet="Income"/>"#),
        "{cache}"
    );
    let table = saved.text("xl/pivotTables/pivotTable1.xml");
    assert!(table.contains(r#"<location ref="F1:G3""#), "{table}");
    assert!(saved.text(ARABIC).contains("slicerList"));

    // A new row in the middle of the table would tear it apart.
    session.insert_rows(1, 1, 1).unwrap();
    let lost: Vec<K> = losses(&session).into_iter().map(|(kind, _)| kind).collect();
    assert_eq!(lost, [K::PivotTables, K::Slicers]);
    let saved = save("torn-pivot", &package, &session);
    for path in saved.parts.keys() {
        assert!(
            !path.contains("pivot") && !path.contains("slicer"),
            "{path}"
        );
    }
    let book = saved.text(BOOK);
    assert!(
        !book.contains("pivotCache") && !book.contains("extLst"),
        "{book}"
    );
}

#[test]
fn a_file_with_prefixes_stays_one() {
    let prefixed = |xml: &str| {
        xml.replace("</", "</x:")
            .replace("<", "<x:")
            .replace("<x:/x:", "</x:")
            .replace(r#"xmlns=""#, r#"xmlns:x=""#)
    };
    let mut package = full();
    for path in [SALES, STYLES, BOOK] {
        let xml = prefixed(package.text(path));
        package.parts.insert(path.into(), xml.into());
    }
    let mut session = open(&package);
    assert_eq!(cells(session.workbook()), cells(open(&full()).workbook()));
    session.set_cell_input(0, 0, 0, "نص").unwrap();
    let bold = StylePatch {
        bold: Some(true),
        ..Default::default()
    };
    session.set_range_style(0, 0, 0, 0, 1, &bold).unwrap();
    session.merge_cells(0, 4, 0, 4, 1).unwrap();
    session.set_freeze_panes(0, 1, 1).unwrap();
    session.set_col_width(0, 1, 200.).unwrap();
    session.add_sheet("New", false).unwrap();
    let saved = save("prefixed", &package, &session);
    let again = open_bytes(&saved.bytes());
    let sheet = &again.workbook().sheets[0];
    assert_eq!(sheet.freeze_panes.frozen_rows, 1);
    assert_eq!(sheet.merged_cells.len(), 1);
    assert!((sheet.columns[&1].width_px.unwrap() - 200.).abs() < 1.);
}

#[test]
fn columns_that_were_not_read_stay() {
    let columns = r#"<cols><col min="1" max="1" width="9.140625" style="0" bestFit="1"/><col min="3" max="16384" width="0" hidden="1" customWidth="1"/></cols>"#;
    let package = Package::new().before(ARABIC, "<sheetData>", columns);
    let mut session = open(&package);
    session.set_col_width(1, 1, 100.).unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("columns", &package, &session);
    let sheet = saved.text(ARABIC);
    assert!(sheet.contains(r#"<col min="1" max="1" width="9.140625" style="0" bestFit="1"/>"#));
    assert!(sheet.contains(r#"<col min="3" max="16384" width="0" hidden="1" customWidth="1"/>"#));
}

#[test]
fn a_strict_file_is_written_new_and_the_losses_are_named() {
    let mut package = full();
    for path in [BOOK, SALES, ARABIC, STYLES] {
        let xml = package
            .text(path)
            .replace(MAIN, "http://purl.oclc.org/ooxml/spreadsheetml/main");
        package.parts.insert(path.into(), xml.into());
    }
    let session = open(&package);
    assert!(!losses(&session).is_empty());
    let saved = Package::read(&write_xlsx(session.workbook()).unwrap());
    assert!(saved.text(BOOK).contains(MAIN));
}

/// Every sample file: unedited it stays the same, and after an edit nothing else changes.
#[test]
fn sample_files_keep_everything() {
    let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
    let mut problems = BTreeMap::new();
    let mut files = 0;
    for folder in ["fixtures", "filters"] {
        for entry in std::fs::read_dir(format!("{tests}/{folder}")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "xlsx") {
                continue;
            }
            files += 1;
            let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
            let source = std::fs::read(&path).unwrap();
            let package = Package::read(&source);
            let mut session = open_bytes(&source);
            let mut changed = differences(&package, &save(&name, &package, &session));
            if !losses(&session).is_empty() {
                changed.push(format!("{:?}", losses(&session)));
            }
            if session.workbook().sheets[0].protected {
                continue;
            }
            session.set_cell_input(0, 40, 9, "7").unwrap();
            let saved = save(&format!("{name}-edited"), &package, &session);
            for path in differences(&package, &saved) {
                let fine = path.starts_with("xl/worksheets/")
                    || path == BOOK
                    || path == "xl/_rels/workbook.xml.rels"
                    || path == "-xl/calcChain.xml"
                    || path == "[Content_Types].xml"
                    || path.trim_start_matches('+') == STRINGS;
                if !fine {
                    changed.push(format!("edited: {path}"));
                }
            }
            if !changed.is_empty() {
                problems.insert(name, changed);
            }
        }
    }
    assert!(files > 10);
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn a_rule_goes_when_the_sheet_of_its_name_is_deleted() {
    // `List` belongs to the sheet `Sales` only, so others write `Sales!List`.
    let rule = r#"<dataValidations count="1"><dataValidation type="list" sqref="A1"><formula1>Sales!List</formula1></dataValidation></dataValidations>"#;
    let package = Package::new()
        .after(
            BOOK,
            "</sheets>",
            r#"<definedNames><definedName name="List" localSheetId="0">Sales!$A$1:$A$3</definedName></definedNames>"#,
        )
        .after(ARABIC, "</sheetData>", rule);
    let mut session = open(&package);
    session
        .set_name(Some(0), Some("List"), "Choices", "Sales!$A$1:$A$3", "")
        .unwrap();
    let renamed = save("renamed-list", &package, &session);
    assert!(renamed.text(ARABIC).contains("Sales!Choices"));
    assert!(session.undo());
    session.delete_sheet(0).unwrap();
    assert_eq!(losses(&session), [(K::DataValidation, vec![0])]);
    let saved = save("deleted-name", &package, &session);
    assert!(!saved.text(ARABIC).contains("Sales!"));
}

#[test]
fn a_new_sheet_name_that_looks_like_a_cell_is_quoted() {
    let rule = r#"<dataValidations count="1"><dataValidation type="list" sqref="A1"><formula1>Sales!$A$1:$A$3</formula1></dataValidation></dataValidations>"#;
    let package = Package::new().after(ARABIC, "</sheetData>", rule);
    for name in ["Q1", "FY24", "R1C1", "RC"] {
        let mut session = open(&package);
        session.rename_sheet(0, name).unwrap();
        assert_eq!(losses(&session), [], "{name}");
        let saved = save(&format!("renamed-{name}"), &package, &session);
        let sheet = saved.text(ARABIC).replace("&apos;", "'");
        assert!(
            sheet.contains(&format!("<formula1>'{name}'!$A$1:$A$3</formula1>")),
            "{sheet}"
        );
    }
}

/// The first rows become a table with a total, which pushes only the cells under it down.
fn with_total(package: &Package) -> EditSession {
    let mut session = open(package);
    session.set_cell_input(0, 9, 4, "beside").unwrap();
    let setup = TableSetup {
        name: "Branches".into(),
        header_row: true,
        total_row: true,
        banded_rows: false,
        banded_columns: false,
        first_column: false,
        last_column: false,
        style: None,
        total_label: "Total".into(),
    };
    let cells = MergedRange::clamped(0, 0, 3, 1);
    session.format_as_table(0, cells, &setup).unwrap();
    let kept = session.workbook().sheets[0].get_cell(9, 4).unwrap();
    assert_eq!(kept.value, CellValue::Text("beside".into()));
    session
}

#[test]
fn a_rule_that_compares_with_cells_beside_a_table_is_split() {
    let id = "{33333333-3333-3333-3333-333333333333}";
    let uid = "{44444444-4444-4444-4444-444444444444}";
    const XR: &str = "http://schemas.microsoft.com/office/spreadsheetml/2014/revision";
    let rules = format!(
        r#"<conditionalFormatting sqref="B2:B10"><cfRule type="expression" priority="1" stopIfTrue="1"><formula>$B2&gt;$E2</formula></cfRule><cfRule type="cellIs" priority="2" operator="lessThan"><formula>$E2</formula></cfRule></conditionalFormatting><dataValidations count="2"><dataValidation type="custom" sqref="A2:A10" xmlns:xr="{XR}" xr:uid="{uid}"><formula1>$A2&lt;$E2</formula1></dataValidation><dataValidation type="whole" sqref="E1"><formula1>1</formula1><formula2>5</formula2></dataValidation></dataValidations><extLst><ext uri="{{78C0D931-6437-407d-A8EE-F0AAD7539E65}}" xmlns:x14="{X14}"><x14:conditionalFormattings><x14:conditionalFormatting xmlns:xm="{XM}"><x14:cfRule type="expression" priority="3" id="{id}"><xm:f>$B2&gt;'{ARABIC_NAME}'!$E2</xm:f></x14:cfRule><xm:sqref>B2:B10</xm:sqref></x14:conditionalFormatting></x14:conditionalFormattings></ext></extLst>"#
    );
    let package = Package::new().after(SALES, "</sheetData>", &rules);
    let mut session = with_total(&package);
    assert_eq!(losses(&session), []);
    let saved = save("split-rules", &package, &session);
    let sheet = saved.text(SALES).replace("&apos;", "'");
    let parts = [
        r#"<conditionalFormatting sqref="B2:B5"><cfRule type="expression" priority="1" stopIfTrue="1"><formula>$B2&gt;$E2</formula></cfRule><cfRule type="cellIs" priority="3" operator="lessThan"><formula>$E2</formula></cfRule></conditionalFormatting>"#.to_owned(),
        r#"<conditionalFormatting sqref="B6:B11"><cfRule type="expression" priority="2" stopIfTrue="1"><formula>$B6&gt;$E5</formula></cfRule><cfRule type="cellIs" priority="4" operator="lessThan"><formula>$E5</formula></cfRule></conditionalFormatting>"#.to_owned(),
        r#"<dataValidations count="3">"#.to_owned(),
        format!(r#"<dataValidation type="custom" sqref="A2:A5" xmlns:xr="{XR}" xr:uid="{uid}"><formula1>$A2&lt;$E2</formula1></dataValidation>"#),
        r#"<dataValidation type="custom" sqref="A6:A11" "#.to_owned(),
        "<formula1>$A6&lt;$E5</formula1></dataValidation>".to_owned(),
        format!("<xm:f>$B2&gt;'{ARABIC_NAME}'!$E2</xm:f></x14:cfRule><xm:sqref>B2:B5</xm:sqref>"),
        format!("<xm:f>$B6&gt;'{ARABIC_NAME}'!$E5</xm:f></x14:cfRule><xm:sqref>B6:B11</xm:sqref>"),
    ];
    for (index, part) in parts.iter().enumerate() {
        assert!(sheet.contains(part), "part {index} is missing");
    }
    // The first rule still comes first in both halves, and no two are alike.
    for priority in 1..=6 {
        let written = format!(" priority=\"{priority}\"");
        assert_eq!(sheet.matches(&written).count(), 1, "{priority}");
    }
    assert_eq!(sheet.matches(" priority=").count(), 6);
    // Each half of the newer rule and of the list has a name of its own.
    assert_eq!(sheet.matches(id).count(), 1);
    assert_eq!(sheet.matches(uid).count(), 1);
    assert_eq!(sheet.matches(" xr:uid=\"{").count(), 2);
    assert_eq!(sheet.matches("<x14:cfRule ").count(), 2);

    assert!(session.undo());
    assert!(session.undo());
    let saved = save("split-rules-back", &package, &session);
    assert_eq!(differences(&package, &saved), [""; 0]);
}

/// A pivot table names its rules by their priorities.
#[test]
fn a_pivot_table_follows_the_new_priority_of_its_rule() {
    const PIVOT: &str = "xl/pivotTables/pivotTable1.xml";
    let format = |priority: u32| {
        format!(
            r#"<conditionalFormat priority="{priority}"><pivotAreas count="1"><pivotArea/></pivotAreas></conditionalFormat>"#
        )
    };
    let package = Package::new()
        .after(
            SALES,
            "</sheetData>",
            r#"<conditionalFormatting sqref="B2:B10"><cfRule type="expression" priority="1"><formula>$B2&gt;$E2</formula></cfRule></conditionalFormatting><conditionalFormatting pivot="1" sqref="H20:H22"><cfRule type="cellIs" priority="2" operator="lessThan"><formula>5</formula></cfRule></conditionalFormatting><conditionalFormatting sqref="J20"><cfRule type="cellIs" priority="7" operator="lessThan"><formula>5</formula></cfRule></conditionalFormatting>"#,
        )
        .part(
            PIVOT,
            "pivotTable",
            format!(r#"<pivotTableDefinition xmlns="{MAIN}" name="P" cacheId="1"><location ref="H20:I22" firstHeaderRow="1" firstDataRow="1" firstDataCol="1"/><conditionalFormats count="2">{}{}</conditionalFormats></pivotTableDefinition>"#, format(2), format(9)),
        )
        .link(SALES, "rId1", "pivotTable", "../pivotTables/pivotTable1.xml");
    let session = with_total(&package);
    let saved = Package::read(&write_excel(session.workbook(), ExcelKind::Xlsx).unwrap());
    let sheet = saved.text(SALES);
    let find = |text: &str| sheet.find(text).unwrap_or_else(|| panic!("no {text}"));
    assert_eq!(sheet.matches("<cfRule ").count(), 4);
    assert!(find(r#"priority="1""#) < find(r#"priority="2""#));
    let pivot = &sheet[find("pivot=\"1\"")..];
    assert!(
        pivot.contains(r#"<cfRule type="cellIs" priority="3""#),
        "{pivot}"
    );
    assert!(sheet.contains(r#"priority="7""#));
    let table = saved.text(PIVOT);
    assert!(table.contains(&(format(3) + &format(9))), "{table}");
}

/// A color scale needs all of its cells together, so its rules are not split.
#[test]
fn a_rule_that_cannot_be_split_is_named_before_saving() {
    let rules = r#"<conditionalFormatting sqref="B2:B10"><cfRule type="expression" priority="1"><formula>$B2&gt;$E2</formula></cfRule><cfRule type="colorScale" priority="2"><colorScale><cfvo type="min"/><cfvo type="max"/><color rgb="FFFFFFFF"/><color rgb="FFFF0000"/></colorScale></cfRule></conditionalFormatting>"#;
    let package = Package::new().after(SALES, "</sheetData>", rules);
    assert_eq!(losses(&open(&package)), []);
    let session = with_total(&package);
    assert_eq!(losses(&session), [(K::ConditionalFormatting, vec![0])]);
    let saved = save("unsplit-rules", &package, &session);
    assert!(!saved.text(SALES).contains("conditionalFormatting"));
}

/// Thousands of rules and hundreds of inserted rows, which the save dialog goes through.
/// Twice as many rows may take twice as long, but not four times.
#[test]
fn many_rules_and_many_steps_take_no_time() {
    let rules: String = (1..=2000)
        .map(|r| {
            let row = r * 2;
            format!(r#"<conditionalFormatting sqref="A{row}:A{}"><cfRule type="expression" priority="{r}"><formula>$B{row}&gt;$D$1</formula></cfRule></conditionalFormatting>"#, row + 1)
        })
        .collect();
    let package = Package::new().after(SALES, "</sheetData>", &rules);
    let time = |steps: u32, apart: u32| {
        let mut session = open(&package);
        for step in 0..steps {
            session.insert_rows(0, 5 + step * apart, 1).unwrap();
        }
        let times = (0..3).map(|_| {
            let start = std::time::Instant::now();
            assert_eq!(losses(&session), []);
            start.elapsed().as_secs_f32()
        });
        // The others were interrupted by something else.
        times.fold(f32::MAX, f32::min)
    };
    let (once, twice) = (time(200, 17), time(400, 17));
    println!(
        "one place {}, 200 rows {once}, 400 rows {twice}",
        time(200, 0)
    );
    // The clock and a busy computer are not exact.
    assert!(twice < 3. * once + 0.1, "{once} s and {twice} s");
    assert!(twice < 20., "{twice} s");
}

/// #72: a link that is pasted is in the file, whether it leads to a page or to a cell.
#[test]
fn pasted_links_are_in_the_file() {
    let package = full();
    let mut session = open(&package);
    let html = r#"<table><tr><td><a href="https://example.com/a?b=1&amp;c=2">Site</a></td><td><a href="javascript:alert(1)">Trap</a></td></tr></table>"#;
    let clip = Clip::from_html(html, None).unwrap();
    session
        .paste(0, MergedRange::clamped(0, 3, 0, 3), &clip, PasteMode::All)
        .unwrap();
    let wb = session.workbook();
    let clip = Clip::copy(wb, &wb.sheets[1], MergedRange::clamped(2, 0, 3, 0));
    session
        .paste(0, MergedRange::clamped(4, 3, 4, 3), &clip, PasteMode::All)
        .unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("pasted-links", &package, &session);
    assert!(!saved.text(SALES).contains("javascript"));
    let links = saved.text("xl/worksheets/_rels/sheet1.xml.rels");
    assert!(!links.contains("javascript"));
    let again = open_bytes(&saved.bytes());
    let link = |row, col| {
        let cell = again.workbook().sheets[0].get_cell(row, col).unwrap();
        let link = cell.hyperlink.as_deref()?;
        Some((
            link.target.to_string(),
            link.is_external,
            link.tooltip.as_deref().map(str::to_owned),
        ))
    };
    let page = "https://example.com/a?b=1&c=2";
    assert_eq!(link(0, 3), Some((page.into(), true, None)));
    assert_eq!(link(0, 4), None);
    let page = "https://example.com/a";
    assert_eq!(link(4, 3), Some((page.into(), true, Some("Go".into()))));
    assert_eq!(link(5, 3), Some(("Sales!A1".into(), false, None)));
}

/// #80: what a workbook knows of its sources, and a table of what would be if.
#[test]
fn connections_queries_and_what_if_tables_stay() {
    let table = r#"<c r="B3"><f t="dataTable" ref="B3:B4" dt2D="0" dtr="0" r1="A1"/><v>30</v></c>"#;
    let package = everything()
        .replace(SALES, r#"<c r="B3"><v>30</v></c>"#, table)
        .part(
            "xl/connections.xml",
            "connections",
            format!(
                r#"<connections xmlns="{MAIN}"><connection id="1" name="فروع" type="5" refreshedVersion="6"><dbPr connection="Provider=Microsoft.Mashup.OleDb.1;Data Source=$Workbook$" command="SELECT * FROM [Branches]"/></connection></connections>"#
            ),
        )
        .link(BOOK, "rId20", "connections", "connections.xml")
        .part(
            "xl/queryTables/queryTable1.xml",
            "queryTable",
            format!(
                r#"<queryTable xmlns="{MAIN}" name="Branches" connectionId="1" autoFormatId="16"/>"#
            ),
        )
        .link(SALES, "rId20", "queryTable", "../queryTables/queryTable1.xml");

    let session = open(&package);
    assert_eq!(losses(&session), []);
    let saved = save("sources", &package, &session);
    assert_eq!(differences(&package, &saved), [""; 0]);

    let mut session = open(&package);
    session.set_cell_input(0, 6, 1, "77").unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("sources-edited", &package, &session);
    assert_eq!(differences(&package, &saved), [BOOK, SALES]);
    assert_eq!(elements(&package, SALES), elements(&saved, SALES));
    assert!(saved
        .text(SALES)
        .contains(r#"<f t="dataTable" ref="B3:B4" dt2D="0" dtr="0" r1="A1"/>"#));
    assert!(saved.text(BOOK).contains(r#"calcMode="manual""#));

    // The table and the query cannot follow their cells, so they are named and left out.
    session.insert_rows(0, 0, 1).unwrap();
    let lost = losses(&session);
    assert!(lost.contains(&(K::WhatIfTables, vec![0])), "{lost:?}");
    assert!(lost.contains(&(K::DataConnections, vec![0])), "{lost:?}");
    let saved = save("sources-moved", &package, &session);
    assert!(!saved.text(SALES).contains("dataTable"));
    assert!(!saved.parts.contains_key("xl/queryTables/queryTable1.xml"));
    let source = "xl/connections.xml";
    assert_eq!(saved.text(source), package.text(source));
}

/// #100: colors and fonts of the theme are still those of the theme, and named styles are
/// still the styles of their cells.
#[test]
fn a_theme_and_named_styles_stay_in_use() {
    let font = r#"<sz val="11"/><color theme="4" tint="-0.249977111117893"/><name val="Calibri"/><family val="2"/><scheme val="minor"/>"#;
    let fill = r#"<patternFill patternType="solid"><fgColor theme="5" tint="0.39997558519241921"/><bgColor indexed="64"/></patternFill>"#;
    let theme = r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="X"><a:themeElements><a:fontScheme name="X"><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/><a:font script="Arab" typeface="Arial"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#;
    let good = r#"<cellStyle name="Good" xfId="1" builtinId="26"/>"#;
    let own = r#"<cellStyle name="مدخلات" xfId="1"/>"#;
    let package = Package::new()
        .format(
            ARABIC,
            font,
            fill,
            r#"<border><left style="thin"><color theme="6"/></left><right/><top/><bottom/><diagonal/></border>"#,
            "",
        )
        .replace(
            STYLES,
            r#"<xf numFmtId="0" fontId="1" fillId="2" borderId="1" xfId="0">"#,
            r#"<xf numFmtId="0" fontId="1" fillId="2" borderId="1" xfId="1">"#,
        )
        .replace(
            STYLES,
            r#"<cellStyleXfs count="1">"#,
            r#"<cellStyleXfs count="2">"#,
        )
        .before(
            STYLES,
            "</cellStyleXfs>",
            r#"<xf numFmtId="0" fontId="1" fillId="2" borderId="1"/>"#,
        )
        .replace(
            STYLES,
            r#"<cellStyles count="1">"#,
            r#"<cellStyles count="3">"#,
        )
        .before(STYLES, "</cellStyles>", &format!("{good}{own}"))
        .part(
            "xl/theme/theme1.xml",
            "application/vnd.openxmlformats-officedocument.theme+xml",
            theme,
        )
        .link(BOOK, "rId8", "theme", "theme/theme1.xml");
    let mut session = open(&package);
    let bold = StylePatch {
        bold: Some(true),
        ..Default::default()
    };
    session.set_range_style(1, 0, 0, 0, 0, &bold).unwrap();
    // Another cell gets the style, and everything moves.
    let wb = session.workbook();
    let clip = Clip::copy(wb, &wb.sheets[1], MergedRange::clamped(0, 0, 0, 0));
    session
        .paste(1, MergedRange::clamped(6, 3, 6, 3), &clip, PasteMode::All)
        .unwrap();
    session.insert_rows(1, 0, 1).unwrap();
    assert_eq!(losses(&session), []);
    let saved = save("theme", &package, &session);
    assert_eq!(saved.text("xl/theme/theme1.xml"), theme);
    let styles = saved.text(STYLES);
    assert!(styles.contains(good) && styles.contains(own), "{styles}");
    let doc = roxmltree::Document::parse(styles).unwrap();
    let item = |list: &str, index: usize| {
        let list = doc.descendants().find(|n| n.has_tag_name((MAIN, list)));
        let mut items = list.unwrap().children().filter(|n| n.is_element());
        items.nth(index).unwrap()
    };
    let sheet = roxmltree::Document::parse(saved.text(ARABIC)).unwrap();
    for place in ["A2", "D8"] {
        let cell = sheet
            .descendants()
            .find(|n| n.attribute("r") == Some(place));
        let number = |node: roxmltree::Node<'_, '_>, name: &str| {
            node.attribute(name).unwrap().parse::<usize>().unwrap()
        };
        let format = item("cellXfs", number(cell.unwrap(), "s"));
        assert_eq!(format.attribute("xfId"), Some("1"), "{place}");
        let font = &styles[item("fonts", number(format, "fontId")).range()];
        for part in [
            "<b/>",
            r#"<color theme="4" tint="-0.249977111117893"/>"#,
            r#"<scheme val="minor"/>"#,
        ] {
            assert!(font.contains(part), "{place}: {part} in {font}");
        }
        let fill = &styles[item("fills", number(format, "fillId")).range()];
        assert!(
            fill.contains(r#"theme="5" tint="0.39997558519241921""#),
            "{place}: {fill}"
        );
        let border = &styles[item("borders", number(format, "borderId")).range()];
        assert!(
            border.contains(r#"<color theme="6"/>"#),
            "{place}: {border}"
        );
    }
}

/// #102: small charts stay with a filter and without one, also when the filter changes.
#[test]
fn small_charts_stay_beside_a_filter() {
    let charts = format!(
        r#"<extLst><ext uri="{{05C60535-1F16-4fd2-B633-F4F36F0B64E0}}" xmlns:x14="{X14}"><x14:sparklineGroups xmlns:xm="{XM}"><x14:sparklineGroup displayEmptyCellsAs="gap" rightToLeft="1"><x14:colorSeries rgb="FF376092"/><x14:sparklines><x14:sparkline><xm:f>'{ARABIC_NAME}'!A2:B2</xm:f><xm:sqref>D2</xm:sqref></x14:sparkline></x14:sparklines></x14:sparklineGroup></x14:sparklineGroups></ext></extLst>"#
    );
    let range = MergedRange::clamped(0, 0, 9, 1);
    let two = || BTreeSet::from(["2".to_owned(), "3".to_owned()]);
    for (name, filter) in [
        ("no-filter", ""),
        ("filter", r#"<autoFilter ref="A1:B10"/>"#),
    ] {
        let package = Package::new().after(ARABIC, "</sheetData>", &format!("{filter}{charts}"));
        let session = open(&package);
        assert_eq!(losses(&session), [], "{name}");
        let saved = save(&format!("charts-{name}"), &package, &session);
        assert_eq!(differences(&package, &saved), [""; 0], "{name}");

        let mut session = open(&package);
        session.filter_values(1, range, 0, two()).unwrap();
        assert_eq!(losses(&session), [], "{name}");
        let saved = save(&format!("charts-{name}-set"), &package, &session);
        let sheet = saved.text(ARABIC);
        assert!(sheet.contains("<autoFilter "), "{name}: {sheet}");
        assert!(sheet.contains(&charts), "{name}: {sheet}");

        session.clear_filter(1).unwrap();
        session.insert_rows(1, 0, 1).unwrap();
        session.insert_cols(1, 0, 1).unwrap();
        assert_eq!(losses(&session), [], "{name}");
        let saved = save(&format!("charts-{name}-moved"), &package, &session);
        let sheet = saved.text(ARABIC).replace("&apos;", "'");
        for part in [
            r#"rightToLeft="1"><x14:colorSeries"#.to_owned(),
            format!("<xm:f>'{ARABIC_NAME}'!B3:C3</xm:f>"),
            "<xm:sqref>E3</xm:sqref>".to_owned(),
        ] {
            assert!(sheet.contains(&part), "{name}: {part} in {sheet}");
        }
    }
}

#[test]
fn phonetic_uses_the_guide_of_the_referenced_string() {
    let package = with_strings().replace(ARABIC,r#"<c r="A1" t="s"><v>0</v></c>"#,r#"<c r="A1" t="inlineStr"><is><t>東京</t><rPh sb="0" eb="2"><t>トウキョウ</t></rPh></is></c>"#);
    let mut session = open(&package);
    session.set_cell_input(1, 0, 5, "=PHONETIC(A1)").unwrap();
    session.set_cell_input(1, 1, 5, "=PHONETIC(A3)").unwrap();
    let reading = |s: &EditSession, row| {
        s.workbook().sheets[1].cells[&(row, 5)]
            .value
            .to_plain_string()
    };
    assert_eq!(reading(&session, 0), "トウキョウ");
    assert_eq!(reading(&session, 1), "とうきょう");
    session.set_cell_input(1, 2, 0, "大阪").unwrap();
    assert_eq!(reading(&session, 1), "大阪");
}

#[test]
fn page_settings_and_breaks_follow_edits_and_reopen() {
    let props = r#"<sheetPr><pageSetUpPr autoPageBreaks="0" fitToPage="1"/></sheetPr>"#;
    let settings = concat!(
        r#"<printOptions horizontalCentered="1" verticalCentered="1" headings="1" gridLines="1"/>"#,
        r#"<pageMargins left="0.5" right="1" top="0.75" bottom="1.25" header="0.25" footer="0.5"/>"#,
        r#"<pageSetup paperSize="9" orientation="landscape" scale="85" fitToWidth="2" fitToHeight="0" pageOrder="overThenDown" useFirstPageNumber="1" firstPageNumber="7"/>"#,
        r#"<headerFooter differentFirst="1" differentOddEven="1" scaleWithDoc="0" alignWithMargins="0">"#,
        r#"<oddHeader>&amp;Rتقرير &amp;P</oddHeader><oddFooter>&amp;C&amp;N</oddFooter>"#,
        r#"<evenHeader>&amp;L&amp;A</evenHeader><evenFooter>&amp;Rزوجي</evenFooter>"#,
        r#"<firstHeader>&amp;Cالأول &amp;&amp; &amp;D</firstHeader><firstFooter>&amp;F</firstFooter></headerFooter>"#
    );
    let breaks = concat!(
        r#"<rowBreaks count="2" manualBreakCount="1"><brk id="4" max="5" man="1"/><brk id="8" max="16383" man="0"/></rowBreaks>"#,
        r#"<colBreaks count="2" manualBreakCount="2"><brk id="1" max="1048575" man="1"/><brk id="16383" max="1048575" man="1"/></colBreaks>"#
    );
    let package = Package::new().before(ARABIC,"<sheetViews>",props)
        .after(ARABIC,"</sheetData>", &format!("{settings}{breaks}"))
        .after(BOOK,"</sheets>",&format!(r#"<definedNames><definedName name="_xlnm.Print_Area" localSheetId="1">'{ARABIC_NAME}'!$A$1:$B$10</definedName><definedName name="_xlnm.Print_Titles" localSheetId="1">'{ARABIC_NAME}'!$1:$2</definedName></definedNames>"#));
    let mut session = open(&package);
    assert!(losses(&session).is_empty());
    session.insert_rows(1, 4, 2).unwrap();
    session.insert_cols(1, 1, 2).unwrap();
    session.delete_rows(1, 10, 1).unwrap();
    session.delete_cols(1, 0, 1).unwrap();
    let saved = save("page-settings", &package, &session);
    let xml = saved.text(ARABIC);
    assert!(xml.contains(props) && xml.contains(settings));
    let doc = roxmltree::Document::parse(xml).unwrap();
    for name in ["rowBreaks", "colBreaks"] {
        let node = doc
            .descendants()
            .find(|n| n.tag_name().name() == name)
            .unwrap();
        assert_eq!(node.attribute("count"), Some("1"));
        assert_eq!(node.attribute("manualBreakCount"), Some("1"));
        if name == "rowBreaks" {
            assert_eq!(
                node.first_element_child().unwrap().attribute("max"),
                Some("6")
            );
        }
    }
    let reopened = open(&saved);
    for book in [session.workbook(), reopened.workbook()] {
        let sheet = &book.sheets[1];
        let setup = sheet.page_setup();
        assert_eq!(setup.row_breaks, [6]);
        assert_eq!(setup.col_breaks, [2]);
        assert_eq!(sheet.page_text_layout(), [false, false]);
        assert_eq!(setup.fit, Some((2, 0)));
        assert_eq!(setup.scale, Some(85));
        assert_eq!(setup.margins, Some([54., 72., 90., 36.]));
        assert_eq!(sheet.page_text_offsets(), [18., 36.]);
        assert!(
            setup.centered
                && setup.centered_down
                && setup.gridlines
                && setup.headings
                && setup.across_first
        );
        assert_eq!(sheet.page_text(1), ["&Cالأول && &D", "&F"]);
        assert_eq!(sheet.page_text(2), ["&L&A", "&Rزوجي"]);
        assert_eq!(sheet.page_text(3), ["&Rتقرير &P", "&C&N"]);
        assert_eq!(sheet.print_titles(), (Some((0, 1)), None));
        assert_eq!(sheet.print_areas(), [MergedRange::clamped(0, 0, 10, 2)]);
    }
}

const PEOPLE: &str = "xl/persons/person.xml";
const THREAD: &str = "xl/threadedComments/threadedComment1.xml";
const NOTES: &str = "xl/comments1.xml";
const VML: &str = "xl/drawings/vmlDrawing1.vml";

fn discussion() -> Package {
    Package::new()
        .part(PEOPLE, "application/vnd.ms-excel.person+xml", r#"<personList xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments"><person displayName="Lee" id="{11111111-1111-1111-1111-111111111111}" userId="lee" providerId="local"/><person displayName="نور" id="{22222222-2222-2222-2222-222222222222}" userId="noor" providerId="local"/></personList>"#)
        .link(BOOK, "rId10", "http://schemas.microsoft.com/office/2017/10/relationships/person", "persons/person.xml")
        .part(THREAD, "application/vnd.ms-excel.threadedcomments+xml", r#"<ThreadedComments xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments"><threadedComment ref="B1" dT="2025-01-01T00:00:00Z" personId="{11111111-1111-1111-1111-111111111111}" id="{33333333-3333-3333-3333-333333333333}" done="1"><text>One &amp; two</text></threadedComment><threadedComment ref="B1" dT="2025-01-02T00:00:00Z" personId="{22222222-2222-2222-2222-222222222222}" id="{44444444-4444-4444-4444-444444444444}" parentId="{33333333-3333-3333-3333-333333333333}"><text>رد</text></threadedComment></ThreadedComments>"#)
        .link(ARABIC, "rId7", "http://schemas.microsoft.com/office/2017/10/relationships/threadedComment", "../threadedComments/threadedComment1.xml")
}

#[test]
fn threads_without_legacy_notes_follow_columns() {
    let only_threads = discussion();
    let mut standalone = open(&only_threads);
    assert!(standalone.workbook().sheets[1].has_comments);
    standalone.delete_cols(1, 0, 1).unwrap();
    let shifted = save("discussion-only", &only_threads, &standalone);
    assert_eq!(
        shifted.text(THREAD),
        only_threads.text(THREAD).replace("B1", "A1")
    );
}

fn discussion_with_notes() -> Package {
    discussion()
        .before(ARABIC, "</worksheet>", r#"<legacyDrawing r:id="rId9"/>"#)
        .part(VML, "application/vnd.openxmlformats-officedocument.vmlDrawing", r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:shape id="_x0000_s1025"><v:textbox><div>المبيعات!A1</div></v:textbox><x:ClientData ObjectType="Note"><x:Anchor>1, 5, 0, 4, 3, 6, 3, 7</x:Anchor><x:Row>0</x:Row><x:Column>0</x:Column></x:ClientData></v:shape></xml>"#)
        .link(ARABIC, "rId9", "vmlDrawing", "../drawings/vmlDrawing1.vml")
        .part(NOTES, "comments", format!(r#"<comments xmlns="{MAIN}"><authors><author>Sam</author></authors><commentList><comment ref="A1" authorId="0"><text><r><t>مرحبا</t></r><r><t> بالعالم</t></r></text></comment><comment ref="B1" authorId="0"><text><t>Compatibility fallback</t></text></comment></commentList></comments>"#))
        .link(ARABIC, "rId8", "comments", "../comments1.xml")
}

#[test]
fn spelling_in_notes_and_replies_survives_save() {
    use jadawel_core::edit::TextPlace;
    let package = discussion_with_notes();
    let mut s = open(&package);
    let edits: std::collections::BTreeMap<_, _> = s
        .spelling_text(1)
        .into_iter()
        .filter(|(p, t)| {
            matches!(p, TextPlace::Comment(..)) && (t.starts_with("مرحبا") || t.starts_with("One"))
        })
        .map(|(p, t)| (p, std::iter::once(0..t.find(' ').unwrap()).collect()))
        .collect();
    assert_eq!(edits.len(), 2);
    s.correct_spelling(1, edits, "A&B").unwrap();
    assert!(s.undo());
    assert!(s
        .workbook()
        .cell_comment(1, 0, 1)
        .unwrap()
        .contains("One & two"));
    assert!(s.redo());
    let saved = save("spelling", &package, &s);
    let again = open(&saved);
    assert!(again
        .workbook()
        .cell_comment(1, 0, 0)
        .unwrap()
        .contains("A&B بالعالم"));
    let thread = again.workbook().cell_comment(1, 0, 1).unwrap();
    assert!(thread.contains("A&B & two") && thread.contains("رد"));
    assert_eq!(saved.text(PEOPLE), package.text(PEOPLE));
}

#[test]
fn notes_and_replies_follow_the_same_cells_as_their_vml_boxes() {
    let package = discussion_with_notes();
    let mut edited = open(&package);
    edited.set_cell_input(1, 0, 1, "123").unwrap();
    let preserved = save("discussions-edited", &package, &edited);
    for path in [PEOPLE, THREAD, NOTES, VML] {
        assert_eq!(preserved.text(path), package.text(path));
    }
    let mut s = open(&package);
    let note = s.workbook().cell_comment(1, 0, 0).unwrap();
    assert!(note.contains("Sam") && note.contains("مرحبا بالعالم"));
    let thread = s.workbook().cell_comment(1, 0, 1).unwrap();
    for text in ["Lee", "One & two", "نور", "رد", "2025-01-02"] {
        assert!(thread.contains(text));
    }
    assert!(!thread.contains("fallback"));
    assert!(note.starts_with('\u{200f}'));
    s.sort_rows(1, 0, 9, 0, true).unwrap();
    assert!(s.undo());
    assert_eq!(s.workbook().cell_comment(1, 0, 1), Some(thread.clone()));
    assert!(s.redo());
    s.insert_rows(1, 0, 2).unwrap();
    s.insert_cols(1, 0, 2).unwrap();
    s.delete_rows(1, 0, 1).unwrap();
    s.delete_cols(1, 0, 1).unwrap();
    s.rename_sheet(1, "تقرير").unwrap();
    s.move_sheet(1, 0).unwrap();
    assert_eq!(s.workbook().cell_comment(0, 10, 1), Some(note.clone()));
    assert_eq!(s.workbook().cell_comment(0, 10, 2), Some(thread.clone()));
    assert!(losses(&s).is_empty());
    let saved = save("discussions", &package, &s);
    assert_eq!(saved.text(PEOPLE), package.text(PEOPLE));
    assert_eq!(
        saved.text(THREAD),
        package.text(THREAD).replace("B1", "C11")
    );
    assert_eq!(
        saved.text(NOTES),
        package
            .text(NOTES)
            .replace("B1", "C11")
            .replace("A1", "B11")
    );
    assert!(saved.text(VML).contains("المبيعات!A1"));
    assert!(saved.text(VML).contains("2, 5, 10, 4, 4, 6, 13, 7"));
    let mut again = open(&saved);
    assert_eq!(again.workbook().cell_comment(0, 10, 1), Some(note));
    assert_eq!(again.workbook().cell_comment(0, 10, 2), Some(thread));
    again.delete_rows(0, 10, 1).unwrap();
    let gone = save("discussions-deleted", &saved, &again);
    assert!(!gone.text(THREAD).contains("parentId"));
    assert!(!gone.text(NOTES).contains("<comment "));
    assert!(!gone.text(VML).contains("<v:shape"));
}

#[test]
fn editing_one_view_flag_keeps_the_original_split_and_other_flags() {
    let pane = r#"<pane xSplit="1200.50" ySplit="600" topLeftCell="E9" activePane="bottomRight" state="split"/>"#;
    let package=Package::new().replace(ARABIC,
        r#"<sheetView rightToLeft="1" workbookViewId="0"/>"#,
        &format!(r#"<sheetView rightToLeft="1" workbookViewId="0" showZeros="true" showGridLines="1" zoomScale="125" view="pageLayout">{pane}</sheetView>"#));
    let mut session = open(&package);
    session
        .change_view(1, jadawel_core::ViewChange::Headings)
        .unwrap();
    let saved = save("split-view", &package, &session);
    let xml = saved.text(ARABIC);
    for fragment in [
        pane,
        r#"showZeros="true""#,
        r#"showGridLines="1""#,
        r#"zoomScale="125""#,
        r#"view="pageLayout""#,
        r#"showRowColHeaders="0""#,
    ] {
        assert!(xml.contains(fragment), "{xml}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn protect_an_open_book_then_remove_both_passwords() {
    use jadawel_core::edit::SheetPermission as P;
    let sheet_entry = format!("ورقة {}", getrandom::u64().unwrap());
    let book_entry = format!("Book {}", getrandom::u64().unwrap());
    let before = Package::new();
    let mut edit = open(&before);
    let allowed = [
        P::SelectUnlockedCells,
        P::FormatRows,
        P::InsertHyperlinks,
        P::AutoFilter,
        P::Scenarios,
    ];
    edit.set_cell_input(0, 0, 0, "=2+3").unwrap();
    edit.set_range_style(
        0,
        0,
        0,
        0,
        0,
        &StylePatch {
            hidden_formula: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    edit.set_range_style(
        0,
        0,
        1,
        2,
        1,
        &StylePatch {
            unlocked: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    edit.protect_sheet(0, &allowed, &sheet_entry).unwrap();
    edit.protect_structure(&book_entry).unwrap();
    assert!(!edit.can_undo());
    let after = save("new-protection", &before, &edit);
    let xml = after.text(SALES);
    for attr in [
        r#"sheet="1""#,
        r#"selectLockedCells="1""#,
        r#"selectUnlockedCells="0""#,
        r#"autoFilter="0""#,
        r#"insertHyperlinks="0""#,
        r#"algorithmName="SHA-512""#,
        r#"spinCount="100000""#,
    ] {
        assert!(xml.contains(attr), "{attr}");
    }
    assert!(!xml.contains(sheet_entry.as_str()));
    assert!(!after.text(BOOK).contains(book_entry.as_str()));
    assert!(after
        .text(BOOK)
        .contains(r#"workbookAlgorithmName="SHA-512""#));
    assert!(after.text(BOOK).contains(r#"lockStructure="1""#));
    let mut edit = open(&after);
    let wb = edit.workbook();
    let sheet = &wb.sheets[0];
    for action in P::ALL {
        assert_eq!(
            sheet.allows(action),
            allowed.contains(&action),
            "{action:?}"
        );
    }
    assert!(sheet.hides_formula(wb, sheet.get_cell(0, 0).unwrap()));
    assert!(!edit.can_select(0, 0, 0));
    assert!(edit.can_select(0, 2, 1));
    assert!(edit.set_cell_input(0, 0, 0, "9").is_err());
    edit.set_cell_input(0, 2, 1, "9").unwrap();
    let rev = edit.revision();
    assert!(edit.unprotect_sheet(0, &book_entry).is_err());
    assert!(edit
        .unprotect_structure(&book_entry.to_lowercase())
        .is_err());
    assert_eq!(edit.revision(), rev);
    assert!(edit.rename_sheet(0, "Other").is_err());
    assert!(edit.move_sheet(0, 1).is_err());
    assert!(edit.hide_sheet(0).is_err());
    assert!(edit.add_sheet("Other", false).is_err());
    assert!(edit.delete_sheet(0).is_err());
    assert!(edit.duplicate_sheet(0).is_err());
    edit.unprotect_sheet(0, &sheet_entry).unwrap();
    edit.unprotect_structure(&book_entry).unwrap();
    let removed = save("removed-protection", &after, &edit);
    assert!(!removed.text(BOOK).contains("workbookProtection"));
    assert!(!removed.text(SALES).contains("sheetProtection"));
    let mut edit = open(&removed);
    edit.rename_sheet(0, "Other").unwrap();
    edit.set_cell_input(0, 0, 0, "9").unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permissions_are_independent_of_editing_cell_locks() {
    let blank = String::new();
    use jadawel_core::edit::SheetPermission as P;
    let mut e = EditSession::new_blank(false);
    let bold = StylePatch {
        bold: Some(true),
        ..Default::default()
    };
    let unlock = StylePatch {
        unlocked: Some(true),
        ..Default::default()
    };
    e.set_range_style(0, 0, 0, 1, 0, &unlock).unwrap();
    e.set_cell_input(0, 0, 0, "2").unwrap();
    e.set_cell_input(0, 1, 0, "1").unwrap();
    e.protect_sheet(0, &[P::FormatRows, P::InsertColumns], &blank)
        .unwrap();
    assert!(e.is_dirty());
    assert!(e.set_range_style(0, 0, 0, 0, 0, &bold).is_err());
    assert!(e.set_col_width(0, 0, 80.).is_err());
    assert!(e.insert_rows(0, 0, 1).is_err());
    assert!(e.delete_rows(0, 0, 1).is_err());
    assert!(e.delete_cols(0, 0, 1).is_err());
    assert!(e.clear_filter(0).is_err());
    assert!(e.sort_rows(0, 0, 1, 0, false).is_err());
    e.set_row_height(0, 0, 25.).unwrap();
    e.insert_cols(0, 2, 1).unwrap();
    e.unprotect_sheet(0, &blank).unwrap();
    e.protect_sheet(
        0,
        &[P::FormatCells, P::FormatColumns, P::Sort, P::DeleteRows],
        &blank,
    )
    .unwrap();
    e.set_range_style(0, 0, 0, 0, 0, &bold).unwrap();
    assert!(e.set_range_style(0, 0, 1, 0, 1, &unlock).is_err());
    assert!(e.delete_rows(0, 0, 1).is_err());
    e.set_col_width(0, 0, 90.).unwrap();
    e.sort_rows(0, 0, 1, 0, false).unwrap();
    e.protect_structure(&blank).unwrap();
    let mut e = open_bytes(&write_xlsx(e.workbook()).unwrap());
    assert!(e.structure_protected());
    e.unprotect_structure(&blank).unwrap();
    e.unprotect_sheet(0, &blank).unwrap();
}

#[test]
fn legacy_structure_only_change_survives_preserving_save() {
    // For one ASCII character, Excel rotates once and mixes in length 1.
    let digit = (std::process::id() % 10) as u8 + b'0';
    let entry = char::from(digit).to_string();
    let verifier = (u16::from(digit) << 1) ^ 1 ^ 0xce4b;
    let protection = format!(
        r#"<workbookProtection lockStructure="1" workbookPassword="{verifier:04X}" lockRevision="1" revisionsPassword="1234"/>"#
    );
    let before = Package::new().before(BOOK, "<sheets>", &protection);
    let mut edit = open(&before);
    let blank = String::new();
    assert!(edit.unprotect_structure(&blank).is_err());
    edit.unprotect_structure(&entry).unwrap();
    let out = Package::read(&write_xlsx(edit.workbook()).unwrap());
    assert!(out.text(BOOK).contains(r#"revisionsPassword="1234""#));
    assert!(!out.text(BOOK).contains("workbookPassword"));
    assert!(!open(&out).structure_protected());
}

#[test]
fn names_keep_attributes_on_rename_and_comment_only_edits() {
    let original=Package::new().after(BOOK,"</sheets>",r#"<definedNames><definedName name="Private" hidden="1" comment="keep">2</definedName><definedName name="PublicRate" localSheetId="1" description="rate" comment="old">3</definedName></definedNames>"#);
    let mut s = open(&original);
    assert_eq!(s.workbook().managed_names().len(), 1);
    let mut fresh = s.workbook().clone();
    fresh.forget_source();
    let rebuilt = Package::read(&write_xlsx(&fresh).unwrap());
    let xml = roxmltree::Document::parse(rebuilt.text(BOOK)).unwrap();
    let private = xml
        .descendants()
        .find(|node| node.attribute("name") == Some("Private"))
        .unwrap();
    assert_eq!(private.attribute("hidden"), Some("1"));
    assert_eq!(private.attribute("comment"), Some("keep"));
    s.set_name(Some(1), Some("PublicRate"), "PublicRate", "3", "A & B")
        .unwrap();
    let first = save("name-comment", &original, &s);
    let mut again = open(&first);
    assert_eq!(again.workbook().managed_names()[0].comment, "A & B");
    again
        .set_name(Some(1), Some("PublicRate"), "سعر", "4", "صافي")
        .unwrap();
    let saved = save("name-rename", &first, &again);
    let doc = roxmltree::Document::parse(saved.text(BOOK)).unwrap();
    let named = |key: &str| {
        doc.descendants()
            .find(|n| n.attribute("name") == Some(key))
            .unwrap()
    };
    assert_eq!(named("Private").attribute("hidden"), Some("1"));
    assert_eq!(named("Private").attribute("comment"), Some("keep"));
    assert_eq!(named("سعر").attribute("hidden"), None);
    assert_eq!(named("سعر").attribute("description"), Some("rate"));
    assert_eq!(named("سعر").attribute("comment"), Some("صافي"));
}

#[test]
fn custom_sort_maps_cell_rules_and_links() {
    use jadawel_core::edit::{SortLevel, SortOn};
    let package=Package::new().after(ARABIC,"</sheetData>",r#"<conditionalFormatting sqref="B3"><cfRule type="cellIs" priority="1" operator="greaterThan"><formula>1</formula></cfRule></conditionalFormatting><dataValidations count="1"><dataValidation type="whole" sqref="B3"><formula1>5</formula1></dataValidation></dataValidations><hyperlinks><hyperlink ref="B3" location="Sales!A1"/></hyperlinks>"#);
    let mut s = open(&package);
    s.set_cell_input(1, 2, 0, "2").unwrap();
    s.set_cell_input(1, 3, 0, "1").unwrap();
    s.custom_sort(
        1,
        jadawel_core::model::MergedRange::clamped(2, 0, 3, 1),
        Default::default(),
        &[SortLevel {
            key: 0,
            descending: false,
            on: SortOn::Values,
        }],
    )
    .unwrap();
    // Rebuilt hyperlinks may declare the worksheet namespace before ref.
    let check = |saved: Package, address: &str| {
        let sheet = roxmltree::Document::parse(saved.text(ARABIC)).unwrap();
        for (name, attribute) in [
            ("conditionalFormatting", "sqref"),
            ("dataValidation", "sqref"),
            ("hyperlink", "ref"),
        ] {
            let mut nodes = sheet.descendants().filter(|node| node.has_tag_name(name));
            let node = nodes.next().unwrap();
            assert_eq!(node.attribute(attribute), Some(address), "{name}");
            assert!(nodes.next().is_none(), "duplicate {name}");
            if name == "hyperlink" {
                assert_eq!(node.attribute("location"), Some("Sales!A1"));
            }
        }
    };
    check(save("custom-sort", &package, &s), "B4");
    assert!(s.undo());
    check(save("custom-undo", &package, &s), "B3");
    assert!(s.redo());
    check(save("custom-redo", &package, &s), "B4");
}

#[test]
fn cell_note_edits_keep_people_and_replies() {
    let source = discussion_with_notes();
    let mut session = open(&source);
    session.set_comment(1, 0, 0, Some("جديد")).unwrap();
    session.set_comment(1, 0, 1, Some("Revised")).unwrap();
    let bytes = jadawel_core::write_xlsx(session.workbook()).unwrap();
    let again = open_bytes(&bytes);
    assert_eq!(
        again.workbook().comment_body(1, 0, 0).as_deref(),
        Some("جديد")
    );
    let note = again.workbook().cell_comment(1, 0, 0).unwrap();
    assert!(note.contains("Sam"));
    let thread = again.workbook().cell_comment(1, 0, 1).unwrap();
    assert!(thread.contains("Lee") && thread.contains("Revised") && thread.contains("رد"));
    let saved = Package::read(&bytes);
    assert_eq!(saved.text(PEOPLE), source.text(PEOPLE));
    assert_eq!(saved.text(VML), source.text(VML));
}

#[test]
fn only_new_legacy_notes_add_shapes_beside_a_thread() {
    let source = discussion_with_notes();
    let mut session = open(&source);
    session.set_comment(1, 0, 1, Some("Revised")).unwrap();
    session.set_comment(1, 0, 2, Some("New note")).unwrap();
    let bytes = jadawel_core::write_xlsx(session.workbook()).unwrap();
    let saved = Package::read(&bytes);
    let drawing = saved.text(VML);
    assert_eq!(drawing.matches("<v:shape ").count(), 2);
    assert!(!drawing.contains("<x:Column>1</x:Column>"));
    assert!(drawing.contains("<x:Column>2</x:Column>"));
    assert_eq!(
        open_bytes(&bytes)
            .workbook()
            .comment_body(1, 0, 2)
            .as_deref(),
        Some("New note")
    );
}

#[test]
fn partial_shift_and_clear_notes_survive_excel_save() {
    let package = everything();
    let mut s = open(&package);
    s.shift_cells(1, first_cell(), true, false).unwrap();
    let moved = save("shift-one-cell", &package, &s);
    let sheet = moved.text(ARABIC);
    assert!(sheet.contains(r#"<conditionalFormatting sqref="A2:A11">"#));
    assert!(sheet.contains(r#"<conditionalFormatting sqref="B1:B10">"#));
    assert!(sheet.contains(r#"<dataValidation type="list" allowBlank="1" sqref="A2">"#));
    assert!(moved
        .text("xl/comments1.xml")
        .contains(r#"<comment ref="A2""#));
    let a2 = MergedRange::clamped(1, 0, 1, 0);
    s.clear_selected(1, &[a2], jadawel_core::edit::ClearKind::Comments)
        .unwrap();
    let after = save("clear-one-note", &package, &s);
    assert!(!after.text("xl/comments1.xml").contains("<comment "));
    assert!(after.text(ARABIC).contains(r#"<cellWatch r="A2""#));
    assert!(s.undo());
    assert!(s.workbook().cell_comment(1, 1, 0).is_some());
    assert!(s.redo());
    assert!(s.workbook().cell_comment(1, 1, 0).is_none());
}

#[test]
fn clear_comments_hides_edited_and_imported_notes_until_undo() {
    use jadawel_core::edit::ClearKind;
    let mut s = open(&discussion_with_notes());
    s.set_comment(1, 0, 0, Some("Edited")).unwrap();
    s.set_comment(1, 0, 2, Some("Keep")).unwrap();
    let selected = MergedRange::clamped(0, 0, 0, 1);
    s.clear_selected(1, &[selected], ClearKind::Comments)
        .unwrap();
    for col in 0..=1 {
        assert!(s.workbook().comment_body(1, 0, col).is_none());
        assert!(s.workbook().cell_comment(1, 0, col).is_none());
    }
    assert!(s.undo());
    assert_eq!(
        s.workbook().comment_body(1, 0, 0).as_deref(),
        Some("Edited")
    );
    assert!(s.workbook().cell_comment(1, 0, 1).unwrap().contains("رد"));
    assert!(s.redo());
    for (name, bytes) in [
        (
            "notes.xlsx",
            jadawel_core::write_xlsx(s.workbook()).unwrap(),
        ),
        ("notes.ods", jadawel_core::write_ods(s.workbook()).unwrap()),
    ] {
        let again = EditSession::open(&bytes, Some(name), &Default::default()).unwrap();
        assert!(again.workbook().cell_comment(1, 0, 0).is_none());
        assert!(again.workbook().cell_comment(1, 0, 1).is_none());
        assert_eq!(
            again.workbook().comment_body(1, 0, 2).as_deref(),
            Some("Keep")
        );
    }
    s.set_comment(1, 0, 0, Some("Replacement")).unwrap();
    let again = open_bytes(&jadawel_core::write_xlsx(s.workbook()).unwrap());
    assert_eq!(
        again.workbook().comment_body(1, 0, 0).as_deref(),
        Some("Replacement")
    );
}
