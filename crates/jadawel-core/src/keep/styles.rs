// SPDX-License-Identifier: MPL-2.0
//! The formats of the file, with new ones added.
use std::collections::{HashMap, HashSet};

use roxmltree::{Document, Node};

use super::xml::{adopt, child, elements, escape, place, raw, tag_name, Edits};
use super::{Source, MAIN};
use crate::model::{Alignment, CellStyle, Workbook};

/// The order of the parts of a style sheet.
const ORDER: [&str; 11] = [
    "numFmts",
    "fonts",
    "fills",
    "borders",
    "cellStyleXfs",
    "cellXfs",
    "cellStyles",
    "dxfs",
    "tableStyles",
    "colors",
    "extLst",
];

/// The number of formats that cells can have, or `None` if nothing can be added to the file.
pub(super) fn count(xml: &str) -> Option<usize> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let main = root.tag_name().namespace() == Some(MAIN);
    let formats = child(root, "cellXfs").into_iter();
    main.then(|| formats.flat_map(|list| named(list, "xf")).count())
}

fn named<'a, 'i>(node: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> {
    elements(node).filter(move |n| n.tag_name().name() == name)
}

/// A list of the file and what is added to it.
struct List<'a, 'i> {
    node: Option<Node<'a, 'i>>,
    items: Vec<Node<'a, 'i>>,
    /// Where each XML is in the list.
    known: HashMap<String, usize>,
    new: Vec<String>,
}

impl<'a, 'i> List<'a, 'i> {
    fn new(root: Node<'a, 'i>, name: &str, item: &'a str) -> Self {
        let node = child(root, name);
        let items: Vec<_> = node.into_iter().flat_map(|n| named(n, item)).collect();
        let known = items.iter().enumerate().rev();
        Self {
            node,
            known: known.map(|(i, n)| (raw(*n).to_owned(), i)).collect(),
            items,
            new: Vec::new(),
        }
    }

    fn add(&mut self, xml: String) -> usize {
        let next = self.items.len() + self.new.len();
        *self.known.entry(xml).or_insert_with_key(|xml| {
            self.new.push(xml.clone());
            next
        })
    }

    fn number(node: Node<'_, '_>, name: &str) -> usize {
        node.attribute(name)
            .and_then(|id| id.parse().ok())
            .unwrap_or(0)
    }

    /// Write the list. The number of its items is not always there, or right.
    fn finish(&self, name: &str, root: Node<'_, '_>, edits: &mut Edits<'_>) {
        if self.new.is_empty() {
            return;
        }
        let new: String = self.new.iter().map(|xml| adopt(xml, root)).collect();
        let count = (self.items.len() + self.new.len()).to_string();
        if let Some(node) = self.node {
            edits.append(node, &new);
            edits.attribute(node, "count", Some(&count));
        } else {
            let at = place(root, &ORDER, name);
            let list = adopt(&format!("<{name} count=\"{count}\"/>"), root);
            let open = list.trim_end_matches("/>");
            edits.replace(at..at, format!("{open}>{new}</{name}>"));
        }
    }
}

/// The part of a format that this one is based on, and its number.
fn part<'a, 'i, 's>(
    base: Option<(Node<'a, 'i>, &'s CellStyle)>,
    list: &List<'a, 'i>,
    name: &str,
) -> Option<(usize, Node<'a, 'i>, &'s CellStyle)> {
    let (format, old) = base?;
    let id = List::number(format, name);
    Some((id, *list.items.get(id)?, old))
}

/// The start tag of an element without its namespaces, and with the prefix it had.
fn open(node: Node<'_, '_>) -> String {
    let mut tag = format!("<{}", tag_name(&raw(node)[1..]));
    for attribute in node.attributes().filter(|a| a.namespace().is_none()) {
        tag += &format!(" {}=\"{}\"", attribute.name(), escape(attribute.value()));
    }
    tag
}

/// Put together an element from children that have an order.
fn close(node: Node<'_, '_>, open: String, mut parts: Vec<(usize, String)>) -> String {
    parts.sort_by_key(|(rank, _)| *rank);
    let parts: String = parts.into_iter().map(|(_, xml)| xml).collect();
    format!("{open}>{parts}</{}>", tag_name(&raw(node)[1..]))
}

fn font(
    base: Option<(Node<'_, '_>, &CellStyle)>,
    style: &CellStyle,
    new: Node<'_, '_>,
    root: Node<'_, '_>,
) -> String {
    const ORDER: [&str; 15] = [
        "b",
        "i",
        "strike",
        "condense",
        "extend",
        "outline",
        "shadow",
        "u",
        "vertAlign",
        "sz",
        "color",
        "name",
        "family",
        "charset",
        "scheme",
    ];
    let rank = |name: &str| ORDER.iter().position(|n| *n == name);
    let rank = |node: Node<'_, '_>| rank(node.tag_name().name()).unwrap_or(ORDER.len());
    let changed = |name: &str| {
        let Some((_, old)) = base else {
            return true;
        };
        let (old, new) = (&old.font, &style.font);
        match name {
            "b" => old.bold != new.bold,
            "i" => old.italic != new.italic,
            "strike" => old.strikethrough != new.strikethrough,
            "u" => old.underline != new.underline || old.effects.underline != new.effects.underline,
            "vertAlign" => old.effects.position != new.effects.position,
            "outline" => old.effects.outline != new.effects.outline,
            "shadow" => old.effects.shadow != new.effects.shadow,
            "condense" => old.effects.condense != new.effects.condense,
            "extend" => old.effects.extend != new.effects.extend,
            "sz" => old.size_pt != new.size_pt,
            "color" => old.color != new.color || old.theme_text != new.theme_text,
            "name" | "family" | "charset" | "scheme" => old.family != new.family,
            _ => false,
        }
    };
    let kept = base.into_iter().flat_map(|(node, _)| elements(node));
    let kept = kept.filter(|n| !changed(n.tag_name().name()));
    let kept = kept.map(|n| (rank(n), raw(n).to_owned()));
    let added = elements(new).filter(|n| changed(n.tag_name().name()));
    let added = added.map(|n| (rank(n), adopt(raw(n), root)));
    let parts = kept.chain(added).collect();
    match base {
        Some((node, _)) => close(node, open(node), parts),
        None => close(new, open(new), parts),
    }
}

fn border(
    base: Option<(Node<'_, '_>, &CellStyle)>,
    style: &CellStyle,
    new: Node<'_, '_>,
    root: Node<'_, '_>,
) -> String {
    let Some((node, old)) = base else {
        return raw(new).to_owned();
    };
    let rank = |node: Node<'_, '_>| match node.tag_name().name() {
        "left" | "start" => 0,
        "right" | "end" => 1,
        "top" => 2,
        "bottom" => 3,
        "diagonal" => 4,
        "vertical" => 5,
        _ => 6,
    };
    let (old, now) = (&old.borders, &style.borders);
    let changed = [
        old.left != now.left,
        old.right != now.right,
        old.top != now.top,
        old.bottom != now.bottom,
        old.diagonal != now.diagonal,
        old.vertical != now.vertical,
        old.horizontal != now.horizontal,
    ];
    let changed = |rank: usize| changed.get(rank).is_some_and(|c| *c);
    let kept = elements(node).map(|n| (rank(n), n));
    let kept = kept.filter(|(rank, _)| !changed(*rank));
    let kept = kept.map(|(rank, n)| (rank, raw(n).to_owned()));
    let added = elements(new).map(|n| (rank(n), n));
    let added = added.filter(|(rank, _)| changed(*rank));
    let added = added.map(|(rank, n)| (rank, adopt(raw(n), root)));
    let mut tag = format!("<{}", tag_name(&raw(node)[1..]));
    for a in node
        .attributes()
        .filter(|a| {
            a.namespace().is_none()
                && !matches!(a.name(), "diagonalUp" | "diagonalDown" | "outline")
        })
        .chain(new.attributes())
    {
        tag += &format!(" {}=\"{}\"", a.name(), escape(a.value()));
    }
    close(node, tag, kept.chain(added).collect())
}

/// The alignment of a format, with everything the model does not know.
fn alignment(old: Node<'_, '_>, was: &Alignment, now: &Alignment, new: Node<'_, '_>) -> String {
    let mut tag = format!("<{}", tag_name(&raw(old)[1..]));
    let changed = |name: &str| match name {
        "horizontal" => was.horizontal != now.horizontal,
        "vertical" => was.vertical != now.vertical,
        "wrapText" => was.wrap_text != now.wrap_text,
        "textRotation" => was.text_rotation != now.text_rotation,
        "readingOrder" => was.reading_order != now.reading_order,
        "indent" => was.indent != now.indent,
        "shrinkToFit" => was.shrink_to_fit != now.shrink_to_fit,
        "justifyLastLine" => was.justify_last_line != now.justify_last_line,
        "relativeIndent" => was.relative_indent != now.relative_indent,
        "mergeCell" => was.merge_cell != now.merge_cell,
        _ => false,
    };
    let kept = old.attributes().filter(|a| !changed(a.name()));
    let mut attributes: Vec<_> = kept
        .chain(new.attributes().filter(|a| changed(a.name())))
        .collect();
    attributes.sort_by_key(|a| match a.name() {
        "horizontal" => 0,
        "vertical" => 1,
        "textRotation" => 2,
        "wrapText" => 3,
        "indent" => 4,
        "shrinkToFit" => 5,
        "readingOrder" => 6,
        _ => 7,
    });
    for attribute in attributes {
        if attribute.namespace().is_none() {
            tag += &format!(" {}=\"{}\"", attribute.name(), escape(attribute.value()));
        }
    }
    tag + "/>"
}

/// Add the formats that the file does not have. `None` inside means that it has them all.
pub(super) fn extend(
    wb: &Workbook,
    source: &Source,
    xml: &str,
    rebuilt: &str,
) -> Option<Option<String>> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let new_doc = Document::parse(rebuilt).ok()?;
    let new_root = new_doc.root_element();
    let mut dxfs = List::new(root, "dxfs", "dxf");
    let new_dxfs = List::new(new_root, "dxfs", "dxf");
    let missing = new_dxfs.items.iter().skip(dxfs.items.len());
    dxfs.new = missing.map(|n| raw(*n).to_owned()).collect();
    // Looks for tables, which use the formats above.
    let mut looks = List::new(root, "tableStyles", "tableStyle");
    let known: HashSet<&str> = looks
        .items
        .iter()
        .filter_map(|n| n.attribute("name"))
        .collect();
    let new_looks = List::new(new_root, "tableStyles", "tableStyle").items;
    let missing = new_looks.iter().filter(|n| {
        let name = n.attribute("name");
        name.is_some_and(|name| !known.contains(name))
    });
    looks.new = missing.map(|n| raw(*n).to_owned()).collect();
    if !wb.names_changed
        && wb.styles.len() <= source.formats
        && dxfs.new.is_empty()
        && looks.new.is_empty()
    {
        return Some(None);
    }

    let mut numbers = List::new(root, "numFmts", "numFmt");
    let mut fonts = List::new(root, "fonts", "font");
    let mut fills = List::new(root, "fills", "fill");
    let mut borders = List::new(root, "borders", "border");
    let mut formats = List::new(root, "cellXfs", "xf");
    let [new_numbers, new_fonts, new_fills, new_borders, new_formats] = [
        ("numFmts", "numFmt"),
        ("fonts", "font"),
        ("fills", "fill"),
        ("borders", "border"),
        ("cellXfs", "xf"),
    ]
    .map(|(list, item)| List::new(new_root, list, item).items);
    // Ids of number formats by their code.
    let mut codes: HashMap<String, u32> = HashMap::new();
    let mut last = 163;
    for node in &numbers.items {
        if let Some(id) = node.attribute("numFmtId").and_then(|id| id.parse().ok()) {
            last = last.max(id);
            if let Some(code) = node.attribute("formatCode") {
                codes.entry(code.to_owned()).or_insert(id);
            }
        }
    }
    let new_codes: HashMap<&str, &str> = new_numbers
        .iter()
        .filter_map(|n| Some((n.attribute("numFmtId")?, n.attribute("formatCode")?)))
        .collect();
    let mut edits = Edits::new(xml);
    let definitions = List::new(new_root, "cellStyleXfs", "xf");
    let original_names: HashMap<_, _> = List::new(root, "cellStyles", "cellStyle")
        .items
        .into_iter()
        .filter_map(|n| Some((n.attribute("name")?, n.attribute("xfId")?)))
        .collect();
    let mut parents = String::new();

    // Excel has its own use for the first two fills.
    for fill in new_fills.iter().take(2).skip(fills.items.len()) {
        fills.add(raw(*fill).to_owned());
    }
    // A file without formats gets the one that its cells have as well.
    let first = match formats.items.len() {
        0 => 0,
        _ => source.formats,
    };
    let cells = wb.styles.iter().enumerate().map(|(i, s)| (i, s, false));
    let templates = wb
        .named_styles
        .iter()
        .enumerate()
        .filter(|_| wb.names_changed)
        .map(|(i, n)| (i, &n.style, true));
    for (index, style, template) in cells.chain(templates) {
        let new = if template {
            *definitions.items.get(index)?
        } else {
            *new_formats.get(index)?
        };
        if !template && index < first {
            if !wb.names_changed {
                continue;
            }
            if style.origin.index(source).is_some() {
                let old = *formats.items.get(index)?;
                let id = new.attribute("xfId");
                if old.attribute("xfId") != id {
                    edits.attribute(old, "xfId", id);
                }
                continue;
            }
        }
        let base = style
            .origin
            .index(source)
            .and_then(|i| Some((*formats.items.get(i)?, wb.styles.get(i)?)));
        let font = match part(base, &fonts, "fontId") {
            Some((id, _, old)) if old.font == style.font => id,
            old => {
                let old = old.map(|(_, node, old)| (node, old));
                let new = *new_fonts.get(List::number(new, "fontId"))?;
                fonts.add(font(old, style, new, root))
            }
        };
        let fill = match part(base, &fills, "fillId") {
            Some((id, _, old)) if old.fill == style.fill => id,
            _ => fills.add(raw(*new_fills.get(List::number(new, "fillId"))?).to_owned()),
        };
        let border = match part(base, &borders, "borderId") {
            Some((id, _, old)) if old.borders == style.borders => id,
            old => {
                let old = old.map(|(_, node, old)| (node, old));
                let new = *new_borders.get(List::number(new, "borderId"))?;
                borders.add(border(old, style, new, root))
            }
        };
        let same_number = |old: &CellStyle| {
            old.num_fmt_id == style.num_fmt_id && old.num_fmt_code == style.num_fmt_code
        };
        let number = match base {
            Some((format, old)) if same_number(old) => {
                format.attribute("numFmtId").unwrap_or("0").to_owned()
            }
            _ => {
                let id = new.attribute("numFmtId")?;
                match new_codes.get(id) {
                    None => id.to_owned(),
                    Some(code) => {
                        if !codes.contains_key(*code) {
                            last = last.checked_add(1)?;
                            codes.insert((*code).to_owned(), last);
                            numbers.new.push(format!(
                                r#"<numFmt numFmtId="{last}" formatCode="{}"/>"#,
                                escape(code)
                            ));
                        }
                        codes[*code].to_string()
                    }
                }
            }
        };

        // The format itself. Whatever is not known here stays as in the one it is based on.
        let ids = [
            ("numFmtId", "applyNumberFormat", number),
            ("fontId", "applyFont", font.to_string()),
            ("fillId", "applyFill", fill.to_string()),
            ("borderId", "applyBorder", border.to_string()),
        ];
        let name = base.map_or("xf", |(node, _)| tag_name(&raw(node)[1..]));
        let mut format = format!("<{name}");
        for (id, apply, value) in &ids {
            format += &format!(" {id}=\"{value}\" {apply}=\"1\"");
        }
        let new_alignment = child(new, "alignment")?;
        let mut content = adopt(raw(new_alignment), root);
        if let Some((node, old)) = base {
            let changed_protection =
                (old.unlocked, old.hidden_formula) != (style.unlocked, style.hidden_formula);
            for attribute in node.attributes().filter(|a| a.namespace().is_none()) {
                if changed_protection && attribute.name() == "applyProtection" {
                    continue;
                }
                let name = attribute.name();
                let written = ids
                    .iter()
                    .any(|(id, apply, _)| [*id, *apply].contains(&name));
                if !written && !matches!(name, "applyAlignment" | "quotePrefix" | "xfId") {
                    format += &format!(" {name}=\"{}\"", escape(attribute.value()));
                }
            }
            if let Some(node) = child(node, "alignment") {
                content = alignment(node, &old.alignment, &style.alignment, new_alignment);
            }
            if changed_protection {
                format += " applyProtection=\"1\"";
                let protection = child(new, "protection")
                    .map(raw)
                    .unwrap_or(r#"<protection locked="1" hidden="0"/>"#);
                content += &adopt(protection, root);
            }
            for other in elements(node).filter(|n| n.tag_name().name() != "alignment") {
                if changed_protection && other.has_tag_name("protection") {
                    continue;
                }
                if other.has_tag_name("extLst") && old.checkbox != style.checkbox {
                    let mut edits = Edits::new(xml);
                    for ext in elements(other).filter(|ext| {
                        ext.descendants()
                            .any(|n| n.has_tag_name((crate::controls::NS, "xfComplement")))
                    }) {
                        edits.remove(ext);
                    }
                    if style.checkbox {
                        let end = other.range().start + raw(other).rfind("</")?;
                        let ext = crate::controls::EXT
                            .strip_prefix("<extLst>")?
                            .strip_suffix("</extLst>")?;
                        edits.replace(end..end, adopt(ext, root));
                    }
                    content += &edits.finish_part(other.range());
                    continue;
                }
                content += raw(other);
            }
        } else if let Some(protection) = child(new, "protection") {
            format += " applyProtection=\"1\"";
            content += &adopt(raw(protection), root);
        }
        if style.checkbox && !base.is_some_and(|(node, _)| child(node, "extLst").is_some()) {
            content += &adopt(crate::controls::EXT, root);
        }
        if style.quote_prefix {
            format += " quotePrefix=\"1\"";
        }
        // Untouched workbooks can have gaps or a different order in cellStyleXfs.
        let parent = if wb.names_changed || template {
            new.attribute("xfId")
        } else {
            style
                .named
                .as_deref()
                .and_then(|name| original_names.get(name).copied())
                .or_else(|| base.and_then(|(node, _)| node.attribute("xfId")))
                .or_else(|| child(root, "cellStyleXfs").map(|_| "0"))
        };
        if let Some(id) = parent {
            format += &format!(r#" xfId="{}""#, escape(id));
        }
        let xf = format!("{format} applyAlignment=\"1\">{content}</{name}>");
        if template {
            parents += &xf;
        } else if index < first {
            edits.replace(formats.items[index].range(), adopt(&xf, root));
        } else {
            formats.new.push(xf);
        }
    }

    for (name, list) in [
        ("numFmts", &numbers),
        ("fonts", &fonts),
        ("fills", &fills),
        ("borders", &borders),
        ("cellStyleXfs", &definitions),
        ("cellXfs", &formats),
        ("cellStyles", &definitions),
        ("dxfs", &dxfs),
        ("tableStyles", &looks),
    ] {
        if matches!(name, "cellStyleXfs" | "cellStyles") {
            if wb.names_changed {
                let body = if name == "cellStyleXfs" {
                    format!(
                        r#"<cellStyleXfs count="{}">{parents}</cellStyleXfs>"#,
                        wb.named_styles.len()
                    )
                } else {
                    child(new_root, name)
                        .map(raw)
                        .unwrap_or_default()
                        .to_owned()
                };
                let at = place(root, &ORDER, name);
                let range = child(root, name).map_or(at..at, |n| n.range());
                edits.replace(range, adopt(&body, root));
            }
        } else {
            list.finish(name, root, &mut edits);
        }
    }
    Some(Some(edits.finish()))
}
