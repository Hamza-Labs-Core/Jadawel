// SPDX-License-Identifier: MPL-2.0
//! Conversations about a cell: replies stay when the comment changes, and can be written,
//! changed, deleted and resolved.
mod package;

use jadawel_core::losses::{losses_on_save, ods_omissions, LossKind};
use jadawel_core::{parse_bytes, write_xlsx, EditSession, SecurityLimits};
use package::{Package, ARABIC, MAIN};

const BOOK: &str = "xl/workbook.xml";
const PEOPLE: &str = "xl/persons/person.xml";
const THREAD: &str = "xl/threadedComments/threadedComment1.xml";
const NS: &str = "http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments";
const LEE: &str = "{11111111-1111-1111-1111-111111111111}";
const NOOR: &str = "{22222222-2222-2222-2222-222222222222}";
const FIRST: &str = "{33333333-3333-3333-3333-333333333333}";
const REPLY: &str = "{44444444-4444-4444-4444-444444444444}";

/// A1 of the second sheet has a simple note, and B1 a question of Lee that Noor answered.
fn discussion() -> Package {
    let office = "http://schemas.microsoft.com/office/2017/10/relationships";
    let people = format!(
        r#"<personList xmlns="{NS}"><person displayName="Lee" id="{LEE}" userId="lee" providerId="local"/><person displayName="نور" id="{NOOR}" userId="noor" providerId="local"/></personList>"#
    );
    let thread = format!(
        r#"<ThreadedComments xmlns="{NS}"><threadedComment ref="B1" dT="2025-01-01T00:00:00Z" personId="{LEE}" id="{FIRST}"><text>One &amp; two</text></threadedComment><threadedComment ref="B1" dT="2025-01-02T00:00:00Z" personId="{NOOR}" id="{REPLY}" parentId="{FIRST}"><text>رد</text></threadedComment></ThreadedComments>"#
    );
    let vml = r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:shape id="_x0000_s1025"><x:ClientData ObjectType="Note"><x:Row>0</x:Row><x:Column>0</x:Column></x:ClientData></v:shape><v:shape id="_x0000_s1026"><x:ClientData ObjectType="Note"><x:Row>0</x:Row><x:Column>1</x:Column></x:ClientData></v:shape></xml>"#;
    let notes = format!(
        r#"<comments xmlns="{MAIN}"><authors><author>Sam</author><author>tc={FIRST}</author></authors><commentList><comment ref="A1" authorId="0"><text><t>A note</t></text></comment><comment ref="B1" authorId="1"><text><t>Older programs</t></text></comment></commentList></comments>"#
    );
    Package::new()
        .part(PEOPLE, "application/vnd.ms-excel.person+xml", people)
        .link(
            BOOK,
            "rId10",
            &format!("{office}/person"),
            "persons/person.xml",
        )
        .part(
            THREAD,
            "application/vnd.ms-excel.threadedcomments+xml",
            thread,
        )
        .link(
            ARABIC,
            "rId7",
            &format!("{office}/threadedComment"),
            "../threadedComments/threadedComment1.xml",
        )
        .before(ARABIC, "</worksheet>", r#"<legacyDrawing r:id="rId9"/>"#)
        .part(
            "xl/drawings/vmlDrawing1.vml",
            "application/vnd.openxmlformats-officedocument.vmlDrawing",
            vml,
        )
        .link(ARABIC, "rId9", "vmlDrawing", "../drawings/vmlDrawing1.vml")
        .part("xl/comments1.xml", "comments", notes)
        .link(ARABIC, "rId8", "comments", "../comments1.xml")
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("talk.xlsx"), &SecurityLimits::default()).unwrap()
}

/// Save into the opened file, or as a new one.
fn saved(e: &EditSession, fresh: bool) -> Package {
    let mut book = e.workbook().clone();
    if fresh {
        book.forget_source();
    }
    Package::read_all(&write_xlsx(&book).unwrap())
}

/// The author and the text of each entry.
fn posts(e: &EditSession, sheet: usize, col: u32) -> Vec<(String, String)> {
    let thread = e.workbook().comment_thread(sheet, 0, col);
    let posts = thread.posts.into_iter();
    posts.map(|post| (post.author, post.text)).collect()
}

fn said(all: &[(&str, &str)]) -> Vec<(String, String)> {
    let own = |(who, what): &(&str, &str)| (who.to_string(), what.to_string());
    all.iter().map(own).collect()
}

/// The identity, the parent and the state of each entry in the file, wherever it is.
fn entries(file: &Package) -> Vec<[String; 4]> {
    let mut parts = file.parts.iter();
    let part = parts.find(|(path, _)| path.starts_with("xl/threadedComments/"));
    let Some((path, _)) = part else {
        return Vec::new();
    };
    let doc = roxmltree::Document::parse(file.text(path)).unwrap();
    let nodes = doc
        .descendants()
        .filter(|n| n.has_tag_name((NS, "threadedComment")));
    nodes
        .map(|n| {
            ["ref", "id", "parentId", "done"].map(|key| n.attribute(key).unwrap_or("").to_owned())
        })
        .collect()
}

/// Every reply answers an entry that is there, and everybody who wrote one is in the list.
fn check(file: &Package) {
    let entries = entries(file);
    for [_, id, parent, _] in &entries {
        let is_there = |own: &[String; 4]| own[1] == *parent && own[2].is_empty();
        assert!(parent.is_empty() || entries.iter().any(is_there), "{id}");
    }
    for (path, data) in &file.parts {
        if !path.starts_with("xl/threadedComments/") {
            continue;
        }
        let doc = roxmltree::Document::parse(std::str::from_utf8(data).unwrap()).unwrap();
        for person in doc.descendants().filter_map(|n| n.attribute("personId")) {
            let mut others = file.parts.iter();
            let list = others.find(|(path, _)| path.starts_with("xl/persons/"));
            let list = std::str::from_utf8(list.unwrap().1).unwrap();
            assert!(list.contains(person), "{person} in {list}");
        }
    }
}

#[test]
fn a_changed_comment_keeps_its_replies() {
    for fresh in [false, true] {
        let mut e = open(&discussion().bytes());
        assert_eq!(
            posts(&e, 1, 1),
            said(&[("Lee", "One & two"), ("نور", "رد")])
        );
        // Another cell, the simple note beside it, and the first entry itself.
        e.set_cell_input(1, 4, 0, "7").unwrap();
        e.set_comment(1, 0, 0, Some("Another <note>")).unwrap();
        e.set_comment(1, 0, 1, Some("Changed & kept")).unwrap();
        let all = said(&[("Lee", "Changed & kept"), ("نور", "رد")]);
        assert_eq!(posts(&e, 1, 1), all);
        let file = saved(&e, fresh);
        check(&file);
        let found = entries(&file);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[1][2], found[0][1]);
        assert_eq!([&*found[0][1], &*found[1][1]], [FIRST, REPLY]);
        let again = open(&file.bytes());
        assert_eq!(posts(&again, 1, 1), all);
        assert_eq!(posts(&again, 1, 0)[0].1, "Another <note>");
        assert!(!again.workbook().comment_thread(1, 0, 0).is_conversation);
        assert!(e.undo() && e.undo());
        assert_eq!(
            posts(&e, 1, 1),
            said(&[("Lee", "One & two"), ("نور", "رد")])
        );
    }
}

#[test]
fn replies_are_written_changed_and_deleted_one_by_one() {
    for fresh in [false, true] {
        let mut e = open(&discussion().bytes());
        e.add_comment_post(1, 0, 1, "Lee", "Thanks").unwrap();
        e.add_comment_post(1, 0, 1, "سارة", "تمت\nالمراجعة")
            .unwrap();
        let mut all = said(&[
            ("Lee", "One & two"),
            ("نور", "رد"),
            ("Lee", "Thanks"),
            ("سارة", "تمت\nالمراجعة"),
        ]);
        assert_eq!(posts(&e, 1, 1), all);
        let file = saved(&e, fresh);
        check(&file);
        assert_eq!(entries(&file).len(), 4);
        let mut parts = file.parts.iter();
        let (_, people) = parts.find(|(p, _)| p.starts_with("xl/persons/")).unwrap();
        let people = std::str::from_utf8(people).unwrap();
        // Lee is still the same person.
        assert_eq!(people.matches("<person ").count(), 3, "{people}");

        let mut e = open(&file.bytes());
        assert_eq!(posts(&e, 1, 1), all);
        e.edit_comment_post(1, 0, 1, 2, "Many thanks").unwrap();
        e.delete_comment_post(1, 0, 1, 1).unwrap();
        let old = std::mem::take(&mut all);
        all = said(&[
            ("Lee", "One & two"),
            ("Lee", "Many thanks"),
            ("سارة", "تمت\nالمراجعة"),
        ]);
        assert_eq!(posts(&e, 1, 1), all);
        assert!(e.undo() && e.undo());
        assert_eq!(posts(&e, 1, 1), old);
        assert!(e.redo() && e.redo());
        let file = saved(&e, fresh);
        check(&file);
        let again = open(&file.bytes());
        assert_eq!(posts(&again, 1, 1), all);
        assert!(losses_on_save(again.workbook()).is_empty());
    }
}

#[test]
fn a_conversation_is_resolved_and_opened_again() {
    let mut e = open(&discussion().bytes());
    let is_resolved = |e: &EditSession| e.workbook().comment_thread(1, 0, 1).is_resolved();
    assert!(!is_resolved(&e));
    for resolved in [true, false, true] {
        e.resolve_comment(1, 0, 1, resolved).unwrap();
        for fresh in [false, true] {
            let file = saved(&e, fresh);
            check(&file);
            let done: Vec<_> = entries(&file)
                .into_iter()
                .map(|own| own[3].clone())
                .collect();
            // Only the first entry says it.
            assert_eq!(done[0] == "1", resolved);
            assert_ne!(done[1], "1");
            assert_eq!(is_resolved(&open(&file.bytes())), resolved);
        }
    }
    assert!(e.undo());
    assert!(!is_resolved(&e));
    let revision = e.revision();
    // Nothing to do, and a simple note has no such state.
    e.resolve_comment(1, 0, 1, false).unwrap();
    assert!(e.resolve_comment(1, 0, 0, true).is_err());
    assert_eq!(e.revision(), revision);
}

#[test]
fn a_reply_makes_a_conversation_of_a_note() {
    for fresh in [false, true] {
        let mut e = open(&discussion().bytes());
        e.add_comment_post(1, 0, 0, "Lee", "Why?").unwrap();
        let all = said(&[("Sam", "A note"), ("Lee", "Why?")]);
        let file = saved(&e, fresh);
        check(&file);
        assert_eq!(entries(&file).len(), 4);
        let again = open(&file.bytes());
        assert_eq!(posts(&again, 1, 0), all);
        assert!(again.workbook().comment_thread(1, 0, 0).is_conversation);
        assert_eq!(posts(&again, 1, 1).len(), 2);
        assert!(e.undo());
        assert_eq!(posts(&e, 1, 0), said(&[("Sam", "A note")]));
    }
}

#[test]
fn a_new_workbook_has_conversations_too() {
    let mut e = EditSession::new_blank(true);
    e.add_comment_post(0, 0, 2, "نور", "هل الرقم صحيح؟")
        .unwrap();
    e.add_comment_post(0, 0, 2, "Lee", "Yes").unwrap();
    e.resolve_comment(0, 0, 2, true).unwrap();
    let all = said(&[("نور", "هل الرقم صحيح؟"), ("Lee", "Yes")]);
    for _ in 0..2 {
        let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
        check(&file);
        e = open(&file.bytes());
        assert_eq!(posts(&e, 0, 2), all);
        assert!(e.workbook().comment_thread(0, 0, 2).is_resolved());
        // Older programs read a note with all of it.
        let note = file
            .parts
            .iter()
            .find(|(p, _)| p.starts_with("xl/comments"));
        let note = std::str::from_utf8(note.unwrap().1).unwrap();
        assert!(
            note.contains("هل الرقم صحيح؟") && note.contains("Yes"),
            "{note}"
        );
        e.set_cell_input(0, 5, 5, "1").unwrap();
    }
}

#[test]
fn a_deleted_comment_takes_its_replies_along() {
    for post in [None, Some(0)] {
        let mut e = open(&discussion().bytes());
        let done = match post {
            Some(post) => e.delete_comment_post(1, 0, 1, post),
            None => e.set_comment(1, 0, 1, None),
        };
        done.unwrap();
        assert!(posts(&e, 1, 1).is_empty());
        for fresh in [false, true] {
            let file = saved(&e, fresh);
            assert!(entries(&file).is_empty());
            let again = open(&file.bytes());
            assert!(posts(&again, 1, 1).is_empty());
            assert_eq!(posts(&again, 1, 0).len(), 1);
        }
        // A new comment does not bring the old replies back.
        e.set_comment(1, 0, 1, Some("New")).unwrap();
        assert_eq!(posts(&e, 1, 1).len(), 1);
        assert!(e.undo() && e.undo());
        assert_eq!(posts(&e, 1, 1).len(), 2);
    }
}

#[test]
fn conversations_move_with_their_cells() {
    let mut e = open(&discussion().bytes());
    e.add_comment_post(1, 0, 1, "Lee", "Third").unwrap();
    e.insert_cols(1, 0, 2).unwrap();
    assert!(posts(&e, 1, 1).is_empty());
    assert_eq!(posts(&e, 1, 3).len(), 3);
    for fresh in [false, true] {
        let file = saved(&e, fresh);
        check(&file);
        assert!(entries(&file).iter().all(|own| own[0] == "D1"));
        assert_eq!(posts(&open(&file.bytes()), 1, 3).len(), 3);
    }
}

#[test]
fn a_post_that_cannot_be_changes_nothing() {
    let mut e = open(&discussion().bytes());
    let revision = e.revision();
    assert!(e.add_comment_post(1, 0, 1, "Lee", "  ").is_err());
    assert!(e.add_comment_post(1, 0, 1, " ", "Text").is_err());
    assert!(e.edit_comment_post(1, 0, 1, 5, "Text").is_err());
    assert!(e.edit_comment_post(1, 0, 1, 1, "").is_err());
    assert!(e.delete_comment_post(1, 0, 1, 2).is_err());
    let long = "x".repeat(40_000);
    assert!(e.add_comment_post(1, 0, 1, "Lee", &long).is_err());
    assert_eq!(e.revision(), revision);
}

#[test]
fn an_open_document_says_that_it_loses_replies() {
    let mut e = EditSession::new_blank(false);
    e.set_comment(0, 0, 0, Some("Note")).unwrap();
    assert!(!ods_omissions(e.workbook()).contains(&LossKind::Comments));
    e.add_comment_post(0, 0, 0, "Lee", "Reply").unwrap();
    assert!(ods_omissions(e.workbook()).contains(&LossKind::Comments));
    // The file with the replies says it too.
    let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
    let book = parse_bytes(&file.bytes(), Some("a.xlsx"), &Default::default()).unwrap();
    assert!(ods_omissions(&book).contains(&LossKind::Comments));
}
