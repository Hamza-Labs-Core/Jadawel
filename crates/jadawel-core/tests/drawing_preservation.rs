// SPDX-License-Identifier: MPL-2.0
//! Workbooks whose drawings hold more than plain charts, saved after edits.
use jadawel_core::{
    model::{ChartKind, MergedRange},
    write_xlsx, EditSession, SecurityLimits,
};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};

const MIXED: &[u8] = include_bytes!("fixtures/mixed.xlsx");
const NS: &str = r#"xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart""#;
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PACKAGE_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CHART_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
const SHAPES_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawingml.chartshapes+xml";

type Parts = BTreeMap<String, Vec<u8>>;

fn unpack(bytes: &[u8]) -> Parts {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut parts = Parts::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).unwrap();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).unwrap();
        let name = entry.name().unwrap().into_owned();
        assert!(parts.insert(name, data).is_none());
    }
    parts
}

fn rels(list: &[(&str, &str, &str)]) -> String {
    let mut xml = format!(r#"<Relationships xmlns="{PACKAGE_REL}">"#);
    for (id, kind, target) in list {
        xml += &format!(r#"<Relationship Id="{id}" Type="{REL}/{kind}" Target="{target}"/>"#);
    }
    xml + "</Relationships>"
}

/// A workbook with sheets `Sheet1`, `Sheet2`… of ten rows of numbers.
struct Book {
    parts: Parts,
    types: String,
    sheets: usize,
}

impl Book {
    fn new() -> Self {
        Self {
            parts: Parts::new(),
            types: String::new(),
            sheets: 0,
        }
    }
    fn part(mut self, path: &str, ty: &str, data: impl Into<Vec<u8>>) -> Self {
        self.types += &format!(r#"<Override PartName="/{path}" ContentType="{ty}"/>"#);
        self.file(path, data)
    }
    fn file(mut self, path: &str, data: impl Into<Vec<u8>>) -> Self {
        self.parts.insert(path.into(), data.into());
        self
    }
    fn extension(mut self, extension: &str, ty: &str) -> Self {
        self.types = format!(
            r#"<Default Extension="{extension}" ContentType="{ty}"/>{}"#,
            self.types
        );
        self
    }
    fn sheet(mut self, drawing: Option<&str>) -> Self {
        self.sheets += 1;
        let n = self.sheets;
        let rows: String = (1..=10)
            .map(|r| {
                format!(
                    r#"<row r="{r}"><c r="A{r}"><v>{r}</v></c><c r="B{r}"><v>{r}0</v></c></row>"#
                )
            })
            .collect();
        let link = drawing.map_or("", |_| r#"<drawing r:id="rId1"/>"#);
        if let Some(name) = drawing {
            let target = format!("../drawings/{name}");
            self = self.file(
                &format!("xl/worksheets/_rels/sheet{n}.xml.rels"),
                rels(&[("rId1", "drawing", &target)]),
            );
        }
        self.part(
            &format!("xl/worksheets/sheet{n}.xml"),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml",
            format!(
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="{REL}"><sheetData>{rows}</sheetData>{link}</worksheet>"#
            ),
        )
    }
    fn drawing(self, name: &str, anchors: &str, targets: &[(&str, &str, &str)]) -> Self {
        let book = self.part(
            &format!("xl/drawings/{name}"),
            "application/vnd.openxmlformats-officedocument.drawing+xml",
            format!("<xdr:wsDr {NS}>{anchors}</xdr:wsDr>"),
        );
        if targets.is_empty() {
            return book;
        }
        book.file(&format!("xl/drawings/_rels/{name}.rels"), rels(targets))
    }
    /// `chart1.xml`, plotting `Sheet1`, with `after` placed at the end.
    fn chart(self, formula_sheet: &str, after: &str) -> Self {
        let xml = String::from_utf8(unpack(MIXED)["xl/charts/chart1.xml"].clone())
            .unwrap()
            .replace("Data!", &format!("{formula_sheet}!"))
            .replace("</c:chartSpace>", &format!("{after}</c:chartSpace>"));
        self.part("xl/charts/chart1.xml", CHART_TYPE, xml)
    }
    fn text_box_in_chart(self) -> Self {
        self.chart("Sheet1", r#"<c:userShapes r:id="rId1"/>"#)
            .file(
                "xl/charts/_rels/chart1.xml.rels",
                rels(&[("rId1", "chartUserShapes", "../drawings/drawing2.xml")]),
            )
            .part(
                "xl/drawings/drawing2.xml",
                SHAPES_TYPE,
                r#"<c:userShapes xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><cdr:relSizeAnchor xmlns:cdr="http://schemas.openxmlformats.org/drawingml/2006/chartDrawing"><cdr:from><cdr:x>0.1</cdr:x><cdr:y>0.1</cdr:y></cdr:from><cdr:to><cdr:x>0.4</cdr:x><cdr:y>0.3</cdr:y></cdr:to><cdr:sp macro="" textlink="Sheet1!$B$2"><cdr:nvSpPr><cdr:cNvPr id="2" name="Note"/><cdr:cNvSpPr txBox="1"/></cdr:nvSpPr><cdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></cdr:spPr><cdr:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Note</a:t></a:r></a:p></cdr:txBody></cdr:sp></cdr:relSizeAnchor></c:userShapes>"#,
            )
    }
    fn build(self, sample: &str) -> Vec<u8> {
        let sheets: String = (1..=self.sheets)
            .map(|n| format!(r#"<sheet name="Sheet{n}" sheetId="{n}" r:id="rId{n}"/>"#))
            .collect();
        let targets: Vec<_> = (1..=self.sheets)
            .map(|n| (format!("rId{n}"), format!("worksheets/sheet{n}.xml")))
            .collect();
        let targets: Vec<_> = targets
            .iter()
            .map(|(id, path)| (id.as_str(), "worksheet", path.as_str()))
            .collect();
        let book = self
            .part(
                "xl/workbook.xml",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
                format!(
                    r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="{REL}"><sheets>{sheets}</sheets></workbook>"#
                ),
            )
            .file("xl/_rels/workbook.xml.rels", rels(&targets))
            .file(
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            );
        let types = format!(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{}</Types>"#,
            book.types
        );
        let bytes = pack(&book.file("[Content_Types].xml", types).parts);
        write_sample(&format!("{sample}-source"), &bytes);
        bytes
    }
}

fn pack(parts: &Parts) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in parts {
        // Stored: random pictures do not shrink, and it keeps the tests quick.
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file(name.as_str(), options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Files to open in Excel, written only when a folder is given.
fn write_sample(name: &str, bytes: &[u8]) {
    if let Some(dir) = std::env::var_os("JADAWEL_CHART_SAMPLES") {
        std::fs::write(
            std::path::Path::new(&dir).join(format!("{name}.xlsx")),
            bytes,
        )
        .unwrap();
    }
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("book.xlsx"), &SecurityLimits::default()).unwrap()
}

/// Save, and check what Excel insists on: one entry per part name whatever its
/// case, a content type for each, and no relationship to a missing part.
fn save(session: &EditSession, sample: &str) -> Parts {
    let bytes = write_xlsx(session.workbook()).unwrap();
    write_sample(sample, &bytes);
    open(&bytes);
    let parts = unpack(&bytes);
    let names: std::collections::BTreeSet<_> =
        parts.keys().map(|n| n.to_ascii_lowercase()).collect();
    assert_eq!(names.len(), parts.len());
    let types = text(&parts, "[Content_Types].xml").to_lowercase();
    assert!(names.contains("[content_types].xml"));
    for name in &names {
        let extension = name.rsplit('.').next().unwrap();
        assert!(
            types.contains(&format!("\"/{name}\""))
                || types.contains(&format!("extension=\"{extension}\"")),
            "{name} has no content type"
        );
        assert!(types.matches(&format!("\"/{name}\"")).count() <= 1);
    }
    for name in parts.keys().filter(|n| n.ends_with(".rels")) {
        let xml = text(&parts, name);
        let doc = roxmltree::Document::parse(xml).unwrap();
        let base = name.split("_rels/").next().unwrap();
        for target in doc.descendants().filter_map(|n| n.attribute("Target")) {
            let path = jadawel_core::security::resolve_ooxml_target(base, target).unwrap();
            assert!(names.contains(&path.to_ascii_lowercase()), "{name}: {path}");
        }
    }
    parts
}

fn text<'a>(parts: &'a Parts, name: &str) -> &'a str {
    std::str::from_utf8(&parts[name]).unwrap()
}

/// The drawing part of a sheet, through its relationships.
fn drawing(parts: &Parts, sheet: usize) -> &str {
    let xml = text(parts, &format!("xl/worksheets/_rels/sheet{sheet}.xml.rels"));
    let name = xml.split("../drawings/").nth(1).unwrap();
    text(
        parts,
        &format!("xl/drawings/{}", name.split('"').next().unwrap()),
    )
}

fn frame(id: u32) -> String {
    format!(
        r#"<xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="{id}" name="Chart {id}"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="100000" cy="100000"/></xdr:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart r:id="rId1"/></a:graphicData></a:graphic></xdr:graphicFrame>"#
    )
}

fn shape(id: u32, link: &str) -> String {
    format!(
        r#"<xdr:sp macro="" textlink="{link}"><xdr:nvSpPr><xdr:cNvPr id="{id}" name="Shape {id}"/><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="100000" cy="100000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr><xdr:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>20</a:t></a:r></a:p></xdr:txBody></xdr:sp>"#
    )
}

fn picture(id: u32) -> String {
    format!(
        r#"<xdr:pic><xdr:nvPicPr><xdr:cNvPr id="{id}" name="Picture {id}"/><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="rId1"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic>"#
    )
}

/// Rows 5 to 10 and columns C to E, each edge 5 pixels into its cell.
fn anchored(edit_as: &str, object: &str) -> String {
    let edge = |tag, col, row| {
        format!("<xdr:{tag}><xdr:col>{col}</xdr:col><xdr:colOff>47625</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>47625</xdr:rowOff></xdr:{tag}>")
    };
    format!(
        r#"<xdr:twoCellAnchor{edit_as}>{}{}{object}<xdr:clientData/></xdr:twoCellAnchor>"#,
        edge("from", 2, 4),
        edge("to", 4, 9)
    )
}

/// `(row, offset)` of both edges of each anchor, or columns.
fn edges(xml: &str, axis: &str) -> Vec<[(i64, i64); 2]> {
    let doc = roxmltree::Document::parse(xml).unwrap();
    let read = |anchor: roxmltree::Node<'_, '_>, edge: &str, name: &str| -> i64 {
        let node = anchor.children().find(|n| n.has_tag_name(edge));
        let node = node.unwrap().children().find(|n| n.has_tag_name(name));
        node.unwrap().text().unwrap().parse().unwrap()
    };
    let offset = format!("{axis}Off");
    doc.root_element()
        .children()
        .filter(|n| n.has_tag_name("twoCellAnchor"))
        .map(|a| ["from", "to"].map(|e| (read(a, e, axis), read(a, e, &offset))))
        .collect()
}

#[test]
fn a_text_box_inside_a_chart_does_not_clash_with_a_later_sheet_drawing() {
    let source = Book::new()
        .sheet(Some("drawing1.xml"))
        .sheet(Some("drawing3.xml"))
        .drawing(
            "drawing1.xml",
            &anchored("", &frame(2)),
            &[("rId1", "chart", "../charts/chart1.xml")],
        )
        .drawing("drawing3.xml", &anchored("", &shape(2, "")), &[])
        .text_box_in_chart()
        .build("textbox-and-shape");
    let saved = save(&open(&source), "textbox-and-shape");
    assert_eq!(
        saved["xl/drawings/drawing2.xml"],
        unpack(&source)["xl/drawings/drawing2.xml"]
    );
    assert!(drawing(&saved, 1).contains("graphicFrame"));
    assert!(drawing(&saved, 2).contains("Shape 2"));
}

#[test]
fn a_text_box_inside_a_chart_does_not_clash_with_its_own_sheet_drawing() {
    let source = Book::new()
        .sheet(None)
        .sheet(Some("drawing1.xml"))
        .drawing(
            "drawing1.xml",
            &anchored("", &frame(2)),
            &[("rId1", "chart", "../charts/chart1.xml")],
        )
        .text_box_in_chart()
        .build("textbox-on-second");
    let mut session = open(&source);
    save(&session, "textbox-on-second");
    // Links inside the chart follow the cells too.
    session.insert_rows(0, 0, 1).unwrap();
    session.rename_sheet(0, "Sales").unwrap();
    let saved = save(&session, "textbox-on-second-renamed");
    assert!(text(&saved, "xl/drawings/drawing2.xml").contains(r#"textlink="Sales!$B$3""#));
}

#[test]
fn an_upper_case_picture_extension_keeps_its_content_type() {
    let png = unpack(MIXED)["xl/media/image1.png"].clone();
    let book = |stored: &str| {
        Book::new()
            .sheet(Some("drawing1.xml"))
            .drawing(
                "drawing1.xml",
                &anchored("", &picture(2)),
                &[("rId1", "image", "../media/image1.PNG")],
            )
            .extension("png", "image/png")
            .file(stored, png.clone())
    };
    // The second name differs from its relationship only by case.
    for stored in ["xl/media/image1.PNG", "xl/Media/Image1.png"] {
        let saved = save(&open(&book(stored).build("upper-case")), "upper-case");
        assert_eq!(saved["xl/media/image1.PNG"], png);
        assert!(text(&saved, "[Content_Types].xml")
            .contains(r#"PartName="/xl/media/image1.PNG" ContentType="image/png""#));
    }
}

#[test]
fn a_chart_can_be_added_to_an_empty_drawing() {
    for (xml, relations) in [
        (format!("<xdr:wsDr {NS}/>"), None),
        (
            format!("<xdr:wsDr {NS} /><!-- </end> -->"),
            Some(format!(r#"<Relationships xmlns="{PACKAGE_REL}"/>"#)),
        ),
        (
            format!("<xdr:wsDr {NS}></xdr:wsDr>"),
            Some(format!(r#"<p:Relationships xmlns:p="{PACKAGE_REL}"/>"#)),
        ),
    ] {
        let mut book = Book::new().sheet(Some("drawing1.xml")).part(
            "xl/drawings/drawing1.xml",
            "application/vnd.openxmlformats-officedocument.drawing+xml",
            xml,
        );
        if let Some(relations) = relations {
            book = book.file("xl/drawings/_rels/drawing1.xml.rels", relations);
        }
        let mut session = open(&book.build("empty-drawing"));
        session
            .insert_chart(0, MergedRange::clamped(0, 0, 3, 1), ChartKind::Column)
            .unwrap();
        save(&session, "empty-drawing");
        let again = open(&write_xlsx(session.workbook()).unwrap());
        assert_eq!(again.workbook().sheets[0].charts.len(), 1);
    }
}

fn photo(megabytes: usize) -> Vec<u8> {
    // Bytes that do not repeat, as in a real photo.
    let mut state = 1u64;
    let mut out = Vec::with_capacity(megabytes << 20);
    while out.len() < megabytes << 20 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out
}

fn with_photo(sheets: usize, megabytes: usize) -> EditSession {
    let mut book = Book::new()
        .extension("jpeg", "image/jpeg")
        .file("xl/media/image1.jpeg", photo(megabytes));
    for n in 1..=sheets {
        let name = format!("drawing{n}.xml");
        book = book.sheet(Some(&name)).drawing(
            &name,
            &anchored("", &picture(2)),
            &[("rId1", "image", "../media/image1.jpeg")],
        );
    }
    open(&book.build("photo"))
}

#[test]
fn pictures_do_not_use_up_the_undo_history() {
    for megabytes in [6, 18] {
        let mut session = with_photo(2, megabytes);
        for n in 0..10 {
            session.set_cell_input(0, n, 3, "edit").unwrap();
        }
        let mut steps = 0;
        while session.undo() {
            steps += 1;
        }
        assert_eq!(steps, 10, "{megabytes} MB");
        // Undo also brings back a deleted sheet with its pictures.
        session.delete_sheet(1).unwrap();
        assert!(session.undo());
        assert!(session.workbook().sheets[1].keeps_pictures());
    }
}

#[test]
fn a_photo_shared_by_many_sheets_opens_and_saves() {
    // 8 MB on 20 sheets is stored once, so it is not 160 MB.
    let saved = save(&with_photo(20, 8), "shared-photo");
    assert_eq!(saved["xl/media/image1.jpeg"].len(), 8 << 20);
}

#[test]
fn more_pictures_than_the_text_limit_still_open_and_save() {
    // Pictures that compress well can exceed the 64 MB kept for text.
    let mut book = Book::new().extension("bmp", "image/bmp");
    let mut anchors = String::new();
    let mut targets = Vec::new();
    let names: Vec<_> = (1..=5)
        .map(|n| (format!("rId{n}"), format!("../media/image{n}.bmp")))
        .collect();
    for (n, (id, target)) in names.iter().enumerate() {
        let mut data = photo(2);
        data.resize(16 << 20, n as u8);
        book = book.file(&format!("xl/media/image{}.bmp", n + 1), data);
        anchors += &anchored("", &picture(2 + n as u32)).replace("rId1", id);
        targets.push((id.as_str(), "image", target.as_str()));
    }
    let book = book
        .sheet(Some("drawing1.xml"))
        .drawing("drawing1.xml", &anchors, &targets);
    let limits = SecurityLimits {
        max_input_bytes: 128 << 20, // The helper stores without compression.
        ..Default::default()
    };
    let bytes = book.build("large-pictures");
    let session = EditSession::open(&bytes, Some("book.xlsx"), &limits).unwrap();
    let saved = unpack(&write_xlsx(session.workbook()).unwrap());
    let pictures = saved.keys().filter(|name| name.contains("/media/"));
    assert_eq!(pictures.count(), 5);
}

fn grouped() -> Vec<u8> {
    let group = format!(
        r#"<xdr:grpSp><xdr:nvGrpSpPr><xdr:cNvPr id="2" name="Group"/><xdr:cNvGrpSpPr/></xdr:nvGrpSpPr><xdr:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="100000" cy="100000"/><a:chOff x="0" y="0"/><a:chExt cx="100000" cy="100000"/></a:xfrm></xdr:grpSpPr>{}{}</xdr:grpSp>"#,
        frame(3),
        shape(4, "Sheet1!$B$2")
    );
    Book::new()
        .sheet(Some("drawing1.xml"))
        .sheet(None)
        .drawing(
            "drawing1.xml",
            &anchored("", &group),
            &[("rId1", "chart", "../charts/chart1.xml")],
        )
        .chart("Sheet1", "")
        .build("grouped")
}

#[test]
fn a_grouped_chart_and_a_linked_shape_follow_their_cells() {
    let mut session = open(&grouped());
    let untouched = save(&session, "grouped");
    assert_eq!(
        untouched["xl/charts/chart1.xml"],
        unpack(&grouped())["xl/charts/chart1.xml"]
    );
    session.insert_rows(0, 0, 2).unwrap();
    session.rename_sheet(0, "Q1 & \"Q2\"").unwrap();
    let saved = save(&session, "grouped-moved");
    let chart = text(&saved, "xl/charts/chart1.xml");
    assert!(chart.contains("'Q1 &amp; \"Q2\"'!$B$4:$B$6"), "{chart}");
    assert!(!chart.contains("Sheet1!"));
    let xml = drawing(&saved, 1);
    let doc = roxmltree::Document::parse(xml).unwrap();
    let link = doc.descendants().find_map(|n| n.attribute("textlink"));
    assert_eq!(link, Some("'Q1 & \"Q2\"'!$B$4"));
    assert!(session.undo() && session.undo());
    assert_eq!(save(&session, "grouped-undone"), untouched);
}

fn placements() -> EditSession {
    let mut objects = anchored("", &frame(2));
    for (id, mode) in [(3, "twoCell"), (4, "oneCell"), (5, "absolute")] {
        objects += &anchored(&format!(r#" editAs="{mode}""#), &shape(id, ""));
    }
    let source = Book::new()
        .sheet(Some("drawing1.xml"))
        .drawing(
            "drawing1.xml",
            &objects,
            &[("rId1", "chart", "../charts/chart1.xml")],
        )
        .chart("Sheet1", "")
        .build("placements");
    let mut session = open(&source);
    // One tall row, so that rows and pixels are not interchangeable.
    session.set_row_height(0, 6, 40.).unwrap();
    session
}

/// The expected rows are those Excel itself gives for the same edits.
#[test]
fn charts_and_shapes_move_as_in_excel_when_rows_change() {
    let off = 47625;
    let px = 9525;
    type Edit = fn(&mut EditSession);
    let insert_above: Edit = |s| drop(s.insert_rows(0, 2, 2).unwrap());
    let insert_inside: Edit = |s| drop(s.insert_rows(0, 7, 2).unwrap());
    let delete_above: Edit = |s| drop(s.delete_rows(0, 1, 2).unwrap());
    let delete_top: Edit = |s| drop(s.delete_rows(0, 3, 2).unwrap());
    let delete_bottom: Edit = |s| drop(s.delete_rows(0, 8, 3).unwrap());
    let same = [(4, off), (9, off)];
    for (name, edit, sized, moved, fixed) in [
        (
            "insert-above",
            insert_above,
            [(6, off), (11, off)],
            [(6, off), (11, off)],
            // The tall row is now below the first edge by two more rows.
            None,
        ),
        (
            "insert-inside",
            insert_inside,
            [(4, off), (11, off)],
            same,
            Some(same),
        ),
        (
            "delete-above",
            delete_above,
            [(2, off), (7, off)],
            [(2, off), (7, off)],
            None,
        ),
        (
            "delete-top",
            delete_top,
            [(3, 0), (7, off)],
            [(3, 0), (8, 0)],
            None,
        ),
        (
            "delete-bottom",
            delete_bottom,
            [(4, off), (8, 0)],
            same,
            Some(same),
        ),
    ] {
        let mut session = placements();
        let before = save(&session, "placements");
        edit(&mut session);
        let saved = save(&session, &format!("placements-{name}"));
        let rows = edges(drawing(&saved, 1), "row");
        assert_eq!(rows[0], sized, "{name}");
        assert_eq!(rows[1], sized, "{name}");
        assert_eq!(rows[2], moved, "{name}");
        // An absolute object keeps its distance from the top in pixels.
        if let Some(fixed) = fixed {
            assert_eq!(rows[3], fixed, "{name}");
        }
        let sheet = &session.workbook().sheets[0];
        let top = |(row, offset): (i64, i64)| {
            (0..row as u32)
                .map(|r| f64::from(sheet.row_height_px(r)))
                .sum::<f64>()
                + offset as f64 / px as f64
        };
        let default = f64::from(sheet.default_row_height_px);
        assert_eq!(top(rows[3][0]), default * 4. + 5., "{name}");
        assert_eq!(top(rows[3][1]), default * 8. + 40. + 5., "{name}");
        let anchor = &sheet.charts[0].anchor;
        let shown = [anchor.from_row, anchor.to_row].map(i64::from);
        assert_eq!(shown, sized.map(|edge| edge.0), "{name}");
        assert_eq!(edges(drawing(&saved, 1), "col"), [[(2, off), (4, off)]; 4]);
        assert!(session.undo());
        assert_eq!(save(&session, "placements-undone"), before, "{name}");
    }
}

#[test]
fn deleting_all_cells_under_an_object_follows_its_placement() {
    for columns in [false, true] {
        let mut session = placements();
        if columns {
            session.delete_cols(0, 2, 3).unwrap();
        } else {
            session.delete_rows(0, 4, 6).unwrap();
        }
        // Excel removes objects that move and size with cells.
        let saved = save(&session, "placements-all-deleted");
        let axis = if columns { "col" } else { "row" };
        let left = edges(drawing(&saved, 1), axis);
        assert_eq!(left.len(), 2);
        assert_eq!(left[0][0], (if columns { 2 } else { 4 }, 0));
        assert!(session.workbook().sheets[0].charts.is_empty());
        assert!(!saved.keys().any(|name| name.contains("/charts/")));
        assert!(session.undo());
        let sheet = &session.workbook().sheets[0];
        assert_eq!(sheet.charts.len(), 1);
        assert!(save(&session, "placements-restored").contains_key("xl/charts/chart1.xml"));
    }
}

#[test]
fn a_new_chart_moves_with_its_data() {
    let mut session = EditSession::new_blank(false);
    for (row, value) in ["Sales", "10", "20", "30"].iter().enumerate() {
        session.set_cell_input(0, row as u32, 1, value).unwrap();
    }
    session
        .insert_chart(0, MergedRange::clamped(0, 0, 3, 1), ChartKind::Line)
        .unwrap();
    let rows = |s: &EditSession| {
        let a = &s.workbook().sheets[0].charts[0].anchor;
        (a.from_row, a.to_row, a.from_col)
    };
    let (from, to, col) = rows(&session);
    session.insert_rows(0, 1, 10).unwrap();
    assert_eq!(rows(&session), (from + 10, to + 10, col));
    session.insert_cols(0, 0, 1).unwrap();
    assert_eq!(rows(&session), (from + 10, to + 10, col + 1));
    // The same rules hold once the chart has been saved and opened again.
    let mut saved = open(&write_xlsx(session.workbook()).unwrap());
    saved.delete_rows(0, 1, 10).unwrap();
    assert_eq!(rows(&saved), (from, to, col + 1));
    assert!(session.undo() && session.undo());
    assert_eq!(rows(&session), (from, to, col));
}

#[test]
fn references_to_another_workbook_are_left_alone() {
    let formulas = [
        "[1]Data!$B$2:$B$4",
        "'[1]Data'!$B$2",
        "'[Book.xlsx]Data'!B2",
        "[1]Data!B2",
        "[1]Data:More!$B$2",
        "'My ''Data'!$B$2",
    ];
    let mut session = EditSession::new_blank(false);
    session.rename_sheet(0, "Data").unwrap();
    for (row, formula) in formulas.iter().enumerate() {
        session
            .set_cell_input(0, row as u32 + 10, 3, &format!("={formula}+Data!$B$2"))
            .unwrap();
    }
    session.rename_sheet(0, "Renamed").unwrap();
    session.insert_rows(0, 0, 1).unwrap();
    session.insert_cols(0, 0, 1).unwrap();
    for (row, formula) in formulas.iter().enumerate() {
        let cell = session.workbook().sheets[0].get_cell(row as u32 + 11, 4);
        assert_eq!(
            cell.unwrap().formula.as_deref(),
            Some(format!("{formula}+Renamed!$C$3").as_str())
        );
    }
}

#[test]
fn a_chart_of_another_workbook_keeps_its_source() {
    let source = Book::new()
        .sheet(Some("drawing1.xml"))
        .drawing(
            "drawing1.xml",
            &anchored("", &frame(2)),
            &[("rId1", "chart", "../charts/chart1.xml")],
        )
        .chart("[1]Sheet1", "")
        .build("external");
    let mut session = open(&source);
    session.rename_sheet(0, "Renamed").unwrap();
    session.insert_rows(0, 0, 3).unwrap();
    let saved = unpack(&write_xlsx(session.workbook()).unwrap());
    let chart = "xl/charts/chart1.xml";
    assert_eq!(text(&saved, chart), text(&unpack(&source), chart));
}

#[test]
fn a_sheet_with_a_styled_chart_is_not_copied() {
    let source = Book::new()
        .sheet(Some("drawing1.xml"))
        .drawing(
            "drawing1.xml",
            &anchored("", &frame(2)),
            &[("rId1", "chart", "../charts/chart1.xml")],
        )
        .chart("Sheet1", "")
        .file(
            "xl/charts/_rels/chart1.xml.rels",
            rels(&[("rId1", "chartStyle", "style1.xml")]),
        )
        .part(
            "xl/charts/style1.xml",
            "application/vnd.ms-office.chartstyle+xml",
            "<style/>",
        )
        .build("styled");
    let mut session = open(&source);
    assert!(session.copy_sheet(0, None).is_err());
    assert_eq!(session.workbook().sheets.len(), 1);
    assert!(!session.can_undo() && !session.is_dirty());
}

#[test]
fn damage_below_a_drawing_does_not_stop_the_workbook_from_opening() {
    let source = Book::new()
        .sheet(Some("drawing1.xml"))
        .drawing(
            "drawing1.xml",
            &anchored("", &frame(2)),
            &[
                ("rId1", "chart", "../charts/chart1.xml"),
                ("rId2", "hyperlink", "#Sheet1!A1"),
                ("rId3", "image", "../../../outside.png"),
            ],
        )
        .chart("Sheet1", "")
        .file("xl/charts/_rels/chart1.xml.rels", "<Relationships")
        .build("damaged");
    let session = open(&source);
    assert_eq!(session.workbook().sheets[0].charts.len(), 1);
    write_xlsx(session.workbook()).unwrap();
}

#[test]
fn a_drawing_stored_elsewhere_still_finds_its_pictures() {
    let png = unpack(MIXED)["xl/media/image1.png"].clone();
    let source = Book::new()
        .sheet(None)
        .file(
            "xl/worksheets/_rels/sheet1.xml.rels",
            rels(&[("rId1", "drawing", "../art/deep/one.xml")]),
        )
        .part(
            "xl/art/deep/one.xml",
            "application/vnd.openxmlformats-officedocument.drawing+xml",
            format!("<xdr:wsDr {NS}>{}</xdr:wsDr>", anchored("", &picture(2))),
        )
        .file(
            "xl/art/deep/_rels/one.xml.rels",
            rels(&[("rId1", "image", "../images/a.png")]),
        )
        .extension("png", "image/png")
        .file("xl/art/images/a.png", png.clone())
        .build("elsewhere");
    let mut parts = unpack(&source);
    let sheet = text(&parts, "xl/worksheets/sheet1.xml")
        .replace("</worksheet>", r#"<drawing r:id="rId1"/></worksheet>"#);
    parts.insert("xl/worksheets/sheet1.xml".into(), sheet.into());
    let saved = save(&open(&pack(&parts)), "elsewhere");
    assert_eq!(saved["xl/art/images/a.png"], png);
}
