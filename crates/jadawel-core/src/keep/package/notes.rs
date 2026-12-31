// SPDX-License-Identifier: MPL-2.0
//! Merge edited cells into the original discussion and VML parts.
use super::*;

type At = (u32, u32);
type Changes = BTreeMap<At, std::sync::Arc<str>>;

fn comments(
    xml: &str,
    changes: &Changes,
    threaded: bool,
    seen: &mut HashSet<At>,
) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let mut edits = Edits::new(xml);
    for node in doc.descendants().filter(|n| {
        n.has_tag_name(if threaded {
            "threadedComment"
        } else {
            "comment"
        })
    }) {
        let Some(at) = node.attribute("ref").and_then(crate::model::parse_cell_ref) else {
            continue;
        };
        let Some(text) = changes.get(&at) else {
            continue;
        };
        if text.is_empty() {
            // Somebody deleted the comment itself. A reply to nothing would be damage.
            edits.remove(node);
            continue;
        }
        if threaded && node.attribute("parentId").is_some() {
            // Another text of the comment leaves its replies as they are.
            continue;
        }
        seen.insert(at);
        let body = child(node, "text")?;
        let value = escape(text);
        let replacement = if threaded {
            let tag = super::super::xml::tag_name(&raw(body)[1..]);
            format!("<{tag}>{value}</{tag}>")
        } else {
            format!(r#"<text xmlns="{MAIN}"><t xml:space="preserve">{value}</t></text>"#)
        };
        edits.replace(body.range(), replacement);
    }
    if !threaded {
        let authors = child(root, "authors")?;
        let id = elements(authors).count();
        let mut added = String::new();
        for (&(r, c), text) in changes {
            if text.is_empty() || seen.contains(&(r, c)) {
                continue;
            }
            let cell = crate::model::format_cell_ref(r, c);
            added += &format!(
                r#"<comment xmlns="{MAIN}" ref="{cell}" authorId="{id}"><text><t xml:space="preserve">{}</t></text></comment>"#,
                escape(text)
            );
        }
        if !added.is_empty() {
            edits.append(
                authors,
                &format!(r#"<author xmlns="{MAIN}">Jadawel</author>"#),
            );
            edits.append(child(root, "commentList")?, &added);
        }
    }
    Some(edits.finish())
}

// Existing posts (including compatibility copies of threads) need no new
// shape. Add a shape only for a note appended to the legacy comment list.
fn shapes(xml: &str, changes: &Changes, seen: &mut HashSet<At>) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let mut edits = Edits::new(xml);
    let mut ids = HashSet::new();
    for shape in elements(root).filter(|n| n.has_tag_name("shape")) {
        ids.extend(shape.attribute("id").map(str::to_owned));
        let Some(data) =
            child(shape, "ClientData").filter(|d| d.attribute("ObjectType") == Some("Note"))
        else {
            continue;
        };
        let at = (
            child(data, "Row")?.text()?.trim().parse::<u32>().ok()?,
            child(data, "Column")?.text()?.trim().parse::<u32>().ok()?,
        );
        seen.insert(at);
        if changes.get(&at).is_some_and(|t| t.is_empty()) {
            edits.remove(shape);
        }
    }
    let mut extra = String::new();
    let mut next = 1025;
    for (&(r, c), text) in changes {
        if text.is_empty() || seen.contains(&(r, c)) {
            continue;
        }
        while ids.contains(&format!("_x0000_s{next}")) {
            next += 1;
        }
        extra += &format!(
            r##"<v:shape xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel" id="_x0000_s{next}" type="#_x0000_t202" style="position:absolute;width:108pt;height:59pt;visibility:hidden" fillcolor="#ffffe1"><v:textbox><div/></v:textbox><x:ClientData ObjectType="Note"><x:MoveWithCells/><x:SizeWithCells/><x:Row>{r}</x:Row><x:Column>{c}</x:Column></x:ClientData></v:shape>"##
        );
        next += 1;
    }
    if !extra.is_empty() {
        edits.append(root, &extra);
    }
    Some(edits.finish())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn update(
    sheet: &crate::Sheet,
    archive: &mut Archive<'_>,
    edited: &mut HashMap<String, String>,
    links: &mut Vec<Link>,
    used: &mut HashSet<String>,
    names: &mut HashSet<String>,
    parts: &mut Vec<(String, String, String)>,
    drawing: Option<&str>,
) -> Option<Option<String>> {
    let changes = &sheet.comments;
    let mut seen = HashSet::new();
    let mut new_id_for_sheet = None;
    for kind in ["threadedComment", "comments", "vmlDrawing"] {
        let vml = kind == "vmlDrawing";
        let thread = kind == "threadedComment";
        let existing = links
            .iter()
            .find(|l| l.is(kind) && (!vml || Some(l.id.as_str()) == drawing));
        if existing.is_none()
            && (thread
                || changes
                    .iter()
                    .all(|(at, t)| t.is_empty() || seen.contains(at)))
        {
            continue;
        }
        let initial = if vml {
            r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office"><v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" path="m,l,21600r21600,l21600,xe"><v:stroke joinstyle="miter"/><v:path gradientshapeok="t" o:connecttype="rect"/></v:shapetype></xml>"#.to_owned()
        } else {
            format!(
                r#"<comments xmlns="{MAIN}"><authors></authors><commentList></commentList></comments>"#
            )
        };
        let xml = if let Some(l) = existing {
            let path = l.lower()?;
            parts
                .iter()
                .find(|p| p.0.eq_ignore_ascii_case(&path))
                .map(|p| p.1.clone())
                .or_else(|| edited.get(&path).cloned())
                .or_else(|| archive.text(&path))?
        } else {
            initial
        };
        let xml = if vml {
            shapes(&xml, changes, &mut seen)?
        } else {
            comments(&xml, changes, thread, &mut seen)?
        };
        if let Some(l) = existing {
            let path = l.lower()?;
            if let Some(part) = parts.iter_mut().find(|p| p.0.eq_ignore_ascii_case(&path)) {
                part.1 = xml;
            } else {
                edited.insert(path, xml);
            }
        } else {
            let (stem, ext, mime) = if vml {
                (
                    "xl/drawings/vmlDrawing",
                    "vml",
                    "application/vnd.openxmlformats-officedocument.vmlDrawing".to_owned(),
                )
            } else {
                ("xl/comments", "xml", format!("{SHEET_TYPE}.comments+xml"))
            };
            let path = (1..)
                .map(|i| format!("{stem}{i}.{ext}"))
                .find(|p| names.insert(p.to_ascii_lowercase()))?;
            let id = new_id(used);
            if vml {
                new_id_for_sheet = Some(id.clone());
            }
            links.push(Link::new(id, kind, &path));
            parts.push((path, xml, mime));
        }
    }
    Some(new_id_for_sheet)
}
