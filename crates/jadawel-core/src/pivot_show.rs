// SPDX-License-Identifier: MPL-2.0
//! How a pivot table shows its values: as a share, a difference, a running total or a rank.
//! This has the names in files and in commands. The numbers are in `edit/pivot/show.rs`.
use roxmltree::Node;
use std::collections::HashMap;

use crate::hijri::parse_iso_datetime_to_serial;
use crate::keep::{child, elements, is_on};
use crate::CellValue;

/// The extension of a data field with the ways that came with Excel 2010.
const EXTENSION: &str = "{E15A36E0-9728-4e99-A89B-3F7291B0FE68}";
const X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
/// Numbers that stand for no certain item.
const PREVIOUS: u32 = 1_048_828;
const NEXT: u32 = 1_048_829;
const NO_ITEM: u32 = 1_048_832;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShowAs {
    Difference,
    Percent,
    PercentDiff,
    RunTotal,
    PercentOfRow,
    PercentOfCol,
    PercentOfTotal,
    Index,
    PercentOfParent,
    PercentOfParentRow,
    PercentOfParentCol,
    PercentOfRunningTotal,
    RankAscending,
    RankDescending,
}

/// The item that others are compared with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum BaseItem {
    Previous,
    Next,
    /// As the cells of the source show it.
    Named(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PivotShow {
    pub mode: ShowAs,
    /// The column of the field whose items are compared.
    pub field: Option<u32>,
    pub item: Option<BaseItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PivotMeasure {
    /// The column of the source.
    pub field: u32,
    /// As files name it, such as `countNums`.
    pub op: String,
    pub name: String,
    pub show: Option<PivotShow>,
    /// Which data field of the opened file this is, also after many edits. `None` for a new one.
    pub(crate) source: Option<usize>,
}

/// The parts of a report along one of its sides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Side {
    /// How many lines with titles are in front.
    pub titles: u32,
    /// How many lines each item has: one for each kind of values beside each other.
    pub group: u32,
    /// How many lines with grand totals are at the end.
    pub totals: u32,
}

/// Where the titles and the totals of a report are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Frame {
    pub rows: Side,
    pub cols: Side,
}

/// What a value is sorted by: its kind, its number and its text.
pub(crate) type Key = (u8, u64, String);

pub(crate) fn numeric_key(n: f64) -> u64 {
    // There is one zero, with a sign or without.
    let n = if n == 0.0 { 0.0 } else { n };
    let bits = n.to_bits();
    if n.is_sign_negative() {
        !bits
    } else {
        bits ^ (1 << 63)
    }
}

pub(crate) fn key(v: &CellValue) -> Key {
    let (kind, number) = match v {
        CellValue::Number(n) => (0, numeric_key(*n)),
        CellValue::Bool(_) => (2, 0),
        CellValue::Error(_) => (3, 0),
        CellValue::Empty => (4, 0),
        _ => (1, 0),
    };
    (kind, number, v.to_plain_string())
}

/// What an item is known by in the lists of its field: its kind and its text, so that the text
/// `45300` is not the number. The bits of a number do not count, because a date with a time in
/// a file is not always the same as the one in the cell to the last bit.
pub(crate) type ItemKey = (u8, String);

pub(crate) fn item_key(v: &CellValue) -> ItemKey {
    let (kind, _, text) = key(v);
    (kind, text)
}

/// The places of the items with a text, one for each kind of value.
pub(crate) type Places = HashMap<String, [usize; 5]>;

/// Where each item is in an order that a file has for its field.
pub(crate) fn places(order: &[CellValue]) -> Places {
    let mut places = Places::new();
    for (at, v) in order.iter().enumerate() {
        let (kind, text) = item_key(v);
        let own = places.entry(text).or_insert([usize::MAX; 5]);
        let own = &mut own[usize::from(kind)];
        *own = at.min(*own);
    }
    places
}

/// Items that are not in the order come after all others.
pub(crate) fn place_of(places: &Places, key: &Key) -> usize {
    let own = places.get(key.2.as_str());
    own.map_or(usize::MAX, |own| own[usize::from(key.0)])
}

/// The place of the item with this name in a list of a file, where totals are `None`. If two
/// kinds of values have the name, it is the first one of them when sorted, as in the results.
pub(crate) fn place_named<'a>(
    list: impl Iterator<Item = Option<&'a Key>>,
    name: &str,
) -> Option<usize> {
    let all = list.enumerate().filter_map(|(at, key)| Some((key?, at)));
    let found = all.filter(|(key, _)| key.2 == name).min();
    found.map(|(_, at)| at)
}

/// The numbers of these items in the order that a report shows them. Those that `order` does
/// not have come last, sorted.
pub(crate) fn arranged(values: &[CellValue], order: &[CellValue]) -> Vec<usize> {
    let places = places(order);
    let keys = values.iter().map(key).enumerate();
    let keys = keys.map(|(at, key)| (place_of(&places, &key), key, at));
    let mut all: Vec<(usize, Key, usize)> = keys.collect();
    all.sort();
    all.into_iter().map(|(_, _, at)| at).collect()
}

/// Every way with its name in files, and whether that is in the extension.
const NAMES: [(ShowAs, &str, bool); 14] = [
    (ShowAs::Difference, "difference", false),
    (ShowAs::Percent, "percent", false),
    (ShowAs::PercentDiff, "percentDiff", false),
    (ShowAs::RunTotal, "runTotal", false),
    (ShowAs::PercentOfRow, "percentOfRow", false),
    (ShowAs::PercentOfCol, "percentOfCol", false),
    (ShowAs::PercentOfTotal, "percentOfTotal", false),
    (ShowAs::Index, "index", false),
    (ShowAs::PercentOfParent, "percentOfParent", true),
    (ShowAs::PercentOfParentRow, "percentOfParentRow", true),
    (ShowAs::PercentOfParentCol, "percentOfParentCol", true),
    (ShowAs::PercentOfRunningTotal, "percentOfRunningTotal", true),
    (ShowAs::RankAscending, "rankAscending", true),
    (ShowAs::RankDescending, "rankDescending", true),
];

impl ShowAs {
    /// Also takes the names that Excel's own menus and other programs have.
    pub fn of(name: &str) -> Option<Self> {
        let name = match name.to_ascii_lowercase().as_str() {
            "difffrom" => "difference".to_owned(),
            "percentdifffrom" => "percentdiff".to_owned(),
            "percentofruntotal" => "percentofrunningtotal".to_owned(),
            other => other.to_owned(),
        };
        let known = NAMES
            .iter()
            .find(|(_, own, _)| own.eq_ignore_ascii_case(&name));
        known.map(|(mode, ..)| *mode)
    }

    pub fn name(self) -> &'static str {
        self.entry().1
    }

    /// Whether files have it in the extension.
    pub fn is_newer(self) -> bool {
        self.entry().2
    }

    fn entry(self) -> &'static (Self, &'static str, bool) {
        let own = NAMES.iter().find(|(mode, ..)| *mode == self);
        own.unwrap_or(&NAMES[0])
    }

    pub fn needs_field(self) -> bool {
        matches!(
            self,
            Self::Difference
                | Self::Percent
                | Self::PercentDiff
                | Self::RunTotal
                | Self::PercentOfParent
                | Self::PercentOfRunningTotal
                | Self::RankAscending
                | Self::RankDescending
        )
    }

    pub fn needs_item(self) -> bool {
        matches!(self, Self::Difference | Self::Percent | Self::PercentDiff)
    }

    pub fn is_share(self) -> bool {
        !matches!(
            self,
            Self::Difference
                | Self::RunTotal
                | Self::Index
                | Self::RankAscending
                | Self::RankDescending
        )
    }

    /// What the heading of the values says after the name of the field.
    pub fn title(self, arabic: bool) -> &'static str {
        let (english, arabic_title) = match self {
            Self::Difference => ("Difference From", "الفرق عن"),
            Self::Percent => ("% Of", "% من"),
            Self::PercentDiff => ("% Difference From", "% الفرق عن"),
            Self::RunTotal => ("Running Total", "المجموع التراكمي"),
            Self::PercentOfRow => ("% of Row Total", "% من إجمالي الصف"),
            Self::PercentOfCol => ("% of Column Total", "% من إجمالي العمود"),
            Self::PercentOfTotal => ("% of Grand Total", "% من الإجمالي العام"),
            Self::Index => ("Index", "الفهرس"),
            Self::PercentOfParent => ("% of Parent Total", "% من الإجمالي الأصل"),
            Self::PercentOfParentRow => ("% of Parent Row Total", "% من إجمالي الصف الأصل"),
            Self::PercentOfParentCol => ("% of Parent Column Total", "% من إجمالي العمود الأصل"),
            Self::PercentOfRunningTotal => ("% Running Total", "% المجموع التراكمي"),
            Self::RankAscending => ("Rank Smallest to Largest", "الترتيب تصاعديًا"),
            Self::RankDescending => ("Rank Largest to Smallest", "الترتيب تنازليًا"),
        };
        if arabic {
            arabic_title
        } else {
            english
        }
    }
}

/// The extension that names one of the newer ways.
pub(crate) fn extension(name: &str) -> String {
    format!(
        r#"<ext uri="{EXTENSION}" xmlns:x14="{X14}"><x14:dataField pivotShowAs="{name}"/></ext>"#
    )
}

/// What the numbers in a file stand for.
enum FileItem {
    None,
    Item(BaseItem),
    /// The place of the item in the list of its field.
    At(usize),
}

/// The extension of a data field that has one of the newer ways, and the element there that
/// names it. Other programs can have extensions with the same names inside.
pub(crate) fn newer_in<'a, 'i>(node: Node<'a, 'i>) -> Option<(Node<'a, 'i>, Node<'a, 'i>)> {
    let list = child(node, "extLst");
    let mut own = list.into_iter().flat_map(elements).filter(|ext| {
        let uri = ext.attribute("uri").unwrap_or_default();
        uri.eq_ignore_ascii_case(EXTENSION)
    });
    own.find_map(|ext| {
        let field = elements(ext).find(|n| n.has_tag_name((X14, "dataField")))?;
        Some((ext, field))
    })
}

/// The way that a data field of a file names. `Err` if it is not known.
pub(crate) fn mode_in(node: Node<'_, '_>) -> Result<Option<ShowAs>, ()> {
    let newer = newer_in(node).and_then(|(_, field)| field.attribute("pivotShowAs"));
    match newer.or_else(|| node.attribute("showDataAs")) {
        None | Some("normal") => Ok(None),
        Some(name) => ShowAs::of(name).map(Some).ok_or(()),
    }
}

/// One of the shared items of a field, as the cells of the source have it.
pub(crate) fn item_value(item: Node<'_, '_>, date_1904: bool) -> CellValue {
    let v = item.attribute("v").unwrap_or_default();
    match item.tag_name().name() {
        "b" => CellValue::Bool(is_on(Some(v))),
        "n" => v
            .parse()
            .map_or_else(|_| CellValue::text(v), CellValue::Number),
        // A date is a number in the cells.
        "d" => parse_iso_datetime_to_serial(v, date_1904)
            .map_or_else(|| CellValue::text(v), CellValue::Number),
        "m" => CellValue::Empty,
        "e" => crate::CellError::from_code(v).map_or_else(
            || CellValue::text(crate::xml_text::from_file(v)),
            CellValue::Error,
        ),
        _ => CellValue::text(crate::xml_text::from_file(v)),
    }
}

/// A data field of a file. `fields` are those of the report and `cached` those of its cache,
/// and `column` gives the column of the source for the number of a field. `None` if this
/// program does not know what the data field has.
pub(crate) fn measure_in(
    node: Node<'_, '_>,
    fields: &[Node<'_, '_>],
    cached: &[Node<'_, '_>],
    date_1904: bool,
    column: impl Fn(&str) -> Option<u32>,
) -> Option<PivotMeasure> {
    let op = node.attribute("subtotal").unwrap_or("sum");
    let is_known = matches!(
        op,
        "countNums"
            | "count"
            | "average"
            | "sum"
            | "min"
            | "max"
            | "product"
            | "stdDev"
            | "stdDevp"
            | "var"
            | "varp"
    );
    if !is_known {
        return None;
    }
    let Ok(mode) = mode_in(node) else {
        tracing::debug!("a pivot table shows its values in a way that is not known");
        return None;
    };
    let show = match mode {
        None => None,
        Some(mode) => {
            let place = node.attribute("baseField").unwrap_or("0");
            let field = match mode.needs_field() {
                true => Some(column(place)?),
                false => None,
            };
            let item = match mode.needs_item() {
                true => Some(match item_in(node)? {
                    FileItem::None => BaseItem::Previous,
                    FileItem::Item(item) => item,
                    FileItem::At(at) => {
                        let index = place.parse::<usize>().ok()?;
                        let list = child(*fields.get(index)?, "items")?;
                        let x = elements(list).nth(at)?.attribute("x")?;
                        let shared = child(*cached.get(index)?, "sharedItems")?;
                        let item = elements(shared).nth(x.parse().ok()?)?;
                        BaseItem::Named(item_value(item, date_1904).to_plain_string())
                    }
                }),
                false => None,
            };
            Some(PivotShow { mode, field, item })
        }
    };
    Some(PivotMeasure {
        field: column(node.attribute("fld")?)?,
        op: op.to_owned(),
        name: node.attribute("name").unwrap_or(op).to_owned(),
        show,
        source: None,
    })
}

/// Which of the old measures each new one was, by what they are and not by where they are.
/// Each old one is found once at most, and those that are most alike are found first.
pub(crate) fn origins(old: &[PivotMeasure], new: &[PivotMeasure]) -> Vec<Option<usize>> {
    let mut found = vec![None; new.len()];
    let mut is_free = vec![true; old.len()];
    for tier in 0..5 {
        for (at, measure) in new.iter().enumerate() {
            if found[at].is_some() {
                continue;
            }
            let fits = |from: usize| is_free[from] && is_like(tier, &old[from], measure);
            let same_place = Some(at).filter(|at| *at < old.len() && fits(*at));
            let from = same_place.or_else(|| (0..old.len()).find(|from| fits(*from)));
            if let Some(from) = from {
                is_free[from] = false;
                found[at] = Some(from);
            }
        }
    }
    found
}

/// Whether two measures are alike. A higher tier asks for less.
fn is_like(tier: u32, old: &PivotMeasure, new: &PivotMeasure) -> bool {
    let mode = |measure: &PivotMeasure| measure.show.as_ref().map(|show| show.mode);
    let has_op = old.op == new.op;
    old.field == new.field
        && match tier {
            0 => has_op && old.show == new.show,
            1 => has_op && mode(old) == mode(new),
            2 => has_op,
            3 => old.show == new.show,
            _ => true,
        }
}

fn item_in(node: Node<'_, '_>) -> Option<FileItem> {
    let at = node.attribute("baseItem").unwrap_or("0");
    Some(match at.parse::<u32>().ok()? {
        PREVIOUS => FileItem::Item(BaseItem::Previous),
        NEXT => FileItem::Item(BaseItem::Next),
        NO_ITEM => FileItem::None,
        at => FileItem::At(at as usize),
    })
}

impl PivotShow {
    /// The rest of a command after the kind of the values, such as `:difference:2:East`.
    /// `number` counts the fields from one.
    pub fn command(&self, number: impl Fn(u32) -> u32) -> String {
        let mut out = format!(":{}", self.mode.name());
        if let Some(field) = self.field {
            out.push_str(&format!(":{}", number(field)));
            match &self.item {
                None => {}
                Some(BaseItem::Previous) => out.push_str(":(previous)"),
                Some(BaseItem::Next) => out.push_str(":(next)"),
                Some(BaseItem::Named(name)) => out.push_str(&format!(":{}", packed(name))),
            }
        }
        out
    }

    /// The attributes of a data field, and the extension if the way needs one. `field` counts
    /// from zero, and `item` is the place of a named item in the list of its field.
    pub fn xml(&self, field: Option<u32>, item: Option<usize>) -> (String, String) {
        let (_, name, is_newer) = self.mode.entry();
        let mut attributes = match is_newer {
            true => String::new(),
            false => format!(r#" showDataAs="{name}""#),
        };
        let item = self.item_number(item);
        attributes.push_str(&format!(
            r#" baseField="{}" baseItem="{item}""#,
            field.unwrap_or(0)
        ));
        if self.mode.is_share() {
            // 0.00%
            attributes.push_str(r#" numFmtId="10""#);
        }
        let inner = match is_newer {
            true => format!("<extLst>{}</extLst>", extension(name)),
            false => String::new(),
        };
        (attributes, inner)
    }

    /// What a file has for the item. `place` is that of a named one in the list of its field.
    pub fn item_number(&self, place: Option<usize>) -> u32 {
        match &self.item {
            None => NO_ITEM,
            Some(BaseItem::Previous) => PREVIOUS,
            Some(BaseItem::Next) => NEXT,
            Some(BaseItem::Named(_)) => place.map_or(NO_ITEM, |at| at as u32),
        }
    }

    /// The name of the item that others are compared with, if it has one.
    pub fn named_item(&self) -> Option<(u32, &str)> {
        match (self.field, &self.item) {
            (Some(field), Some(BaseItem::Named(name))) => Some((field, name)),
            _ => None,
        }
    }
}

/// The names of items that the values in a field are compared with.
pub(crate) fn items_of(measures: &[PivotMeasure], field: u32) -> Vec<&str> {
    let shown = measures
        .iter()
        .filter_map(|m| m.show.as_ref()?.named_item());
    shown
        .filter(|(own, _)| *own == field)
        .map(|(_, name)| name)
        .collect()
}

impl BaseItem {
    pub fn read(text: &str) -> Option<Self> {
        Some(match text {
            "(previous)" => Self::Previous,
            "(next)" => Self::Next,
            _ => Self::Named(unpacked(text)?),
        })
    }
}

/// A text without the signs that have a meaning in a command.
fn packed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_whitespace() || matches!(c, '%' | '|' | ',' | ':' | '(') {
            for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn unpacked(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        rest = after;
        if first != b'%' {
            bytes.push(first);
            continue;
        }
        let digits = std::str::from_utf8(rest.get(..2)?).ok()?;
        bytes.push(u8::from_str_radix(digits, 16).ok()?);
        rest = &rest[2..];
    }
    String::from_utf8(bytes).ok()
}
