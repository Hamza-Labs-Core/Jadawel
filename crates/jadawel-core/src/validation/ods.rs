// SPDX-License-Identifier: MPL-2.0
//! What may be typed in cells, in the form that OpenDocument files have for it. There the
//! rules are in one list for all sheets, and each cell has the name of its own.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;

use roxmltree::{Document, Node};

use super::xml::{
    areas_of, compare, entries, formula, hides_hints, is_long, items_in, others, quoted_items,
    quoted_list, KNOWN, MAX_ENTRIES, MAX_ITEMS,
};
use super::Kind;
use crate::edit::copy_rules::compact;
use crate::formula::excel_names::to_file;
use crate::keep::{anchor, is_on, relative, write_areas, Family, MAIN};
use crate::model::{format_cell_ref, MergedRange, Workbook, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use crate::parser::ods::{convert_expression, line_text, parse_ods_cell_address};
use crate::rules::Compare;
use crate::table_xml::{escape_xml_attr, escape_xml_text};
use crate::write_ods::{escape, expression, ods_sheet, push_text};
use crate::xml_text::{from_file, to_attribute};

const TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
/// The most pieces of rows on one sheet that rules are written for, and that are read.
const MAX_PARTS: usize = 100_000;

/// The first and last column that a rule has in a row, and the number of the rule.
pub(crate) type Part = (u32, u32, usize);

/// Which cells of a sheet have a rule.
#[derive(Default)]
pub(crate) struct Marks {
    /// The first and last rows where the same columns have rules.
    bands: Vec<(u32, u32, Vec<Part>)>,
    /// Whether something about the rules of this sheet has no place in such a file.
    pub lost: bool,
}

impl Marks {
    /// `None` if there are too many of them.
    fn of(mut areas: Vec<(MergedRange, usize)>) -> Option<Vec<(u32, u32, Vec<Part>)>> {
        let mut edges: BTreeSet<u32> = BTreeSet::new();
        let mut ends: BTreeMap<u32, Vec<(u32, usize, u32)>> = BTreeMap::new();
        areas.sort_unstable_by_key(|(area, _)| area.start_row);
        for (area, rule) in &areas {
            edges.extend([area.start_row, area.end_row + 1]);
            let part = (area.start_col, *rule, area.end_col);
            ends.entry(area.end_row + 1).or_default().push(part);
        }
        let mut starts = areas.into_iter().peekable();
        let mut open: BTreeSet<(u32, usize, u32)> = BTreeSet::new();
        let mut left = MAX_PARTS;
        let mut bands = Vec::new();
        let edges: Vec<u32> = edges.into_iter().collect();
        for pair in edges.windows(2) {
            for part in ends.get(&pair[0]).into_iter().flatten() {
                open.remove(part);
            }
            while let Some((area, rule)) = starts.next_if(|(area, _)| area.start_row == pair[0]) {
                open.insert((area.start_col, rule, area.end_col));
            }
            left = left.checked_sub(open.len())?;
            let mut parts: Vec<Part> = Vec::new();
            for &(first, rule, last) in &open {
                // A cell can only have one rule.
                let first = parts.last().map_or(first, |part| first.max(part.1 + 1));
                if first <= last {
                    parts.push((first, last, rule));
                }
            }
            if !parts.is_empty() {
                bands.push((pair[0], pair[1] - 1, parts));
            }
        }
        Some(bands)
    }

    /// The columns with a rule in this row.
    pub fn row(&self, row: u32) -> &[Part] {
        let at = self.bands.partition_point(|band| band.1 < row);
        let band = self.bands.get(at).filter(|band| band.0 <= row);
        band.map_or(&[], |band| &band.2)
    }

    /// The rule of a cell.
    pub fn at(&self, row: u32, col: u32) -> Option<usize> {
        let mut parts = self.row(row).iter();
        parts
            .find(|part| (part.0..=part.1).contains(&col))
            .map(|part| part.2)
    }

    /// The first row from `row` on, up to `end`, where other columns have rules.
    pub fn until(&self, row: u32, end: u32) -> u32 {
        let at = self.bands.partition_point(|band| band.1 < row);
        let next = self.bands.get(at).map_or(end, |band| match band.0 <= row {
            true => band.1 + 1,
            false => band.0,
        });
        next.min(end)
    }

    /// The number of rows up to the last one with a rule.
    pub fn rows(&self) -> u32 {
        self.bands.last().map_or(0, |band| band.1 + 1)
    }

    /// The number of columns up to the last one with a rule.
    pub fn cols(&self) -> u32 {
        let last = self.bands.iter().filter_map(|band| band.2.last());
        last.map(|part| part.1 + 1).max().unwrap_or(0)
    }
}

/// The name of a rule in the file.
pub(crate) fn name(rule: usize) -> String {
    format!("val{}", rule + 1)
}

/// The rules of all sheets, as elements for the start of the file, and the cells of each.
pub(crate) fn write(wb: &Workbook) -> (String, Vec<Marks>) {
    let mut list = String::new();
    let mut count = 0;
    let mut sheets = Vec::new();
    for index in 0..wb.sheets.len() {
        let mut marks = Marks {
            lost: crate::keep::has_lost_rules(wb, index, Family::Entries),
            ..Marks::default()
        };
        let xml = crate::keep::sheet_with(wb, index, Family::Entries);
        let doc = xml.as_deref().and_then(|xml| Document::parse(xml).ok());
        let nodes = doc
            .as_ref()
            .map_or_else(Vec::new, |doc| entries(doc.root_element()));
        let mut own = String::new();
        let mut areas = Vec::new();
        for node in nodes {
            let known = |a: roxmltree::Attribute<'_, '_>| {
                a.namespace().is_some() || KNOWN.contains(&a.name())
            };
            marks.lost |= !others(node).is_empty() || !node.attributes().all(known);
            let of_rule = areas_of(node);
            match element(wb, index, node, &of_rule, count) {
                Some(element) => {
                    own.push_str(&element);
                    areas.extend(of_rule.into_iter().map(|area| (area, count)));
                    count += 1;
                }
                None => marks.lost = true,
            }
        }
        match Marks::of(areas) {
            Some(bands) => {
                list.push_str(&own);
                marks.bands = bands;
            }
            None => marks.lost = true,
        }
        sheets.push(marks);
    }
    if !list.is_empty() {
        list = format!("<table:content-validations>{list}</table:content-validations>");
    }
    tracing::debug!(
        rules = count,
        lost = sheets.iter().filter(|marks| marks.lost).count(),
        "wrote the validation rules of an open document"
    );
    (list, sheets)
}

/// `None` if the format has no way to say it.
fn element(
    wb: &Workbook,
    sheet: usize,
    node: Node<'_, '_>,
    areas: &[MergedRange],
    number: usize,
) -> Option<String> {
    let first = areas.first()?;
    let condition = condition(wb, node)?;
    let is_relative = ["formula1", "formula2"]
        .into_iter()
        .filter_map(|name| formula(node, name))
        .any(|f| !relative(&f, (0, 0), (1, 1)).eq_ignore_ascii_case(&f));
    let base = match anchor(areas) {
        Some(at) => at,
        None if !is_relative => (first.start_row, first.start_col),
        None => return None,
    };
    let mut out = format!(r#"<table:content-validation table:name="{}""#, name(number));
    if !condition.is_empty() {
        write!(out, r#" table:condition="of:{}""#, escape(&condition)).unwrap();
    }
    let list = match is_on(node.attribute("showDropDown")) {
        // The name of the attribute says the opposite of what it does.
        true => "none",
        false => "unsorted",
    };
    write!(
        out,
        r#" table:allow-empty-cell="{}" table:display-list="{list}" table:base-cell-address="{}.{}">"#,
        is_on(node.attribute("allowBlank")),
        escape(&ods_sheet(&wb.sheets[sheet].name)),
        format_cell_ref(base.0, base.1)
    )
    .unwrap();
    let kind = match node.attribute("errorStyle") {
        Some("warning") => "warning",
        Some("information") => "information",
        _ => "stop",
    };
    let kind = format!(r#" table:message-type="{kind}""#);
    for (tag, title, text, shown, more) in [
        (
            "help-message",
            "promptTitle",
            "prompt",
            "showInputMessage",
            "",
        ),
        (
            "error-message",
            "errorTitle",
            "error",
            "showErrorMessage",
            &*kind,
        ),
    ] {
        let read = |name: &str| from_file(node.attribute(name).unwrap_or_default()).into_owned();
        let is_off = tag == "help-message" && hides_hints(node);
        let shown = is_on(node.attribute(shown)) && !is_off;
        write!(
            out,
            r#"<table:{tag} table:title="{}" table:display="{shown}"{more}>"#,
            escape(&read(title))
        )
        .unwrap();
        for line in read(text).split('\n').filter(|_| node.has_attribute(text)) {
            out.push_str("<text:p>");
            push_text(&mut out, line);
            out.push_str("</text:p>");
        }
        write!(out, "</table:{tag}>").unwrap();
    }
    out.push_str("</table:content-validation>");
    Some(out)
}

const KINDS: [(Kind, &str); 4] = [
    (Kind::Whole, "cell-content-is-whole-number()"),
    (Kind::Decimal, "cell-content-is-decimal-number()"),
    (Kind::Date, "cell-content-is-date()"),
    (Kind::Time, "cell-content-is-time()"),
];
/// The longer signs come before those that they begin with.
const SIGNS: [(Compare, &str); 6] = [
    (Compare::GreaterOrEqual, ">="),
    (Compare::LessOrEqual, "<="),
    (Compare::NotEqual, "!="),
    (Compare::Greater, ">"),
    (Compare::Less, "<"),
    (Compare::Equal, "="),
];
const VALUE: &str = "cell-content";
const LENGTH: &str = "cell-content-text-length";
const IN_LIST: &str = "cell-content-is-in-list(";
const IS_TRUE: &str = "is-true-formula(";

/// What a rule asks for. It is empty for one that only has a hint.
fn condition(wb: &Workbook, node: Node<'_, '_>) -> Option<String> {
    let formula = |name: &str| {
        let formula = formula(node, name)?;
        let text = expression(&wb.shown_formula(&formula), false);
        Some(text.trim_start_matches("of:=").to_owned())
    };
    Some(match node.attribute("type").unwrap_or("none") {
        "none" => String::new(),
        "custom" => format!("{IS_TRUE}{})", formula("formula1")?),
        "list" => {
            let typed = || items_in(&super::xml::formula(node, "formula1")?);
            match quoted_items(node).or_else(typed) {
                Some(items) => {
                    let items = items
                        .iter()
                        .map(|item| from_file(item).replace('"', "\"\""));
                    let items: Vec<_> = items.map(|item| format!("\"{item}\"")).collect();
                    format!("{IN_LIST}{})", items.join(";"))
                }
                None => format!("{IN_LIST}{})", formula("formula1")?),
            }
        }
        name => {
            let kind = Kind::ALL.into_iter().find(|kind| kind.name() == name)?;
            let start = KINDS.iter().find(|known| known.0 == kind);
            let start = start.map_or(String::new(), |known| format!("{} and ", known.1));
            let value = if kind == Kind::Length { LENGTH } else { VALUE };
            let compare = compare(node)?;
            let one = formula("formula1")?;
            match SIGNS.iter().find(|sign| sign.0 == compare) {
                Some((_, sign)) => format!("{start}{value}(){sign}{one}"),
                None => {
                    let not = if compare == Compare::NotBetween {
                        "not-"
                    } else {
                        ""
                    };
                    let two = formula("formula2")?;
                    format!("{start}{value}-is-{not}between({one},{two})")
                }
            }
        }
    })
}

/// What a condition of a file asks for.
enum Asked<'a> {
    Nothing,
    Items(Vec<String>),
    /// Any other type of rule, with its comparison and its formulas.
    Formulas(&'static str, Option<Compare>, &'a str, Option<&'a str>),
}

/// Where this mark is outside of all quotes and brackets.
fn split_at(text: &str, mark: char) -> Option<(&str, &str)> {
    let (mut depth, mut quote) = (0_i32, None);
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some(open), c) if open == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, c) if c == mark && depth == 0 => {
                return Some((&text[..at], &text[at + c.len_utf8()..]))
            }
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth -= 1,
            _ => {}
        }
    }
    None
}

/// `None` if Excel has no rule for it.
fn asked(condition: &str) -> Option<Asked<'_>> {
    let mut rest = condition.trim();
    for prefix in ["of:", "oooc:", "msoxl:"] {
        rest = rest.strip_prefix(prefix).unwrap_or(rest);
    }
    let rest = rest.trim_start_matches('=').trim();
    if rest.is_empty() {
        return Some(Asked::Nothing);
    }
    let inside = |start: &str| rest.strip_prefix(start)?.strip_suffix(')').map(str::trim);
    if let Some(formula) = inside(IS_TRUE) {
        return Some(Asked::Formulas("custom", None, formula, None));
    }
    if let Some(list) = inside(IN_LIST) {
        let mut parts = Vec::new();
        let mut left = list;
        while let Some((part, after)) = split_at(left, ';') {
            parts.push(part.trim());
            left = after;
        }
        parts.push(left.trim());
        let item = |part: &&str| -> Option<String> {
            if let Some(text) = part.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
                let is_one = !text.replace("\"\"", "").contains('"');
                return is_one.then(|| text.replace("\"\"", "\""));
            }
            // `inf` could be a number for Rust, but it is a name here.
            let is_number = part.starts_with(|c: char| c.is_ascii_digit() || c == '-');
            let number = part.parse::<f64>().ok().filter(|_| is_number);
            number.map(|_| (*part).to_owned())
        };
        let items: Option<Vec<String>> = parts.iter().map(item).collect();
        return Some(match items {
            Some(items) => Asked::Items(items),
            None => Asked::Formulas("list", None, list, None),
        });
    }
    let known = KINDS
        .iter()
        .find_map(|(kind, start)| Some((*kind, rest.strip_prefix(start)?)));
    let (kind, rest, value) = match known {
        Some((kind, after)) => (kind, after.trim().strip_prefix("and")?.trim(), VALUE),
        None => (Kind::Length, rest, LENGTH),
    };
    let after = rest.strip_prefix(value)?;
    if let Some(after) = after.strip_prefix("()") {
        let after = after.trim();
        let (compare, sign) = SIGNS.iter().find(|sign| after.starts_with(sign.1))?;
        let formula = after[sign.len()..].trim();
        return Some(Asked::Formulas(kind.name(), Some(*compare), formula, None));
    }
    let (compare, both) = match after.strip_prefix("-is-between(") {
        Some(both) => (Compare::Between, both),
        None => (Compare::NotBetween, after.strip_prefix("-is-not-between(")?),
    };
    let both = both.strip_suffix(')')?;
    let (one, two) = split_at(both, ',').or_else(|| split_at(both, ';'))?;
    let two = Some(two.trim());
    Some(Asked::Formulas(kind.name(), Some(compare), one.trim(), two))
}

/// The rules at the start of a file.
#[derive(Default)]
pub(crate) struct Definitions<'a, 'i> {
    nodes: Vec<Node<'a, 'i>>,
    names: HashMap<&'a str, usize>,
}

impl<'a, 'i> Definitions<'a, 'i> {
    pub fn of(root: Node<'a, 'i>) -> Self {
        let mut all = Self::default();
        let lists = root
            .descendants()
            .filter(|n| n.has_tag_name((TABLE, "content-validations")));
        for node in lists.flat_map(|n| n.children()) {
            if let Some(name) = node.attribute((TABLE, "name")) {
                if node.has_tag_name((TABLE, "content-validation")) {
                    all.names.insert(name, all.nodes.len());
                    all.nodes.push(node);
                }
            }
        }
        all
    }

    fn message(node: Node<'_, '_>, name: &str) -> (bool, String, String, String) {
        let found = node.children().find(|n| n.has_tag_name((TABLE, name)));
        let value = |key: &str| found.and_then(|n| n.attribute((TABLE, key)));
        let lines = found.into_iter().flat_map(|n| n.children());
        let lines: Vec<String> = lines
            .filter(|n| n.tag_name().name() == "p")
            .map(line_text)
            .collect();
        (
            is_on(value("display")),
            value("title").unwrap_or_default().to_owned(),
            lines.join("\n"),
            value("message-type").unwrap_or("stop").to_owned(),
        )
    }

    /// The elements of an Excel file for one rule. `None` if it has none for it.
    fn elements(
        &self,
        wb: &Workbook,
        sheet: usize,
        rule: usize,
        areas: Vec<MergedRange>,
        lost: &mut bool,
    ) -> Option<Vec<String>> {
        let node = self.nodes[rule];
        let value = |key: &str| node.attribute((TABLE, key));
        let asked = asked(value("condition").unwrap_or_default())?;
        let areas = compact(areas);
        let first = areas.first()?;
        let first = (first.start_row, first.start_col);
        let address = value("base-cell-address").and_then(parse_ods_cell_address);
        let (home, base) = address.unwrap_or_else(|| (String::new(), first));
        // A cell without a sheet is on the sheet of the base.
        let away = !home.is_empty() && wb.sheet_index_by_name(&home) != Some(sheet);
        let home = away.then(|| crate::edit::format_sheet_qualifier(&home));
        let convert = |text: &str| {
            let text = convert_expression(text, home.as_deref());
            to_file(&text, &wb.own_functions).into_owned()
        };
        let (mut kind, mut how, mut items) = (None, None, None);
        let mut formulas: Vec<String> = Vec::new();
        match asked {
            Asked::Nothing => {}
            Asked::Items(list) => {
                kind = Some("list");
                items = Some(list);
            }
            Asked::Formulas(name, compare, one, two) => {
                (kind, how) = (Some(name), compare);
                formulas = std::iter::once(one).chain(two).map(convert).collect();
            }
        }
        let moves = |f: &String| !relative(f, (0, 0), (1, 1)).eq_ignore_ascii_case(f);
        let is_relative = formulas.iter().any(moves);
        // Programs only agree on the first cell if it is that of all areas.
        let groups: Vec<Vec<MergedRange>> = match !is_relative || anchor(&areas).is_some() {
            true => vec![areas],
            false => areas.into_iter().map(|area| vec![area]).collect(),
        };
        let mut attributes = String::new();
        let mut put = |name: &str, value: &str| {
            let value = escape_xml_attr(&to_attribute(value));
            write!(attributes, " {name}=\"{value}\"").unwrap();
        };
        if let Some(kind) = kind {
            put("type", kind);
        }
        let (shows_hint, title, hint, _) = Self::message(node, "help-message");
        let (shows_error, error_title, error, style) = Self::message(node, "error-message");
        if matches!(&*style, "warning" | "information") {
            put("errorStyle", &style);
        }
        if let Some(how) = how.filter(|how| *how != Compare::Between) {
            put("operator", how.name());
        }
        for (name, on) in [
            (
                "allowBlank",
                value("allow-empty-cell").is_none_or(|v| is_on(Some(v))),
            ),
            (
                "showDropDown",
                kind == Some("list") && value("display-list") == Some("none"),
            ),
            ("showInputMessage", shows_hint),
            ("showErrorMessage", shows_error),
        ] {
            if on {
                put(name, "1");
            }
        }
        for (name, text, most) in [
            ("errorTitle", error_title, 32),
            ("error", error, 225),
            ("promptTitle", title, 32),
            ("prompt", hint, 255),
        ] {
            let mut units = 0;
            let fits = |c: &char| {
                units += c.len_utf16();
                units <= most
            };
            let cut: String = text.chars().take_while(fits).collect();
            *lost |= cut.len() < text.len();
            if !cut.is_empty() {
                put(name, &cut);
            }
        }
        if let Some(items) = items {
            let items: Vec<String> = items.iter().map(|item| item.trim().to_owned()).collect();
            let text = items.join(",");
            if text.trim_matches(',').is_empty() || text.encode_utf16().count() > MAX_ITEMS {
                return None;
            }
            // Excel would take each part of an item with a comma for an item.
            if items.iter().any(|item| item.contains(',')) {
                return Some(vec![format!(
                    "<dataValidation{attributes} sqref=\"{}\">{}</dataValidation>",
                    write_areas(&groups[0]),
                    quoted_list(&items, "")
                )]);
            }
            formulas.push(format!("\"{}\"", text.replace('"', "\"\"")));
        }
        let mut found = Vec::new();
        for areas in groups {
            let first = (areas[0].start_row, areas[0].start_col);
            let mut texts = String::new();
            for (name, old) in ["formula1", "formula2"].iter().zip(&formulas) {
                let new = match is_relative {
                    true => relative(old, base, first),
                    false => old.clone(),
                };
                if new.matches("#REF!").count() > old.matches("#REF!").count()
                    || (items_in(&new).is_none() && is_long(&new))
                {
                    return None;
                }
                let new = escape_xml_text(&crate::xml_text::to_file(&new));
                write!(texts, "<{name}>{new}</{name}>").unwrap();
            }
            found.push(format!(
                "<dataValidation{attributes} sqref=\"{}\">{texts}</dataValidation>",
                write_areas(&areas)
            ));
        }
        Some(found)
    }
}

/// The cells of a sheet that name a rule.
#[derive(Default)]
pub(crate) struct Places {
    areas: Vec<(usize, MergedRange)>,
    /// The last area with a rule in these columns.
    open: HashMap<Part, usize>,
    lost: bool,
}

impl Places {
    /// Look at a row that is there from `start` on, up to `end`.
    pub fn row(&mut self, all: &Definitions<'_, '_>, row: Node<'_, '_>, start: u32, end: u32) {
        let end = end.min(MAX_EXCEL_ROWS);
        if all.nodes.is_empty() || start >= end {
            return;
        }
        let mut parts: Vec<Part> = Vec::new();
        let mut col = 0_u32;
        for cell in row.children().filter(Node::is_element) {
            if !matches!(cell.tag_name().name(), "table-cell" | "covered-table-cell") {
                continue;
            }
            let count = cell.attribute((TABLE, "number-columns-repeated"));
            let count = count.and_then(|n| n.parse().ok()).unwrap_or(1_u32);
            let next = col.saturating_add(count).min(MAX_EXCEL_COLS);
            let rule = cell.attribute((TABLE, "content-validation-name"));
            if let Some(&rule) = rule.and_then(|name| all.names.get(name)) {
                match parts.last_mut() {
                    _ if next == col => {}
                    Some(last) if last.2 == rule && last.1 + 1 == col => last.1 = next - 1,
                    _ => parts.push((col, next - 1, rule)),
                }
            }
            col = next;
        }
        for part in parts {
            let known = self.open.get(&part).copied();
            if let Some((_, area)) = known.map(|at| &mut self.areas[at]) {
                if area.end_row + 1 == start {
                    area.end_row = end - 1;
                    continue;
                }
            }
            if self.areas.len() == MAX_PARTS {
                self.lost = true;
                return;
            }
            self.open.insert(part, self.areas.len());
            let area = MergedRange {
                start_row: start,
                start_col: part.0,
                end_row: end - 1,
                end_col: part.1,
            };
            self.areas.push((part.2, area));
        }
    }
}

/// Give the sheets the rules that their cells name.
pub(crate) fn read(wb: &mut Workbook, all: &Definitions<'_, '_>, places: Vec<Places>) {
    if all.nodes.is_empty() {
        return;
    }
    let (mut count, mut left_out) = (0, 0);
    for (index, places) in places.into_iter().enumerate() {
        let mut lost = places.lost;
        let mut of_rules: BTreeMap<usize, Vec<MergedRange>> = BTreeMap::new();
        for (rule, area) in places.areas {
            of_rules.entry(rule).or_default().push(area);
        }
        let mut texts = Vec::new();
        for (rule, areas) in of_rules {
            match all.elements(wb, index, rule, areas, &mut lost) {
                Some(found) if texts.len() + found.len() <= MAX_ENTRIES => texts.extend(found),
                _ => {
                    lost = true;
                    left_out += 1;
                }
            }
        }
        if lost {
            let kind = crate::losses::LossKind::DataValidation;
            wb.sheets[index].unkept.insert(kind);
        }
        if texts.is_empty() {
            continue;
        }
        count += texts.len();
        let xml = format!(
            r#"<worksheet xmlns="{MAIN}"><dataValidations count="{}">{}</dataValidations></worksheet>"#,
            texts.len(),
            texts.concat()
        );
        crate::keep::set_with_loss(wb, index, xml, Family::Entries, lost);
    }
    tracing::debug!(
        rules = count,
        left_out,
        "read the validation rules of an open document"
    );
}
