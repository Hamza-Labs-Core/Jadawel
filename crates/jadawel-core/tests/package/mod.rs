// SPDX-License-Identifier: MPL-2.0
//! Small `.xlsx` files made of the XML that a test is about.
#![allow(dead_code)]
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};

pub const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
pub const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006";
const SHEET_TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml";

pub const SALES: &str = "xl/worksheets/sheet1.xml";
/// The sheet with an Arabic name, which is shown right to left.
pub const ARABIC: &str = "xl/worksheets/sheet2.xml";
pub const ARABIC_NAME: &str = "المبيعات";

/// The parts of a workbook with the sheets `Sales` and `المبيعات`, of which a save keeps
/// everything. Each sheet has ten rows of two numbers.
#[derive(Clone)]
pub struct Package {
    pub parts: BTreeMap<String, Vec<u8>>,
}

impl Package {
    pub fn new() -> Self {
        let rows: String = (1..=10)
            .map(|r| {
                format!(
                    r#"<row r="{r}"><c r="A{r}"><v>{r}</v></c><c r="B{r}"><v>{r}0</v></c></row>"#
                )
            })
            .collect();
        let sheet = |view: &str| {
            format!(
                r#"<worksheet xmlns="{MAIN}" xmlns:r="{REL}"><sheetViews><sheetView {view}workbookViewId="0"/></sheetViews><sheetFormatPr defaultRowHeight="15"/><sheetData>{rows}</sheetData></worksheet>"#
            )
        };
        let text = [
            (
                "[Content_Types].xml",
                format!(
                    r#"<Types xmlns="{PACKAGE}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="{SHEET_TYPE}.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="{SHEET_TYPE}.worksheet+xml"/><Override PartName="/xl/worksheets/sheet2.xml" ContentType="{SHEET_TYPE}.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="{SHEET_TYPE}.styles+xml"/></Types>"#
                ),
            ),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            (
                "xl/workbook.xml",
                format!(
                    r#"<workbook xmlns="{MAIN}" xmlns:r="{REL}"><sheets><sheet name="Sales" sheetId="1" r:id="rId1"/><sheet name="{ARABIC_NAME}" sheetId="2" r:id="rId2"/></sheets></workbook>"#
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                rels(&[
                    ("rId1", "worksheet", "worksheets/sheet1.xml"),
                    ("rId2", "worksheet", "worksheets/sheet2.xml"),
                    ("rId3", "styles", "styles.xml"),
                ]),
            ),
            (
                "xl/styles.xml",
                format!(
                    r#"<styleSheet xmlns="{MAIN}"><fonts count="1"><font><sz val="11"/><name val="Calibri"/><family val="2"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles><dxfs count="0"/></styleSheet>"#
                ),
            ),
            (SALES, sheet("")),
            (ARABIC, sheet(r#"rightToLeft="1" "#)),
        ];
        Self {
            parts: text
                .into_iter()
                .map(|(path, xml)| (path.to_owned(), xml.into_bytes()))
                .collect(),
        }
    }

    /// Without the list of the results that Jadawel worked out, which every file with
    /// formulas gets.
    pub fn read(bytes: &[u8]) -> Self {
        let mut package = Self::read_all(bytes);
        package.parts.remove("xl/jadawelResults.xml");
        for path in ["[Content_Types].xml", "xl/_rels/workbook.xml.rels"] {
            let Some(data) = package.parts.get_mut(path) else {
                continue;
            };
            let mut text = String::from_utf8(data.clone()).unwrap();
            if let Some(at) = text.find("jadawelResults.xml") {
                let start = text[..at].rfind('<').unwrap();
                let end = at + text[at..].find('>').unwrap() + 1;
                text.replace_range(start..end, "");
                *data = text.into_bytes();
            }
        }
        package
    }

    pub fn read_all(bytes: &[u8]) -> Self {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut parts = BTreeMap::new();
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index).unwrap();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            parts.insert(entry.name().unwrap().into_owned(), data);
        }
        Self { parts }
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (path, data) in &self.parts {
            zip.start_file(path, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    pub fn text(&self, path: &str) -> &str {
        let data = self.parts.get(path).unwrap_or_else(|| panic!("no {path}"));
        std::str::from_utf8(data).unwrap()
    }

    /// Replace `from`, which must be there once.
    pub fn replace(mut self, path: &str, from: &str, to: &str) -> Self {
        let text = self.text(path);
        assert_eq!(text.matches(from).count(), 1, "{from} in {path}");
        let text = text.replace(from, to);
        self.parts.insert(path.into(), text.into());
        self
    }

    pub fn before(self, path: &str, at: &str, xml: &str) -> Self {
        self.replace(path, at, &format!("{xml}{at}"))
    }

    pub fn after(self, path: &str, at: &str, xml: &str) -> Self {
        self.replace(path, at, &format!("{at}{xml}"))
    }

    /// Add a part with its content type.
    pub fn part(mut self, path: &str, kind: &str, data: impl Into<Vec<u8>>) -> Self {
        self.parts.insert(path.into(), data.into());
        let kind = if kind.contains('/') {
            kind.to_owned()
        } else {
            format!("{SHEET_TYPE}.{kind}+xml")
        };
        self.before(
            "[Content_Types].xml",
            "</Types>",
            &format!(r#"<Override PartName="/{path}" ContentType="{kind}"/>"#),
        )
    }

    /// Link a part to another one. A `kind` without a slash is one of Office's own.
    pub fn link(mut self, from: &str, id: &str, kind: &str, target: &str) -> Self {
        let (dir, file) = from.rsplit_once('/').unwrap();
        let path = format!("{dir}/_rels/{file}.rels");
        self.parts
            .entry(path.clone())
            .or_insert_with(|| rels(&[]).into_bytes());
        let kind = if kind.contains('/') {
            kind.to_owned()
        } else {
            format!("{REL}/{kind}")
        };
        let mode = if target.contains("://") {
            r#" TargetMode="External""#
        } else {
            ""
        };
        let link = format!(r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"{mode}/>"#);
        self.before(&path, "</Relationships>", &link)
    }

    /// Give cell A1 of a sheet the second format, with this font, fill, border and rest.
    pub fn format(self, sheet: &str, font: &str, fill: &str, border: &str, rest: &str) -> Self {
        let styles = "xl/styles.xml";
        let counted = [("fonts", 1), ("fills", 2), ("borders", 1), ("cellXfs", 1)]
            .into_iter()
            .fold(self, |package, (list, count)| {
                let open = |count| format!(r#"<{list} count="{count}">"#);
                package.replace(styles, &open(count), &open(count + 1))
            });
        counted
            .before(styles, "</fonts>", &format!("<font>{font}</font>"))
            .before(styles, "</fills>", &format!("<fill>{fill}</fill>"))
            .before(styles, "</borders>", border)
            .before(
                styles,
                "</cellXfs>",
                &format!(
                    r#"<xf numFmtId="0" fontId="1" fillId="2" borderId="1" xfId="0">{rest}</xf>"#
                ),
            )
            .replace(sheet, r#"<c r="A1">"#, r#"<c r="A1" s="1">"#)
    }
}

fn rels(links: &[(&str, &str, &str)]) -> String {
    let mut xml = format!(r#"<Relationships xmlns="{PACKAGE}/relationships">"#);
    for (id, kind, target) in links {
        xml += &format!(r#"<Relationship Id="{id}" Type="{REL}/{kind}" Target="{target}"/>"#);
    }
    xml + "</Relationships>"
}
