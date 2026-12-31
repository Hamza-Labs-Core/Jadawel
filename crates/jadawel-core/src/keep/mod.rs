// SPDX-License-Identifier: MPL-2.0
//! Saving starts from the opened file.
//!
//! [`crate::write_xlsx`] first builds a new package from the model. Then this module puts
//! what changed into the opened package: a part that nobody touched is copied byte for
//! byte, and a sheet that was edited gets its new cells while all its other elements stay
//! in their places. New formats and strings are added after the ones that were there, so
//! that every index in the file still means the same.
//!
//! What is kept may point to cells. Edits record where cells and sheets went, and
//! [`adjust`] follows them. What has no right place any more is left out, and [`losses`]
//! names it.
mod adjust;
pub(crate) mod again;
mod carry;
mod metadata;
mod old_results;
mod package;
mod plan;
mod priorities;
mod results;
mod rules;
mod sheet;
mod steps;
mod strings;
mod styles;
mod workbook;
mod xml;

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use roxmltree::Node;

use crate::error::{JadawelError, Result};
use crate::excel_kind::ExcelKind;
use crate::formula::excel_names::OwnFunctions;
use crate::losses::{KindSet, LossKind};
use crate::model::{Cell, CellValue, Sheet, Workbook};
use crate::parser::pieces::Pieces;
use crate::security::SecurityLimits;
pub(crate) use adjust::part_id;
pub(crate) use package::connections::attach;
use package::Archive;
pub(crate) use plan::hyperlink;
pub(crate) use results::{
    add as add_results, own_parts, print as parts_print, read as read_results, List,
};
pub(crate) use rules::{
    all_without, alone, alone_of, can_sort, clear as clear_rules, clear_for_move, clear_of,
    for_copy as rules_for_copy, for_transfer, has_lost as has_lost_rules, set as set_rules, set_of,
    set_with_loss, sheet_with, sheet_with_rules, tidy as tidy_rules, written, Basis, Family,
    OwnRules,
};
pub(crate) use steps::{
    anchor, read_areas, relative, shift_break, shift_range, write_areas, Copied, Step,
};
pub(crate) use xml::{child, declares, elements, is_on, raw, tag_len, tag_name, Edits};

pub(crate) const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// The same spelling can have different readings. Keep the original Arc alive
/// so its address cannot be reused after an edit or undo.
#[derive(Default, Debug)]
pub(crate) struct Readings(BTreeMap<usize, (CellValue, String)>);

impl Readings {
    pub(crate) fn insert(&mut self, value: &CellValue, reading: String) {
        if let Some(key) = address(value) {
            self.0.insert(key, (value.clone(), reading));
        }
    }

    pub(crate) fn get(&self, value: &CellValue) -> Option<&str> {
        self.0.get(&address(value)?).map(|(_, text)| text.as_str())
    }
}

/// The opened file. Undo steps share it.
pub(crate) struct Source {
    id: u32,
    /// Empty if a save cannot start from the file.
    bytes: Arc<[u8]>,
    /// The shared strings. A cell that still has one of them has the same `Arc`.
    strings: Vec<CellValue>,
    /// How many formats of the workbook are those of the file.
    formats: usize,
    /// Names of the sheets, by their place in the file.
    names: BTreeMap<usize, String>,
    /// Lower-case names of all parts.
    parts: Vec<String>,
}

impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Source({} bytes)", self.bytes.len())
    }
}

impl Source {
    pub fn new(strings: Vec<CellValue>) -> Self {
        Self {
            id: 0,
            bytes: Arc::new([]),
            strings,
            formats: 0,
            names: BTreeMap::new(),
            parts: Vec::new(),
        }
    }

    pub fn part_names(&self) -> &[String] {
        &self.parts
    }
}

/// Which format of which file a format was made from. Formats that look alike are equal
/// whatever they come from, so this never makes a difference to `==`.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Origin(Option<(u32, u32)>);

impl PartialEq for Origin {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Origin {
    pub(crate) fn is(self, other: Self) -> bool {
        self.0 == other.0
    }

    /// The place of the format in this file.
    fn index(self, source: &Source) -> Option<usize> {
        let (id, index) = self.0?;
        (id == source.id).then_some(index as usize)
    }
}

#[derive(Clone)]
pub(crate) struct Body {
    pub at: (u32, u32),
    pub range: std::ops::Range<usize>,
    pub id: String,
    pub number: usize,
    pub changed: bool,
    pub ends: Vec<usize>,
}

/// Display text indexed by original cell. Never log the contents.
#[derive(Default, Clone)]
pub(crate) struct Comments {
    pub text: BTreeMap<(u32, u32), String>,
    pub bodies: Vec<Body>,
    /// The entries of each cell, with what only a file knows about them.
    pub threads: BTreeMap<(u32, u32), Vec<crate::comment_thread::CommentPost>>,
    positions: Arc<std::sync::Mutex<CommentPositions>>,
}

// Pointer motion should not replay every edit on every note. The steps are
// immutable. Weak references also distinguish undo, redo and branched edits
// without retaining any sort permutations.
#[derive(Default)]
struct CommentPositions {
    steps: Vec<std::sync::Weak<Step>>,
    originals: BTreeMap<(u32, u32), (u32, u32)>,
}

impl Comments {
    pub(crate) fn current(wb: &Workbook, sheet: &Sheet, at: (u32, u32)) -> Option<(u32, u32)> {
        if wb.steps.is_empty() && sheet.copied.is_none() {
            return Some(at);
        }
        match steps::track_of(wb, sheet)?.note(at.0, at.1) {
            steps::Fate::Stays(place) => Some(place),
            _ => None,
        }
    }

    fn corrected(&self, id: &str, xml: String) -> Option<String> {
        let changes: BTreeMap<_, _> = self
            .bodies
            .iter()
            .filter(|b| b.changed && b.id == id)
            .map(|b| (b.number, (b, &self.text[&b.at][b.range.clone()])))
            .collect();
        if changes.is_empty() {
            return Some(xml);
        }
        let doc = roxmltree::Document::parse(&xml).ok()?;
        let mut edits = Vec::new();
        for (number, node) in doc
            .descendants()
            .filter(|n| matches!(n.tag_name().name(), "comment" | "threadedComment"))
            .enumerate()
        {
            let Some((b, body)) = changes.get(&number) else {
                continue;
            };
            let text = node.children().find(|n| n.has_tag_name("text"))?;
            let mut start = 0;
            let mut ends = b.ends.iter();
            for run in text.descendants().filter(|n| {
                n.is_text()
                    && n.parent().is_some_and(|p| {
                        p == text && node.has_tag_name("threadedComment")
                            || p.has_tag_name("t") && !p.ancestors().any(|a| a.has_tag_name("rPh"))
                    })
            }) {
                let end = *ends.next()?;
                edits.push((
                    run.range(),
                    crate::chart_parts::escape(body.get(start..end)?),
                ));
                start = end;
            }
            if start != body.len() {
                return None;
            }
        }
        let mut xml = xml;
        for (range, value) in edits.into_iter().rev() {
            xml.replace_range(range, &value)
        }
        Some(xml)
    }
}

impl std::fmt::Debug for Comments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Comments({} cells)", self.text.len())
    }
}

impl Workbook {
    /// Only explicit web or email destinations can reach the desktop opener.
    pub fn safe_external_link(address: &str) -> bool {
        if address.len() > 2048
            || address.chars().any(|c| {
                c.is_control()
                    || c.is_whitespace()
                    || matches!(c,'"'|'\\'|'<'|'>'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return false;
        }
        let lower = address.to_ascii_lowercase();
        if lower.contains("%0a") || lower.contains("%0d") || lower.contains("%00") {
            return false;
        }
        if let Some(mail) = lower.strip_prefix("mailto:") {
            return mail
                .split('?')
                .next()
                .unwrap_or_default()
                .split_once('@')
                .is_some_and(|(user, host)| {
                    !user.is_empty()
                        && !user.starts_with('-')
                        && !host.is_empty()
                        && !host.contains(['@', '/'])
                });
        }
        let Some(rest) = lower
            .strip_prefix("https://")
            .or_else(|| lower.strip_prefix("http://"))
        else {
            return false;
        };
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let host = match host.split_once(':') {
            Some((name, port)) if port.parse::<u16>().is_ok() => name,
            Some(_) => return false,
            None => host,
        };
        host.split('.').all(|s| {
            !s.is_empty()
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
    }

    /// Gather sparse annotations once for ODS, including cells with no value.
    pub(crate) fn annotations<'a>(&self, sheet: &'a Sheet) -> BTreeMap<(u32, u32), &'a str> {
        let mut notes = BTreeMap::new();
        if let Some(kept) = &sheet.kept {
            for body in &kept.comments.bodies {
                if let Some(at) = Comments::current(self, sheet, body.at) {
                    notes
                        .entry(at)
                        .or_insert(&kept.comments.text[&body.at][body.range.clone()]);
                }
            }
        }
        for (&at, text) in &sheet.comments {
            if text.is_empty() {
                notes.remove(&at);
            } else {
                notes.insert(at, text.as_ref());
            }
        }
        notes
    }

    /// Body of the original post, without the author, date or replies.
    pub fn comment_body(&self, index: usize, row: u32, col: u32) -> Option<String> {
        let sheet = self.sheets.get(index)?;
        if let Some(text) = sheet.comments.get(&(row, col)) {
            return (!text.is_empty()).then(|| text.to_string());
        }
        let notes = &sheet.kept.as_ref()?.comments;
        let body = notes
            .bodies
            .iter()
            .find(|b| Comments::current(self, sheet, b.at) == Some((row, col)))?;
        Some(
            notes
                .text
                .get(&body.at)?
                .get(body.range.clone())?
                .to_owned(),
        )
    }

    /// Plain text for the editor. The original XML remains authoritative on save.
    pub fn cell_comment(&self, index: usize, row: u32, col: u32) -> Option<String> {
        let sheet = self.sheets.get(index)?;
        if let Some(note) = sheet.comments.get(&(row, col)) {
            let thread = self.comment_thread(index, row, col);
            if thread.is_conversation {
                let posts = thread.posts.iter();
                let lines: Vec<_> = posts.map(crate::CommentPost::line).collect();
                return Some(lines.join("\n"));
            }
            return (!note.is_empty()).then(|| note.to_string());
        }
        self.original_comment(sheet, row, col).cloned()
    }

    pub(crate) fn has_cell_comment(&self, sheet: &Sheet, row: u32, col: u32) -> bool {
        sheet.comments.get(&(row, col)).map_or_else(
            || self.original_comment(sheet, row, col).is_some(),
            |t| !t.is_empty(),
        )
    }

    fn original_comment<'a>(&self, sheet: &'a Sheet, row: u32, col: u32) -> Option<&'a String> {
        let comments = &sheet.kept.as_ref()?.comments;
        if comments.text.is_empty() {
            return None;
        }
        if self.steps.is_empty() && sheet.copied.is_none() {
            return comments.text.get(&(row, col));
        }
        let track = steps::track_of(self, sheet)?;
        let mut cache = comments.positions.lock().ok()?;
        let steps = track.before.iter().chain(track.steps);
        if cache.steps.len() != track.before.len() + track.steps.len()
            || cache
                .steps
                .iter()
                .zip(steps.clone())
                .any(|(old, new)| old.as_ptr() != Arc::as_ptr(new))
        {
            cache.originals.clear();
            for &(r, c) in comments.text.keys() {
                if let steps::Fate::Stays(place) = track.note(r, c) {
                    cache.originals.insert(place, (r, c));
                }
            }
            cache.steps = steps.map(Arc::downgrade).collect();
        }
        comments.text.get(cache.originals.get(&(row, col))?)
    }
}

/// A sheet as it was in the opened file.
#[derive(Debug, Clone)]
pub(crate) struct Kept {
    pub comments: Comments,
    path: String,
    /// The place of the sheet in the list of the workbook.
    pub position: usize,
    /// Output ranges in the original sheet, including any page filters.
    pub pivots: Vec<crate::model::MergedRange>,
    /// The XML without the cells. Empty if this is not an ordinary sheet.
    shell: String,
    /// Where the cells are in the XML.
    cells: Range<usize>,
    /// A number that changes with the cells.
    print: u64,
    /// Shared strings that the cells use.
    strings: Vec<usize>,
    /// The sheet of the model, without its cells.
    model: Option<Box<Sheet>>,
}

impl Kept {
    /// The sheet as it was read, without its cells.
    pub(crate) fn sheet(&self) -> Option<&Sheet> {
        self.model.as_deref()
    }
}

impl Workbook {
    /// Read-only pivot results in current sheet coordinates. A copied sheet
    /// only has the values. The pivot and its links stay on the original.
    pub fn pivot_ranges<'a>(
        &'a self,
        sheet: &'a Sheet,
    ) -> impl Iterator<Item = crate::model::MergedRange> + 'a {
        let track = steps::track_of(self, sheet);
        sheet
            .kept
            .iter()
            .filter(|_| sheet.copied.is_none())
            .flat_map(|kept| &kept.pivots)
            .filter_map(move |&area| {
                if sheet.moved {
                    track?.block(area)
                } else {
                    Some(area)
                }
            })
            .chain(
                sheet
                    .summaries
                    .values()
                    .filter(|s| s.origin.as_ref().is_some_and(|o| o.dirty))
                    .map(|s| s.output),
            )
    }
}

pub(crate) use adjust::pivot_area;

impl PartialEq for Kept {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

impl Kept {
    /// The name of its part in the opened file.
    pub fn part(&self) -> &str {
        &self.path
    }

    /// A sheet that is kept whole or not at all.
    pub fn unread(path: &str, position: usize) -> Self {
        Self {
            comments: Comments::default(),
            path: path.to_owned(),
            position,
            pivots: Vec::new(),
            shell: String::new(),
            cells: 0..0,
            print: 0,
            strings: Vec::new(),
            model: None,
        }
    }

    /// `rows` has what `root` does not hold of the sheet.
    pub fn new(path: &str, root: Node<'_, '_>, rows: &Pieces<'_>) -> Self {
        let mut kept = Self::unread(path, 0);
        let ordinary =
            root.tag_name().name() == "worksheet" && root.tag_name().namespace() == Some(MAIN);
        let data = child(root, "sheetData").filter(|_| ordinary);
        // Rows that are elsewhere are in a damaged file.
        if let Some(data) = data.filter(|data| rows.are_in(&data.range())) {
            let xml = data.document().input_text();
            let place = data.range();
            let name = xml::tag_name(&raw(data)[1..]);
            kept.shell = format!("{}<{name}/>{}", &xml[..place.start], &xml[place.end..]);
            kept.cells = rows.origin(place);
        }
        kept
    }
}

/// What the file has in a cell besides its value, formula and format.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SpecialCell {
    /// Attributes, each after a space.
    attributes: String,
    /// The definition of a what-if table.
    table: Option<String>,
    /// Text with more than the model holds.
    inline: Option<String>,
    kinds: KindSet,
    value: CellValue,
    formula: Option<Arc<str>>,
}
pub(crate) type Special = BTreeMap<(u32, u32), SpecialCell>;

impl SpecialCell {
    pub fn read(node: Node<'_, '_>, cell: &Cell) -> Option<Self> {
        let mut special = Self {
            attributes: String::new(),
            table: None,
            inline: None,
            kinds: KindSet::default(),
            value: cell.value.clone(),
            formula: cell.formula.clone(),
        };
        for (name, kind) in [
            ("cm", LossKind::SpilledFormulas),
            ("vm", LossKind::RichValues),
        ] {
            // A formula that fills the cells it needs says so in the model.
            if name == "cm" && cell.spill.is_some() {
                continue;
            }
            // So does a cell with a picture.
            if name == "vm" && cell.picture().is_some() {
                continue;
            }
            let value = node.attribute(name).and_then(|v| v.parse::<u32>().ok());
            if let Some(value) = value.filter(|v| *v > 0) {
                special.attributes += &format!(" {name}=\"{value}\"");
                special.kinds.insert(kind);
            }
        }
        if is_on(node.attribute("ph")) {
            special.attributes += " ph=\"1\"";
            special.kinds.insert(LossKind::Phonetic);
        }
        for part in elements(node) {
            match part.tag_name().name() {
                "f" if part.attribute("t") == Some("dataTable") => {
                    special.table = Some(raw(part).to_owned());
                    special.kinds.insert(LossKind::WhatIfTables);
                }
                "is" => {
                    let kinds = crate::losses::inline(part);
                    if !kinds.is_empty() {
                        special.inline = Some(raw(part).to_owned());
                        special.kinds.add(kinds);
                    }
                }
                _ => {}
            }
        }
        (!special.kinds.is_empty()).then_some(special)
    }

    /// The model now writes this table. Keep unrelated cell attributes.
    pub(crate) fn take_table(&mut self, cell: &Cell) -> bool {
        self.table = None;
        self.kinds.remove(LossKind::WhatIfTables);
        self.formula = cell.formula.clone();
        self.kinds.is_empty()
    }

    /// Whether this still belongs to `cell`. A formula may have another result by now.
    fn fits(&self, cell: &Cell) -> bool {
        let result_matters = self.formula.is_none() || self.attributes.contains(" vm=");
        // A formula that is typed is no array, so this one only got new references.
        let rewritten = self.attributes.contains(" cm=")
            && self.formula.is_some()
            && cell.formula.is_some()
            && cell.array_range.is_some();
        (cell.formula == self.formula || rewritten) && (!result_matters || cell.value == self.value)
    }

    /// Whether this is lost although nobody typed something else. The formula has new
    /// references then, and its old result.
    fn is_lost(&self, cell: &Cell) -> bool {
        !self.fits(cell)
            && self.formula.is_some()
            && cell.formula.is_some()
            && cell.value == self.value
    }
}

/// The address of a link whose place in the document may be stored apart.
pub(crate) fn link_target(address: &str, place: Option<&str>) -> String {
    match place.filter(|p| !p.is_empty() && !address.contains('#')) {
        Some(place) => format!("{address}#{place}"),
        None => address.to_owned(),
    }
}

/// A number for the values, formulas and formats of all cells.
fn print(sheet: &Sheet) -> u64 {
    let mut state = DefaultHasher::new();
    for (at, cell) in sheet.cells.scan() {
        at.hash(&mut state);
        cell.style_id.hash(&mut state);
        cell.formula.hash(&mut state);
        cell.array_range.hash(&mut state);
        cell.spill.is_some().hash(&mut state);
        std::mem::discriminant(&cell.value).hash(&mut state);
        cell.picture().map(|own| own.index).hash(&mut state);
        match &cell.value {
            CellValue::Empty => {}
            CellValue::Number(n) => n.to_bits().hash(&mut state),
            CellValue::Text(text) => text.hash(&mut state),
            CellValue::Bool(on) => on.hash(&mut state),
            CellValue::Error(error) => error.hash(&mut state),
            CellValue::RichText(runs) => {
                for run in runs.iter() {
                    run.text.hash(&mut state);
                    if let Some(font) = &run.font {
                        font.family.hash(&mut state);
                        font.size_pt.to_bits().hash(&mut state);
                        [font.bold, font.italic, font.underline, font.strikethrough]
                            .hash(&mut state);
                        font.color.hash(&mut state);
                    }
                }
            }
        }
    }
    state.finish()
}

/// Which `Arc` a shared string is, if it is one.
fn address(value: &CellValue) -> Option<usize> {
    match value {
        CellValue::Text(text) => Some(text.as_ptr() as usize),
        CellValue::RichText(runs) => Some(runs.as_ptr() as usize),
        _ => None,
    }
}

/// Whether these bytes are the opened file.
pub(crate) fn is_opened(wb: &Workbook, bytes: &[u8]) -> bool {
    wb.source.as_ref().is_some_and(|s| *s.bytes == *bytes)
}

/// Keep the file that `wb` was read from, so that a save can start from it.
pub(crate) fn remember(wb: &mut Workbook, bytes: Arc<[u8]>) {
    if source(wb, bytes).is_none() {
        // A strict or damaged file. It is written new, and what that loses is named.
        adopt_comments(wb);
        wb.source = None;
    }
}

/// Take the comments of the opened file over into the model, for a workbook that is written
/// without that file from now on. Call it as long as the workbook still has its source.
pub(crate) fn adopt_comments(wb: &mut Workbook) {
    for index in 0..wb.sheets.len() {
        let sheet = &wb.sheets[index];
        let Some(kept) = sheet.kept.as_ref() else {
            continue;
        };
        if kept.comments.text.is_empty() {
            continue;
        }
        let threads = kept.comments.threads.iter();
        let found: Vec<_> = threads
            .filter_map(|(&from, posts)| Some((Comments::current(wb, sheet, from)?, posts.clone())))
            .collect();
        let sheet = &mut wb.sheets[index];
        for (at, mut posts) in found {
            // Somebody changed, replaced or deleted all of it.
            if sheet.threads.contains_key(&at) {
                continue;
            }
            let Some(first) = posts.first_mut() else {
                continue;
            };
            match sheet.comments.get(&at) {
                Some(text) if text.is_empty() => continue,
                Some(text) => first.set_text(text),
                None => {
                    sheet.comments.insert(at, first.text.as_str().into());
                }
            }
            if !first.author.is_empty() {
                let known = sheet.note_authors.entry(at);
                known.or_insert_with(|| first.author.as_str().into());
            }
            // A copy of a sheet cannot have the identities of the original.
            if !first.id.is_empty() && sheet.copied.is_none() {
                sheet.threads.insert(at, posts.into());
            }
        }
        // Nothing of the file has to be hidden any more.
        sheet.comments.retain(|_, text| !text.is_empty());
        sheet.threads.retain(|_, posts| !posts.is_empty());
        sheet.has_comments = !sheet.comments.is_empty();
        if let Some(kept) = sheet.kept.as_mut() {
            Arc::make_mut(kept).comments = Comments::default();
        }
    }
}

fn source(wb: &mut Workbook, bytes: Arc<[u8]>) -> Option<()> {
    let mut archive = Archive::open(&bytes, &wb.limits)?;
    let formats = match archive.has("xl/styles.xml") {
        // Without any format, cells have a default one.
        true => styles::count(&archive.text("xl/styles.xml")?)?.max(1),
        false => wb.styles.len(),
    };
    if formats != wb.styles.len() || !package::usable(&mut archive) {
        return None;
    }
    let mut state = DefaultHasher::new();
    bytes.hash(&mut state);
    let id = state.finish() as u32;
    let source = Arc::get_mut(wb.source.as_mut()?)?;
    let strings: HashMap<usize, usize> = source
        .strings
        .iter()
        .enumerate()
        .filter_map(|(index, value)| Some((address(value)?, index)))
        .collect();
    for sheet in &mut wb.sheets {
        let Some(mut kept) = sheet.kept.take() else {
            continue;
        };
        let known = Arc::get_mut(&mut kept)?;
        known.print = print(sheet);
        let mut used: Vec<usize> = sheet
            .cells
            .scan()
            .filter_map(|(_, cell)| strings.get(&address(&cell.value)?).copied())
            .collect();
        used.sort_unstable();
        used.dedup();
        known.strings = used;
        let cells = std::mem::take(&mut sheet.cells);
        known.model = Some(Box::new(sheet.clone()));
        sheet.cells = cells;
        source.names.insert(known.position, sheet.name.clone());
        sheet.kept = Some(kept);
    }
    source.id = id;
    source.formats = formats;
    source.parts = archive.names().map(str::to_ascii_lowercase).collect();
    source.bytes = bytes;
    for (index, style) in wb.styles.iter_mut().enumerate() {
        style.origin = Origin(Some((id, index as u32)));
    }
    Some(())
}

/// Avoid reusing an imported pivot part number or cache ID, including orphan parts.
pub(crate) fn reserved_pivots(wb: &Workbook) -> std::collections::HashSet<usize> {
    let mut ids = std::collections::HashSet::new();
    if let Some(source) = ready(wb) {
        for path in source
            .part_names()
            .iter()
            .filter(|path| path.starts_with("xl/pivot"))
        {
            if let Some(stem) = path.strip_suffix(".xml") {
                if let Ok(n) = stem
                    .trim_start_matches(|c: char| !c.is_ascii_digit())
                    .parse::<usize>()
                {
                    ids.insert(n);
                }
            }
        }
        if let Some(xml) =
            Archive::open(&source.bytes, &wb.limits).and_then(|mut a| a.text("xl/workbook.xml"))
        {
            if let Ok(doc) = roxmltree::Document::parse(&xml) {
                ids.extend(
                    doc.descendants()
                        .filter_map(|node| node.attribute("cacheId")?.parse::<usize>().ok()),
                );
            }
        }
    }
    ids
}

pub(crate) fn ready(wb: &Workbook) -> Option<&Source> {
    wb.source.as_deref().filter(|s| !s.bytes.is_empty())
}

/// Put what changed in `wb` into the opened file. `rebuilt` is the workbook as a new file.
pub(crate) fn save(wb: &Workbook, kind: ExcelKind, rebuilt: Vec<u8>) -> Result<Vec<u8>> {
    let Some(source) = ready(wb) else {
        return Ok(rebuilt);
    };
    let Some(plan) = plan::Plan::new(wb, source, kind) else {
        return Ok(rebuilt);
    };
    let saved = package::write(plan, &rebuilt);
    debug_assert!(saved.is_some(), "the opened file could not be used");
    // The rebuilt file has less, and nobody was told what is missing.
    let Some(saved) = saved else {
        return Err(JadawelError::MalformedContent(NOT_KEPT.into()));
    };
    if *saved != *source.bytes && !opens_again(&saved, &wb.limits) {
        return Err(JadawelError::SecurityLimit(TOO_LARGE.into()));
    }
    Ok(saved)
}

const NOT_KEPT: &str = "the opened workbook could not be kept whole";

/// The new cells and what is kept may each be small enough, and too large together.
const TOO_LARGE: &str = "the saved workbook would be too large to open again";

/// Whether the reader takes the file. Only a large one that may not fit is read to find out.
fn opens_again(bytes: &[u8], limits: &SecurityLimits) -> bool {
    let Some(sizes) = package::sizes(bytes) else {
        return false;
    };
    let is_small = bytes.len() as u64 <= limits.max_input_bytes / 2
        && sizes.len() <= limits.max_zip_entries
        && sizes.iter().sum::<u64>() <= limits.max_total_uncompressed_bytes / 2
        // A part has more bytes than nodes, by far.
        && sizes.iter().all(|size| {
            *size <= limits.max_entry_uncompressed_bytes / 2
                && *size <= limits.max_xml_nodes as u64 * 4
        });
    is_small
        || again::fits(bytes, limits).unwrap_or(false)
        || crate::parser::parse_bytes(bytes, Some("saved.xlsx"), limits).is_ok()
}

/// Whether a part has macros. Buttons on the ribbon may be there without any.
fn is_macro(path: &str) -> bool {
    crate::losses::part_kind(path) == Some(LossKind::Macros) && !path.starts_with("customui")
}

/// Sheets that do not have the name any more that macros may know them by.
pub(crate) fn sheets_macros_may_miss(wb: &Workbook, kind: ExcelKind) -> Vec<String> {
    let Some(source) = ready(wb).filter(|s| s.parts.iter().any(|part| is_macro(part))) else {
        return Vec::new();
    };
    let is_here = |position: usize, name: &str| {
        wb.sheets.iter().any(|sheet| {
            let kept = sheet.kept.as_ref();
            kept.is_some_and(|kept| kept.position == position) && sheet.name == name
        })
    };
    let names = source.names.iter();
    let missing: Vec<_> = names
        .filter(|(position, name)| !is_here(**position, name))
        .map(|(_, name)| name.clone())
        .collect();
    // Without a plan the macros do not stay, and that is said instead.
    if missing.is_empty() || plan::Plan::new(wb, source, kind).is_none() {
        return Vec::new();
    }
    missing
}

/// The functions of the macros in a file that was just read. The rules for its cells may
/// call some that no cell does.
pub(crate) fn own_functions(wb: &Workbook, parts: &[String]) -> OwnFunctions {
    if !parts
        .iter()
        .any(|part| is_macro(&part.to_ascii_lowercase()))
    {
        return OwnFunctions::default();
    }
    let mut rules = Vec::new();
    for kept in wb.sheets.iter().filter_map(|sheet| sheet.kept.as_ref()) {
        let Ok(doc) = roxmltree::Document::parse(&kept.shell) else {
            continue;
        };
        let formula = |node: &Node<'_, '_>| {
            matches!(
                node.tag_name().name(),
                "formula" | "formula1" | "formula2" | "f"
            )
        };
        let found = doc.descendants().filter(formula);
        rules.extend(found.filter_map(|node| node.text().map(str::to_owned)));
    }
    let sheets = || wb.sheets.iter();
    let cells = sheets().flat_map(|s| s.cells.busy().filter_map(|(_, c)| c.formula.as_deref()));
    let columns = sheets().flat_map(|s| s.tables.iter().flat_map(|t| &t.columns));
    let columns = columns.flat_map(|c| [&c.calculated_column_formula, &c.totals_row_formula]);
    let names = sheets().flat_map(|s| s.local_names.values());
    let names = names.chain(wb.defined_names.values()).map(String::as_str);
    OwnFunctions::in_formulas(
        cells
            .chain(columns.filter_map(|f| f.as_deref()))
            .chain(names)
            .chain(rules.iter().map(String::as_str)),
    )
}

/// What a save loses on each sheet, and in the whole workbook. `None` if the save does not
/// start from an opened file.
pub(crate) fn losses(wb: &Workbook, kind: ExcelKind) -> Option<(Vec<KindSet>, KindSet)> {
    let plan = plan::Plan::new(wb, ready(wb)?, kind)?;
    Some((
        plan.sheets.iter().map(|sheet| sheet.lost).collect(),
        plan.lost,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_is_too_large_does_not_open_again() {
        let mut session = crate::EditSession::new_blank(false);
        for row in 0..50 {
            session.set_cell_input(0, row, 0, "نص").unwrap();
        }
        let bytes = crate::write_xlsx(session.workbook()).unwrap();
        let mut limits = SecurityLimits::default();
        assert!(opens_again(&bytes, &limits));
        let largest = package::sizes(&bytes).unwrap().into_iter().max().unwrap();
        limits.max_entry_uncompressed_bytes = largest;
        assert!(opens_again(&bytes, &limits));
        limits.max_entry_uncompressed_bytes = largest - 1;
        assert!(!opens_again(&bytes, &limits));
    }

    #[test]
    fn unpacking_stops_at_the_limit() {
        let bytes = crate::write_xlsx(crate::EditSession::new_blank(false).workbook()).unwrap();
        let mut archive = Archive::open(&bytes, &SecurityLimits::default()).unwrap();
        archive.limit = archive.bytes("xl/workbook.xml").unwrap().len() as u64;
        assert!(archive.text("xl/workbook.xml").is_some() && !archive.exhausted);
        assert!(archive.text("xl/styles.xml").is_none() && archive.exhausted);
    }
}
