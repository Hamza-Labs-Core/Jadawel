// SPDX-License-Identifier: MPL-2.0
//! A comment with its replies. Never log what somebody wrote, or who.
use std::sync::Arc;

use roxmltree::Node;

use crate::keep::{elements, is_on, raw, Comments};
use crate::model::{Sheet, Workbook};

/// The most entries of one conversation.
pub const MAX_POSTS: usize = 1_000;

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
    /// Who is mentioned, and what newer programs add.
    pub(crate) rest: String,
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
        // Other elements can have names that are explained elsewhere in the file.
        let rest = elements(node)
            .map(raw)
            .filter(|xml| xml.starts_with("<mentions"));
        Self {
            id: value("id"),
            person: value("personId"),
            author: author.to_owned(),
            time: value("dT"),
            text: text.to_owned(),
            done: is_on(node.attribute("done")),
            rest: rest.collect(),
        }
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
                if post.text != **text {
                    post.text = text.to_string();
                    post.rest.clear();
                }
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

    /// The identity of somebody who has written in this workbook already.
    pub(crate) fn person_of(&self, author: &str) -> Option<String> {
        let kept = self.sheets.iter().filter_map(|sheet| sheet.kept.as_ref());
        let old = kept.flat_map(|kept| kept.comments.threads.values().flatten());
        let new = self.sheets.iter().flat_map(|sheet| sheet.threads.values());
        old.chain(new.flat_map(|posts| posts.iter()))
            .find(|post| post.author == author && !post.person.is_empty())
            .map(|post| post.person.clone())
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
