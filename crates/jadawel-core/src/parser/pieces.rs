// SPDX-License-Identifier: MPL-2.0
//! Large parts of a file, read a few rows at a time.
//!
//! The tree of a part takes many times the room of its text. In a workbook with millions of
//! cells nearly all of that are rows, or the texts of cells, that are looked at once and in
//! order. So the runs of such elements are cut out of a large part. What is left is read as
//! one document, and the runs in pieces of about a megabyte, each inside the same elements as
//! in the file. The whole text goes through the same checks as a part that is read at once,
//! and its nodes are counted, before anything is made of it.
use std::borrow::Cow;
use std::ops::Range;

use roxmltree::{Document, Node, ParsingOptions};

use crate::error::{JadawelError, Result};
use crate::security::{check_xml, parse_xml_safe, SecurityLimits};

/// Whether the element with this name belongs to a run, by the names of the elements around
/// it. All names are without a prefix, and the root comes first.
pub(crate) type IsRow = fn(&[&str], &str) -> bool;

/// The rows of a sheet in an Excel workbook.
pub(crate) fn is_sheet_row(around: &[&str], name: &str) -> bool {
    name == "row" && around == ["worksheet", "sheetData"]
}

/// The texts that the cells of an Excel workbook share.
pub(crate) fn is_shared_string(around: &[&str], name: &str) -> bool {
    name == "si" && around == ["sst"]
}

/// The rows of a table in an OpenDocument spreadsheet, also in groups.
pub(crate) fn is_table_row(around: &[&str], name: &str) -> bool {
    let is_group = |name: &&&str| {
        matches!(
            **name,
            "table-row-group" | "table-header-rows" | "table-rows"
        )
    };
    let groups = around.iter().rev().take_while(is_group).count();
    name == "table-row"
        && matches!(
            &around[..around.len() - groups],
            [
                "document-content" | "document",
                "body",
                "spreadsheet",
                "table"
            ]
        )
}

struct Sizes {
    /// Smaller parts are read at once.
    part: usize,
    /// Shorter runs stay where they are.
    run: usize,
    /// A piece ends after the row that reaches this.
    piece: usize,
}

const SIZES: Sizes = Sizes {
    part: 4 * 1024 * 1024,
    run: 64 * 1024,
    piece: 1024 * 1024,
};
/// The tags around a run are repeated for each piece.
const MAX_TAGS_AROUND: usize = 64 * 1024;
/// What stands for a run. Only its place says which one, because a file can say this too.
const MARK: &str = "<?rows?>";

/// Rows next to each other.
#[derive(Debug)]
struct Run {
    range: Range<usize>,
    /// Where the pieces start.
    starts: Vec<usize>,
    /// The start and the end tags of all elements around it.
    open: String,
    close: String,
    depth: usize,
    /// The place of its mark in the shell.
    mark: usize,
}

/// The text of a part, and the runs that are read on their own.
pub(crate) struct Pieces<'a> {
    part: &'a str,
    xml: &'a str,
    /// The text without the runs.
    shell: Cow<'a, str>,
    runs: Vec<Run>,
    limits: SecurityLimits,
}

impl<'a> Pieces<'a> {
    pub fn new(
        part: &'a str,
        xml: &'a str,
        is_row: IsRow,
        limits: &SecurityLimits,
    ) -> Result<Self> {
        Self::with_sizes(part, xml, is_row, limits, &SIZES)
    }

    fn with_sizes(
        part: &'a str,
        xml: &'a str,
        is_row: IsRow,
        limits: &SecurityLimits,
        sizes: &Sizes,
    ) -> Result<Self> {
        let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
        let mut out = Self {
            part,
            xml,
            shell: xml.into(),
            runs: Vec::new(),
            limits: limits.clone(),
        };
        if xml.len() <= sizes.part {
            return Ok(out);
        }
        check_xml(part, xml, limits)?;
        let most = limits.max_streamed_nodes.max(limits.max_xml_nodes);
        let (nodes, runs) = runs(xml, is_row, sizes, most);
        if nodes > most {
            tracing::warn!(bytes = xml.len(), most, "a part has too many XML nodes");
            return Err(JadawelError::SecurityLimit(format!(
                "XML node count exceeds limit {most} in {part}"
            )));
        }
        // Damaged text goes to the parser as it is, which says what is wrong with it.
        out.runs = runs.unwrap_or_default();
        if out.runs.is_empty() {
            return Ok(out);
        }
        let mut shell = String::new();
        let mut at = 0;
        for run in &mut out.runs {
            shell.push_str(&xml[at..run.range.start]);
            run.mark = shell.len();
            shell.push_str(MARK);
            at = run.range.end;
        }
        shell.push_str(&xml[at..]);
        tracing::debug!(
            bytes = xml.len(),
            nodes,
            runs = out.runs.len(),
            pieces = out.runs.iter().map(|run| run.starts.len()).sum::<usize>(),
            left = shell.len(),
            "reading a large part in pieces"
        );
        out.shell = shell.into();
        Ok(out)
    }

    /// The part without its runs. [`Self::each`] finds them again in this document.
    pub fn document(&self) -> Result<Document<'_>> {
        parse_xml_safe(self.part, &self.shell, &self.limits)
    }

    /// The whole text, without a byte order mark.
    pub fn text(&self) -> &'a str {
        self.xml
    }

    /// The place in the text for one in [`Self::document`].
    pub fn origin(&self, place: Range<usize>) -> Range<usize> {
        let find = |at: usize| {
            let before = self.runs.iter().take_while(|run| run.mark < at);
            before.fold(at, |at, run| at + run.range.len() - MARK.len())
        };
        find(place.start)..find(place.end)
    }

    fn run(&self, node: Node<'_, '_>) -> Option<&Run> {
        if !node.is_pi() || self.runs.is_empty() {
            return None;
        }
        let at = node.range().start;
        let found = self.runs.binary_search_by_key(&at, |run| run.mark);
        found.ok().map(|index| &self.runs[index])
    }

    /// Whether this node stands for a run of rows.
    pub fn is_run(&self, node: Node<'_, '_>) -> bool {
        self.run(node).is_some()
    }

    /// Go through the elements in this one in order, also those of its runs.
    pub fn each(
        &self,
        node: Node<'_, '_>,
        see: &mut dyn FnMut(Node<'_, '_>) -> Result<()>,
    ) -> Result<()> {
        for child in node.children() {
            self.visit(child, &mut |child, _| see(child))?;
        }
        Ok(())
    }

    /// The same with the place of each element in [`Self::text`].
    pub fn each_with_place(
        &self,
        node: Node<'_, '_>,
        see: &mut dyn FnMut(Node<'_, '_>, Range<usize>) -> Result<()>,
    ) -> Result<()> {
        for child in node.children() {
            self.visit(child, see)?;
        }
        Ok(())
    }

    /// Go to this node if it is an element, or to all rows of the run that it stands for.
    pub fn visit(
        &self,
        node: Node<'_, '_>,
        see: &mut dyn FnMut(Node<'_, '_>, Range<usize>) -> Result<()>,
    ) -> Result<()> {
        if node.is_element() {
            return see(node, self.origin(node.range()));
        }
        let Some(run) = self.run(node) else {
            return Ok(());
        };
        let ends = run.starts.iter().skip(1).copied();
        let ends = ends.chain([run.range.end]);
        for (&start, end) in run.starts.iter().zip(ends) {
            let text = [&run.open, &self.xml[start..end], &run.close].concat();
            let options = ParsingOptions {
                allow_dtd: false,
                nodes_limit: u32::try_from(self.limits.max_xml_nodes).unwrap_or(u32::MAX),
                ..ParsingOptions::default()
            };
            let damaged = |message: String| JadawelError::MalformedXml {
                part: self.part.to_owned(),
                message,
            };
            let doc = Document::parse_with_options(&text, options)
                .map_err(|error| damaged(error.to_string()))?;
            let mut around = doc.root_element();
            for _ in 1..run.depth {
                let inner = around.first_element_child();
                around = inner.ok_or_else(|| damaged("rows without a sheet".into()))?;
            }
            for row in around.children().filter(Node::is_element) {
                let place = row.range();
                let from = start + place.start - run.open.len();
                see(row, from..from + place.len())?;
            }
        }
        Ok(())
    }
}

struct Tag<'a> {
    /// With its prefix.
    name: &'a str,
    range: Range<usize>,
    opens: bool,
    closes: bool,
}

/// Goes through the tags of a text, and counts its nodes.
struct Tags<'a> {
    xml: &'a str,
    at: usize,
    nodes: usize,
}

struct Damaged;

impl<'a> Tags<'a> {
    fn read(&mut self) -> std::result::Result<Option<Tag<'a>>, Damaged> {
        loop {
            let rest = &self.xml[self.at..];
            let Some(text) = rest.find('<') else {
                self.nodes += usize::from(!rest.is_empty());
                self.at = self.xml.len();
                return Ok(None);
            };
            self.nodes += usize::from(text > 0);
            let start = self.at + text;
            let tag = &rest[text..];
            let special = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")];
            let special = special.iter().find(|(open, _)| tag.starts_with(open));
            if let Some((open, close)) = special {
                let len = tag[open.len()..].find(close).ok_or(Damaged)?;
                self.nodes += 1;
                self.at = start + open.len() + len + close.len();
                continue;
            }
            let bytes = tag.as_bytes();
            let mut quote = None;
            let end = bytes.iter().position(|&byte| {
                match quote {
                    Some(open) if open == byte => quote = None,
                    None if matches!(byte, b'"' | b'\'') => quote = Some(byte),
                    None if byte == b'>' => return true,
                    _ => {}
                }
                false
            });
            let end = end.ok_or(Damaged)?;
            let closes = tag.starts_with("</");
            let name = &tag[1 + usize::from(closes)..end];
            let name = name
                .split(|c: char| c.is_ascii_whitespace() || c == '/')
                .next();
            let name = name.filter(|name| !name.is_empty()).ok_or(Damaged)?;
            self.nodes += usize::from(!closes);
            self.at = start + end + 1;
            return Ok(Some(Tag {
                name,
                range: start..self.at,
                opens: !closes,
                closes: closes || bytes[end - 1] == b'/',
            }));
        }
    }
}

fn local(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, name)| name)
}

/// The number of nodes in a text, and its runs unless it is damaged. The count stops soon
/// after `most`.
fn runs(xml: &str, is_row: IsRow, sizes: &Sizes, most: usize) -> (usize, Option<Vec<Run>>) {
    let mut tags = Tags {
        xml,
        at: 0,
        nodes: 0,
    };
    let runs = find_runs(&mut tags, is_row, sizes, most);
    (tags.nodes, runs.ok())
}

fn find_runs(
    tags: &mut Tags<'_>,
    is_row: IsRow,
    sizes: &Sizes,
    most: usize,
) -> std::result::Result<Vec<Run>, Damaged> {
    let mut found = Vec::new();
    // The elements that are open: their names, and their start tags.
    let mut around: Vec<&str> = Vec::new();
    let mut open: Vec<Tag<'_>> = Vec::new();
    let mut run: Option<Run> = None;
    let xml = tags.xml;
    while let Some(tag) = tags.read()? {
        if tags.nodes > most {
            return Err(Damaged);
        }
        let mut finish = |run: &mut Option<Run>, open: &[Tag<'_>]| {
            let long = |run: &Run| run.range.len() >= sizes.run.max(1);
            let Some(mut run) = run.take().filter(long) else {
                return;
            };
            let open = &open[..run.depth];
            if open.iter().map(|tag| tag.range.len()).sum::<usize>() > MAX_TAGS_AROUND {
                return;
            }
            run.open = open.iter().map(|tag| &xml[tag.range.clone()]).collect();
            let close = open.iter().rev().map(|tag| format!("</{}>", tag.name));
            run.close = close.collect();
            found.push(run);
        };
        if tag.opens {
            let name = local(tag.name);
            if is_row(&around, name) {
                match &mut run {
                    Some(run) => {
                        let piece = run.starts.last().copied().unwrap_or(run.range.start);
                        if tag.range.start - piece >= sizes.piece {
                            run.starts.push(tag.range.start);
                        }
                    }
                    None => {
                        run = Some(Run {
                            range: tag.range.start..tag.range.start,
                            starts: vec![tag.range.start],
                            open: String::new(),
                            close: String::new(),
                            depth: open.len(),
                            mark: 0,
                        });
                    }
                }
            } else if name == "table" {
                // A sheet inside of a cell is found from the outside, so its row stays.
                if let Some(run) = &mut run {
                    let end = run.range.end;
                    run.starts.retain(|&start| start < end);
                }
                finish(&mut run, &open);
            } else if run.as_ref().is_some_and(|run| run.depth == open.len()) {
                finish(&mut run, &open);
            }
            around.push(name);
            open.push(tag);
            if !open.last().is_some_and(|tag| tag.closes) {
                continue;
            }
            around.pop();
            let tag = open.pop().ok_or(Damaged)?;
            if let Some(run) = run.as_mut().filter(|run| run.depth == open.len()) {
                run.range.end = tag.range.end;
            }
            continue;
        }
        if run.as_ref().is_some_and(|run| run.depth == open.len()) {
            finish(&mut run, &open);
        }
        around.pop();
        if open.pop().is_none_or(|start| start.name != tag.name) {
            return Err(Damaged);
        }
        if let Some(run) = run.as_mut().filter(|run| run.depth == open.len()) {
            run.range.end = tag.range.end;
        }
    }
    if !open.is_empty() {
        return Err(Damaged);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keep::raw;

    const SMALL: Sizes = Sizes {
        part: 0,
        run: 1,
        piece: 30,
    };

    fn cut<'a>(xml: &'a str, is_row: IsRow) -> Pieces<'a> {
        Pieces::with_sizes("part", xml, is_row, &SecurityLimits::default(), &SMALL).unwrap()
    }

    #[test]
    fn rows_are_the_same_in_pieces() {
        let xml = "\u{feff}<?xml version=\"1.0\"?><m:worksheet xmlns:m=\"urn:m\" a='>'>\
            <!-- <row> --><m:sheetData x=\"/>\"><!--a--><m:row r='1'><c t=\"/>\">1 &lt; 2</c></m:row>\n\
            <m:row r=\"2\"/><m:row r=\"3\"><c><![CDATA[</row>]]></c></m:row ><?rows?>\
            <m:row r=\"4\"><m:row r=\"inside\"/></m:row><other/><m:row r=\"5\"/></m:sheetData>\
            <after/></m:worksheet>";
        let whole = Document::parse(xml.trim_start_matches('\u{feff}')).unwrap();
        let data = |doc: &Document<'_>| {
            let found = doc.root_element().first_element_child();
            found.map(|node| node.range()).unwrap()
        };
        let pieces = cut(xml, is_sheet_row);
        assert_eq!(pieces.runs.len(), 2);
        assert!(pieces.runs[0].starts.len() > 1, "{:?}", pieces.runs);
        let shell = pieces.document().unwrap();
        let node = shell.root_element().first_element_child().unwrap();
        assert_eq!(pieces.origin(node.range()), data(&whole));
        let mut rows = Vec::new();
        pieces
            .each_with_place(node, &mut |row, place| {
                assert_eq!(raw(row), &pieces.text()[place]);
                let same = matches!(row.tag_name().namespace(), Some("urn:m") | None);
                rows.push((raw(row).to_owned(), same));
                Ok(())
            })
            .unwrap();
        let first = whole.root_element().first_element_child().unwrap();
        let expected = first.children().filter(Node::is_element);
        let expected: Vec<_> = expected.map(|row| (raw(row).to_owned(), true)).collect();
        assert_eq!(rows, expected);
        assert_eq!(rows.len(), 6);
    }

    #[test]
    fn groups_of_table_rows_are_cut_and_sheets_in_cells_are_not() {
        let xml = "<d:document-content xmlns:d='urn:d'><d:body><d:spreadsheet><d:table>\
            <d:table-column/><d:table-row a='1'/><d:table-row-group><d:table-header-rows>\
            <d:table-row a='2'/></d:table-header-rows><d:table-row a='3'/>\
            <d:table-row a='4'><d:table-cell><d:table><d:table-row a='no'/></d:table>\
            </d:table-cell></d:table-row><d:table-row a='5'/></d:table-row-group>\
            </d:table></d:spreadsheet></d:body></d:document-content>";
        let pieces = cut(xml, is_table_row);
        let shell = pieces.document().unwrap();
        let mut rows = Vec::new();
        for node in shell.descendants() {
            if pieces.is_run(node) || node.has_tag_name(("urn:d", "table-row")) {
                let depth = node.ancestors().count();
                pieces
                    .visit(node, &mut |row, _| {
                        rows.push((row.attribute("a").unwrap().to_owned(), depth));
                        Ok(())
                    })
                    .unwrap();
            }
        }
        let rows: Vec<_> = rows.iter().map(|(a, depth)| (&**a, *depth)).collect();
        let expected = [("1", 6), ("2", 8), ("3", 7), ("4", 7), ("no", 10), ("5", 7)];
        assert_eq!(rows, expected);
        assert_eq!(pieces.runs.len(), 4);
    }

    #[test]
    fn too_many_nodes_and_damaged_text_are_refused() {
        let rows = "<row><c/></row>".repeat(100);
        let xml = format!("<worksheet><sheetData>{rows}</sheetData></worksheet>");
        let limits = SecurityLimits {
            max_xml_nodes: 50,
            max_streamed_nodes: 202,
            ..SecurityLimits::default()
        };
        let read = |xml: &str, limits: &SecurityLimits| {
            let pieces = Pieces::with_sizes("part", xml, is_sheet_row, limits, &SMALL)?;
            let doc = pieces.document()?;
            let mut count = 0;
            let data = doc.root_element().first_element_child().unwrap();
            pieces.each(data, &mut |_| {
                count += 1;
                Ok(())
            })?;
            Ok::<_, JadawelError>(count)
        };
        assert_eq!(read(&xml, &limits).unwrap(), 100);
        let fewer = SecurityLimits {
            max_streamed_nodes: 201,
            ..limits.clone()
        };
        let refused = read(&xml, &fewer);
        assert!(matches!(refused, Err(JadawelError::SecurityLimit(_))));
        for (from, to) in [
            ("</sheetData>", ""),
            ("</worksheet>", ""),
            ("<row><c/></row></sheetData>", "<row><c></row></sheetData>"),
            ("<row><c/></row></sheetData>", "<row a></row></sheetData>"),
            ("<sheetData><row>", "<sheetData><row b=\"&nope;\">"),
        ] {
            let damaged = xml.replacen(from, to, 1);
            assert!(damaged != xml);
            assert!(read(&damaged, &SecurityLimits::default()).is_err(), "{to}");
        }
    }
}
