// SPDX-License-Identifier: MPL-2.0
//! Read-only display text. Saving uses the source parts, including rich runs,
//! mentions, thread identities, timestamps and resolution metadata.
use super::{
    account_optional, from_file, parse_cell_ref, parse_xml_safe, resolve_ooxml_target, HashMap,
    HashSet, RelEntry, SafeZip, SecurityLimits,
};
use crate::keep::Comments;
use crate::CommentPerson;

pub(super) fn kind(rel: &RelEntry) -> Option<bool> {
    let name = rel.rel_type.rsplit('/').next()?;
    if name.eq_ignore_ascii_case("comments") {
        Some(false)
    } else if name.eq_ignore_ascii_case("threadedComment") {
        Some(true)
    } else {
        None
    }
}

fn part(zip: &mut SafeZip, base: &str, rel: &RelEntry) -> Option<String> {
    if rel.external {
        return None;
    }
    let path = resolve_ooxml_target(base, &rel.target).ok()?;
    zip.read_utf8(&path).ok().flatten()
}

pub(super) fn people(
    zip: &mut SafeZip,
    rels: &HashMap<String, RelEntry>,
    limits: &SecurityLimits,
    bytes: &mut usize,
) -> HashMap<String, CommentPerson> {
    let mut people = HashMap::new();
    for rel in rels.values().filter(|r| {
        r.rel_type
            .rsplit('/')
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("person"))
    }) {
        let Some(xml) = part(zip, "xl", rel) else {
            continue;
        };
        let Ok(doc) = parse_xml_safe("persons", &xml, limits) else {
            continue;
        };
        for p in doc
            .root_element()
            .children()
            .filter(|n| n.has_tag_name("person"))
        {
            if let (Some(id), Some(name)) = (p.attribute("id"), p.attribute("displayName")) {
                let account = p.attribute("userId").unwrap_or_default();
                let len = id.len() + name.len() + account.len();
                if !account_optional(bytes, 2 * len + 64, limits) {
                    return people;
                }
                let person = CommentPerson {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    account: account.to_owned(),
                };
                people.insert(id.to_ascii_lowercase(), person);
            }
        }
    }
    people
}

pub(super) fn read(
    zip: &mut SafeZip,
    path: &str,
    rels: &HashMap<String, RelEntry>,
    people: &HashMap<String, CommentPerson>,
    limits: &SecurityLimits,
    bytes: &mut usize,
    comments: &mut Comments,
) {
    let base = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut threads = HashSet::new();
    // Excel also writes fallback notes. Show the actual discussion once.
    for threaded in [true, false] {
        for (id, rel) in rels.iter().filter(|(_, r)| kind(r) == Some(threaded)) {
            let Some(xml) = part(zip, base, rel) else {
                continue;
            };
            let Ok(doc) = parse_xml_safe("comments", &xml, limits) else {
                continue;
            };
            let authors: Vec<_> = doc
                .descendants()
                .filter(|n| n.has_tag_name("author"))
                .map(|n| n.text().unwrap_or_default())
                .collect();
            let tag = if threaded {
                "threadedComment"
            } else {
                "comment"
            };
            for (number, node) in doc
                .descendants()
                .filter(|n| n.has_tag_name(tag))
                .enumerate()
            {
                let Some(at) = node.attribute("ref").and_then(parse_cell_ref) else {
                    continue;
                };
                if !threaded && threads.contains(&at) {
                    continue;
                }
                let Some(text) = node.children().find(|n| n.has_tag_name("text")) else {
                    continue;
                };
                let mut body = String::new();
                let mut ends = Vec::new();
                if threaded {
                    body.push_str(text.text().unwrap_or_default());
                    ends.push(body.len());
                } else {
                    for run in text.descendants().filter(|n| {
                        n.has_tag_name("t") && !n.ancestors().any(|a| a.has_tag_name("rPh"))
                    }) {
                        if let Some(value) = run.text() {
                            body.push_str(&from_file(value));
                            ends.push(body.len());
                        }
                    }
                }
                let author = if threaded {
                    node.attribute("personId")
                        .and_then(|id| people.get(&id.to_ascii_lowercase()))
                        .map(|person| person.name.as_str())
                } else {
                    node.attribute("authorId")
                        .and_then(|s| s.parse::<usize>().ok())
                        .and_then(|i| authors.get(i).copied())
                }
                .unwrap_or_default();
                let time = node.attribute("dT").unwrap_or_default();
                if !account_optional(
                    bytes,
                    2 * body.len() + author.len() + time.len() + 160 + id.len() + ends.len() * 8,
                    limits,
                ) {
                    return;
                }
                if threaded {
                    threads.insert(at);
                }
                let post = crate::CommentPost::read(node, author, &body);
                comments.threads.entry(at).or_default().push(post);
                let out = comments.text.entry(at).or_default();
                if !out.is_empty() {
                    out.push('\n');
                }
                if crate::text::is_rtl_text(&body) {
                    out.push('\u{200f}');
                }
                for label in [author, time].into_iter().filter(|s| !s.is_empty()) {
                    out.push_str(label);
                    out.push_str(" · ");
                }
                comments.bodies.push(crate::keep::Body {
                    at,
                    range: out.len()..out.len() + body.len(),
                    id: id.clone(),
                    number,
                    changed: false,
                    ends,
                });
                out.push_str(&body);
            }
        }
    }
    tracing::debug!(cells = comments.text.len(), "read cell discussions");
}
