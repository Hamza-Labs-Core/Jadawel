// SPDX-License-Identifier: MPL-2.0
//! Worksheet tables (`xl/tables/*.xml`), custom and built-in Excel table styles,
//! WCAG contrast helpers, and effective cell style resolution.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use crate::error::{JadawelError, Result};
use crate::model::{
    default_theme_colors, parse_cell_ref, BorderEdge, BorderLineStyle, CellStyle, Color,
    MergedRange, Sheet, Workbook,
};
use crate::xml_text::looks_written;

/// Maximum length of an Excel table name (in characters).
pub const MAX_TABLE_NAME_CHARS: usize = 255;

/// Maximum raw inner XML bytes retained for a table's `<autoFilter>` element.
pub const MAX_TABLE_AUTOFILTER_XML_BYTES: usize = 64 * 1024;

/// Maximum `<tableStyleElement>` entries parsed for a single custom `<tableStyle>`.
pub const MAX_TABLE_STYLE_ELEMENTS: usize = 64;

/// Differential border specification for table styles, including inside grid borders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TableBorders {
    pub left: Option<BorderEdge>,
    pub right: Option<BorderEdge>,
    pub top: Option<BorderEdge>,
    pub bottom: Option<BorderEdge>,
    pub inside_h: Option<BorderEdge>,
    pub inside_v: Option<BorderEdge>,
}

impl TableBorders {
    pub fn is_empty(&self) -> bool {
        self.left.is_none()
            && self.right.is_none()
            && self.top.is_none()
            && self.bottom.is_none()
            && self.inside_h.is_none()
            && self.inside_v.is_none()
    }
}

/// Differential formatting record (`<dxf>` in `xl/styles.xml`) with explicit
/// presence tracking so unspecified attributes never override lower layers.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DxfStyle {
    pub font_family: Option<Arc<str>>,
    pub font_size_pt: Option<f32>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strikethrough: Option<bool>,
    pub text_color: Option<Color>,
    pub theme_text: bool,
    pub fill_color: Option<Color>,
    /// The first color of a plain fill, if the file has another one there.
    pub front_color: Option<Color>,
    /// It has a gradient or a pattern, which a single color does not show.
    pub has_other_fill: bool,
    pub borders: TableBorders,
    pub num_fmt_id: Option<u32>,
    pub num_fmt_code: Option<Arc<str>>,
}

impl DxfStyle {
    pub fn is_empty(&self) -> bool {
        self.font_family.is_none()
            && self.font_size_pt.is_none()
            && self.bold.is_none()
            && self.italic.is_none()
            && self.underline.is_none()
            && self.strikethrough.is_none()
            && self.text_color.is_none()
            && self.fill_color.is_none()
            && !self.has_other_fill
            && self.borders.is_empty()
            && self.num_fmt_id.is_none()
            && self.num_fmt_code.is_none()
    }
}

/// OOXML `ST_TableStyleType` region selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TableStyleElementType {
    WholeTable,
    HeaderRow,
    TotalRow,
    FirstColumn,
    LastColumn,
    FirstRowStripe,
    SecondRowStripe,
    FirstColumnStripe,
    SecondColumnStripe,
    FirstHeaderCell,
    LastHeaderCell,
    FirstTotalCell,
    LastTotalCell,
}

impl TableStyleElementType {
    pub fn from_ooxml(s: &str) -> Option<Self> {
        match s {
            "wholeTable" => Some(Self::WholeTable),
            "headerRow" => Some(Self::HeaderRow),
            "totalRow" => Some(Self::TotalRow),
            "firstColumn" => Some(Self::FirstColumn),
            "lastColumn" => Some(Self::LastColumn),
            "firstRowStripe" => Some(Self::FirstRowStripe),
            "secondRowStripe" => Some(Self::SecondRowStripe),
            "firstColumnStripe" => Some(Self::FirstColumnStripe),
            "secondColumnStripe" => Some(Self::SecondColumnStripe),
            "firstHeaderCell" => Some(Self::FirstHeaderCell),
            "lastHeaderCell" => Some(Self::LastHeaderCell),
            "firstTotalCell" => Some(Self::FirstTotalCell),
            "lastTotalCell" => Some(Self::LastTotalCell),
            _ => None,
        }
    }

    pub fn as_ooxml(self) -> &'static str {
        match self {
            Self::WholeTable => "wholeTable",
            Self::HeaderRow => "headerRow",
            Self::TotalRow => "totalRow",
            Self::FirstColumn => "firstColumn",
            Self::LastColumn => "lastColumn",
            Self::FirstRowStripe => "firstRowStripe",
            Self::SecondRowStripe => "secondRowStripe",
            Self::FirstColumnStripe => "firstColumnStripe",
            Self::SecondColumnStripe => "secondColumnStripe",
            Self::FirstHeaderCell => "firstHeaderCell",
            Self::LastHeaderCell => "lastHeaderCell",
            Self::FirstTotalCell => "firstTotalCell",
            Self::LastTotalCell => "lastTotalCell",
        }
    }
}

/// A single region rule inside a [`TableStyleDef`].
#[derive(Debug, Clone, PartialEq)]
pub struct TableStyleElement {
    pub element_type: TableStyleElementType,
    /// Stripe thickness for row/column stripe elements (default `1`).
    pub size: u32,
    /// Differential formatting applied to matching cells.
    pub style: DxfStyle,
    /// Optional `<dxfs>` index from `xl/styles.xml`.
    pub dxf_id: Option<usize>,
}

/// Custom or resolved table style definition (`<tableStyle>` in `xl/styles.xml`).
#[derive(Debug, Clone, PartialEq)]
pub struct TableStyleDef {
    pub name: String,
    pub pivot: bool,
    pub table: bool,
    pub elements: Vec<TableStyleElement>,
}

impl TableStyleDef {
    pub fn element(&self, kind: TableStyleElementType) -> Option<&TableStyleElement> {
        self.elements.iter().find(|el| el.element_type == kind)
    }
}

/// Original OOXML table part, relationships, and related subparts (e.g. `<extLst>` targets)
/// preserved verbatim when a table is untouched and patched in-place when edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRawPart {
    /// Original UTF-8 XML of `xl/tables/table*.xml`.
    pub xml: String,
    /// Original normalized ZIP path (e.g. `"xl/tables/table77.xml"`).
    pub part_path: Option<String>,
    /// Original worksheet relationship ID (e.g. `"rId98"`).
    pub rel_id: Option<String>,
    /// Original worksheet relationship `Target` attribute (e.g. `"../tables/table77.xml"`).
    pub rel_target: Option<String>,
    /// Original `xl/tables/_rels/table*.xml.rels` XML, if present.
    pub rels_xml: Option<String>,
    /// Extra internal parts referenced by `rels_xml` (normalized archive path -> raw bytes).
    pub related_parts: Vec<(String, Vec<u8>)>,
    /// Content-type overrides for `related_parts` (`/path` -> `ContentType`).
    pub related_content_types: Vec<(String, String)>,
}

/// An unreadable, overlapping, or out-of-bounds table part preserved verbatim
/// so untouched saves never silently lose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpaqueTablePart {
    pub raw_bytes: Vec<u8>,
    /// Original normalized ZIP path (e.g. `"xl/tables/table77.xml"`).
    pub part_path: Option<String>,
    /// Original worksheet relationship ID (e.g. `"rId98"`).
    pub rel_id: Option<String>,
    /// Original worksheet relationship `Target` attribute (e.g. `"../tables/table77.xml"`).
    pub rel_target: Option<String>,
    /// Best-effort display label (table `displayName`/`name` or archive part filename).
    pub name_hint: Option<String>,
    pub rels_xml: Option<String>,
    pub related_parts: Vec<(String, Vec<u8>)>,
    pub related_content_types: Vec<(String, String)>,
    /// Best-effort bounding range if `ref` parsed in bounds (for edit collision checks).
    pub range_hint: Option<MergedRange>,
    /// Human-readable reason the table was preserved as opaque.
    pub reason: String,
}

/// Preserved `<autoFilter>` attached to a worksheet [`Table`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableAutoFilter {
    pub range: MergedRange,
    /// Preserved inner XML children (e.g. `<filterColumn>...</filterColumn>`),
    /// kept verbatim across round-trips when present.
    pub raw_inner_xml: Option<String>,
    /// Complete original `<autoFilter ...>...</autoFilter>` element XML (preserving
    /// attributes such as `xr:uid`, prefixes, and any nested `<sortState>`).
    pub raw_element_xml: Option<String>,
    /// Namespace prefix bindings (`(prefix, uri)`) inherited from the enclosing `<table>`
    /// element so prefixed filter children (e.g. `x:filterColumn`) stay valid.
    pub inherited_namespaces: Vec<(String, String)>,
}

impl TableAutoFilter {
    pub fn simple(range: MergedRange) -> Self {
        Self {
            range,
            raw_inner_xml: None,
            raw_element_xml: None,
            inherited_namespaces: Vec::new(),
        }
    }
}

/// A single column in a worksheet [`Table`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableColumn {
    pub id: u32,
    pub name: String,
    pub totals_row_label: Option<String>,
    pub totals_row_function: Option<String>,
    pub calculated_column_formula: Option<String>,
    pub totals_row_formula: Option<String>,
    pub header_row_dxf_id: Option<usize>,
    pub data_dxf_id: Option<usize>,
    pub totals_row_dxf_id: Option<usize>,
}

impl TableColumn {
    pub fn new(id: u32, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            totals_row_label: None,
            totals_row_function: None,
            calculated_column_formula: None,
            totals_row_formula: None,
            header_row_dxf_id: None,
            data_dxf_id: None,
            totals_row_dxf_id: None,
        }
    }
}

/// A structured spreadsheet table (`xl/tables/table*.xml` or ODS `<table:database-range>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// Workbook-unique positive table id (`>= 1`).
    pub id: u32,
    /// Internal table name (unique case-insensitively across the workbook).
    pub name: String,
    /// Display name used in structured references (unique case-insensitively across the workbook).
    pub display_name: String,
    /// Inclusive 0-based rectangular cell range covering header, data, and total rows.
    pub range: MergedRange,
    /// Whether the top row of `range` is a header row (`headerRowCount >= 1`).
    pub header_row: bool,
    /// Whether the bottom row of `range` is a total row (`totalsRowCount >= 1`).
    pub total_row: bool,
    /// OOXML `totalsRowShown` flag (defaults to `true` when omitted in XML).
    pub totals_row_shown: bool,
    /// Alternating row stripes (`showRowStripes`).
    pub banded_rows: bool,
    /// Alternating column stripes (`showColumnStripes`).
    pub banded_columns: bool,
    /// Emphasize first logical column (`showFirstColumn`; rightmost on RTL sheets).
    pub first_column: bool,
    /// Emphasize last logical column (`showLastColumn`; leftmost on RTL sheets).
    pub last_column: bool,
    /// Style identifier (e.g. `"TableStyleMedium2"` or a custom `TableStyleDef::name`).
    pub style_id: Option<String>,
    /// Column definitions; length matches `range.end_col - range.start_col + 1`.
    pub columns: Vec<TableColumn>,
    /// Preserved `<autoFilter>` element, if present.
    pub autofilter: Option<TableAutoFilter>,
    /// Preserved sibling `<sortState ...>...</sortState>` element XML, if present.
    pub sort_state_xml: Option<String>,
    pub header_row_dxf_id: Option<usize>,
    pub data_dxf_id: Option<usize>,
    pub totals_row_dxf_id: Option<usize>,
    pub table_border_dxf_id: Option<usize>,
    pub header_row_border_dxf_id: Option<usize>,
    pub totals_row_border_dxf_id: Option<usize>,
    /// Original `xl/tables/table*.xml` part and relationships for lossless round-trip
    /// and surgical in-place patching when edited.
    pub raw_part: Option<TableRawPart>,
    /// `false` when parsed untouched from disk; set to `true` only by edits touching this table.
    pub dirty: bool,
}

impl Table {
    /// Number of columns spanned by the table range.
    pub fn col_count(&self) -> u32 {
        self.range
            .end_col
            .saturating_sub(self.range.start_col)
            .saturating_add(1)
    }

    /// Inclusive `(start_row, end_row)` of data rows, or `None` if the table has no data rows.
    pub fn data_row_bounds(&self) -> Option<(u32, u32)> {
        let start = if self.header_row {
            self.range.start_row.checked_add(1)?
        } else {
            self.range.start_row
        };
        let end = if self.total_row {
            self.range.end_row.checked_sub(1)?
        } else {
            self.range.end_row
        };
        (start <= end).then_some((start, end))
    }

    pub fn is_header_row(&self, row: u32) -> bool {
        self.header_row && row == self.range.start_row
    }

    pub fn is_total_row(&self, row: u32) -> bool {
        self.total_row && row == self.range.end_row && !self.is_header_row(row)
    }

    pub fn is_data_row(&self, row: u32) -> bool {
        self.range.start_row <= row
            && row <= self.range.end_row
            && !self.is_header_row(row)
            && !self.is_total_row(row)
    }

    pub fn column_index_for_col(&self, col: u32) -> Option<usize> {
        if col >= self.range.start_col && col <= self.range.end_col {
            Some((col - self.range.start_col) as usize)
        } else {
            None
        }
    }

    /// Allocates the next positive column id not already used in this table.
    pub fn next_column_id(&self) -> u32 {
        self.columns
            .iter()
            .map(|c| c.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
            .max(1)
    }

    /// Returns a unique non-empty column name within this table (case-insensitive),
    /// optionally ignoring `skip_idx` when renaming an existing column.
    pub fn unique_column_name(&self, preferred: Option<&str>, skip_idx: Option<usize>) -> String {
        let columns = self.columns.iter().enumerate();
        let mut wanted: Vec<Wanted<'_>> = columns
            .map(|(i, c)| match preferred {
                _ if skip_idx != Some(i) => Wanted::Kept(&c.name),
                Some(text) => Wanted::Own(text),
                None => Wanted::New(None),
            })
            .collect();
        let at = skip_idx.filter(|&i| i < wanted.len()).unwrap_or_else(|| {
            wanted.push(Wanted::New(preferred));
            wanted.len() - 1
        });
        column_names(&wanted).swap_remove(at)
    }

    /// Drops any `*DxfId` fields referencing indices `>= dxf_count`.
    /// Returns `true` if any invalid DXF reference was dropped.
    pub fn strip_invalid_dxf_ids(&mut self, dxf_count: usize) -> bool {
        let mut dropped = false;
        let mut check = |slot: &mut Option<usize>| {
            if let Some(id) = *slot {
                if id >= dxf_count {
                    *slot = None;
                    dropped = true;
                }
            }
        };
        check(&mut self.header_row_dxf_id);
        check(&mut self.data_dxf_id);
        check(&mut self.totals_row_dxf_id);
        check(&mut self.table_border_dxf_id);
        check(&mut self.header_row_border_dxf_id);
        check(&mut self.totals_row_border_dxf_id);
        for col in &mut self.columns {
            check(&mut col.header_row_dxf_id);
            check(&mut col.data_dxf_id);
            check(&mut col.totals_row_dxf_id);
        }
        dropped
    }
}

/// The longest column name that Excel opens, in units of UTF-16.
pub const MAX_COLUMN_NAME: usize = 255;

/// How long a letter such as `_x0041_` is.
const WRITTEN_LETTER: usize = 7;

/// The letter that a text means with the `_x0041_` that it starts with.
fn written_letter(text: &str) -> Option<char> {
    let hex = text.strip_prefix("_x")?.get(..4)?;
    let is_hex = text[6..].starts_with('_') && hex.bytes().all(|b| b.is_ascii_hexdigit());
    char::from_u32(u32::from_str_radix(hex, 16).ok().filter(|_| is_hex)?)
}

/// The name of a column as its header cell shows it, with real line breaks.
pub fn column_text(name: &str) -> std::borrow::Cow<'_, str> {
    if !name.contains("_x") {
        return name.into();
    }
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(at) = rest.find("_x") {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let (ch, len) = written_letter(rest).map_or(('_', 1), |ch| (ch, WRITTEN_LETTER));
        out.push(ch);
        rest = &rest[len..];
    }
    out.push_str(rest);
    out.into()
}

/// What the names of two columns in one table may not share. References go by the text that a
/// header shows, in any case, so `_x005F_x0041_` and `_X0041_` are the same name for them.
pub fn column_key(name: &str) -> String {
    column_text(name).to_lowercase()
}

/// `text` as the name of a column. A name that is fine already stays as it is.
fn column_name(text: &str, longest: usize) -> String {
    let shown = column_text(text);
    let fits = shown.encode_utf16().count() <= longest;
    if fits && !text.contains(char::is_control) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut room = longest;
    let shown = shown.replace("\r\n", "\n");
    for (at, ch) in shown.char_indices() {
        if ch.len_utf16() > room {
            break;
        }
        room -= ch.len_utf16();
        match ch {
            '\r' => out.push_str("_x000a_"),
            // It would be read as another letter.
            '_' if looks_written(&shown[at + 1..], char::is_control) => out.push_str("_x005F_"),
            _ if ch.is_control() => out.push_str(&format!("_x{:04x}_", ch as u32)),
            _ => out.push(ch),
        }
    }
    out
}

/// Allocates a unique non-empty column name given the [`column_key`] of each used one.
/// Preserves leading/trailing spaces verbatim (as Excel requires so header cells and
/// structured references like `Sales[[ Cost ]]` always agree).
///
/// The name is written as Excel files have it: at most [`MAX_COLUMN_NAME`] characters, and
/// a line break as `_x000a_`. [`column_text`] gives what its header cell shows.
pub fn unique_column_name_against(preferred: Option<&str>, used: &HashSet<String>) -> String {
    let names = assign(used, &[Wanted::New(preferred)], false);
    names.and_then(|mut names| names.pop()).unwrap_or_default()
}

/// What a column should be called.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Wanted<'a> {
    /// The name that it has, whatever the others get.
    Kept(&'a str),
    /// Its name, or what its header says. Formulas may use it already.
    Own(&'a str),
    /// It has no name. This would be a good one.
    New(Option<&'a str>),
}

/// Names for all columns of one table in their order, worked out together. A column keeps its own
/// name if a reference can find it there, and only then the others get numbers, so no number takes
/// the name of a later column away. Names that are too long are cut.
pub(crate) fn column_names(wanted: &[Wanted<'_>]) -> Vec<String> {
    // Without `whole` there is always a name.
    assign(&HashSet::new(), wanted, false).unwrap_or_default()
}

/// The same, but `None` if a name of a column would be cut, also to make room for its number.
pub(crate) fn whole_column_names(wanted: &[Wanted<'_>]) -> Option<Vec<String>> {
    assign(&HashSet::new(), wanted, true)
}

/// How long a name is where it is shown.
fn units(name: &str) -> usize {
    column_text(name).encode_utf16().count()
}

fn assign(used: &HashSet<String>, wanted: &[Wanted<'_>], whole: bool) -> Option<Vec<String>> {
    let mut names = Names::new(used);
    for (at, wanted) in wanted.iter().enumerate() {
        if let Wanted::Kept(name) = wanted {
            names.take(column_key(name), at, column_text(name).is_ascii());
        }
    }
    let filled = |text: &&str| !text.trim().is_empty();
    let own = |wanted: &Wanted<'_>| match wanted {
        Wanted::Own(text) => Some(*text)
            .filter(filled)
            .map(|text| column_name(text, usize::MAX)),
        Wanted::Kept(_) | Wanted::New(_) => None,
    };
    let own: Vec<Option<String>> = wanted.iter().map(own).collect();
    let mut out: Vec<Option<String>> = vec![None; wanted.len()];
    for (at, (out, name)) in out.iter_mut().zip(&own).enumerate() {
        if let Wanted::Kept(name) = wanted[at] {
            *out = Some(name.to_owned());
        }
        let Some(name) = name else {
            continue;
        };
        if units(name) <= MAX_COLUMN_NAME {
            *out = names.keep_at(at, name).then(|| name.clone());
        } else if whole {
            return None;
        }
    }
    for (at, (out, wanted)) in out.iter_mut().zip(wanted).enumerate() {
        if let Wanted::New(Some(text)) = wanted {
            if filled(text) {
                let name = column_name(text, MAX_COLUMN_NAME);
                *out = names.add(at, &name).then_some(name);
            }
        }
    }
    names.others_are_known();
    for (at, ((out, own), wanted)) in out.iter_mut().zip(&own).zip(wanted).enumerate() {
        if out.is_some() {
            continue;
        }
        let text = match wanted {
            Wanted::Kept(name) => Some(*name),
            Wanted::Own(_) => own.as_deref(),
            Wanted::New(text) => text.filter(filled),
        };
        let Some(text) = text else {
            *out = Some(names.blank(at));
            continue;
        };
        let name = column_name(text, MAX_COLUMN_NAME);
        // A shorter name was not in the table, and a reference could mean another column with it.
        let is_cut = units(text) > MAX_COLUMN_NAME;
        let is_meant = is_cut && names.is_meant(&column_key(&name), false);
        *out = if !is_meant && names.add(at, &name) {
            Some(name)
        } else if let Some(name) = names.numbered(at, &name, whole && own.is_some()) {
            Some(name)
        } else if whole && own.is_some() {
            return None;
        } else {
            Some(names.blank(at))
        };
    }
    out.into_iter().collect()
}

/// A [`column_key`], and where it has a sigma at the end of a word or another one elsewhere. Only
/// such a sigma can be a large one in a formula, and a large one is found by where it is.
struct Key {
    text: String,
    /// The second byte of each.
    sigmas: Vec<usize>,
}

impl Key {
    fn new(text: &str) -> Self {
        let mut sigmas = Vec::new();
        if text.contains(['σ', 'ς']) {
            let by_place = text.replace(['σ', 'ς'], "Σ").to_lowercase();
            let both = text.char_indices().zip(by_place.chars());
            let same = both.filter(|((_, a), b)| a == b && matches!(a, 'σ' | 'ς'));
            sigmas.extend(same.map(|((at, _), _)| at + 1));
        }
        Self {
            text: text.to_owned(),
            sigmas,
        }
    }

    /// Whether this part can be written in a way that is the part of `other` from `to` on.
    fn has_same(&self, part: Range<usize>, other: &Self, to: usize) -> bool {
        let start = part.start;
        let a = &self.text.as_bytes()[part];
        let Some(b) = other.text.as_bytes().get(to..to + a.len()) else {
            return false;
        };
        if a == b {
            return true;
        }
        if self.sigmas.is_empty() || other.sigmas.is_empty() {
            return false;
        }
        a.iter().zip(b).enumerate().all(|(i, (a, b))| {
            let is_large = |key: &Self, at: usize| key.sigmas.binary_search(&at).is_ok();
            a == b || (is_large(self, start + i) && is_large(other, to + i))
        })
    }
}

/// The name of a column that references can mean already.
struct Other {
    key: Key,
    /// Such a name is not found by other letters, even by one that is the same in small letters.
    is_ascii: bool,
}

/// A name with letters such as `_x0041_`. They are letters only with a small `x`, but names are
/// found in any case: for the name `_X0041_2`, a formula can have `_x0041_2`, which means `A2` if
/// there is no such name.
struct Written {
    key: Key,
    /// Where each one starts, and what it means. Two of them can share a `_`, and then only one
    /// of both is a letter.
    letters: Vec<(usize, char)>,
}

impl Written {
    fn new(key: &str) -> Option<Self> {
        let letter = |(at, _): (usize, &str)| Some((at, written_letter(&key[at..])?));
        let letters: Vec<_> = key.match_indices("_x").filter_map(letter).collect();
        (!letters.is_empty()).then(|| Self {
            key: Key::new(key),
            letters,
        })
    }

    /// Whether a formula that writes this name in some way can mean `other` with it.
    fn can_mean(&self, other: &Other) -> bool {
        let (end, other_end) = (self.key.text.len(), other.key.text.len());
        // How far both are the same, with each letter as it is written or as what it means.
        let mut same = BTreeSet::from([(0, 0)]);
        while let Some((at, to)) = same.pop_first() {
            let next = self.letters.partition_point(|(start, _)| *start < at);
            let next = self.letters.get(next);
            let stop = next.map_or(end, |(start, _)| *start);
            if !self.key.has_same(at..stop, &other.key, to) {
                continue;
            }
            let to = to + stop - at;
            let Some(&(at, letter)) = next else {
                if to == other_end {
                    return true;
                }
                continue;
            };
            // As it is written, which starts with a `_`.
            if other.key.text.as_bytes().get(to) == Some(&b'_') {
                same.insert((at + 1, to + 1));
            }
            let small = letter.to_lowercase().to_string();
            let is_found = match letter {
                _ if other.is_ascii && !letter.is_ascii() => false,
                'Σ' => other.key.sigmas.binary_search(&(to + 1)).is_ok(),
                _ => other.key.text.as_bytes()[to..].starts_with(small.as_bytes()),
            };
            if is_found {
                same.insert((at + WRITTEN_LETTER, to + small.len()));
            }
        }
        false
    }
}

/// What a [`column_key`] has in common with every name that it can mean, and with every name that
/// can mean it: all letters without any `_`, and each `_x0041_` as what it means, over and over.
/// Without a `_`, no two such letters share anything, so their order does not matter.
fn family(key: &str) -> String {
    fn add(out: &mut Vec<char>, c: char) {
        match c {
            '_' => return,
            // Which one it is depends on the letters around it, and those can change.
            'ς' => out.push('σ'),
            _ => out.push(c),
        }
        let Some(start) = out.len().checked_sub(WRITTEN_LETTER - 2) else {
            return;
        };
        let hex: Option<u32> = match &out[start..] {
            ['x', digits @ ..] => digits
                .iter()
                .try_fold(0, |all, c| Some(all * 16 + c.to_digit(16)?)),
            _ => None,
        };
        if let Some(letter) = hex.and_then(char::from_u32) {
            out.truncate(start);
            for c in letter.to_lowercase() {
                add(out, c);
            }
        }
    }
    let mut out = Vec::with_capacity(key.len());
    for c in key.chars() {
        add(&mut out, c);
    }
    out.into_iter().collect()
}

/// Whether a column can get a new name.
enum Place {
    Free,
    /// Only a column after this one can.
    After(usize),
    Taken,
}

/// The numbers with so many digits that go after one name. Each one is looked at once, and once
/// more if it was free only for later columns, so thousands of columns with one name do not each
/// start again.
struct Numbers {
    next: u32,
    end: u32,
    /// Those that are free after a column, by its place.
    later: BTreeSet<(usize, u32)>,
    /// Those that are free by now.
    free: BTreeSet<u32>,
}

impl Numbers {
    fn new(digits: u32) -> Self {
        let end = 10_u32.pow(digits);
        Self {
            next: (end / 10).max(2),
            end,
            later: BTreeSet::new(),
            free: BTreeSet::new(),
        }
    }

    /// The first number for the column at `at`. Later calls are for later columns.
    fn take(&mut self, at: usize, mut place: impl FnMut(u32) -> Place) -> Option<u32> {
        while let Some((_, number)) = self.later.first().copied().filter(|(after, _)| *after < at) {
            self.later.pop_first();
            self.free.insert(number);
        }
        while let Some(number) = self.free.pop_first() {
            if matches!(place(number), Place::Free) {
                return Some(number);
            }
        }
        while self.next < self.end {
            let number = self.next;
            self.next += 1;
            match place(number) {
                Place::Free => return Some(number),
                Place::After(after) => {
                    self.later.insert((after, number));
                }
                Place::Taken => {}
            }
        }
        None
    }
}

/// The names of a table while its columns get theirs.
struct Names {
    /// Each [`column_key`], with the columns that have it and whether their text is ASCII.
    used: HashMap<String, Vec<(usize, bool)>>,
    /// The names that references can mean already, and whether all with that key are ASCII.
    others: Vec<(String, bool)>,
    /// The same by their [`family`], once a name asks for them.
    families: Option<HashMap<String, Vec<Other>>>,
    /// By the key of the name before the number, whether it is ASCII, and how many digits follow.
    numbers: HashMap<(String, bool, u32), Numbers>,
    next_blank: u32,
}

impl Names {
    fn new(used: &HashSet<String>) -> Self {
        Self {
            used: used
                .iter()
                .map(|key| (key.clone(), vec![(0, false)]))
                .collect(),
            others: Vec::new(),
            families: None,
            numbers: HashMap::new(),
            next_blank: 1,
        }
    }

    fn take(&mut self, key: String, at: usize, is_ascii: bool) {
        self.used.entry(key).or_default().push((at, is_ascii));
    }

    /// Take a name that nothing uses yet. Returns whether it was free.
    fn add(&mut self, at: usize, name: &str) -> bool {
        let key = column_key(name);
        let is_free = !self.used.contains_key(&key);
        if is_free {
            self.take(key, at, column_text(name).is_ascii());
        }
        is_free
    }

    /// Take the name that the column at `at` has already, unless a reference with it finds another
    /// column. As [`crate::formula::tables::column_named`] does it: the first column goes first,
    /// but one in ASCII is not found by other letters, such as the sign for Kelvin for a K.
    fn keep_at(&mut self, at: usize, name: &str) -> bool {
        let (key, is_ascii) = (column_key(name), column_text(name).is_ascii());
        let hides = |first: bool, later: bool| !first || later;
        let mut same = self.used.get(&key).into_iter().flatten();
        let is_hidden = same.any(|&(other, other_is_ascii)| match other < at {
            true => hides(other_is_ascii, is_ascii),
            false => hides(is_ascii, other_is_ascii),
        });
        if !is_hidden {
            self.take(key, at, is_ascii);
        }
        !is_hidden
    }

    /// The names so far are those that no number may take a reference from.
    fn others_are_known(&mut self) {
        let others = self.used.iter().map(|(key, columns)| {
            let is_ascii = columns.iter().all(|(_, is_ascii)| *is_ascii);
            (key.clone(), is_ascii)
        });
        self.others = others.collect();
    }

    /// Whether a formula can write this new [`column_key`] in a way that means another column
    /// now. If it `has_twin`, which is an earlier one in ASCII with the same key, then that one
    /// keeps everything that is written in ASCII.
    fn is_meant(&mut self, key: &str, has_twin: bool) -> bool {
        let Some(written) = Written::new(key) else {
            return false;
        };
        let families = self.families.get_or_insert_with(|| {
            let mut families: HashMap<String, Vec<Other>> = HashMap::new();
            for (key, is_ascii) in &self.others {
                let other = Other {
                    key: Key::new(key),
                    is_ascii: *is_ascii,
                };
                families.entry(family(key)).or_default().push(other);
            }
            families
        });
        let others = families.get(&family(key));
        others.into_iter().flatten().any(|other| {
            let is_kept = has_twin && other.is_ascii;
            !is_kept && written.can_mean(other)
        })
    }

    /// Whether the column at `at` can get this new name, so that every reference still finds the
    /// column that it finds now.
    fn place(&mut self, at: usize, name: &str) -> Place {
        let (key, is_ascii) = (column_key(name), column_text(name).is_ascii());
        let twins = self.used.get(&key);
        // Only after a name in ASCII, one with other letters is another name.
        if twins.is_some_and(|twins| is_ascii || twins.iter().any(|(_, is_ascii)| !is_ascii)) {
            return Place::Taken;
        }
        let after = twins.and_then(|twins| twins.iter().map(|(at, _)| *at).max());
        if self.is_meant(&key, after.is_some()) {
            return Place::Taken;
        }
        match after {
            Some(after) if after >= at => Place::After(after),
            _ => Place::Free,
        }
    }

    /// Take a name with a number after it, which may cut the name unless it has to be `whole`.
    fn numbered(&mut self, at: usize, name: &str, whole: bool) -> Option<String> {
        let length = units(name);
        for digits in 1..=9 {
            let room = MAX_COLUMN_NAME - digits as usize;
            if whole && length > room {
                return None;
            }
            let start = column_name(name, room);
            let is_ascii = column_text(&start).is_ascii();
            let tried = (column_key(&start), is_ascii, digits);
            let numbers = self.numbers.remove(&tried);
            let mut numbers = numbers.unwrap_or_else(|| Numbers::new(digits));
            let number = numbers.take(at, |number| self.place(at, &format!("{start}{number}")));
            self.numbers.insert(tried, numbers);
            if let Some(number) = number {
                let name = format!("{start}{number}");
                self.take(column_key(&name), at, is_ascii);
                return Some(name);
            }
        }
        None
    }

    /// Take a name for a column that has none.
    fn blank(&mut self, at: usize) -> String {
        loop {
            let name = format!("Column{}", self.next_blank);
            self.next_blank = self.next_blank.saturating_add(1);
            if self.add(at, &name) {
                return name;
            }
        }
    }
}

/// Options used when creating a new worksheet table via [`crate::EditSession::create_table`].
#[derive(Debug, Clone)]
pub struct TableCreateOptions {
    pub name: Option<String>,
    pub header_row: bool,
    pub total_row: bool,
    pub banded_rows: bool,
    pub banded_columns: bool,
    pub first_column: bool,
    pub last_column: bool,
    pub style_id: Option<String>,
}

impl Default for TableCreateOptions {
    fn default() -> Self {
        Self {
            name: None,
            header_row: true,
            total_row: false,
            banded_rows: true,
            banded_columns: false,
            first_column: false,
            last_column: false,
            style_id: Some("TableStyleMedium2".to_string()),
        }
    }
}

/// Partial update for table flags and style via [`crate::EditSession::update_table_options`].
#[derive(Debug, Clone, Default)]
pub struct TableOptionsPatch {
    pub header_row: Option<bool>,
    pub total_row: Option<bool>,
    pub banded_rows: Option<bool>,
    pub banded_columns: Option<bool>,
    pub first_column: Option<bool>,
    pub last_column: Option<bool>,
    pub style_id: Option<Option<String>>,
}

/// Validates an Excel table `name` / `displayName` according to ECMA-376 §18.5.1.2.
pub fn validate_table_name(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if count == 0 || count > MAX_TABLE_NAME_CHARS {
        return Err(JadawelError::MalformedContent(
            "Table name must be 1 to 255 characters.".to_string(),
        ));
    }
    let mut chars = trimmed.chars();
    let first = chars.next().unwrap();
    if !(first.is_alphabetic() || first == '_' || first == '\\') {
        return Err(JadawelError::MalformedContent(
            "Table name must start with a letter, underscore, or backslash.".to_string(),
        ));
    }
    if chars.any(|c| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '\\')) || c.is_control()) {
        return Err(JadawelError::MalformedContent(
            "Table name contains invalid characters or spaces.".to_string(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "c" || lower == "r" {
        return Err(JadawelError::MalformedContent(
            "Table name cannot be 'C' or 'R'.".to_string(),
        ));
    }
    if parse_cell_ref(trimmed).is_some() || looks_like_r1c1(trimmed) {
        return Err(JadawelError::MalformedContent(
            "Table name cannot match a cell reference.".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn looks_like_r1c1(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 2 {
        return false;
    }
    let mut i = 0;
    let mut has_r = false;
    let mut has_c = false;
    if matches!(b[i], b'r' | b'R') {
        has_r = true;
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start && i == b.len() {
            return true;
        }
    }
    if i < b.len() && matches!(b[i], b'c' | b'C') {
        has_c = true;
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    (has_r || has_c) && i == b.len()
}

/// Computes the WCAG 2.1 contrast ratio between two opaque colors (`1.0..=21.0`).
pub fn wcag_contrast_ratio(a: Color, b: Color) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn relative_luminance(c: Color) -> f64 {
    fn channel(v: u8) -> f64 {
        let s = f64::from(v) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
}

/// Picks the higher-contrast text ink (`lt1` or `dk1`, falling back to pure white/black if
/// custom theme `lt1`/`dk1` fail 4.5:1) against background `bg`.
fn contrasting_ink(bg: Color, lt1: Color, dk1: Color) -> Color {
    let c_lt = wcag_contrast_ratio(bg, lt1);
    let c_dk = wcag_contrast_ratio(bg, dk1);
    let (best, best_ratio) = if c_lt >= c_dk {
        (lt1, c_lt)
    } else {
        (dk1, c_dk)
    };
    if best_ratio >= 4.5 {
        return best;
    }
    let white = Color::rgb(255, 255, 255);
    let black = Color::rgb(0, 0, 0);
    if wcag_contrast_ratio(bg, white) >= wcag_contrast_ratio(bg, black) {
        white
    } else {
        black
    }
}

/// Resolves an Excel built-in table style name (`TableStyleLight1`..`21`,
/// `TableStyleMedium1`..`28`, `TableStyleDark1`..`11`) against `theme_colors`.
pub fn resolve_builtin_excel_table_style(
    style_name: &str,
    theme_colors: &[Color],
) -> Option<TableStyleDef> {
    let trimmed = style_name.trim();
    let (family, num_str) = if let Some(rest) = strip_prefix_ascii_ci(trimmed, "TableStyleLight") {
        ("Light", rest)
    } else if let Some(rest) = strip_prefix_ascii_ci(trimmed, "TableStyleMedium") {
        ("Medium", rest)
    } else {
        let rest = strip_prefix_ascii_ci(trimmed, "TableStyleDark")?;
        ("Dark", rest)
    };
    let idx: u32 = num_str.parse().ok()?;
    let defaults = default_theme_colors();
    let theme = |i: usize| -> Color { theme_colors.get(i).copied().unwrap_or(defaults[i]) };
    let lt1 = theme(0);
    let dk1 = theme(1);
    let accent_slot = |slot: u32| -> Color {
        match slot {
            0 => dk1,
            1 => theme(4), // accent1
            2 => theme(5), // accent2
            3 => theme(6), // accent3
            4 => theme(7), // accent4
            5 => theme(8), // accent5
            6 => theme(9), // accent6
            _ => theme(4),
        }
    };

    let mut elements: Vec<TableStyleElement> = Vec::new();
    let edge = |style: BorderLineStyle, color: Color| {
        Some(BorderEdge {
            style,
            color: Some(color),
        })
    };
    let mut push_el = |kind: TableStyleElementType, mut style: DxfStyle| {
        style.theme_text = style.text_color == Some(dk1);
        elements.push(TableStyleElement {
            element_type: kind,
            size: 1,
            style,
            dxf_id: None,
        });
    };

    match family {
        "Light" if (1..=21).contains(&idx) => {
            let band = (idx - 1) / 7; // 0: 1..7, 1: 8..14, 2: 15..21
            let slot = (idx - 1) % 7;
            let base = accent_slot(slot);
            let stripe_bg = if slot == 0 {
                lt1.with_tint(-0.10)
            } else {
                base.with_tint(0.80)
            };
            let border_soft = if slot == 0 {
                lt1.with_tint(-0.25)
            } else {
                base.with_tint(0.40)
            };
            let header_ink_on_paper = contrasting_ink(lt1, lt1, dk1);
            let stripe_ink = contrasting_ink(stripe_bg, lt1, dk1);

            match band {
                0 => {
                    // Light 1..7: minimal horizontal accents, unshaded header, light row stripes.
                    push_el(
                        TableStyleElementType::WholeTable,
                        DxfStyle {
                            text_color: Some(header_ink_on_paper),
                            borders: TableBorders {
                                top: edge(BorderLineStyle::Thin, base),
                                bottom: edge(BorderLineStyle::Thin, base),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::HeaderRow,
                        DxfStyle {
                            bold: Some(true),
                            text_color: Some(header_ink_on_paper),
                            borders: TableBorders {
                                top: edge(BorderLineStyle::Thin, base),
                                bottom: edge(BorderLineStyle::Thin, base),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstRowStripe,
                        DxfStyle {
                            fill_color: Some(stripe_bg),
                            text_color: Some(stripe_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstColumnStripe,
                        DxfStyle {
                            fill_color: Some(stripe_bg),
                            text_color: Some(stripe_ink),
                            ..Default::default()
                        },
                    );
                }
                1 => {
                    // Light 8..14: solid colored header, tinted row stripes with subtle horizontal rules.
                    let header_bg = base;
                    let header_ink = contrasting_ink(header_bg, lt1, dk1);
                    push_el(
                        TableStyleElementType::WholeTable,
                        DxfStyle {
                            text_color: Some(header_ink_on_paper),
                            borders: TableBorders {
                                top: edge(BorderLineStyle::Thin, base),
                                bottom: edge(BorderLineStyle::Thin, base),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::HeaderRow,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(header_bg),
                            text_color: Some(header_ink),
                            borders: TableBorders {
                                top: edge(BorderLineStyle::Thin, base),
                                bottom: edge(BorderLineStyle::Thin, base),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstRowStripe,
                        DxfStyle {
                            fill_color: Some(stripe_bg),
                            text_color: Some(stripe_ink),
                            borders: TableBorders {
                                top: edge(BorderLineStyle::Thin, border_soft),
                                bottom: edge(BorderLineStyle::Thin, border_soft),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstColumnStripe,
                        DxfStyle {
                            fill_color: Some(stripe_bg),
                            text_color: Some(stripe_ink),
                            ..Default::default()
                        },
                    );
                }
                _ => {
                    // Light 15..21: full grid borders, clean header with medium divider.
                    push_el(
                        TableStyleElementType::WholeTable,
                        DxfStyle {
                            text_color: Some(header_ink_on_paper),
                            borders: TableBorders {
                                left: edge(BorderLineStyle::Thin, border_soft),
                                right: edge(BorderLineStyle::Thin, border_soft),
                                top: edge(BorderLineStyle::Thin, border_soft),
                                bottom: edge(BorderLineStyle::Thin, border_soft),
                                inside_h: edge(BorderLineStyle::Thin, border_soft),
                                inside_v: edge(BorderLineStyle::Thin, border_soft),
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::HeaderRow,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(lt1),
                            text_color: Some(header_ink_on_paper),
                            borders: TableBorders {
                                left: edge(BorderLineStyle::Thin, base),
                                right: edge(BorderLineStyle::Thin, base),
                                top: edge(BorderLineStyle::Thin, base),
                                bottom: edge(BorderLineStyle::Medium, base),
                                inside_v: edge(BorderLineStyle::Thin, border_soft),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstRowStripe,
                        DxfStyle {
                            fill_color: Some(stripe_bg),
                            text_color: Some(stripe_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstColumnStripe,
                        DxfStyle {
                            fill_color: Some(stripe_bg),
                            text_color: Some(stripe_ink),
                            ..Default::default()
                        },
                    );
                }
            }
            push_el(
                TableStyleElementType::FirstColumn,
                DxfStyle {
                    bold: Some(true),
                    ..Default::default()
                },
            );
            push_el(
                TableStyleElementType::LastColumn,
                DxfStyle {
                    bold: Some(true),
                    ..Default::default()
                },
            );
            push_el(
                TableStyleElementType::TotalRow,
                DxfStyle {
                    bold: Some(true),
                    text_color: Some(header_ink_on_paper),
                    borders: TableBorders {
                        top: edge(BorderLineStyle::Thin, base),
                        bottom: edge(BorderLineStyle::Double, base),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
        }
        "Medium" if (1..=28).contains(&idx) => {
            let band = (idx - 1) / 7; // 0: 1..7, 1: 8..14, 2: 15..21, 3: 22..28
            let slot = (idx - 1) % 7;
            let base = accent_slot(slot);
            let light_tint = if slot == 0 {
                lt1.with_tint(-0.12)
            } else {
                base.with_tint(0.80)
            };
            let mid_tint = if slot == 0 {
                lt1.with_tint(-0.24)
            } else {
                base.with_tint(0.60)
            };
            let border_soft = if slot == 0 {
                lt1.with_tint(-0.30)
            } else {
                base.with_tint(0.40)
            };
            let paper_ink = contrasting_ink(lt1, lt1, dk1);
            let light_ink = contrasting_ink(light_tint, lt1, dk1);
            let mid_ink = contrasting_ink(mid_tint, lt1, dk1);

            match band {
                0 => {
                    // Medium 1..7 (Medium2 is Excel's default table style).
                    let header_ink = contrasting_ink(base, lt1, dk1);
                    push_el(
                        TableStyleElementType::WholeTable,
                        DxfStyle {
                            text_color: Some(paper_ink),
                            borders: TableBorders {
                                top: edge(BorderLineStyle::Thin, border_soft),
                                bottom: edge(BorderLineStyle::Thin, border_soft),
                                inside_h: edge(BorderLineStyle::Thin, border_soft),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::HeaderRow,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(base),
                            text_color: Some(header_ink),
                            borders: TableBorders {
                                top: edge(BorderLineStyle::Thin, base),
                                bottom: edge(BorderLineStyle::Thin, base),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstRowStripe,
                        DxfStyle {
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstColumnStripe,
                        DxfStyle {
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstColumn,
                        DxfStyle {
                            bold: Some(true),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::LastColumn,
                        DxfStyle {
                            bold: Some(true),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::TotalRow,
                        DxfStyle {
                            bold: Some(true),
                            text_color: Some(paper_ink),
                            borders: TableBorders {
                                top: edge(BorderLineStyle::Thin, base),
                                bottom: edge(BorderLineStyle::Double, base),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                }
                1 => {
                    // Medium 8..14: vivid two-tone stripes, strong header and emphasized columns.
                    let header_bg = if slot == 0 { dk1 } else { base };
                    let header_ink = contrasting_ink(header_bg, lt1, dk1);
                    push_el(
                        TableStyleElementType::WholeTable,
                        DxfStyle {
                            text_color: Some(paper_ink),
                            borders: TableBorders {
                                left: edge(BorderLineStyle::Thin, border_soft),
                                right: edge(BorderLineStyle::Thin, border_soft),
                                top: edge(BorderLineStyle::Thin, border_soft),
                                bottom: edge(BorderLineStyle::Thin, border_soft),
                                inside_h: edge(BorderLineStyle::Thin, border_soft),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::HeaderRow,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(header_bg),
                            text_color: Some(header_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstRowStripe,
                        DxfStyle {
                            fill_color: Some(mid_tint),
                            text_color: Some(mid_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::SecondRowStripe,
                        DxfStyle {
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstColumnStripe,
                        DxfStyle {
                            fill_color: Some(mid_tint),
                            text_color: Some(mid_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstColumn,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(mid_tint),
                            text_color: Some(mid_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::LastColumn,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(mid_tint),
                            text_color: Some(mid_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::TotalRow,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            borders: TableBorders {
                                top: edge(BorderLineStyle::Thin, header_bg),
                                bottom: edge(BorderLineStyle::Double, header_bg),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                }
                2 => {
                    // Medium 15..21: full grid + solid header + tinted total row.
                    let header_ink = contrasting_ink(base, lt1, dk1);
                    push_el(
                        TableStyleElementType::WholeTable,
                        DxfStyle {
                            text_color: Some(paper_ink),
                            borders: TableBorders {
                                left: edge(BorderLineStyle::Thin, base),
                                right: edge(BorderLineStyle::Thin, base),
                                top: edge(BorderLineStyle::Thin, base),
                                bottom: edge(BorderLineStyle::Thin, base),
                                inside_h: edge(BorderLineStyle::Thin, border_soft),
                                inside_v: edge(BorderLineStyle::Thin, border_soft),
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::HeaderRow,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(base),
                            text_color: Some(header_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstRowStripe,
                        DxfStyle {
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstColumnStripe,
                        DxfStyle {
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstColumn,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::LastColumn,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::TotalRow,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            borders: TableBorders {
                                top: edge(BorderLineStyle::Thin, base),
                                bottom: edge(BorderLineStyle::Double, base),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                }
                _ => {
                    // Medium 22..28: softly tinted header, subtle horizontal dividers.
                    push_el(
                        TableStyleElementType::WholeTable,
                        DxfStyle {
                            text_color: Some(paper_ink),
                            borders: TableBorders {
                                left: edge(BorderLineStyle::Thin, border_soft),
                                right: edge(BorderLineStyle::Thin, border_soft),
                                top: edge(BorderLineStyle::Thin, border_soft),
                                bottom: edge(BorderLineStyle::Thin, border_soft),
                                inside_h: edge(BorderLineStyle::Thin, border_soft),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::HeaderRow,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(mid_tint),
                            text_color: Some(mid_ink),
                            borders: TableBorders {
                                bottom: edge(BorderLineStyle::Medium, base),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstRowStripe,
                        DxfStyle {
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstColumnStripe,
                        DxfStyle {
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::FirstColumn,
                        DxfStyle {
                            bold: Some(true),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::LastColumn,
                        DxfStyle {
                            bold: Some(true),
                            ..Default::default()
                        },
                    );
                    push_el(
                        TableStyleElementType::TotalRow,
                        DxfStyle {
                            bold: Some(true),
                            fill_color: Some(light_tint),
                            text_color: Some(light_ink),
                            borders: TableBorders {
                                top: edge(BorderLineStyle::Thin, base),
                                bottom: edge(BorderLineStyle::Double, base),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    );
                }
            }
        }
        "Dark" if (1..=11).contains(&idx) => {
            let (primary, secondary) = match idx {
                1 => (dk1, dk1),
                2..=7 => {
                    let c = accent_slot(idx - 1);
                    (c.with_tint(-0.45), c)
                }
                8 => (dk1, theme(4)),
                9 => (theme(4).with_tint(-0.35), theme(5)),
                10 => (theme(6).with_tint(-0.35), theme(7)),
                11 => (theme(8).with_tint(-0.35), theme(9)),
                _ => unreachable!(),
            };
            let body_bg = if idx == 1 {
                lt1.with_tint(-0.15)
            } else {
                secondary.with_tint(0.80)
            };
            let stripe_bg = if idx == 1 {
                lt1.with_tint(-0.28)
            } else {
                secondary.with_tint(0.60)
            };
            let col_bg = if idx == 1 {
                lt1.with_tint(-0.28)
            } else {
                secondary.with_tint(0.40)
            };
            let total_bg = if idx == 1 {
                dk1.with_tint(0.20)
            } else {
                primary.with_tint(0.15)
            };

            let header_ink = contrasting_ink(primary, lt1, dk1);
            let body_ink = contrasting_ink(body_bg, lt1, dk1);
            let stripe_ink = contrasting_ink(stripe_bg, lt1, dk1);
            let col_ink = contrasting_ink(col_bg, lt1, dk1);
            let total_ink = contrasting_ink(total_bg, lt1, dk1);

            push_el(
                TableStyleElementType::WholeTable,
                DxfStyle {
                    fill_color: Some(body_bg),
                    text_color: Some(body_ink),
                    borders: TableBorders {
                        left: edge(BorderLineStyle::Thin, primary),
                        right: edge(BorderLineStyle::Thin, primary),
                        top: edge(BorderLineStyle::Thin, primary),
                        bottom: edge(BorderLineStyle::Thin, primary),
                        inside_h: edge(BorderLineStyle::Thin, lt1),
                        inside_v: edge(BorderLineStyle::Thin, lt1),
                    },
                    ..Default::default()
                },
            );
            push_el(
                TableStyleElementType::HeaderRow,
                DxfStyle {
                    bold: Some(true),
                    fill_color: Some(primary),
                    text_color: Some(header_ink),
                    borders: TableBorders {
                        bottom: edge(BorderLineStyle::Medium, lt1),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            push_el(
                TableStyleElementType::FirstRowStripe,
                DxfStyle {
                    fill_color: Some(stripe_bg),
                    text_color: Some(stripe_ink),
                    ..Default::default()
                },
            );
            push_el(
                TableStyleElementType::FirstColumnStripe,
                DxfStyle {
                    fill_color: Some(stripe_bg),
                    text_color: Some(stripe_ink),
                    ..Default::default()
                },
            );
            push_el(
                TableStyleElementType::FirstColumn,
                DxfStyle {
                    bold: Some(true),
                    fill_color: Some(col_bg),
                    text_color: Some(col_ink),
                    ..Default::default()
                },
            );
            push_el(
                TableStyleElementType::LastColumn,
                DxfStyle {
                    bold: Some(true),
                    fill_color: Some(col_bg),
                    text_color: Some(col_ink),
                    ..Default::default()
                },
            );
            push_el(
                TableStyleElementType::TotalRow,
                DxfStyle {
                    bold: Some(true),
                    fill_color: Some(total_bg),
                    text_color: Some(total_ink),
                    borders: TableBorders {
                        top: edge(BorderLineStyle::Double, lt1),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
        }
        _ => return None,
    }

    Some(TableStyleDef {
        name: format!("TableStyle{family}{idx}"),
        pivot: false,
        table: true,
        elements,
    })
}

fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let pb = prefix.as_bytes();
    let head = s.as_bytes().get(..pb.len())?;
    if head.eq_ignore_ascii_case(pb) {
        Some(&s[pb.len()..])
    } else {
        None
    }
}

/// Pre-indexed per-table style cache used by [`crate::layout::GridLayout`] so
/// header, first-data, and interior data cells across 1-column, 2-column, and
/// N-column tables borrow a precomputed [`CellStyle`] with zero cloning or
/// linear element scans.
pub struct TableStyleCache<'a> {
    pub table: &'a Table,
    style_def: Option<Cow<'a, TableStyleDef>>,
    has_per_col_dxf: bool,
    has_per_col_header_dxf: bool,
    has_table_data_dxf: bool,
    has_table_header_dxf: bool,
    /// Precomputed header-row styles indexed by `col_pos (0=start, 1=interior, 2=end)`
    /// when `cell_style_id == 0` and no per-column/table header DXFs exist.
    header_row_styles: [Option<CellStyle>; 3],
    /// Precomputed first-data-row (`row == dr0`, `dr0 < dr1`) styles indexed by
    /// `[col_pos (0=start, 1=interior, 2=end)][col_band (0..2)]`.
    first_data_row: [[Option<CellStyle>; 2]; 3],
    /// Precomputed interior data-row styles indexed by
    /// `[col_pos (0=start, 1=interior, 2=end)][row_band (0..2)][col_band (0..2)]`
    /// when `cell_style_id == 0`, `dr0 < row < dr1`, and no per-column/table data DXFs.
    interior_data: [[[Option<CellStyle>; 2]; 2]; 3],
}

impl<'a> TableStyleCache<'a> {
    pub fn new(wb: &Workbook, table: &'a Table) -> Self {
        let style_def = table
            .style_id
            .as_deref()
            .and_then(|id| wb.resolve_table_style(id))
            .map(Cow::Owned);
        Self::build(wb, table, style_def, None)
    }

    pub fn with_style_def(
        wb: &Workbook,
        table: &'a Table,
        style_def: Option<&'a TableStyleDef>,
        visible_rows: Option<(u32, u32)>,
    ) -> Self {
        Self::build(wb, table, style_def.map(Cow::Borrowed), visible_rows)
    }

    fn build(
        wb: &Workbook,
        table: &'a Table,
        style_def: Option<Cow<'a, TableStyleDef>>,
        visible_rows: Option<(u32, u32)>,
    ) -> Self {
        let has_per_col_dxf = table.columns.iter().any(|c| c.data_dxf_id.is_some());
        let has_per_col_header_dxf = table.columns.iter().any(|c| c.header_row_dxf_id.is_some());
        let has_table_data_dxf = table.data_dxf_id.is_some() || table.table_border_dxf_id.is_some();
        let has_table_header_dxf = table.header_row_dxf_id.is_some()
            || table.header_row_border_dxf_id.is_some()
            || table.table_border_dxf_id.is_some();
        let row_s1 = style_def
            .as_deref()
            .and_then(|d| d.element(TableStyleElementType::FirstRowStripe))
            .map_or(1, |e| e.size.max(1));
        let row_s2 = style_def
            .as_deref()
            .and_then(|d| d.element(TableStyleElementType::SecondRowStripe))
            .map_or(1, |e| e.size.max(1));
        let col_s1 = style_def
            .as_deref()
            .and_then(|d| d.element(TableStyleElementType::FirstColumnStripe))
            .map_or(1, |e| e.size.max(1));
        let col_s2 = style_def
            .as_deref()
            .and_then(|d| d.element(TableStyleElementType::SecondColumnStripe))
            .map_or(1, |e| e.size.max(1));

        let mut cache = Self {
            table,
            style_def,
            has_per_col_dxf,
            has_per_col_header_dxf,
            has_table_data_dxf,
            has_table_header_dxf,
            header_row_styles: Default::default(),
            first_data_row: Default::default(),
            interior_data: Default::default(),
        };

        let base = wb.style(0);
        let start_c = table.range.start_col;
        let last_c = table.range.end_col;
        let has_interior_col = last_c.saturating_sub(start_c) >= 2;
        let style_ref = cache.style_def.as_deref();

        let header_visible = visible_rows
            .is_none_or(|(r0, r1)| table.range.start_row >= r0 && table.range.start_row <= r1);
        if table.header_row
            && header_visible
            && !has_per_col_header_dxf
            && !has_table_header_dxf
            && last_c > start_c
        {
            let hr = table.range.start_row;
            cache.header_row_styles[0] = Some(effective_header_layer_only(
                table, style_ref, base, hr, start_c,
            ));
            cache.header_row_styles[2] = Some(effective_header_layer_only(
                table, style_ref, base, hr, last_c,
            ));
            if has_interior_col {
                cache.header_row_styles[1] = Some(effective_header_layer_only(
                    table,
                    style_ref,
                    base,
                    hr,
                    start_c + 1,
                ));
            }
        }

        if !has_per_col_dxf
            && !has_table_data_dxf
            && row_s1 == 1
            && row_s2 == 1
            && col_s1 == 1
            && col_s2 == 1
        {
            if let Some((dr0, dr1)) = table.data_row_bounds() {
                let c_bands = if table.banded_columns { 2 } else { 1 };
                let dr0_visible = visible_rows.is_none_or(|(r0, r1)| dr0 >= r0 && dr0 <= r1);
                if dr0_visible && dr1 > dr0 && last_c > start_c {
                    cache.first_data_row[0][0] = Some(effective_table_layer_only(
                        wb, table, style_ref, base, dr0, start_c,
                    ));
                    let end_cb = if table.banded_columns {
                        usize::from((last_c - start_c) % 2 == 1)
                    } else {
                        0
                    };
                    cache.first_data_row[2][end_cb] = Some(effective_table_layer_only(
                        wb, table, style_ref, base, dr0, last_c,
                    ));
                    if has_interior_col {
                        for (cb, slot) in
                            cache.first_data_row[1].iter_mut().enumerate().take(c_bands)
                        {
                            if let Some(sc) = (start_c + 1..last_c).find(|&c| {
                                usize::from((c - start_c) % 2 == 1) == cb || !table.banded_columns
                            }) {
                                *slot = Some(effective_table_layer_only(
                                    wb, table, style_ref, base, dr0, sc,
                                ));
                            }
                        }
                    }
                }
                let interior_visible = visible_rows.is_none_or(|(r0, r1)| dr0 < r1 && dr1 > r0);
                if interior_visible && dr1.saturating_sub(dr0) >= 2 && last_c > start_c {
                    let r_sample = [
                        (dr0 + 1..dr1).find(|&r| (r - dr0) % 2 == 0),
                        (dr0 + 1..dr1).find(|&r| (r - dr0) % 2 == 1),
                    ];
                    let r_bands = if table.banded_rows { 2 } else { 1 };

                    for (rb, &sr_opt) in r_sample.iter().enumerate().take(r_bands) {
                        let Some(sr) = sr_opt else {
                            continue;
                        };
                        cache.interior_data[0][rb][0] = Some(effective_table_layer_only(
                            wb, table, style_ref, base, sr, start_c,
                        ));
                        let end_cb = if table.banded_columns {
                            usize::from((last_c - start_c) % 2 == 1)
                        } else {
                            0
                        };
                        cache.interior_data[2][rb][end_cb] = Some(effective_table_layer_only(
                            wb, table, style_ref, base, sr, last_c,
                        ));
                        if has_interior_col {
                            for (cb, slot) in cache.interior_data[1][rb]
                                .iter_mut()
                                .enumerate()
                                .take(c_bands)
                            {
                                if let Some(sc) = (start_c + 1..last_c).find(|&c| {
                                    usize::from((c - start_c) % 2 == 1) == cb
                                        || !table.banded_columns
                                }) {
                                    *slot = Some(effective_table_layer_only(
                                        wb, table, style_ref, base, sr, sc,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        cache
    }

    /// Resolve the effective style for `(row, col)` inside `self.table`, borrowing a
    /// cached [`CellStyle`] on the common header/first-data/interior-data fast paths.
    #[inline]
    pub fn resolve_cell<'b>(
        &'b self,
        wb: &'b Workbook,
        sheet: &Sheet,
        row: u32,
        col: u32,
        cell_style_id: usize,
    ) -> Cow<'b, CellStyle> {
        let t = self.table;
        if cell_style_id == 0 && t.range.end_col > t.range.start_col {
            let col_pos = if col == t.range.start_col {
                0
            } else if col == t.range.end_col {
                2
            } else {
                1
            };
            if t.header_row
                && row == t.range.start_row
                && !self.has_per_col_header_dxf
                && !self.has_table_header_dxf
            {
                if let Some(ref cached) = self.header_row_styles[col_pos] {
                    return Cow::Borrowed(cached);
                }
            }
            if !self.has_per_col_dxf && !self.has_table_data_dxf {
                if let Some((dr0, dr1)) = t.data_row_bounds() {
                    let c_band = if t.banded_columns {
                        usize::from((col - t.range.start_col) % 2 == 1)
                    } else {
                        0
                    };
                    if row == dr0 && dr1 > dr0 {
                        if let Some(ref cached) = self.first_data_row[col_pos][c_band] {
                            return Cow::Borrowed(cached);
                        }
                    } else if row > dr0 && row < dr1 {
                        let r_band = if t.banded_rows {
                            usize::from((row - dr0) % 2 == 1)
                        } else {
                            0
                        };
                        if let Some(ref cached) = self.interior_data[col_pos][r_band][c_band] {
                            return Cow::Borrowed(cached);
                        }
                    }
                }
            }
        }
        Cow::Owned(effective_cell_style_for_table(
            wb,
            sheet,
            t,
            self.style_def.as_deref(),
            row,
            col,
        ))
    }
}

fn effective_header_layer_only(
    table: &Table,
    style_def: Option<&TableStyleDef>,
    base: &CellStyle,
    row: u32,
    col: u32,
) -> CellStyle {
    let mut resolved = base.clone();
    if let Some(style_def) = style_def {
        if let Some(el) = style_def.element(TableStyleElementType::WholeTable) {
            apply_dxf_for_region(&mut resolved, &el.style, row, col, table.range);
        }
        if let Some(el) = style_def.element(TableStyleElementType::HeaderRow) {
            let region = MergedRange {
                start_row: row,
                end_row: row,
                start_col: table.range.start_col,
                end_col: table.range.end_col,
            };
            apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
        }
        if col == table.range.start_col {
            if let Some(el) = style_def.element(TableStyleElementType::FirstHeaderCell) {
                let region = MergedRange {
                    start_row: row,
                    end_row: row,
                    start_col: col,
                    end_col: col,
                };
                apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
            }
        }
        if col == table.range.end_col {
            if let Some(el) = style_def.element(TableStyleElementType::LastHeaderCell) {
                let region = MergedRange {
                    start_row: row,
                    end_row: row,
                    start_col: col,
                    end_col: col,
                };
                apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
            }
        }
    }
    resolved
}

fn effective_table_layer_only(
    wb: &Workbook,
    table: &Table,
    style_def: Option<&TableStyleDef>,
    base: &CellStyle,
    row: u32,
    col: u32,
) -> CellStyle {
    let mut resolved = base.clone();
    let is_header = table.is_header_row(row);
    let is_total = table.is_total_row(row);
    let is_data = !is_header && !is_total;
    let is_first_col = col == table.range.start_col;
    let is_last_col = col == table.range.end_col;
    let data_bounds = table.data_row_bounds();

    if let Some(style_def) = style_def {
        if let Some(el) = style_def.element(TableStyleElementType::WholeTable) {
            apply_dxf_for_region(&mut resolved, &el.style, row, col, table.range);
        }
        if table.banded_columns && is_data {
            if let Some((dr0, dr1)) = data_bounds {
                let s1 = style_def
                    .element(TableStyleElementType::FirstColumnStripe)
                    .map_or(1, |e| e.size.max(1));
                let s2 = style_def
                    .element(TableStyleElementType::SecondColumnStripe)
                    .map_or(1, |e| e.size.max(1));
                let period = s1.saturating_add(s2);
                let rel_c = col.saturating_sub(table.range.start_col);
                let pos = rel_c % period;
                let (kind, band_start_c, band_len) = if pos < s1 {
                    (TableStyleElementType::FirstColumnStripe, col - pos, s1)
                } else {
                    (
                        TableStyleElementType::SecondColumnStripe,
                        col - (pos - s1),
                        s2,
                    )
                };
                if let Some(el) = style_def.element(kind) {
                    let region = MergedRange {
                        start_row: dr0,
                        end_row: dr1,
                        start_col: band_start_c.max(table.range.start_col),
                        end_col: band_start_c
                            .saturating_add(band_len.saturating_sub(1))
                            .min(table.range.end_col),
                    };
                    apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
                }
            }
        }
        if table.banded_rows && is_data {
            if let Some((dr0, _)) = data_bounds {
                let s1 = style_def
                    .element(TableStyleElementType::FirstRowStripe)
                    .map_or(1, |e| e.size.max(1));
                let s2 = style_def
                    .element(TableStyleElementType::SecondRowStripe)
                    .map_or(1, |e| e.size.max(1));
                let period = s1.saturating_add(s2);
                let rel_r = row.saturating_sub(dr0);
                let pos = rel_r % period;
                let (kind, band_start_r, band_len) = if pos < s1 {
                    (TableStyleElementType::FirstRowStripe, row - pos, s1)
                } else {
                    (TableStyleElementType::SecondRowStripe, row - (pos - s1), s2)
                };
                if let Some(el) = style_def.element(kind) {
                    let region = MergedRange {
                        start_row: band_start_r.max(dr0),
                        end_row: band_start_r
                            .saturating_add(band_len.saturating_sub(1))
                            .min(data_bounds.map_or(table.range.end_row, |(_, e)| e)),
                        start_col: table.range.start_col,
                        end_col: table.range.end_col,
                    };
                    apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
                }
            }
        }
        if table.last_column && is_last_col && is_data {
            if let (Some((dr0, dr1)), Some(el)) = (
                data_bounds,
                style_def.element(TableStyleElementType::LastColumn),
            ) {
                let region = MergedRange {
                    start_row: dr0,
                    end_row: dr1,
                    start_col: col,
                    end_col: col,
                };
                apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
            }
        }
        if table.first_column && is_first_col && is_data {
            if let (Some((dr0, dr1)), Some(el)) = (
                data_bounds,
                style_def.element(TableStyleElementType::FirstColumn),
            ) {
                let region = MergedRange {
                    start_row: dr0,
                    end_row: dr1,
                    start_col: col,
                    end_col: col,
                };
                apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
            }
        }
        let _ = wb;
    }
    resolved
}

/// Computes the final resolved [`CellStyle`] for `(row, col)` on `sheet`:
/// table styles are layered in OOXML precedence order, and direct cell
/// formatting always wins over table style.
pub fn effective_cell_style(wb: &Workbook, sheet: &Sheet, row: u32, col: u32) -> CellStyle {
    let cell_style_id = sheet.get_cell(row, col).map_or(0, |c| c.style_id);
    let direct = wb.style(cell_style_id);
    let Some(table) = sheet.table_at(row, col) else {
        return direct.clone();
    };
    let style_def = table
        .style_id
        .as_deref()
        .and_then(|id| wb.resolve_table_style(id));
    effective_cell_style_for_table(wb, sheet, table, style_def.as_ref(), row, col)
}

/// Like [`effective_cell_style`], but reuses an already-located [`Table`] and
/// pre-resolved [`TableStyleDef`] to avoid repeated lookups/allocations across
/// a visible grid frame.
pub fn effective_cell_style_for_table(
    wb: &Workbook,
    sheet: &Sheet,
    table: &Table,
    style_def: Option<&TableStyleDef>,
    row: u32,
    col: u32,
) -> CellStyle {
    let cell_style_id = sheet.get_cell(row, col).map_or(0, |c| c.style_id);
    let direct = wb.style(cell_style_id);
    let base = wb.style(0);
    let mut resolved = base.clone();

    let is_header = table.is_header_row(row);
    let is_total = table.is_total_row(row);
    let is_data = !is_header && !is_total;
    let is_first_col = col == table.range.start_col;
    let is_last_col = col == table.range.end_col;
    let data_bounds = table.data_row_bounds();

    if let Some(style_def) = style_def {
        // 1. WholeTable
        if let Some(el) = style_def.element(TableStyleElementType::WholeTable) {
            apply_dxf_for_region(&mut resolved, &el.style, row, col, table.range);
        }

        // 2. Column stripes (apply to data rows when banded_columns is enabled)
        if table.banded_columns && is_data {
            if let Some((dr0, dr1)) = data_bounds {
                let s1 = style_def
                    .element(TableStyleElementType::FirstColumnStripe)
                    .map_or(1, |e| e.size.max(1));
                let s2 = style_def
                    .element(TableStyleElementType::SecondColumnStripe)
                    .map_or(1, |e| e.size.max(1));
                let period = s1.saturating_add(s2);
                let rel_c = col.saturating_sub(table.range.start_col);
                let pos = rel_c % period;
                let (kind, band_start_c, band_len) = if pos < s1 {
                    (TableStyleElementType::FirstColumnStripe, col - pos, s1)
                } else {
                    (
                        TableStyleElementType::SecondColumnStripe,
                        col - (pos - s1),
                        s2,
                    )
                };
                if let Some(el) = style_def.element(kind) {
                    let region = MergedRange {
                        start_row: dr0,
                        end_row: dr1,
                        start_col: band_start_c.max(table.range.start_col),
                        end_col: band_start_c
                            .saturating_add(band_len.saturating_sub(1))
                            .min(table.range.end_col),
                    };
                    apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
                }
            }
        }

        // 3. Row stripes (apply to data rows when banded_rows is enabled)
        if table.banded_rows && is_data {
            if let Some((dr0, _)) = data_bounds {
                let s1 = style_def
                    .element(TableStyleElementType::FirstRowStripe)
                    .map_or(1, |e| e.size.max(1));
                let s2 = style_def
                    .element(TableStyleElementType::SecondRowStripe)
                    .map_or(1, |e| e.size.max(1));
                let period = s1.saturating_add(s2);
                let rel_r = row.saturating_sub(dr0);
                let pos = rel_r % period;
                let (kind, band_start_r, band_len) = if pos < s1 {
                    (TableStyleElementType::FirstRowStripe, row - pos, s1)
                } else {
                    (TableStyleElementType::SecondRowStripe, row - (pos - s1), s2)
                };
                if let Some(el) = style_def.element(kind) {
                    let region = MergedRange {
                        start_row: band_start_r.max(dr0),
                        end_row: band_start_r
                            .saturating_add(band_len.saturating_sub(1))
                            .min(data_bounds.map_or(table.range.end_row, |(_, e)| e)),
                        start_col: table.range.start_col,
                        end_col: table.range.end_col,
                    };
                    apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
                }
            }
        }

        // 4. LastColumn (logical trailing column; visually leftmost in RTL)
        if table.last_column && is_last_col && is_data {
            if let (Some((dr0, dr1)), Some(el)) = (
                data_bounds,
                style_def.element(TableStyleElementType::LastColumn),
            ) {
                let region = MergedRange {
                    start_row: dr0,
                    end_row: dr1,
                    start_col: col,
                    end_col: col,
                };
                apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
            }
        }

        // 5. FirstColumn (logical leading column; visually rightmost in RTL)
        if table.first_column && is_first_col && is_data {
            if let (Some((dr0, dr1)), Some(el)) = (
                data_bounds,
                style_def.element(TableStyleElementType::FirstColumn),
            ) {
                let region = MergedRange {
                    start_row: dr0,
                    end_row: dr1,
                    start_col: col,
                    end_col: col,
                };
                apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
            }
        }

        // 6. HeaderRow
        if is_header {
            if let Some(el) = style_def.element(TableStyleElementType::HeaderRow) {
                let region = MergedRange {
                    start_row: row,
                    end_row: row,
                    start_col: table.range.start_col,
                    end_col: table.range.end_col,
                };
                apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
            }
        }

        // 7. TotalRow
        if is_total {
            if let Some(el) = style_def.element(TableStyleElementType::TotalRow) {
                let region = MergedRange {
                    start_row: row,
                    end_row: row,
                    start_col: table.range.start_col,
                    end_col: table.range.end_col,
                };
                apply_dxf_for_region(&mut resolved, &el.style, row, col, region);
            }
        }

        // 8-11. Corner cells
        let cell_region = MergedRange {
            start_row: row,
            end_row: row,
            start_col: col,
            end_col: col,
        };
        if is_header && is_first_col {
            if let Some(el) = style_def.element(TableStyleElementType::FirstHeaderCell) {
                apply_dxf_for_region(&mut resolved, &el.style, row, col, cell_region);
            }
        }
        if is_header && is_last_col {
            if let Some(el) = style_def.element(TableStyleElementType::LastHeaderCell) {
                apply_dxf_for_region(&mut resolved, &el.style, row, col, cell_region);
            }
        }
        if is_total && is_first_col {
            if let Some(el) = style_def.element(TableStyleElementType::FirstTotalCell) {
                apply_dxf_for_region(&mut resolved, &el.style, row, col, cell_region);
            }
        }
        if is_total && is_last_col {
            if let Some(el) = style_def.element(TableStyleElementType::LastTotalCell) {
                apply_dxf_for_region(&mut resolved, &el.style, row, col, cell_region);
            }
        }
    }

    // 12. Table-level and column-level differential overrides from xl/tables/*.xml.
    if let Some(dxf) = table
        .table_border_dxf_id
        .and_then(|id| wb.dxf_styles.get(id))
    {
        apply_dxf_for_region(&mut resolved, dxf, row, col, table.range);
    }
    let col_meta = table
        .column_index_for_col(col)
        .and_then(|i| table.columns.get(i));
    if is_header {
        let h_region = MergedRange {
            start_row: row,
            end_row: row,
            start_col: table.range.start_col,
            end_col: table.range.end_col,
        };
        if let Some(dxf) = table
            .header_row_border_dxf_id
            .and_then(|id| wb.dxf_styles.get(id))
        {
            apply_dxf_for_region(&mut resolved, dxf, row, col, h_region);
        }
        if let Some(dxf) = table.header_row_dxf_id.and_then(|id| wb.dxf_styles.get(id)) {
            apply_dxf_for_region(&mut resolved, dxf, row, col, h_region);
        }
        if let Some(dxf) = col_meta
            .and_then(|c| c.header_row_dxf_id)
            .and_then(|id| wb.dxf_styles.get(id))
        {
            apply_dxf_for_region(
                &mut resolved,
                dxf,
                row,
                col,
                MergedRange::clamped(row, col, row, col),
            );
        }
    } else if is_total {
        let t_region = MergedRange {
            start_row: row,
            end_row: row,
            start_col: table.range.start_col,
            end_col: table.range.end_col,
        };
        if let Some(dxf) = table
            .totals_row_border_dxf_id
            .and_then(|id| wb.dxf_styles.get(id))
        {
            apply_dxf_for_region(&mut resolved, dxf, row, col, t_region);
        }
        if let Some(dxf) = table.totals_row_dxf_id.and_then(|id| wb.dxf_styles.get(id)) {
            apply_dxf_for_region(&mut resolved, dxf, row, col, t_region);
        }
        if let Some(dxf) = col_meta
            .and_then(|c| c.totals_row_dxf_id)
            .and_then(|id| wb.dxf_styles.get(id))
        {
            apply_dxf_for_region(
                &mut resolved,
                dxf,
                row,
                col,
                MergedRange::clamped(row, col, row, col),
            );
        }
    } else if let Some((dr0, dr1)) = data_bounds {
        let d_region = MergedRange {
            start_row: dr0,
            end_row: dr1,
            start_col: table.range.start_col,
            end_col: table.range.end_col,
        };
        if let Some(dxf) = table.data_dxf_id.and_then(|id| wb.dxf_styles.get(id)) {
            apply_dxf_for_region(&mut resolved, dxf, row, col, d_region);
        }
        if let Some(dxf) = col_meta
            .and_then(|c| c.data_dxf_id)
            .and_then(|id| wb.dxf_styles.get(id))
        {
            let col_region = MergedRange {
                start_row: dr0,
                end_row: dr1,
                start_col: col,
                end_col: col,
            };
            apply_dxf_for_region(&mut resolved, dxf, row, col, col_region);
        }
    }

    // 13. Direct cell formatting always wins over table style.
    if cell_style_id != 0 {
        overlay_direct_cell_style(&mut resolved, direct, base);
    }

    resolved
}

fn apply_dxf_for_region(
    out: &mut CellStyle,
    dxf: &DxfStyle,
    row: u32,
    col: u32,
    region: MergedRange,
) {
    if let Some(ref fam) = dxf.font_family {
        out.font.family = Arc::clone(fam);
    }
    if let Some(sz) = dxf.font_size_pt {
        if sz.is_finite() {
            out.font.size_pt = sz.clamp(
                crate::model::MIN_FONT_SIZE_PT,
                crate::model::MAX_FONT_SIZE_PT,
            );
        }
    }
    if let Some(b) = dxf.bold {
        out.font.bold = b;
    }
    if let Some(i) = dxf.italic {
        out.font.italic = i;
    }
    if let Some(u) = dxf.underline {
        out.font.underline = u;
    }
    if let Some(s) = dxf.strikethrough {
        out.font.strikethrough = s;
    }
    if let Some(c) = dxf.text_color {
        out.font.color = Some(c);
        out.font.theme_text = dxf.theme_text;
    }
    if let Some(bg) = dxf.fill_color {
        out.fill.background = Some(bg);
    }

    // Apply region edge & interior borders (logical left/right; RTL mirroring happens in layout).
    if row == region.start_row {
        if let Some(top) = dxf.borders.top {
            out.borders.top = top;
        }
    } else if let Some(ih) = dxf.borders.inside_h {
        out.borders.top = ih;
    }
    if row == region.end_row {
        if let Some(bottom) = dxf.borders.bottom {
            out.borders.bottom = bottom;
        }
    } else if let Some(ih) = dxf.borders.inside_h {
        out.borders.bottom = ih;
    }
    if col == region.start_col {
        if let Some(left) = dxf.borders.left {
            out.borders.left = left;
        }
    } else if let Some(iv) = dxf.borders.inside_v {
        out.borders.left = iv;
    }
    if col == region.end_col {
        if let Some(right) = dxf.borders.right {
            out.borders.right = right;
        }
    } else if let Some(iv) = dxf.borders.inside_v {
        out.borders.right = iv;
    }

    // Note: Excel displays each cell's own number format rather than overriding display
    // formatting with a table/column DXF's `numFmt`, so `dxf.num_fmt_id` / `num_fmt_code`
    // are preserved in `DxfStyle` for round-trip serialization without altering display.
}

fn overlay_direct_cell_style(out: &mut CellStyle, direct: &CellStyle, base: &CellStyle) {
    if direct.font.family != base.font.family {
        out.font.family = Arc::clone(&direct.font.family);
    }
    if (direct.font.size_pt - base.font.size_pt).abs() > 1e-4 {
        out.font.size_pt = direct.font.size_pt;
    }
    if direct.font.bold != base.font.bold {
        out.font.bold = direct.font.bold;
    }
    if direct.font.italic != base.font.italic {
        out.font.italic = direct.font.italic;
    }
    if direct.font.underline != base.font.underline {
        out.font.underline = direct.font.underline;
    }
    if direct.font.strikethrough != base.font.strikethrough {
        out.font.strikethrough = direct.font.strikethrough;
    }
    if direct.font.color.is_some() && direct.font.color != base.font.color {
        out.font.color = direct.font.color;
        out.font.theme_text = direct.font.theme_text;
    }
    if direct.fill.background.is_some() && direct.fill.background != base.fill.background {
        out.fill.background = direct.fill.background;
    }
    out.fill.has_other_fill = direct.fill.has_other_fill;
    out.fill.imported = direct.fill.imported.clone();
    if direct.fill.has_other_fill {
        out.fill.background = direct.fill.background;
    }
    out.borders.diagonal = direct.borders.diagonal;
    out.borders.diagonal_up = direct.borders.diagonal_up;
    out.borders.diagonal_down = direct.borders.diagonal_down;
    out.font.effects = direct.font.effects.clone();
    if direct.borders.left.style != BorderLineStyle::None
        && direct.borders.left != base.borders.left
    {
        out.borders.left = direct.borders.left;
    }
    if direct.borders.right.style != BorderLineStyle::None
        && direct.borders.right != base.borders.right
    {
        out.borders.right = direct.borders.right;
    }
    if direct.borders.top.style != BorderLineStyle::None && direct.borders.top != base.borders.top {
        out.borders.top = direct.borders.top;
    }
    if direct.borders.bottom.style != BorderLineStyle::None
        && direct.borders.bottom != base.borders.bottom
    {
        out.borders.bottom = direct.borders.bottom;
    }
    if direct.alignment != base.alignment {
        out.alignment = direct.alignment;
    }
    if direct.num_fmt_id != base.num_fmt_id || direct.num_fmt_code != base.num_fmt_code {
        out.num_fmt_id = direct.num_fmt_id;
        out.num_fmt_code = direct.num_fmt_code.clone();
    }
    out.quote_prefix = direct.quote_prefix;
}

/// Returns `true` if any sheet in `wb` defines at least one [`Table`].
pub fn workbook_has_tables(wb: &Workbook) -> bool {
    wb.sheets.iter().any(|s| !s.tables.is_empty())
}

/// Loss warning text when exporting a workbook with tables to ODS.
///
/// OpenDocument Spreadsheet (`content.xml`) only carries `<table:database-range>`
/// metadata and direct cell styles; it has no native equivalent for Excel table
/// style definitions (`xl/tables/*.xml`, `<tableStyles>`) or structured references.
/// Returns an empty string when the workbook contains no tables.
pub fn ods_table_loss_warning(wb: &Workbook, arabic: bool) -> String {
    if !workbook_has_tables(wb) {
        return String::new();
    }
    if arabic {
        "سيؤدي التصدير بصيغة \u{2066}ODS\u{2069} إلى فقدان أنماط الجداول ومراجعها المنظّمة (لا يدعم \u{2066}ODS\u{2069} سوى نطاقات قواعد البيانات وأنماط الخلايا المباشرة).".to_string()
    } else {
        "Exporting as ODS will lose table styles and structured table metadata (ODS only supports database ranges and direct cell styles).".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_columns_with_one_name_take_no_long_time() {
        let start = std::time::Instant::now();
        let long = "n".repeat(300);
        for (text, last) in [
            ("x", "x16384".to_owned()),
            (&*long, format!("{}16384", "n".repeat(250))),
            ("", "Column16384".to_owned()),
        ] {
            let names = column_names(&vec![Wanted::Own(text); 16_384]);
            assert_eq!(names.last(), Some(&last));
            let keys: HashSet<String> = names.iter().map(|name| column_key(name)).collect();
            assert_eq!(keys.len(), names.len());
            assert!(names.iter().all(|name| units(name) <= MAX_COLUMN_NAME));
        }
        assert!(start.elapsed().as_secs() < 20);
    }

    #[test]
    fn a_name_that_is_cut_leaves_a_whole_one_alone() {
        let (whole, long) = ("n".repeat(255), "n".repeat(256));
        let wanted = [Wanted::Own(&long), Wanted::Own(&whole)];
        let names = column_names(&wanted);
        assert_eq!(names, [format!("{}2", "n".repeat(254)), whole.clone()]);
        assert_eq!(whole_column_names(&wanted), None);
    }

    #[test]
    fn many_names_with_escapes_take_no_long_time() {
        let start = std::time::Instant::now();
        let texts = (0..8_192).flat_map(|i| {
            let end = format!("v{i}q");
            [format!("_x005F_x0041_{end}"), format!("_X0041_{end}")]
        });
        let texts: Vec<String> = texts.collect();
        let wanted: Vec<_> = texts.iter().map(|text| Wanted::Own(text)).collect();
        let names = column_names(&wanted);
        assert_eq!(names.last().unwrap(), "_X0041_v8191q2");
        let keys: HashSet<String> = names.iter().map(|name| column_key(name)).collect();
        assert_eq!(keys.len(), names.len());

        // All of these end with a number that others want.
        let texts = (0..5_461).flat_map(|i| {
            let end = format!("v{i}q");
            let other = format!("Price{i}v2");
            [
                format!("_x005F_x0041_{end}"),
                format!("_X0041_{end}"),
                other,
            ]
        });
        let texts: Vec<String> = texts.collect();
        let wanted: Vec<_> = texts.iter().map(|text| Wanted::Own(text)).collect();
        let names = column_names(&wanted);
        assert_eq!(names[1], "_X0041_v0q2");
        let keys: HashSet<String> = names.iter().map(|name| column_key(name)).collect();
        assert_eq!(keys.len(), names.len());
        assert!(names
            .iter()
            .zip(&texts)
            .all(|(name, text)| name.starts_with(text)));
        assert!(start.elapsed().as_secs() < 20);
    }

    /// The text with a small or a large letter for each `x`.
    fn spellings(text: &str) -> Vec<String> {
        text.chars().fold(vec![String::new()], |all, c| {
            let letters = if c == 'x' { "xX".into() } else { c.to_string() };
            let add = |start: String| {
                let add = |c: char| format!("{start}{c}");
                letters.chars().map(add).collect::<Vec<_>>()
            };
            all.into_iter().flat_map(add).collect()
        })
    }

    /// Formulas find the columns as they do when they are worked out.
    #[test]
    fn a_number_changes_no_reference_however_it_is_written() {
        use crate::formula::tables::column_named;
        use crate::xml_text::to_column;
        let find =
            |names: &[String], text: &str| column_named(names.iter().map(String::as_str), text);
        for text in [
            "_x0041_",
            "_x0041__x0042_",
            "_x0041_x0042_",
            "_x0041_ and _x005f_x0042_",
            "_x005f_x0041_",
            "box_x",
        ] {
            let all = spellings(text);
            for later in &all {
                for (first, second) in [(&all[0], &all[all.len() - 1]), (&all[1], &all[0])] {
                    let read = |number: u32| column_text(&format!("{later}{number}")).into_owned();
                    let shown = [
                        first.clone(),
                        second.clone(),
                        read(2),
                        read(3),
                        "B12".into(),
                    ];
                    let old = shown.map(|name| to_column(&name).into_owned());
                    let wanted = old.each_ref().map(|name| Wanted::Own(name));
                    let new = column_names(&wanted);
                    assert_eq!([&new[0], &new[2], &new[3]], [&old[0], &old[2], &old[3]]);
                    assert_ne!(new[1], old[1]);
                    for written in &all {
                        for end in ["", "2", "3", "4", "12"] {
                            let written = format!("{written}{end}");
                            let before = find(&old, &written);
                            if before.is_some() {
                                assert_eq!(find(&new, &written), before, "{written} in {new:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_name_that_is_cut_takes_no_reference_either() {
        let end = "n".repeat(248);
        let long = format!("_x005F_x0041_{end}n");
        let whole = format!("A{end}");
        let names = column_names(&[Wanted::Own(&long), Wanted::Own(&whole)]);
        assert_eq!(names[0], format!("_x005F_x0041_{}2", &end[1..]));
        assert_eq!(names[1], whole);

        // Without that one, no more is cut than has to be.
        let other = format!("B{end}");
        let names = column_names(&[Wanted::Own(&long), Wanted::Own(&other)]);
        assert_eq!(names, [format!("_x005F_x0041_{end}"), other]);
    }

    /// Only a name that a reference could mean is in the way of a number.
    #[test]
    fn a_name_loses_no_text_for_numbers_of_other_columns() {
        let middle = "n".repeat(246);
        let own = format!("_X0041_{middle}Z");
        let prices: Vec<String> = (2..10).map(|i| format!("Price{i}")).collect();
        let others = prices.iter().map(|name| Wanted::Own(name));
        let wanted: Vec<_> = [Wanted::Own(&own); 2].into_iter().chain(others).collect();
        let names = whole_column_names(&wanted).unwrap();
        assert_eq!(names[..2], [own.clone(), format!("{own}2")]);
        assert_eq!(names[2..], prices);

        // `_x0041_` is an A here.
        let meant = format!("a{middle}z2");
        let wanted = [&own, &own, &meant].map(|name| Wanted::Own(name));
        let names = whole_column_names(&wanted).unwrap();
        assert_eq!(names, [own.clone(), format!("{own}3"), meant]);
    }

    #[test]
    fn a_name_stays_where_a_reference_finds_it() {
        use Wanted::{Kept, Own};
        let (k, kelvin) = ("K_X0041_", "\u{212a}_X0041_");
        let second = |wanted: [Wanted<'_>; 2]| column_names(&wanted).pop().unwrap();
        assert_eq!(second([Own(k), Own("_x212A__X0041_")]), "_x212A__X0041_");
        assert_eq!(second([Kept(k), Own(kelvin)]), kelvin);
        assert_eq!(second([Own(k), Kept(kelvin)]), kelvin);
        assert_eq!(column_names(&[Own(k), Kept(kelvin)])[0], k);
        // The first one is found with both letters.
        assert_eq!(second([Own(kelvin), Own(k)]), format!("{k}2"));
        assert_eq!(second([Own(kelvin), Own(kelvin)]), format!("{kelvin}2"));
        assert_eq!(
            column_names(&[Own(kelvin), Kept(k)])[0],
            format!("{kelvin}2")
        );
        // Two letters that are not ASCII are the same in any case.
        assert_eq!(
            second([Own("\u{c9}K"), Own("\u{e9}\u{212a}")]),
            "\u{e9}\u{212a}2"
        );
    }

    #[test]
    fn a_written_name_can_mean_others() {
        for (name, other, can) in [
            ("_x0041_2", "a2", true),
            ("_x0041_2", "price2", false),
            ("_x0041_2", "a3", false),
            ("_x0041__x0042_2", "a_x0042_2", true),
            ("_x0041__x0042_2", "ab2", true),
            ("_x0041_x0042_2", "ax0042_2", true),
            ("_x0041_x0042_2", "_x0041b2", true),
            ("_x0041_x0042_2", "ab2", false),
            // What is ASCII is not found by other letters.
            ("_x212a_2", "K2", false),
            ("_x212a_2", "\u{212a}2", true),
            ("_x004b_2", "K2", true),
            ("_x004b_2", "\u{212a}2", true),
            ("\u{212a}_x0041_2", "KA2", true),
            ("K_x0041_2", "\u{212a}A2", true),
            // A large sigma is another small one before a letter than at the end.
            ("\u{3b1}\u{3c2}_x0041_2", "\u{3b1}\u{3c3}a2", true),
            ("\u{3b1}\u{3c3}_x0041_2", "\u{3b1}\u{3c3}a2", true),
            ("\u{3b1}\u{3c3}_x0041_2", "\u{3b1}\u{3c2}a2", false),
            ("_x0041_\u{3c2}2", "a\u{3c3}2", false),
            ("_x0041_\u{3c3}2", "a\u{3c2}2", true),
            ("\u{3b1}_x03a3_2", "\u{3b1}\u{3c2}2", true),
            ("\u{3b1}_x03a3_2", "\u{3b1}\u{3c3}2", false),
            ("\u{3b1}_x03c3_2", "\u{3b1}\u{3c3}2", true),
            ("\u{3b1}_x03c3_2", "\u{3b1}\u{3c2}2", false),
        ] {
            let written = Written::new(&name.to_lowercase()).unwrap();
            let key = Key::new(&other.to_lowercase());
            let is_ascii = other.is_ascii();
            let found = written.can_mean(&Other { key, is_ascii });
            assert_eq!(found, can, "{name} {other}");
            if can {
                let [name, other] = [name, other].map(|name| family(&name.to_lowercase()));
                assert_eq!(name, other);
            }
        }
        assert!(Written::new("price_x2").is_none());
    }

    /// All ways to write a name that differ in small and large letters.
    fn written_ways(name: &str) -> Vec<String> {
        name.chars().fold(vec![String::new()], |all, c| {
            let ways = match c {
                'k' | 'K' | '\u{212a}' => "kK\u{212a}".to_owned(),
                'σ' | 'ς' | 'Σ' => "σςΣ".to_owned(),
                _ if c.is_ascii_digit() => c.to_string(),
                _ => c.to_lowercase().chain(c.to_uppercase()).collect(),
            };
            let all = all.iter();
            all.flat_map(|start| ways.chars().map(move |c| format!("{start}{c}")))
                .collect()
        })
    }

    /// A name gets the first number with which every reference still finds its column, and no
    /// other one.
    #[test]
    fn a_number_is_the_first_one_that_references_allow() {
        use crate::formula::tables::column_named;
        use crate::xml_text::to_column;
        let find =
            |names: &[String], text: &str| column_named(names.iter().map(String::as_str), text);
        let others = [
            "KZ2",
            "\u{212a}Z2",
            "_X212A_Z2",
            "_X004B_Z2",
            "KA2",
            "\u{212a}A2",
            "K_X0041_2",
            "\u{212a}_X0041_2",
            "\u{3c3}A2",
            "\u{3c2}A2",
            "\u{3b1}\u{3c2}2",
            "\u{3b1}\u{3c3}2",
        ];
        let mut looked = 0;
        for own in [
            "KZ",
            "\u{212a}Z",
            "_X212A_Z",
            "_X004B_Z",
            "K_X0041_",
            "\u{212a}_X0041_",
            "\u{3a3}_X0041_",
            "\u{3c3}_X0041_",
            "\u{3b1}_X03A3_",
            "\u{3b1}_X03C2_",
        ] {
            for first in others {
                for second in others {
                    for (texts, at) in [
                        ([own, own, first, second], 1),
                        ([own, first, own, second], 2),
                        ([first, own, second, own], 3),
                        ([first, second, own, own], 3),
                    ] {
                        let old = texts.map(|text| to_column(text).into_owned());
                        let new = column_names(&old.each_ref().map(|name| Wanted::Own(name)));
                        let others_stay = (0..4).all(|i| i == at || new[i] == old[i]);
                        if !others_stay || new[at] == old[at] {
                            continue;
                        }
                        looked += 1;
                        let allowed = (2..10).find(|number| {
                            let text = format!("{own}{number}");
                            let mut now = old.to_vec();
                            now[at] = to_column(&text).into_owned();
                            let is_kept = |way: &String| {
                                let before = find(&old, way);
                                before.is_none() || before == find(&now, way)
                            };
                            find(&now, &text) == Some(at) && written_ways(&text).iter().all(is_kept)
                        });
                        let wanted = allowed.map(|number| format!("{}{number}", old[at]));
                        assert_eq!(Some(&new[at]), wanted.as_ref(), "{texts:?}");
                    }
                }
            }
        }
        assert!(looked > 1_000, "{looked}");
    }

    /// A number is free if only other letters have it, and the long name stays whole.
    #[test]
    fn a_letter_like_another_one_takes_no_numbers() {
        let middle = "n".repeat(246);
        let own = format!("_X212A_{middle}Z");
        let ascii: Vec<String> = (2..10).map(|i| format!("K{middle}Z{i}")).collect();
        let kelvin: Vec<String> = (2..10).map(|i| format!("\u{212a}{middle}Z{i}")).collect();
        let names_of = |first: &[String], last: &[String]| {
            let all = first.iter().chain(last);
            let wanted: Vec<_> = all.map(|name| Wanted::Own(name)).collect();
            whole_column_names(&wanted)
        };
        let both = [own.clone(), own.clone()];
        let wanted = [own.clone(), format!("{own}2")];
        assert_eq!(names_of(&both, &ascii).unwrap()[..2], wanted);
        assert_eq!(names_of(&ascii, &both).unwrap()[8..], wanted);
        // With a small `x`, these are found.
        assert_eq!(names_of(&both, &kelvin), None);
        let less = [&kelvin[..3], &kelvin[4..]].concat();
        assert_eq!(names_of(&both, &less).unwrap()[1], format!("{own}5"));

        // The letter itself: after the names in ASCII it is found as another one, and before
        // them it would take their references.
        let own = format!("\u{212a}{}Z", "n".repeat(252));
        let ascii: Vec<String> = (2..10)
            .map(|i| format!("K{}Z{i}", "n".repeat(252)))
            .collect();
        let both = [own.clone(), own.clone()];
        let wanted = [own.clone(), format!("{own}2")];
        assert_eq!(names_of(&ascii, &both).unwrap()[8..], wanted);
        assert_eq!(names_of(&both, &ascii), None);
        // Numbers that were not free for the first ones are free for the last one.
        let all = both.iter().chain(&ascii).chain(&both[1..]);
        let wanted: Vec<_> = all.map(|name| Wanted::Own(name)).collect();
        let names = column_names(&wanted);
        assert_eq!(names[1], format!("\u{212a}{}10", "n".repeat(252)));
        assert_eq!(names[10], format!("{own}2"));
    }

    /// However many names a table has, the last one is looked at as the first one is.
    #[test]
    fn many_names_leave_enough_room_for_a_long_one() {
        let start = std::time::Instant::now();
        let own = format!("_X0041_{}Z", "n".repeat(246));
        for count in [1_000, 8_180] {
            let pairs = (0..count).flat_map(|i| vec![format!("_X0041_v{i}q2"); 2]);
            let prices = (3..10).map(|i| format!("Price{i}"));
            let texts: Vec<String> = pairs
                .chain([own.clone(), own.clone()])
                .chain(prices)
                .collect();
            let wanted: Vec<_> = texts.iter().map(|text| Wanted::Own(text)).collect();
            let names = whole_column_names(&wanted).unwrap();
            assert_eq!(names[2 * count + 1], format!("{own}2"));
            assert_eq!(names[1], "_X0041_v0q22");
            assert_eq!(names, column_names(&wanted));
        }

        // Names that are the same for 240 letters, and one of them is meant each time.
        let same = "n".repeat(230);
        let texts: Vec<String> = (0..5_461)
            .flat_map(|i| {
                let own = format!("_X0041_{same}{i:04}q");
                [own.clone(), own, format!("a{same}{i:04}q2")]
            })
            .collect();
        let wanted: Vec<_> = texts.iter().map(|text| Wanted::Own(text)).collect();
        let names = whole_column_names(&wanted).unwrap();
        for (i, names) in names.chunks(3).enumerate() {
            assert_eq!(names[1], format!("_X0041_{same}{i:04}q3"));
        }
        assert!(start.elapsed().as_secs() < 20);
    }

    /// Names that differ only in which of their letters are written, which are all one family.
    #[test]
    fn a_large_family_takes_no_long_time() {
        let start = std::time::Instant::now();
        let text = |bits: u32, more: &str| {
            let letter = |bit: u32| {
                if (bits >> bit) & 1_u32 == 1_u32 {
                    "_X0041_"
                } else {
                    "A"
                }
            };
            (0..12_u32).map(letter).collect::<String>() + more
        };
        let is_even = |bits: &u32| bits.count_ones().is_multiple_of(2);
        let own = (0..1 << 12).filter(is_even);
        let other = (0..1 << 12).filter(|bits| !is_even(bits));
        let texts: Vec<String> = other
            .map(|bits| text(bits, "2"))
            .chain(own.clone().flat_map(|bits| vec![text(bits, ""); 2]))
            .collect();
        let wanted: Vec<_> = texts.iter().map(|text| Wanted::Own(text)).collect();
        let names = whole_column_names(&wanted).unwrap();
        for (bits, names) in own.zip(names[1 << 11..].chunks(2)) {
            let number = if bits == 0 { "2" } else { "3" };
            assert_eq!(names, [text(bits, ""), text(bits, number)]);
        }
        assert!(start.elapsed().as_secs() < 20);
    }
}
