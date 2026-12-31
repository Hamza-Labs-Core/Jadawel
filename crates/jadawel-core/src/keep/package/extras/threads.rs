// SPDX-License-Identifier: MPL-2.0
//! Conversations that somebody changed here. All others stay as they are in the file.
use super::{appended, Parts, BOOK};
use crate::comment_thread::{CommentMention, CommentPerson, CommentPost, Posts};
use crate::keep::xml::{child, elements, escape, Edits};
use crate::keep::MAIN;
use crate::model::{format_cell_ref, parse_cell_ref, Sheet, Workbook};
use roxmltree::Document;
use std::collections::BTreeMap;

const NS: &str = "http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments";
const THREAD: &str = "http://schemas.microsoft.com/office/2017/10/relationships/threadedComment";
const PERSON: &str = "http://schemas.microsoft.com/office/2017/10/relationships/person";
const THREAD_TYPE: &str = "application/vnd.ms-excel.threadedcomments+xml";
const PERSON_TYPE: &str = "application/vnd.ms-excel.person+xml";

/// The words that Excel itself puts there.
const OLDER: &str = "[Threaded comment]\n\nYour version of Excel allows you to read this threaded comment; however, any edits to it will get removed if the file is opened in a newer version of Excel. Learn more: https://go.microsoft.com/fwlink/?linkid=870924\n\n";

type Changes = BTreeMap<(u32, u32), Posts>;

pub(super) fn are_needed(wb: &Workbook) -> bool {
    wb.sheets.iter().any(|sheet| !sheet.threads.is_empty())
}

pub(super) fn write(wb: &Workbook, parts: &mut Parts<'_>) -> Option<()> {
    let sheets = parts.sheets()?;
    // With their accounts, which tell two people with one name apart.
    let everybody = wb.comment_people().into_iter();
    let everybody: BTreeMap<_, _> = everybody
        .map(|person| (person.id.to_ascii_lowercase(), person))
        .collect();
    let mut people = BTreeMap::new();
    let mut count = 0_usize;
    for (sheet, (_, path)) in wb.sheets.iter().zip(&sheets) {
        if sheet.threads.is_empty() {
            continue;
        }
        let changes = changes(sheet);
        count += changes.len();
        for post in changes.values().flat_map(|posts| posts.iter()) {
            let id = post.person.to_ascii_lowercase();
            let person = everybody.get(&id).cloned();
            let person = person.unwrap_or_else(|| CommentPerson {
                id: post.person.clone(),
                name: post.author.clone(),
                account: String::new(),
            });
            people.insert(id, person);
            for mention in &post.mentions {
                let id = mention.person.to_ascii_lowercase();
                if let Some(own) = everybody.get(&id) {
                    people.insert(id, own.clone());
                }
            }
        }
        conversations(parts, path, &changes)?;
        notes(parts, path, &changes)?;
    }
    persons(parts, &people)?;
    tracing::debug!(
        threads = count,
        people = people.len(),
        "wrote conversations"
    );
    Some(())
}

/// The conversations as they are now. Those without entries are only a note, or gone.
fn changes(sheet: &Sheet) -> Changes {
    let threads = sheet.threads.iter();
    let now = threads.map(|(&at, posts)| {
        let mut posts = posts.to_vec();
        match sheet.comments.get(&at) {
            // Somebody typed over the note, and the replies stay.
            Some(text) if !text.is_empty() => {
                if let Some(first) = posts.first_mut().filter(|p| p.text != **text) {
                    first.set_text(text);
                }
            }
            _ => posts.clear(),
        }
        (at, posts.into())
    });
    now.collect()
}

/// The mentions of an entry, with the names that the element around them has.
fn mentioned(all: &[CommentMention]) -> String {
    if all.is_empty() {
        return String::new();
    }
    let all = all.iter().map(|own| {
        format!(
            r#"<mention mentionpersonId="{}" mentionId="{}" startIndex="{}" length="{}"/>"#,
            escape(&own.person),
            escape(&own.id),
            own.start,
            own.length
        )
    });
    let all: String = all.collect();
    format!("<mentions>{all}</mentions>")
}

fn entry(at: &str, post: &CommentPost, parent: Option<&str>) -> String {
    let attribute = |name: &str, value: &str| match value.is_empty() {
        true => String::new(),
        false => format!(r#" {name}="{}""#, escape(value)),
    };
    format!(
        r#"<threadedComment xmlns="{NS}" ref="{at}"{}{}{}{}{}><text>{}</text>{}</threadedComment>"#,
        attribute("dT", &post.time),
        attribute("personId", &post.person),
        attribute("id", &post.id),
        attribute("parentId", parent.unwrap_or_default()),
        attribute("done", if post.done { "1" } else { "" }),
        crate::table_xml::escape_xml_text(&post.text),
        mentioned(&post.mentions)
    )
}

fn conversations(parts: &mut Parts<'_>, sheet: &str, changes: &Changes) -> Option<()> {
    let links = parts.links(sheet);
    let known = links
        .iter()
        .filter(|link| link.is("threadedComment"))
        .find_map(|link| link.part.clone())
        .filter(|path| parts.has(path));
    let old = match &known {
        Some(path) => parts.text(path)?,
        None => format!(r#"<ThreadedComments xmlns="{NS}"/>"#),
    };
    let doc = Document::parse(&old).ok()?;
    let mut edits = Edits::new(&old);
    let mut left = 0_usize;
    for node in elements(doc.root_element()) {
        let at = node.attribute("ref").and_then(parse_cell_ref);
        if at.is_some_and(|at| changes.contains_key(&at)) {
            edits.remove(node);
        } else {
            left += 1;
        }
    }
    let mut new = String::new();
    for (&(row, col), posts) in changes {
        let at = format_cell_ref(row, col);
        let first = posts.first().map(|post| post.id.as_str());
        for (index, post) in posts.iter().enumerate() {
            new += &entry(&at, post, first.filter(|_| index > 0));
        }
    }
    if left == 0 && new.is_empty() {
        if let Some(path) = known {
            for link in links.iter().filter(|link| link.is("threadedComment")) {
                parts.unlink(sheet, &link.id)?;
            }
            parts.remove(&path)?;
        }
        return Some(());
    }
    let xml = edits.finish();
    let xml = appended(&xml, &new)?;
    match known {
        Some(path) => parts.put(&path, xml),
        None => {
            let path = parts.free("xl/threadedComments/threadedComment", "xml")?;
            parts.add(&path, THREAD_TYPE, xml)?;
            parts.link(sheet, THREAD, &path)?;
        }
    }
    Some(())
}

/// What older programs show instead of a conversation. The author of such a note leads newer
/// ones to the conversation.
fn notes(parts: &mut Parts<'_>, sheet: &str, changes: &Changes) -> Option<()> {
    let links = parts.links(sheet);
    let Some(path) = links
        .iter()
        .filter(|link| link.is("comments"))
        .find_map(|link| link.part.clone())
    else {
        return Some(());
    };
    let xml = parts.text(&path)?;
    let doc = Document::parse(&xml).ok()?;
    let root = doc.root_element();
    let authors = child(root, "authors")?;
    let names: Vec<_> = elements(authors)
        .map(|node| node.text().unwrap_or_default())
        .collect();
    let mut added: Vec<String> = Vec::new();
    let mut edits = Edits::new(&xml);
    for node in elements(child(root, "commentList")?) {
        let at = node.attribute("ref").and_then(parse_cell_ref);
        let Some(posts) = at.and_then(|at| changes.get(&at)) else {
            continue;
        };
        let number = node.attribute("authorId").and_then(|id| id.parse().ok());
        let old = number.and_then(|number: usize| names.get(number).copied());
        let wanted = match posts.first() {
            Some(post) => format!("tc={}", post.id),
            // It is a simple note again.
            None if old.is_some_and(|name| name.starts_with("tc=")) => "Jadawel".into(),
            None => continue,
        };
        let known = names.iter().position(|name| *name == wanted);
        let index = known.unwrap_or_else(|| {
            let new = added.iter().position(|name| *name == wanted);
            names.len()
                + new.unwrap_or_else(|| {
                    added.push(wanted.clone());
                    added.len() - 1
                })
        });
        if posts.is_empty() {
            edits.attribute(node, "authorId", Some(&index.to_string()));
            continue;
        }
        let mut text = OLDER.to_owned();
        for (number, post) in posts.iter().enumerate() {
            let label = if number == 0 { "Comment" } else { "Reply" };
            text += &format!("{label}:\n    {}\n", post.text);
        }
        let shape = node.attribute("shapeId").unwrap_or("0");
        let place = node.attribute("ref")?;
        edits.replace(
            node.range(),
            format!(
                r#"<comment xmlns="{MAIN}" ref="{place}" authorId="{index}" shapeId="{}"><text><t xml:space="preserve">{}</t></text></comment>"#,
                escape(shape),
                crate::table_xml::escape_xml_text(text.trim_end())
            ),
        );
    }
    let new: String = added
        .iter()
        .map(|name| format!(r#"<author xmlns="{MAIN}">{}</author>"#, escape(name)))
        .collect();
    edits.append(authors, &new);
    let new = edits.finish();
    parts.put(&path, new);
    Some(())
}

fn persons(parts: &mut Parts<'_>, people: &BTreeMap<String, CommentPerson>) -> Option<()> {
    let links = parts.links(BOOK);
    let known = links
        .iter()
        .filter(|link| link.is("person"))
        .find_map(|link| link.part.clone())
        .filter(|path| parts.has(path));
    let old = match &known {
        Some(path) => parts.text(path)?,
        None => format!(r#"<personList xmlns="{NS}"/>"#),
    };
    let doc = Document::parse(&old).ok()?;
    let there: Vec<_> = elements(doc.root_element())
        .filter_map(|node| Some(node.attribute("id")?.to_ascii_lowercase()))
        .collect();
    let new: String = people
        .iter()
        .filter(|(id, _)| !there.contains(id))
        .map(|(_, person)| {
            let name = escape(&person.name);
            let account = match person.account.is_empty() {
                true => name.clone(),
                false => escape(&person.account),
            };
            format!(
                r#"<person xmlns="{NS}" displayName="{name}" id="{}" userId="{account}" providerId="None"/>"#,
                escape(&person.id)
            )
        })
        .collect();
    if new.is_empty() {
        return Some(());
    }
    let xml = appended(&old, &new)?;
    match known {
        Some(path) => parts.put(&path, xml),
        None => {
            let path = parts.free("xl/persons/person", "xml")?;
            parts.add(&path, PERSON_TYPE, xml)?;
            parts.link(BOOK, PERSON, &path)?;
        }
    }
    Some(())
}
