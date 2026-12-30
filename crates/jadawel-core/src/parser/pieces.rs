// SPDX-License-Identifier: MPL-2.0
//! Large parts of a file, read a few rows at a time.
//!
//! The tree of a part takes many times the room of its text. In a workbook with millions of
//! cells nearly all of that are rows, or the texts of cells, that are looked at once and in
//! order. So the runs of such elements are cut out of a large part. What is left is read as
//! one document, and the runs in pieces of about a megabyte, each inside the same elements as
//! in the file. Even the text is never in memory as a whole: a large part of a package is
//! unpacked once to find its runs and to count its nodes, before anything is made of it, and
//! once more whenever somebody goes through its rows. Every piece goes through the same checks
//! as a part that is read at once.
use std::borrow::Cow;
use std::io::Read;
use std::ops::Range;

use roxmltree::{Document, Node, ParsingOptions};

use crate::error::{JadawelError, Result};
use crate::security::{check_xml, parse_xml_safe, Part, SafeZip, SecurityLimits};

/// Whether the element with this name belongs to a run, by the elements around it. The name
/// is without a prefix, and the root comes first.
pub(crate) type IsRow = fn(&[Open], &str) -> bool;

/// An element that is open.
#[derive(Default)]
pub(crate) struct Open {
    /// With its prefix.
    name: String,
    /// The whole start tag.
    tag: String,
}

fn are(around: &[Open], names: &[&str]) -> bool {
    around
        .iter()
        .map(|open| local(&open.name))
        .eq(names.iter().copied())
}

/// The rows of a sheet in an Excel workbook.
pub(crate) fn is_sheet_row(around: &[Open], name: &str) -> bool {
    name == "row" && are(around, &["worksheet", "sheetData"])
}

/// The texts that the cells of an Excel workbook share.
pub(crate) fn is_shared_string(around: &[Open], name: &str) -> bool {
    name == "si" && are(around, &["sst"])
}

/// The rows of a table in an OpenDocument spreadsheet, also in groups.
pub(crate) fn is_table_row(around: &[Open], name: &str) -> bool {
    let is_group = |open: &&Open| {
        matches!(
            local(&open.name),
            "table-row-group" | "table-header-rows" | "table-rows"
        )
    };
    if name != "table-row" {
        return false;
    }
    let groups = around.iter().rev().take_while(is_group).count();
    let table = &around[..around.len() - groups];
    ["document-content", "document"]
        .iter()
        .any(|root| are(table, &[*root, "body", "spreadsheet", "table"]))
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
/// How much text is looked at together when the runs are searched.
const CHUNK: usize = 1024 * 1024;
const BYTE_ORDER_MARK: char = '\u{feff}';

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

/// Where the text of the runs is.
enum Source<'a> {
    /// Nowhere, because there are none.
    Shell,
    Text(&'a str),
    /// In a package, after so many bytes that are no text.
    Part(Box<Part>, u64),
}

/// The text of a part, and the runs that are read on their own.
pub(crate) struct Pieces<'a> {
    part: &'a str,
    source: Source<'a>,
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

    /// The pieces of a part in a package, or `None` if it is not there.
    pub fn from_zip(
        zip: &mut SafeZip,
        path: &'a str,
        is_row: IsRow,
        limits: &SecurityLimits,
    ) -> Result<Option<Self>> {
        Self::from_zip_with_sizes(zip, path, is_row, limits, &SIZES)
    }

    fn from_zip_with_sizes(
        zip: &mut SafeZip,
        path: &'a str,
        is_row: IsRow,
        limits: &SecurityLimits,
        sizes: &Sizes,
    ) -> Result<Option<Self>> {
        let Some(mut part) = zip.part(path)? else {
            return Ok(None);
        };
        if part.size > sizes.part as u64 {
            let found = scan(&mut part.open()?, is_row, sizes, limits);
            match found {
                Ok(found) => {
                    zip.count(found.bytes);
                    let source = Source::Part(Box::new(part), found.start);
                    return Ok(Some(Self::found(path, found, source, limits)));
                }
                // The parser says what is wrong with it.
                Err(Stop::Damaged) => {}
                Err(Stop::Nodes(most)) => return Err(too_many(path, most)),
                Err(Stop::Read(error)) => return Err(part.failed(error)),
            }
        }
        let Some(mut xml) = zip.read_utf8(path)? else {
            return Ok(None);
        };
        if xml.starts_with(BYTE_ORDER_MARK) {
            xml.drain(..BYTE_ORDER_MARK.len_utf8());
        }
        Ok(Some(Self::whole(path, xml.into(), limits)))
    }

    fn with_sizes(
        part: &'a str,
        xml: &'a str,
        is_row: IsRow,
        limits: &SecurityLimits,
        sizes: &Sizes,
    ) -> Result<Self> {
        let xml = xml.strip_prefix(BYTE_ORDER_MARK).unwrap_or(xml);
        if xml.len() > sizes.part {
            match scan(&mut xml.as_bytes(), is_row, sizes, limits) {
                // A second byte order mark is no text either.
                Ok(found) if found.start == 0 => {
                    return Ok(Self::found(part, found, Source::Text(xml), limits));
                }
                Ok(_) | Err(Stop::Damaged) => {}
                Err(Stop::Nodes(most)) => return Err(too_many(part, most)),
                Err(Stop::Read(error)) => return Err(error.into()),
            }
        }
        Ok(Self::whole(part, xml.into(), limits))
    }

    /// A part that is read at once.
    fn whole(part: &'a str, shell: Cow<'a, str>, limits: &SecurityLimits) -> Self {
        Self {
            part,
            source: Source::Shell,
            shell,
            runs: Vec::new(),
            limits: limits.clone(),
        }
    }

    fn found(part: &'a str, found: Found, source: Source<'a>, limits: &SecurityLimits) -> Self {
        let mut out = Self::whole(part, found.shell.into(), limits);
        tracing::debug!(
            bytes = found.bytes,
            nodes = found.nodes,
            runs = found.runs.len(),
            pieces = found.runs.iter().map(|run| run.starts.len()).sum::<usize>(),
            left = out.shell.len(),
            "reading a large part in pieces"
        );
        if !found.runs.is_empty() {
            out.source = source;
            out.runs = found.runs;
        }
        out
    }

    /// The part without its runs. [`Self::each`] finds them again in this document.
    pub fn document(&self) -> Result<Document<'_>> {
        parse_xml_safe(self.part, &self.shell, &self.limits)
    }

    /// The whole text of pieces that were made from a text, without a byte order mark.
    pub fn text(&self) -> &str {
        match self.source {
            Source::Text(xml) => xml,
            _ => &self.shell,
        }
    }

    /// The place in the whole text for one in [`Self::document`].
    pub fn origin(&self, place: Range<usize>) -> Range<usize> {
        let find = |at: usize| {
            let before = self.runs.iter().take_while(|run| run.mark < at);
            before.fold(at, |at, run| at + run.range.len() - MARK.len())
        };
        find(place.start)..find(place.end)
    }

    /// Whether all runs are in this place of [`Self::document`].
    pub fn are_in(&self, place: &Range<usize>) -> bool {
        self.runs.iter().all(|run| place.contains(&run.mark))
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

    /// What [`Self::rows`] reads from.
    pub fn file(&self) -> File {
        File(match &self.source {
            Source::Part(part, _) => Some(part.clone()),
            _ => None,
        })
    }

    /// Start to go through the runs. `file` is a new one from [`Self::file`].
    pub fn rows<'p>(&'p self, file: &'p mut File) -> Result<Rows<'p>> {
        let mut rows = Rows {
            pieces: self,
            input: None,
            at: 0,
            text: String::new(),
        };
        if let (Source::Part(_, start), Some(part)) = (&self.source, &mut file.0) {
            let mut input = part.open()?;
            skip(&mut input, *start).map_err(|error| self.failed(error))?;
            rows.input = Some(Box::new(input));
        }
        Ok(rows)
    }

    fn failed(&self, error: std::io::Error) -> JadawelError {
        match &self.source {
            Source::Part(part, _) => part.failed(error),
            _ => error.into(),
        }
    }

    fn damaged(&self, message: &str) -> JadawelError {
        JadawelError::MalformedXml {
            part: self.part.to_owned(),
            message: message.to_owned(),
        }
    }

    /// Go through the elements in this one in order, also those of its runs. Whoever asks for
    /// more than one element uses the same [`Rows`] for all, which unpacks a part only once.
    pub fn each(
        &self,
        node: Node<'_, '_>,
        see: &mut dyn FnMut(Node<'_, '_>) -> Result<()>,
    ) -> Result<()> {
        let mut file = self.file();
        let mut rows = self.rows(&mut file)?;
        rows.each(node, see)
    }

    /// The same with the place of each element in [`Self::text`].
    pub fn each_with_place(
        &self,
        node: Node<'_, '_>,
        see: &mut dyn FnMut(Node<'_, '_>, Range<usize>) -> Result<()>,
    ) -> Result<()> {
        let mut file = self.file();
        let mut rows = self.rows(&mut file)?;
        for child in node.children() {
            rows.visit(child, see)?;
        }
        Ok(())
    }

    /// See [`Rows::visit`].
    #[cfg(test)]
    fn visit(
        &self,
        node: Node<'_, '_>,
        see: &mut dyn FnMut(Node<'_, '_>, Range<usize>) -> Result<()>,
    ) -> Result<()> {
        let mut file = self.file();
        let mut rows = self.rows(&mut file)?;
        rows.visit(node, see)
    }
}

fn too_many(part: &str, most: usize) -> JadawelError {
    tracing::warn!(most, "a part has too many XML nodes");
    JadawelError::SecurityLimit(format!("XML node count exceeds limit {most} in {part}"))
}

fn skip(input: &mut dyn Read, bytes: u64) -> std::io::Result<u64> {
    std::io::copy(&mut Read::take(input, bytes), &mut std::io::sink())
}

/// A part of a package that is unpacked while somebody goes through its rows.
pub(crate) struct File(Option<Box<Part>>);

/// Goes through the runs of a part, one piece at a time. It is fast as long as they are asked
/// for in order.
pub(crate) struct Rows<'p> {
    pieces: &'p Pieces<'p>,
    input: Option<Box<dyn Read + 'p>>,
    /// Everything in front of this was read from `input`.
    at: usize,
    /// The piece that somebody looks at, with the tags around it.
    text: String,
}

impl Rows<'_> {
    /// Go through the elements in this one in order, also those of its runs.
    pub fn each(
        &mut self,
        node: Node<'_, '_>,
        see: &mut dyn FnMut(Node<'_, '_>) -> Result<()>,
    ) -> Result<()> {
        for child in node.children() {
            self.visit(child, &mut |child, _| see(child))?;
        }
        Ok(())
    }

    /// Go to this node if it is an element, or to all rows of the run that it stands for.
    pub fn visit(
        &mut self,
        node: Node<'_, '_>,
        see: &mut dyn FnMut(Node<'_, '_>, Range<usize>) -> Result<()>,
    ) -> Result<()> {
        let pieces = self.pieces;
        if node.is_element() {
            return see(node, pieces.origin(node.range()));
        }
        let Some(run) = pieces.run(node) else {
            return Ok(());
        };
        if run.range.start < self.at {
            // It is behind us, so start again.
            let mut file = pieces.file();
            let mut rows = pieces.rows(&mut file)?;
            return rows.visit(node, see);
        }
        let ends = run.starts.iter().skip(1).copied();
        let ends = ends.chain([run.range.end]);
        for (&start, end) in run.starts.iter().zip(ends) {
            self.read(run, start..end)?;
            check_xml(pieces.part, &self.text, &pieces.limits)?;
            let options = ParsingOptions {
                allow_dtd: false,
                nodes_limit: u32::try_from(pieces.limits.max_xml_nodes).unwrap_or(u32::MAX),
                ..ParsingOptions::default()
            };
            let doc = Document::parse_with_options(&self.text, options)
                .map_err(|error| pieces.damaged(&error.to_string()))?;
            let mut around = doc.root_element();
            for _ in 1..run.depth {
                let inner = around.first_element_child();
                around = inner.ok_or_else(|| pieces.damaged("rows without a sheet"))?;
            }
            for row in around.children().filter(Node::is_element) {
                let place = row.range();
                let from = start + place.start - run.open.len();
                see(row, from..from + place.len())?;
            }
        }
        Ok(())
    }

    /// Put the text of one piece into `self.text`.
    fn read(&mut self, run: &Run, piece: Range<usize>) -> Result<()> {
        let pieces = self.pieces;
        let mut text = std::mem::take(&mut self.text).into_bytes();
        text.clear();
        text.reserve(run.open.len() + piece.len() + run.close.len());
        text.extend_from_slice(run.open.as_bytes());
        if let Some(input) = &mut self.input {
            let failed = |error| pieces.failed(error);
            skip(input, (piece.start - self.at) as u64).map_err(failed)?;
            let mut rows = Read::take(input, piece.len() as u64);
            rows.read_to_end(&mut text).map_err(failed)?;
            self.at = piece.end;
        } else {
            text.extend_from_slice(&pieces.text().as_bytes()[piece.clone()]);
        }
        if text.len() != run.open.len() + piece.len() {
            return Err(pieces.damaged("the part ends too early"));
        }
        text.extend_from_slice(run.close.as_bytes());
        self.text = String::from_utf8(text).map_err(|error| pieces.damaged(&error.to_string()))?;
        Ok(())
    }
}

/// Why a part is not read in pieces.
enum Stop {
    /// It is no XML that anybody could read.
    Damaged,
    /// It has more nodes than this.
    Nodes(usize),
    Read(std::io::Error),
}

struct Tag {
    /// With its prefix.
    name: Range<usize>,
    range: Range<usize>,
    opens: bool,
    closes: bool,
}

/// Goes through the tags of a text that comes in from a reader, and counts its nodes. It only
/// holds what is still needed. All places are those in the whole text.
struct Tags<'r> {
    source: &'r mut dyn Read,
    text: String,
    /// The place of `text`.
    base: usize,
    /// Everything in front of this was looked at.
    at: usize,
    /// Everything in front of this is not needed any more.
    kept: usize,
    /// The start of a character.
    rest: Vec<u8>,
    ended: bool,
    nodes: usize,
    /// All bytes that came in, and how many of them are in front of the text.
    bytes: u64,
    start: u64,
}

impl<'r> Tags<'r> {
    fn new(source: &'r mut dyn Read) -> Self {
        Self {
            source,
            text: String::new(),
            base: 0,
            at: 0,
            kept: 0,
            rest: Vec::new(),
            ended: false,
            nodes: 0,
            bytes: 0,
            start: 0,
        }
    }

    fn get(&self, range: Range<usize>) -> &str {
        &self.text[range.start - self.base..range.end - self.base]
    }

    /// Read on. The longer the text that is still needed, the more comes in, so that nothing
    /// is looked at too often.
    fn more(&mut self) -> std::result::Result<(), Stop> {
        let gone = self.kept.min(self.at) - self.base;
        self.text.drain(..gone);
        self.base += gone;
        let wanted = CHUNK.max(self.text.len()) as u64;
        let is_first = self.bytes == 0;
        let mut input = Read::take(&mut *self.source, wanted);
        let read = input.read_to_end(&mut self.rest).map_err(Stop::Read)? as u64;
        self.bytes += read;
        self.ended = read < wanted;
        let valid = match std::str::from_utf8(&self.rest) {
            Ok(text) => text.len(),
            Err(error) if error.error_len().is_none() && !self.ended => error.valid_up_to(),
            Err(_) => return Err(Stop::Damaged),
        };
        let text = std::str::from_utf8(&self.rest[..valid]).map_err(|_| Stop::Damaged)?;
        let text = match text.strip_prefix(BYTE_ORDER_MARK).filter(|_| is_first) {
            Some(text) => {
                self.start = BYTE_ORDER_MARK.len_utf8() as u64;
                text
            }
            None => text,
        };
        self.text.push_str(text);
        self.rest.drain(..valid);
        Ok(())
    }

    fn next(&mut self) -> std::result::Result<Option<Tag>, Stop> {
        loop {
            let rest = &self.text[self.at - self.base..];
            let Some(text) = rest.find('<') else {
                if !self.ended {
                    self.more()?;
                    continue;
                }
                self.nodes += usize::from(!rest.is_empty());
                self.at += rest.len();
                return Ok(None);
            };
            let start = self.at + text;
            let tag = &rest[text..];
            let special = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")];
            let special = special.iter().find(|(open, _)| tag.starts_with(open));
            let end = match special {
                Some((open, close)) => tag[open.len()..]
                    .find(close)
                    .map(|len| open.len() + len + close.len()),
                None => end_of_tag(tag),
            };
            let Some(len) = end else {
                if self.ended {
                    return Err(Stop::Damaged);
                }
                self.more()?;
                continue;
            };
            self.nodes += usize::from(text > 0);
            if special.is_some() {
                self.nodes += 1;
                self.at = start + len;
                continue;
            }
            let closes = tag.starts_with("</");
            let from = 1 + usize::from(closes);
            let name = tag[from..len - 1]
                .split(|c: char| c.is_ascii_whitespace() || c == '/')
                .next();
            // There are no entities, so nothing else starts like that.
            let name = name.filter(|name| !name.is_empty() && !name.starts_with('!'));
            let name = name.ok_or(Stop::Damaged)?.len();
            self.nodes += usize::from(!closes);
            self.at = start + len;
            return Ok(Some(Tag {
                name: start + from..start + from + name,
                range: start..self.at,
                opens: !closes,
                closes: closes || tag.as_bytes()[len - 2] == b'/',
            }));
        }
    }
}

/// The length of the tag at the start, if all of it is there.
fn end_of_tag(tag: &str) -> Option<usize> {
    let mut quote = None;
    let end = tag.bytes().position(|byte| {
        match quote {
            Some(open) if open == byte => quote = None,
            None if matches!(byte, b'"' | b'\'') => quote = Some(byte),
            None if byte == b'>' => return true,
            _ => {}
        }
        false
    });
    end.map(|end| end + 1)
}

fn local(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, name)| name)
}

/// The elements that are open. Their memory is used again for the next ones.
#[derive(Default)]
struct Around {
    list: Vec<Open>,
    depth: usize,
}

impl Around {
    fn all(&self) -> &[Open] {
        &self.list[..self.depth]
    }

    fn push(&mut self, name: &str, tag: &str) {
        if self.depth == self.list.len() {
            self.list.push(Open::default());
        }
        let open = &mut self.list[self.depth];
        open.name.clear();
        open.name.push_str(name);
        open.tag.clear();
        open.tag.push_str(tag);
        self.depth += 1;
    }

    /// Close the element with this name, which is the last one unless the text is damaged.
    fn pop(&mut self, name: &str) -> std::result::Result<(), Stop> {
        let last = self.all().last();
        if last.is_none_or(|open| open.name != name) {
            return Err(Stop::Damaged);
        }
        self.depth -= 1;
        Ok(())
    }
}

/// What a scan finds.
#[derive(Default)]
struct Found {
    shell: String,
    runs: Vec<Run>,
    nodes: usize,
    bytes: u64,
    /// How many bytes are in front of the text.
    start: u64,
}

/// A run while its rows come in.
struct Growing {
    run: Run,
    /// The rows, as long as there are too few for a run.
    text: String,
    is_long: bool,
}

impl Growing {
    /// `at` is the start of its first row.
    fn new(at: usize, around: &[Open]) -> Self {
        let close = around.iter().rev();
        Self {
            run: Run {
                range: at..at,
                starts: vec![at],
                open: around.iter().map(|open| open.tag.as_str()).collect(),
                close: close.map(|open| format!("</{}>", open.name)).collect(),
                depth: around.len(),
                mark: 0,
            },
            text: String::new(),
            is_long: false,
        }
    }

    /// Take a row that ends here.
    fn grow(&mut self, tags: &mut Tags<'_>, sizes: &Sizes) {
        self.run.range.end = tags.at;
        if !self.is_long {
            self.text.push_str(tags.get(tags.kept..tags.at));
            self.is_long = self.text.len() >= sizes.run.max(1);
        }
        if self.is_long {
            self.text = String::new();
        }
        tags.kept = tags.at;
    }

    fn finish(mut self, found: &mut Found) {
        if self.is_long {
            self.run.mark = found.shell.len();
            found.shell.push_str(MARK);
            found.runs.push(self.run);
        } else {
            found.shell.push_str(&self.text);
        }
    }
}

/// Find the runs in a text, and make its shell.
fn scan(
    source: &mut dyn Read,
    is_row: IsRow,
    sizes: &Sizes,
    limits: &SecurityLimits,
) -> std::result::Result<Found, Stop> {
    let most = limits.max_streamed_nodes.max(limits.max_xml_nodes);
    let mut tags = Tags::new(source);
    let mut found = Found::default();
    let mut around = Around::default();
    let mut run: Option<Growing> = None;
    while let Some(tag) = tags.next()? {
        if tags.nodes > most {
            return Err(Stop::Nodes(most));
        }
        if tag.opens {
            let name = local(tags.get(tag.name.clone()));
            let ends = run.as_ref().is_some_and(|r| r.run.depth == around.depth);
            if is_row(around.all(), name) {
                let len = |open: &Open| open.tag.len();
                if let Some(Growing { run, .. }) = &mut run {
                    let piece = run.starts.last().copied().unwrap_or(run.range.start);
                    if tag.range.start - piece >= sizes.piece {
                        run.starts.push(tag.range.start);
                    }
                } else if around.all().iter().map(len).sum::<usize>() <= MAX_TAGS_AROUND {
                    found.shell.push_str(tags.get(tags.kept..tag.range.start));
                    tags.kept = tag.range.start;
                    run = Some(Growing::new(tag.range.start, around.all()));
                }
            } else if name == "table" {
                // A sheet inside of a cell is found from the outside, so its row stays.
                if let Some(mut run) = run.take() {
                    let end = run.run.range.end;
                    run.run.starts.retain(|&start| start < end);
                    run.finish(&mut found);
                }
            } else if let Some(run) = run.take_if(|_| ends) {
                run.finish(&mut found);
            }
            around.push(tags.get(tag.name.clone()), tags.get(tag.range.clone()));
            if around.depth > limits.max_xml_depth {
                return Err(Stop::Damaged);
            }
        } else if let Some(run) = run.take_if(|r| r.run.depth == around.depth) {
            run.finish(&mut found);
        }
        if tag.closes {
            around.pop(tags.get(tag.name))?;
        }
        match &mut run {
            Some(run) if tag.closes && run.run.depth == around.depth => run.grow(&mut tags, sizes),
            Some(_) => {}
            None => {
                found.shell.push_str(tags.get(tags.kept..tags.at));
                tags.kept = tags.at;
            }
        }
    }
    if around.depth > 0 {
        return Err(Stop::Damaged);
    }
    if tags.nodes > most {
        return Err(Stop::Nodes(most));
    }
    found.shell.push_str(tags.get(tags.kept..tags.at));
    found.nodes = tags.nodes;
    found.bytes = tags.bytes;
    found.start = tags.start;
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
