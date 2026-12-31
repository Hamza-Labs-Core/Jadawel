// SPDX-License-Identifier: MPL-2.0
//! Attach text queries after preservation has assigned final worksheet part names.
use super::*;
use crate::edit::queries::{Query, RANGE};
use crate::model::Workbook;
use crate::write::write_drawing_part;

const CONNECTIONS: &str = "xl/connections.xml";

fn append(xml: &str, body: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let mut edits = Edits::new(xml);
    edits.append(doc.root_element(), body);
    Some(edits.finish())
}

fn relationship(
    a: &mut Archive<'_>,
    changes: &mut BTreeMap<String, String>,
    owner: &str,
    kind: &str,
    target: &str,
) -> Option<()> {
    let path = links_path(owner);
    let mut used = a.links(owner).iter().map(|l| l.id.to_lowercase()).collect();
    let id = new_id(&mut used);
    let xml = if a.has(&path) {
        a.text(&path)?
    } else {
        write_links(&[])
    };
    let body = format!(
        r#"<Relationship xmlns="{PACKAGE}/relationships" Id="{id}" Type="{R}/{kind}" Target="/{target}"/>"#
    );
    changes.insert(path, append(&xml, &body)?);
    Some(())
}

fn connection(id: u32, q: &Query) -> String {
    let delimiter = match q.delimiter {
        '\t' => r#"tab="1""#.into(),
        ',' => r#"tab="0" comma="1""#.into(),
        ';' => r#"tab="0" semicolon="1""#.into(),
        c => format!(r#"tab="0" delimiter="{}""#, escape(&c.to_string())),
    };
    let page = q.page;
    let path = escape(&q.path);
    format!(
        r#"<connection xmlns="{MAIN}" id="{id}" name="Jadawel_{id}" type="6" refreshedVersion="6" refreshOnLoad="0" background="0" saveData="1"><textPr characterSet="{page}" sourceFile="{path}" delimited="1" {delimiter}/></connection>"#
    )
}

pub(crate) fn attach(wb: &Workbook, saved: Vec<u8>) -> crate::Result<Vec<u8>> {
    // Views, slicers and scripts can change while all sheets stay as they are in the file.
    let saved = match super::super::is_opened(wb, &saved) {
        true => saved,
        false => queries(wb, saved)?,
    };
    super::extras::attach(wb, saved)
}

fn queries(wb: &Workbook, saved: Vec<u8>) -> crate::Result<Vec<u8>> {
    let queries: Vec<_> = wb
        .sheets
        .iter()
        .enumerate()
        .filter_map(|(i, s)| Some((i, s.query().filter(|q| !q.folder && q.page != 0)?)))
        .collect();
    if queries.is_empty() {
        return Ok(saved);
    }
    build(&saved, &wb.limits, queries)
        .ok_or_else(|| crate::JadawelError::MalformedContent("Cannot attach query tables".into()))
}

fn build(bytes: &[u8], limits: &SecurityLimits, queries: Vec<(usize, Query)>) -> Option<Vec<u8>> {
    let mut a = Archive::open(bytes, limits)?;
    let mut changes = BTreeMap::new();
    let book = a.text(BOOK)?;
    let doc = Document::parse(&book).ok()?;
    let sheets: Vec<_> = elements(child(doc.root_element(), "sheets")?).collect();
    let links = a.links(BOOK);
    let existing = links.iter().find(|l| l.is("connections"));
    let path = match existing {
        Some(l) => l.part.as_deref()?,
        None => CONNECTIONS,
    };
    let mut types = a.text(TYPES)?;
    let override_xml = |part: &str, kind: &str| {
        format!(
            r#"<Override xmlns="{PACKAGE}/content-types" PartName="/{part}" ContentType="{SHEET_TYPE}.{kind}+xml"/>"#
        )
    };
    let mut connections = if a.has(path) {
        a.text(path)?
    } else {
        types = append(&types, &override_xml(path, "connections"))?;
        format!(r#"<connections xmlns="{MAIN}"/>"#)
    };
    let mut id = Document::parse(&connections)
        .ok()?
        .root_element()
        .children()
        .filter_map(|n| n.attribute("id")?.parse::<u32>().ok())
        .max()
        .unwrap_or_default();
    let mut number = 0u32;
    for (i, q) in queries {
        let rid = sheets.get(i)?.attribute((R, "id"))?;
        let sheet = links.iter().find(|l| l.id == rid)?.part.as_deref()?;
        if a.links(sheet).iter().any(|l| l.is("queryTable")) {
            continue;
        }
        id = id.checked_add(1)?;
        let target = loop {
            number = number.checked_add(1)?;
            let p = format!("xl/queryTables/queryTable{number}.xml");
            if !a.has(&p) {
                break p;
            }
        };
        relationship(&mut a, &mut changes, sheet, "queryTable", &target)?;
        types = append(&types, &override_xml(&target, "queryTable"))?;
        connections = append(&connections, &connection(id, &q))?;
        let query = format!(
            r#"<queryTable xmlns="{MAIN}" name="{RANGE}" connectionId="{id}" refreshOnLoad="0" backgroundRefresh="0" growShrinkType="overwriteClear" headers="1"/>"#
        );
        changes.insert(target, query);
    }
    if changes.is_empty() {
        return Some(bytes.to_vec());
    }
    if existing.is_none() {
        relationship(&mut a, &mut changes, BOOK, "connections", path)?;
    }
    changes.insert(path.into(), connections);
    changes.insert(TYPES.into(), types);
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..a.zip.len() {
        let part = a.zip.by_index_raw(i).ok()?;
        if !changes.contains_key::<str>(part.name().ok()?.as_ref()) {
            zip.raw_copy_file(part).ok()?;
        }
    }
    for (name, xml) in changes {
        write_drawing_part(&mut zip, &name, xml.as_bytes()).ok()?;
    }
    Some(zip.finish().ok()?.into_inner())
}
