// SPDX-License-Identifier: MPL-2.0
//! Replies to a comment, and whether its conversation is resolved.
use super::*;
use crate::comment_thread::{CommentPost, CommentThread, MAX_POSTS};
use crate::custom_view::new_guid;

fn bad(text: &str) -> JadawelError {
    JadawelError::MalformedContent(text.into())
}

impl EditSession {
    fn thread_to_change(&self, index: usize, row: u32, col: u32) -> Result<CommentThread> {
        self.ensure_editable()?;
        self.check_coords(index, row, col)?;
        self.check_content_edit(index, MergedRange::clamped(row, col, row, col))?;
        self.check_permission(index, SheetPermission::Objects)?;
        Ok(self.wb.comment_thread(index, row, col))
    }

    /// Say something about a cell. The first entry is a new comment, and each other one is a
    /// reply. A simple note becomes the first entry of a conversation.
    pub fn add_comment_post(
        &mut self,
        index: usize,
        row: u32,
        col: u32,
        author: &str,
        text: &str,
    ) -> Result<()> {
        let mut thread = self.thread_to_change(index, row, col)?;
        let author = author.trim();
        if text.trim().is_empty() || author.is_empty() || author.encode_utf16().count() > 100 {
            return Err(bad("A reply needs a text and a name."));
        }
        check_text_length(text)?;
        if thread.posts.len() >= MAX_POSTS {
            return Err(JadawelError::SecurityLimit(
                "This conversation has too many replies.".into(),
            ));
        }
        let time = self.now().map(|now| now.format("%Y-%m-%dT%H:%M:%S.00"));
        thread.posts.push(CommentPost {
            author: author.to_owned(),
            time: time.map(|time| time.to_string()).unwrap_or_default(),
            text: text.to_owned(),
            ..CommentPost::default()
        });
        self.store_thread(index, (row, col), thread, "reply")
    }

    /// Change the text of one entry. The others stay as they are.
    pub fn edit_comment_post(
        &mut self,
        index: usize,
        row: u32,
        col: u32,
        post: usize,
        text: &str,
    ) -> Result<()> {
        let mut thread = self.thread_to_change(index, row, col)?;
        if text.trim().is_empty() {
            return Err(bad("A reply needs a text."));
        }
        check_text_length(text)?;
        if !thread.is_conversation && post == 0 && !thread.posts.is_empty() {
            return self.set_comment(index, row, col, Some(text));
        }
        let Some(own) = thread.posts.get_mut(post) else {
            return Err(bad("This reply is not there."));
        };
        if own.text == text {
            return Ok(());
        }
        own.text = text.to_owned();
        // A mention counts the letters of the old text.
        own.rest.clear();
        self.store_thread(index, (row, col), thread, "edit")
    }

    /// Delete one reply. The first entry goes with all of its replies, as in Excel, because
    /// nothing would be left that they answer.
    pub fn delete_comment_post(
        &mut self,
        index: usize,
        row: u32,
        col: u32,
        post: usize,
    ) -> Result<()> {
        let mut thread = self.thread_to_change(index, row, col)?;
        if post >= thread.posts.len() {
            return Err(bad("This reply is not there."));
        }
        if post == 0 {
            return self.set_comment(index, row, col, None);
        }
        thread.posts.remove(post);
        self.store_thread(index, (row, col), thread, "delete")
    }

    /// Mark a conversation as resolved, or open it again.
    pub fn resolve_comment(
        &mut self,
        index: usize,
        row: u32,
        col: u32,
        resolved: bool,
    ) -> Result<()> {
        let mut thread = self.thread_to_change(index, row, col)?;
        if !thread.is_conversation {
            return Err(bad("Only a conversation can be resolved."));
        }
        if thread.is_resolved() == resolved {
            return Ok(());
        }
        thread.posts[0].done = resolved;
        self.store_thread(index, (row, col), thread, "resolve")
    }

    fn store_thread(
        &mut self,
        index: usize,
        at: (u32, u32),
        mut thread: CommentThread,
        action: &'static str,
    ) -> Result<()> {
        // The comments of a copied sheet are other ones than those of its original.
        let sheet = &self.wb.sheets[index];
        let is_copy = sheet.copied.is_some() && !sheet.threads.contains_key(&at);
        let place = format!("{index}:{}:{}", at.0, at.1);
        let mut own: Vec<String> = Vec::new();
        for post in 0..thread.posts.len() {
            let one = &mut thread.posts[post];
            if one.id.is_empty() || is_copy {
                let is_used = |id: &str| self.wb.has_post(id) || own.iter().any(|own| own == id);
                one.id = new_guid(&["post", &place, &one.author, &one.time], is_used);
            }
            own.push(one.id.clone());
            if one.person.is_empty() {
                let known = self.wb.person_of(&one.author);
                let new = || new_guid(&["person", &one.author], |_| false);
                one.person = known.unwrap_or_else(new);
            }
        }
        if self.wb.sheets[index].get_cell(at.0, at.1).is_none()
            && self.total_cells() >= self.wb.max_cells()
        {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".into(),
            ));
        }
        tracing::info!(
            action,
            reply_count = thread.posts.len() - 1,
            resolved = thread.is_resolved(),
            "changed a conversation"
        );
        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[index];
        // The older form of the file has the first entry as a note.
        sheet
            .comments
            .insert(at, thread.posts[0].text.as_str().into());
        sheet.threads.insert(at, thread.posts.into());
        if sheet.get_cell(at.0, at.1).is_none() {
            sheet.set_cell(at.0, at.1, Cell::default());
        }
        sheet.has_comments = true;
        Ok(())
    }
}
