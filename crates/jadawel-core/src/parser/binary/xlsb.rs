// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::security::{parse_xml_safe, resolve_ooxml_target};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
struct Relations {
    parts: HashMap<String, String>,
    links: HashMap<String, String>,
    comments: Option<String>,
}
fn relations(zip: &mut SafeZip, path: &str, l: &SecurityLimits) -> Result<Relations> {
    let (dir, file) = path.rsplit_once('/').ok_or_else(bad)?;
    let mut rel = Relations::default();
    let Some(xml) = zip.read_utf8(&format!("{dir}/_rels/{file}.rels"))? else {
        return Ok(rel);
    };
    let doc = parse_xml_safe("binary relationships", &xml, l)?;
    for node in doc.descendants().filter(|n| n.has_tag_name("Relationship")) {
        let id = node.attribute("Id").ok_or_else(bad)?;
        let target = node.attribute("Target").ok_or_else(bad)?;
        let kind = node
            .attribute("Type")
            .unwrap_or_default()
            .rsplit('/')
            .next();
        match kind {
            Some("hyperlink") => {
                rel.links.insert(id.into(), target.into());
            }
            Some("worksheet" | "comments") if node.attribute("TargetMode") != Some("External") => {
                let part = resolve_ooxml_target(dir, target)?;
                if kind == Some("comments") {
                    rel.comments = Some(part)
                } else {
                    rel.parts.insert(id.into(), part);
                }
            }
            _ => {}
        }
    }
    Ok(rel)
}
pub(in crate::parser) fn parse(
    zip: &mut SafeZip,
    title: &str,
    l: &SecurityLimits,
) -> Result<Workbook> {
    let mut imp = Import::new(title, SourceFormat::Xlsb, l);
    let rel = relations(zip, "xl/workbook.bin", l)?;
    let mut sheets = Vec::new();
    let mut used = HashSet::new();
    let bytes = zip.read_bytes("xl/workbook.bin")?.ok_or_else(bad)?;
    let mut r = Reader(&bytes);
    if r.record(true)?.0 != 0x83 {
        return Err(bad());
    }
    loop {
        let (id, mut v) = r.record(true)?;
        match id {
            0x84 => break,
            0x99 => imp.book.date_1904 = v.long()? & 1 != 0,
            0x9c => {
                if sheets.len() >= l.max_sheets {
                    return Err(limit());
                }
                let state = v.long()?;
                v.long()?;
                let key = v.wide()?;
                let name = v.wide()?;
                if let Some(path) = rel.parts.get(&key) {
                    if !used.insert(path) {
                        return Err(bad());
                    }
                    sheets.push((path, name, state));
                }
            }
            _ => {}
        }
    }
    if let Some(bytes) = zip.read_bytes("xl/styles.bin")? {
        let mut r = Reader(&bytes);
        let mut cells = false;
        while !r.0.is_empty() {
            let (id, mut v) = r.record(true)?;
            match id {
                0x269 => cells = true,
                0x26a => cells = false,
                0x2c => imp.format(v.short()?, v.wide()?)?,
                0x2f if cells => imp.style(u16at(v.0, 2)?)?,
                _ => {}
            }
        }
    }
    if let Some(bytes) = zip.read_bytes("xl/sharedStrings.bin")? {
        let mut r = Reader(&bytes);
        while !r.0.is_empty() {
            let (id, mut v) = r.record(true)?;
            if id == 19 {
                v.byte()?;
                imp.string(v.wide()?)?
            }
        }
    }
    for (path, name, state) in sheets {
        let mut s = imp.sheet(&name)?;
        if state != 0 {
            s.visibility = Some(if state == 2 { "veryHidden" } else { "hidden" }.into())
        }
        let rel = relations(zip, path, l)?;
        let bytes = zip.read_bytes(path)?.ok_or_else(bad)?;
        worksheet(&mut imp, &mut s, &bytes, &rel)?;
        if let Some(path) = rel.comments {
            let bytes = zip.read_bytes(&path)?.ok_or_else(bad)?;
            let mut r = Reader(&bytes);
            let mut pos = None;
            while !r.0.is_empty() {
                let (id, mut v) = r.record(true)?;
                match id {
                    0x27b => {
                        v.long()?;
                        let range = v.range(true, l)?;
                        pos = Some((range.start_row, range.start_col));
                    }
                    0x27d => {
                        v.byte()?;
                        imp.note(&mut s, pos.take().ok_or_else(bad)?, v.wide()?)?
                    }
                    _ => {}
                }
            }
        }
        imp.book.sheets.push(s);
    }
    imp.finish()
}
fn worksheet(imp: &mut Import<'_>, s: &mut Sheet, bytes: &[u8], rel: &Relations) -> Result<()> {
    let mut r = Reader(bytes);
    if r.record(true)?.0 != 0x81 {
        return Err(bad());
    }
    let mut row = None;
    let mut next = 0;
    loop {
        let (id, mut v) = r.record(true)?;
        match id {
            0x82 => return Ok(()),
            0x89 => s.right_to_left = v.short()? & 32 != 0,
            0xb0 => imp.merge(s, v.range(true, imp.limits)?)?,
            0x1ee => {
                let range = v.range(true, imp.limits)?;
                let key = v.wide()?;
                let location = v.wide()?;
                let mut target = String::new();
                if !key.is_empty() {
                    let url = rel.links.get(&key).ok_or_else(bad)?;
                    if url.len() > imp.bytes {
                        return Err(limit());
                    }
                    target.push_str(url)
                }
                if !location.is_empty() {
                    if !target.is_empty() {
                        target.push('#')
                    }
                    target.push_str(&location)
                }
                imp.link(s, range, target, !key.is_empty())?;
            }
            0 => {
                let index = v.long()?;
                position(index, 0, imp.limits)?;
                row = Some(index);
                next = 0;
            }
            1..=18 | 62 => {
                let short = (12..=18).contains(&id);
                let col = if short { next } else { v.long()? };
                next = col.checked_add(1).ok_or_else(bad)?;
                let xf = (v.long()? & 0xffffff) as usize;
                let kind = if short { id - 11 } else { id };
                let value = match kind {
                    1 => CellValue::Empty,
                    2 => rk(v.long()?)?,
                    3 | 11 => error(v.byte()?),
                    4 | 10 => CellValue::Bool(v.byte()? != 0),
                    5 | 9 => CellValue::Number(v.float()?),
                    6 | 8 => CellValue::text(v.wide()?),
                    7 => imp.shared(v.long()?)?,
                    62 => {
                        v.byte()?;
                        CellValue::text(v.wide()?)
                    }
                    _ => return Err(bad()),
                };
                let formula = if (8..=11).contains(&kind) {
                    v.short()?;
                    let n = v.long()? as usize;
                    formula::decode(v.take(n)?, true)
                } else {
                    None
                };
                imp.put(s, (row.ok_or_else(bad)?, col), xf, value, formula)?;
            }
            _ => {}
        }
    }
}
