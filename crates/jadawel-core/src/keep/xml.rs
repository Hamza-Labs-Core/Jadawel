// SPDX-License-Identifier: MPL-2.0
//! Small changes to XML that leave everything else as it was written.
use std::ops::Range;

use roxmltree::Node;

pub(super) use crate::table_xml::escape_xml_attr as escape;

/// Changes to one text, applied together.
pub(crate) struct Edits<'a> {
    xml: &'a str,
    list: Vec<(Range<usize>, String)>,
}

impl<'a> Edits<'a> {
    pub fn new(xml: &'a str) -> Self {
        Self {
            xml,
            list: Vec::new(),
        }
    }

    pub fn replace(&mut self, range: Range<usize>, with: impl Into<String>) {
        self.list.push((range, with.into()));
    }

    pub fn remove(&mut self, node: Node<'_, '_>) {
        self.replace(node.range(), "");
    }

    /// Set or remove an attribute without a namespace.
    pub fn attribute(&mut self, node: Node<'_, '_>, name: &str, value: Option<&str>) {
        match (node.attribute_node(name), value) {
            (Some(old), Some(new)) if old.value() == new => {}
            (Some(old), Some(new)) => self.replace(old.range_value(), escape(new)),
            (Some(old), None) => self.replace(old.range(), ""),
            (None, Some(new)) => {
                let start = node.range().start + 1;
                let at = start + tag_name(&self.xml[start..]).len();
                self.replace(at..at, format!(" {name}=\"{}\"", escape(new)));
            }
            (None, None) => {}
        }
    }

    /// Replace the text of an element that has some and no other elements.
    pub fn text(&mut self, node: Node<'_, '_>, text: &str) {
        if let (Some(first), Some(last)) = (node.first_child(), node.last_child()) {
            let text = crate::table_xml::escape_xml_text(text);
            self.replace(first.range().start..last.range().end, text);
        }
    }

    pub fn into_list(self) -> Vec<(Range<usize>, String)> {
        self.list
    }

    /// Add to the end of an element. Call it once for each element.
    pub fn append(&mut self, node: Node<'_, '_>, xml: &str) {
        self.append_in(node.range(), xml);
    }

    /// The same for an element at this place in the text.
    pub fn append_in(&mut self, range: Range<usize>, xml: &str) {
        if xml.is_empty() {
            return;
        }
        let text = &self.xml[range.clone()];
        if text.ends_with("/>") {
            let name = tag_name(&text[1..]);
            self.replace(range.end - 2..range.end, format!(">{xml}</{name}>"));
        } else {
            let at = range.start + text.rfind("</").unwrap_or(text.len());
            self.replace(at..at, xml);
        }
    }

    pub fn finish(self) -> String {
        let all = 0..self.xml.len();
        self.finish_part(all)
    }

    /// Only this part of the text, with the changes in it.
    pub fn finish_part(self, part: Range<usize>) -> String {
        self.apply(part, None).0
    }

    /// The text in front of this place and behind it, with the changes there. `None` if the
    /// place is gone with something around it.
    pub fn finish_around(mut self, place: Range<usize>) -> Option<(String, String)> {
        self.replace(place.clone(), "");
        let all = 0..self.xml.len();
        let (mut before, at) = self.apply(all, Some(place));
        let after = before.split_off(at?);
        Some((before, after))
    }

    /// The part with the changes, and where in it the change at `wanted` is.
    fn apply(
        mut self,
        part: Range<usize>,
        wanted: Option<Range<usize>>,
    ) -> (String, Option<usize>) {
        // What is added in front of an element comes before a change to the element.
        self.list.sort_by_key(|(range, _)| (range.start, range.end));
        let mut out = String::with_capacity(part.len());
        let mut found = None;
        let mut at = part.start;
        for (range, with) in self.list {
            // Something inside an element that is already gone.
            if range.start < at {
                continue;
            }
            out.push_str(&self.xml[at..range.start]);
            if wanted.as_ref() == Some(&range) {
                found = Some(out.len());
            }
            out.push_str(&with);
            at = range.end;
        }
        out.push_str(&self.xml[at..part.end]);
        (out, found)
    }
}

/// The name at the start, with its prefix.
pub(crate) fn tag_name(xml: &str) -> &str {
    let end = xml.find(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>'));
    &xml[..end.unwrap_or(xml.len())]
}

/// The length of the tag at the start.
pub(crate) fn tag_len(xml: &str) -> usize {
    let mut quote = None;
    for (at, byte) in xml.bytes().enumerate() {
        match (quote, byte) {
            (Some(q), b) if q == b => quote = None,
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'>') => return at + 1,
            _ => {}
        }
    }
    xml.len()
}

/// Whether a tag says itself what a namespace is. XML does not allow it twice.
pub(crate) fn declares(tag: &str, name: &str) -> bool {
    tag.match_indices(name).any(|(at, _)| {
        tag[..at].ends_with(|c: char| c.is_ascii_whitespace())
            && tag[at + name.len()..].trim_start().starts_with('=')
    })
}

/// Make an element without a prefix right for a place inside `root`.
pub(super) fn adopt(xml: &str, root: Node<'_, '_>) -> String {
    let is_known = root.default_namespace() == Some(super::MAIN);
    if is_known || xml.is_empty() || declares(&xml[..tag_len(xml)], "xmlns") {
        return xml.to_owned();
    }
    let at = 1 + tag_name(&xml[1..]).len();
    format!(r#"{} xmlns="{}"{}"#, &xml[..at], super::MAIN, &xml[at..])
}

/// Where an element belongs among the children of `root`, which are in the order of
/// `names`. What is not in the list stays behind the element in front of it.
pub(super) fn place(root: Node<'_, '_>, names: &[&str], name: &str) -> usize {
    let rank = |name: &str| names.iter().position(|n| *n == name);
    let own = rank(name);
    let known = |node: Node<'_, '_>| {
        let mut inside = node.descendants().filter(|n| n.is_element());
        inside.find_map(|n| rank(n.tag_name().name()))
    };
    let next = elements(root).find(|node| known(*node).is_some_and(|other| Some(other) > own));
    match next {
        Some(node) => node.range().start,
        None => {
            let range = root.range();
            let text = raw(root);
            range.start + text.rfind("</").unwrap_or(text.len())
        }
    }
}

pub(crate) fn raw<'a>(node: Node<'a, '_>) -> &'a str {
    &node.document().input_text()[node.range()]
}

pub(crate) fn elements<'a, 'i>(node: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children().filter(|n| n.is_element())
}

pub(crate) fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    elements(node).find(|n| n.tag_name().name() == name)
}

pub(crate) fn is_on(value: Option<&str>) -> bool {
    matches!(value, Some("1" | "true"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_leave_the_rest_alone() {
        let xml = r#"<a:x  one = '1' two="2"><b/><c>t</c></a:x>"#;
        let xml = xml.replace("<a:x ", r#"<a:x xmlns:a="urn:a" "#);
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let root = doc.root_element();
        let mut edits = Edits::new(&xml);
        edits.attribute(root, "one", Some("<"));
        edits.attribute(root, "two", None);
        edits.attribute(root, "three", Some("3"));
        edits.append(child(root, "b").unwrap(), "<d/>");
        edits.append(root, "<e/>");
        edits.remove(child(root, "c").unwrap());
        assert_eq!(
            edits.finish(),
            r#"<a:x three="3" xmlns:a="urn:a"  one = '&lt;' ><b><d/></b><e/></a:x>"#
        );
        assert_eq!(tag_len("<a b='>' c=\">\"/>x"), 16);
    }
}
