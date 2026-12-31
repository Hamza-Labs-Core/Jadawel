// SPDX-License-Identifier: MPL-2.0
//! A comment with its replies. Never log what somebody wrote, or who.
use std::collections::BTreeSet;
use std::sync::Arc;

use roxmltree::Node;

use crate::keep::{child, elements, is_on, Comments};
use crate::model::{Sheet, Workbook};

/// The most entries of one conversation.
pub const MAX_POSTS: usize = 1_000;

/// Somebody who writes in a workbook or is mentioned there. Two people can have one name.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct CommentPerson {
    /// The identity that conversations have.
    pub id: String,
    pub name: String,
    /// What the account of this person is called, which tells people with one name apart.
    pub account: String,
}

impl std::fmt::Debug for CommentPerson {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CommentPerson({} bytes)", self.name.len())
    }
}

/// A part of a text such as `@Lee` that stands for a person.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct CommentMention {
    /// The identity of the person.
    pub person: String,
    /// Its own identity in the file. A new one has none.
    pub(crate) id: String,
    /// Where it starts and how long it is with its sign, in UTF-16 units as files count them.
    pub start: usize,
    pub length: usize,
}

impl std::fmt::Debug for CommentMention {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CommentMention({}, {})", self.start, self.length)
    }
}

impl CommentMention {
    /// The mention of a person whose sign and name start here.
    pub fn new(person: &CommentPerson, start: usize) -> Self {
        Self {
            person: person.id.clone(),
            id: String::new(),
            start,
            length: 1 + person.name.encode_utf16().count(),
        }
    }

    /// Whether the text has the sign of a mention there.
    pub(crate) fn fits(&self, text: &str) -> bool {
        let units: Vec<u16> = text.encode_utf16().collect();
        let end = self.start.checked_add(self.length);
        self.length > 1
            && end.is_some_and(|end| end <= units.len())
            && units.get(self.start) == Some(&u16::from(b'@'))
    }
}

/// The mentions that a text still has after somebody changed it. Those behind the change move
/// along, and those that the change touches are gone.
pub fn keep_mentions(old: &str, mentions: &[CommentMention], new: &str) -> Vec<CommentMention> {
    if mentions.is_empty() || old == new {
        return mentions.to_vec();
    }
    let old: Vec<u16> = old.encode_utf16().collect();
    let new: Vec<u16> = new.encode_utf16().collect();
    let front = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let most = old.len().min(new.len()) - front;
    let ends = old.iter().rev().zip(new.iter().rev()).take(most);
    let back = ends.take_while(|(a, b)| a == b).count();
    let kept = mentions.iter().filter_map(|own| {
        let end = own.start.checked_add(own.length)?;
        let mut own = own.clone();
        if end <= front {
            return Some(own);
        }
        let is_behind = end <= old.len() && own.start >= old.len() - back;
        own.start = (own.start + new.len()).checked_sub(old.len())?;
        is_behind.then_some(own)
    });
    kept.collect()
}

/// One entry of a conversation. The first one is the comment itself.
#[derive(Clone, Default, PartialEq)]
pub struct CommentPost {
    /// Its identity in the file. A simple note has none.
    pub(crate) id: String,
    pub(crate) person: String,
    pub author: String,
    /// When it was written, as the file says it.
    pub time: String,
    pub text: String,
    /// Only the first entry says whether the conversation is resolved.
    pub(crate) done: bool,
    /// Who is mentioned in the text.
    pub mentions: Vec<CommentMention>,
}

impl std::fmt::Debug for CommentPost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CommentPost({} bytes)", self.text.len())
    }
}

/// The entries of a cell in their order.
pub(crate) type Posts = Arc<[CommentPost]>;

impl CommentPost {
    /// The entry with its author and time, as a cell shows it.
    pub fn line(&self) -> String {
        let mark = match crate::text::is_rtl_text(&self.text) {
            true => "\u{200f}",
            false => "",
        };
        let labels = [&self.author, &self.time].into_iter();
        let labels = labels.filter(|s| !s.is_empty());
        let labels: String = labels.map(|s| format!("{s} · ")).collect();
        format!("{mark}{labels}{}", self.text)
    }

    pub(crate) fn read(node: Node<'_, '_>, author: &str, text: &str) -> Self {
        let value = |name| node.attribute(name).unwrap_or_default().to_owned();
        // Files can have any prefix in front of the names of these elements.
        let mentions = child(node, "mentions").into_iter().flat_map(elements);
        let mentions = mentions.filter_map(|own| {
            let number = |name| own.attribute(name)?.parse::<usize>().ok();
            Some(CommentMention {
                person: own.attribute("mentionpersonId")?.to_owned(),
                id: own.attribute("mentionId").unwrap_or_default().to_owned(),
                start: number("startIndex")?,
                length: number("length")?,
            })
        });
        Self {
            id: value("id"),
            person: value("personId"),
            author: author.to_owned(),
            time: value("dT"),
            text: text.to_owned(),
            done: is_on(node.attribute("done")),
            mentions: mentions.collect(),
        }
    }

    /// Give the entry another text. Mentions that are still in it stay.
    pub(crate) fn set_text(&mut self, text: &str) {
        self.mentions = keep_mentions(&self.text, &self.mentions, text);
        self.text = text.to_owned();
    }
}

/// What is said about a cell.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommentThread {
    pub posts: Vec<CommentPost>,
    /// A conversation can have replies and be resolved. A simple note becomes one with its
    /// first reply.
    pub is_conversation: bool,
}

impl CommentThread {
    pub fn is_resolved(&self) -> bool {
        self.posts.first().is_some_and(|post| post.done)
    }
}

impl Workbook {
    /// The comment of a cell and its replies. Without a comment there are no posts.
    pub fn comment_thread(&self, index: usize, row: u32, col: u32) -> CommentThread {
        let Some(sheet) = self.sheets.get(index) else {
            return CommentThread::default();
        };
        let at = (row, col);
        let own = sheet.comments.get(&at);
        if own.is_some_and(|text| text.is_empty()) {
            return CommentThread::default();
        }
        if let Some(posts) = sheet.threads.get(&at).filter(|posts| !posts.is_empty()) {
            return CommentThread {
                posts: posts.to_vec(),
                is_conversation: true,
            };
        }
        let original = match sheet.threads.contains_key(&at) {
            true => None,
            false => original(self, sheet, at),
        };
        if let Some(mut posts) = original {
            if let (Some(text), Some(post)) = (own, posts.first_mut()) {
                post.set_text(text);
            }
            let is_conversation = posts.first().is_some_and(|post| !post.id.is_empty());
            return CommentThread {
                posts,
                is_conversation,
            };
        }
        let author = sheet.note_authors.get(&at);
        let posts = own.map(|text| CommentPost {
            author: author.map_or("Jadawel", |name| &**name).to_owned(),
            text: text.to_string(),
            ..CommentPost::default()
        });
        CommentThread {
            posts: posts.into_iter().collect(),
            is_conversation: false,
        }
    }

    /// Everybody who has an identity in this workbook, sorted by name. Two people with one name
    /// are two.
    pub fn comment_people(&self) -> Vec<CommentPerson> {
        let mut all: Vec<CommentPerson> = self.people.to_vec();
        let mut known: BTreeSet<String> = all.iter().map(|own| own.id.to_lowercase()).collect();
        let kept = self.sheets.iter().filter_map(|sheet| sheet.kept.as_ref());
        let old = kept.flat_map(|kept| kept.comments.threads.values().flatten());
        let new = self.sheets.iter().flat_map(|sheet| sheet.threads.values());
        for post in old.chain(new.flat_map(|posts| posts.iter())) {
            let is_named = !post.person.is_empty() && !post.author.is_empty();
            if is_named && known.insert(post.person.to_lowercase()) {
                all.push(CommentPerson {
                    id: post.person.clone(),
                    name: post.author.clone(),
                    account: String::new(),
                });
            }
        }
        all.sort_by(|a, b| (&a.name, &a.account, &a.id).cmp(&(&b.name, &b.account, &b.id)));
        all
    }

    /// The identity of somebody with this name. `None` if nobody has it, or if several people
    /// do: then nobody can say which one of them it is.
    pub(crate) fn person_of(&self, author: &str) -> Option<String> {
        let people = self.comment_people();
        let mut own = people.iter().filter(|person| person.name == author);
        let first = own.next()?;
        own.next().is_none().then(|| first.id.clone())
    }

    pub(crate) fn has_post(&self, id: &str) -> bool {
        let kept = self.sheets.iter().filter_map(|sheet| sheet.kept.as_ref());
        let old = kept.flat_map(|kept| kept.comments.threads.values().flatten());
        let new = self.sheets.iter().flat_map(|sheet| sheet.threads.values());
        old.chain(new.flat_map(|posts| posts.iter()))
            .any(|post| post.id.eq_ignore_ascii_case(id))
    }
}

fn original(wb: &Workbook, sheet: &Sheet, at: (u32, u32)) -> Option<Vec<CommentPost>> {
    let threads = &sheet.kept.as_ref()?.comments.threads;
    if wb.steps.is_empty() && sheet.copied.is_none() {
        return threads.get(&at).cloned();
    }
    threads
        .iter()
        .find(|(from, _)| Comments::current(wb, sheet, **from) == Some(at))
        .map(|(_, posts)| posts.clone())
}
