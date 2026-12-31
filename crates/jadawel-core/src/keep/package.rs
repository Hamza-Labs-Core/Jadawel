// SPDX-License-Identifier: MPL-2.0
//! The opened package and the one that is saved.
pub(crate) mod connections;
mod extras;
mod notes;
mod pivots;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{Cursor, Read};
use std::ops::Range;

use roxmltree::Document;
use zip::{ZipArchive, ZipWriter};

use super::plan::Plan;
use super::sheet::Ids;
use super::strings::Strings;
use super::xml::{child, elements, escape, raw, Edits};
use super::{metadata, styles, workbook, MAIN, R};
use crate::security::{percent_decoded, resolve_ooxml_target, sanitize_zip_path, SecurityLimits};

pub(super) const TYPES: &str = "[Content_Types].xml";
const BOOK: &str = "xl/workbook.xml";
const STYLES: &str = "xl/styles.xml";
const STRINGS: &str = "xl/sharedStrings.xml";
const METADATA: &str = "xl/metadata.xml";
const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006";
const SHEET_TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml";

/// A relationship of a part.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Link {
    pub id: String,
    pub kind: String,
    /// The target as it is written.
    pub target: String,
    pub external: bool,
    /// The part it leads to.
    pub part: Option<String>,
}

impl Link {
    fn new(id: String, kind: &str, part: &str) -> Self {
        Self {
            id,
            kind: format!("{R}/{kind}"),
            target: format!("/{part}"),
            external: false,
            part: Some(part.to_owned()),
        }
    }

    pub fn is(&self, kind: &str) -> bool {
        let own = self.kind.rsplit('/').next();
        own.is_some_and(|own| own.eq_ignore_ascii_case(kind))
    }

    fn lower(&self) -> Option<String> {
        self.part.as_ref().map(|part| part.to_ascii_lowercase())
    }
}

/// An id that is not in the list, which gets it. The list is in lower case.
pub(super) fn new_id(used: &mut HashSet<String>) -> String {
    let mut number = used.len() + 1;
    while !used.insert(format!("rid{number}")) {
        number += 1;
    }
    format!("rId{number}")
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

fn links_path(path: &str) -> String {
    let (directory, file) = path.rsplit_once('/').unwrap_or(("", path));
    let slash = if directory.is_empty() { "" } else { "/" };
    format!("{directory}{slash}_rels/{file}.rels")
}

/// Links in the XML of a relationships part that belongs to a part in `base`.
fn read_links(xml: &str, base: &str) -> Vec<Link> {
    let Ok(doc) = Document::parse(xml) else {
        return Vec::new();
    };
    let list = elements(doc.root_element());
    list.filter_map(|node| {
        let target = node.attribute("Target")?;
        let external = node
            .attribute("TargetMode")
            .is_some_and(|mode| mode.eq_ignore_ascii_case("external"));
        // A place inside the part is not part of its name.
        let name = target.split('#').next().unwrap_or(target);
        let part = resolve_ooxml_target(base, name)
            .ok()
            .filter(|part| !external && !part.is_empty() && !name.is_empty());
        Some(Link {
            id: node.attribute("Id")?.to_owned(),
            kind: node.attribute("Type").unwrap_or_default().to_owned(),
            target: target.to_owned(),
            external,
            part,
        })
    })
    .collect()
}

fn write_links(links: &[Link]) -> String {
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="{PACKAGE}/relationships">"#
    );
    for link in links {
        xml += &format!(
            r#"<Relationship Id="{}" Type="{}" Target="{}"{}/>"#,
            escape(&link.id),
            escape(&link.kind),
            escape(&link.target),
            if link.external {
                r#" TargetMode="External""#
            } else {
                ""
            }
        );
    }
    xml + "</Relationships>"
}

pub(super) struct Archive<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    /// Names and places of the parts by their lower-case names.
    parts: HashMap<String, (String, usize)>,
    order: Vec<String>,
    links: HashMap<String, Vec<Link>>,
    /// The parts that were unpacked, and their size.
    unpacked: (HashSet<usize>, u64),
    /// The most to unpack. The sizes that a file declares may be false.
    pub limit: u64,
    /// The most for one part.
    part_limit: u64,
    /// The limit is reached, so some parts look as if they were not there.
    pub exhausted: bool,
}

/// The unpacked sizes of all parts, as the file declares them.
pub(super) fn sizes(bytes: &[u8]) -> Option<Vec<u64>> {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).ok()?;
    (0..zip.len())
        .map(|index| Some(zip.by_index_raw(index).ok()?.size()))
        .collect()
}

impl<'a> Archive<'a> {
    pub fn open(bytes: &'a [u8], limits: &SecurityLimits) -> Option<Self> {
        let mut zip = ZipArchive::new(Cursor::new(bytes)).ok()?;
        let mut parts = HashMap::new();
        let mut order = Vec::new();
        for index in 0..zip.len() {
            let entry = zip.by_index_raw(index).ok()?;
            let name = sanitize_zip_path(&entry.name().ok()?).ok()?;
            let lower = name.to_ascii_lowercase();
            if entry.is_dir() || name.is_empty() || parts.contains_key(&lower) {
                continue;
            }
            parts.insert(lower, (name.clone(), index));
            order.push(name);
        }
        Some(Self {
            zip,
            parts,
            order,
            links: HashMap::new(),
            unpacked: (HashSet::new(), 0),
            limit: limits
                .max_total_uncompressed_bytes
                .saturating_add(limits.max_drawing_bytes),
            part_limit: limits.max_entry_uncompressed_bytes,
            exhausted: false,
        })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(String::as_str)
    }

    pub fn has(&self, path: &str) -> bool {
        self.parts.contains_key(&path.to_ascii_lowercase())
    }

    /// The name of a part as the package has it.
    fn name(&self, path: &str) -> Option<&str> {
        let (name, _) = self.parts.get(&path.to_ascii_lowercase())?;
        Some(name)
    }

    pub fn bytes(&mut self, path: &str) -> Option<Vec<u8>> {
        let &(_, index) = self.parts.get(&path.to_ascii_lowercase())?;
        let limit = self.part_limit;
        let mut bytes = Vec::new();
        let entry = self.zip.by_index(index).ok()?;
        entry.take(limit + 1).read_to_end(&mut bytes).ok()?;
        if self.unpacked.0.insert(index) {
            self.unpacked.1 += bytes.len() as u64;
        }
        self.exhausted |= self.unpacked.1 > self.limit;
        (bytes.len() as u64 <= limit && !self.exhausted).then_some(bytes)
    }

    pub fn text(&mut self, path: &str) -> Option<String> {
        let mut text = String::from_utf8(self.bytes(path)?).ok()?;
        if text.starts_with('\u{feff}') {
            text.drain(..'\u{feff}'.len_utf8());
        }
        Some(text)
    }

    /// The links of a part. The package itself has the empty name.
    pub fn links(&mut self, path: &str) -> Vec<Link> {
        let lower = path.to_ascii_lowercase();
        if let Some(links) = self.links.get(&lower) {
            return links.clone();
        }
        let mut links = match self.text(&links_path(path)) {
            Some(xml) => read_links(&xml, directory(path)),
            None => Vec::new(),
        };
        for part in links.iter_mut().filter_map(|link| link.part.as_mut()) {
            if !self.has(part) {
                let decoded = percent_decoded(part).filter(|name| self.has(name));
                *part = decoded.unwrap_or_else(|| std::mem::take(part));
            }
        }
        self.links.insert(lower, links.clone());
        links
    }
}

/// Whether a save can start from the package: it is not a strict one, and the reader took
/// its parts from where the links lead.
pub(super) fn usable(archive: &mut Archive<'_>) -> bool {
    let Some(book) = archive.text(BOOK) else {
        return false;
    };
    let is_book = Document::parse(&book).is_ok_and(|doc| {
        let root = doc.root_element();
        root.tag_name().namespace() == Some(MAIN) && child(root, "sheets").is_some()
    });
    let types = archive.text(TYPES);
    let has_types = types.is_some_and(|xml| Document::parse(&xml).is_ok());
    let leads_to = |links: Vec<Link>, kind: &str, part: &str| {
        let mut links = links.into_iter().filter(|link| link.is(kind));
        links.all(|link| link.lower().as_deref() == Some(part))
    };
    let has_book = archive
        .links("")
        .iter()
        .any(|link| link.is("officeDocument"))
        && leads_to(archive.links(""), "officeDocument", BOOK);
    let links = archive.links(BOOK);
    is_book
        && has_types
        && has_book
        && !links.is_empty()
        && leads_to(links.clone(), "styles", STYLES)
        && leads_to(links, "sharedStrings", "xl/sharedstrings.xml")
}

/// What becomes of a part.
enum Body {
    /// It is copied without unpacking it.
    Source,
    New(Vec<u8>),
    /// A sheet that was compressed while it was made, see [`crate::write::packed_part`].
    Packed(Vec<u8>),
}

/// The package that is being put together.
struct Package<'p, 'a> {
    plan: &'p mut Plan<'a>,
    rebuilt: Archive<'p>,
    /// Parts by their lower-case names, with the names to write.
    parts: BTreeMap<String, (String, Body)>,
    /// Content types of parts that the file does not have.
    types: HashMap<String, String>,
    /// Parts whose links are still to be followed.
    queue: VecDeque<String>,
}

impl Package<'_, '_> {
    fn add(&mut self, path: &str, body: Body) {
        let name = self.plan.archive.name(path).unwrap_or(path).to_owned();
        self.parts.insert(path.to_ascii_lowercase(), (name, body));
    }

    /// Add a part, or leave it as it is in the file if it has the same content.
    fn put(&mut self, path: &str, bytes: Vec<u8>) {
        let same = self
            .plan
            .archive
            .bytes(path)
            .is_some_and(|old| old == bytes);
        self.add(path, if same { Body::Source } else { Body::New(bytes) });
    }

    /// Write the links of a part, which are those of the file if they are the same.
    fn put_links(&mut self, path: &str, links: &[Link]) {
        let known = links_path(path);
        let mut is_same = self.plan.archive.has(&known) && self.plan.archive.links(path) == links;
        if is_same && links.is_empty() {
            // Damaged links look like none at all.
            let xml = self.plan.archive.text(&known);
            is_same = xml.is_some_and(|xml| Document::parse(&xml).is_ok());
        }
        if is_same {
            self.add(&known, Body::Source);
        } else if !links.is_empty() {
            self.add(&known, Body::New(write_links(links).into_bytes()));
        }
        self.follow(links);
    }

    fn follow(&mut self, links: &[Link]) {
        self.queue
            .extend(links.iter().filter_map(|link| link.part.clone()));
    }

    /// Copy a part of the file with its links.
    fn copy(&mut self, path: &str) {
        let edited = self.plan.edited.get(&path.to_ascii_lowercase());
        let body = edited.map_or(Body::Source, |xml| Body::New(xml.clone().into_bytes()));
        self.add(path, body);
        let links = links_path(path);
        if self.plan.archive.has(&links) {
            self.add(&links, Body::Source);
            let links = self.plan.archive.links(path);
            self.follow(&links);
        }
    }

    /// Take everything that the links lead to. `own` has parts of the file that are taken
    /// even if the rebuilt file has others with their names.
    fn collect(&mut self, own: &HashSet<String>) -> Option<()> {
        while let Some(path) = self.queue.pop_front() {
            let lower = path.to_ascii_lowercase();
            if self.parts.contains_key(&lower) {
                continue;
            }
            if self.rebuilt.has(&path) && !own.contains(&lower) {
                let bytes = self.rebuilt.bytes(&path)?;
                self.put(&path, bytes);
                let links = links_path(&path);
                if let Some(bytes) = self.rebuilt.bytes(&links) {
                    self.put(&links, bytes);
                    let links = self.rebuilt.links(&path);
                    self.follow(&links);
                }
            } else if self.plan.archive.has(&path) && !self.plan.dropped.contains(&lower) {
                self.copy(&path);
            }
        }
        Some(())
    }
}

/// Every part that can be reached from `start`.
pub(super) fn reachable(archive: &mut Archive<'_>, start: Vec<String>) -> HashSet<String> {
    let mut found = HashSet::new();
    let mut queue = start;
    while let Some(path) = queue.pop() {
        let lower = path.to_ascii_lowercase();
        if (path.is_empty() || archive.has(&path)) && found.insert(lower) {
            queue.extend(
                archive
                    .links(&path)
                    .into_iter()
                    .filter_map(|link| link.part),
            );
        }
    }
    found
}

/// Whether a drawing and all that it needs is there and can be read.
pub(super) fn is_whole(archive: &mut Archive<'_>, drawing: &str) -> bool {
    let parts = reachable(archive, vec![drawing.to_owned()]);
    !parts.is_empty()
        && parts.iter().all(|path| {
            let foreign = path == BOOK || path == "[content_types].xml";
            if foreign || path.starts_with("xl/worksheets/") || path.ends_with(".rels") {
                return false;
            }
            let is_xml = |xml: Option<String>| xml.is_some_and(|x| Document::parse(&x).is_ok());
            let list = links_path(path);
            if archive.has(&list) && !is_xml(archive.text(&list)) {
                return false;
            }
            let readable = match path.ends_with(".xml") {
                true => is_xml(archive.text(path)),
                false => archive.bytes(path).is_some(),
            };
            let links = archive.links(path);
            let there = |link: Link| {
                let part = link.part.as_ref();
                link.external
                    || link.target.starts_with('#')
                    || part.is_some_and(|part| archive.has(part))
            };
            readable && links.into_iter().all(there)
        })
}

/// Types of content by the names of parts and by extensions.
fn read_types(xml: &str) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut parts = HashMap::new();
    let mut extensions = HashMap::new();
    if let Ok(doc) = Document::parse(xml) {
        for node in elements(doc.root_element()) {
            let content = node.attribute("ContentType").unwrap_or_default().to_owned();
            if let Some(part) = node.attribute("PartName") {
                let part = part.trim_start_matches('/').to_ascii_lowercase();
                parts.insert(part, content);
            } else if let Some(extension) = node.attribute("Extension") {
                extensions.insert(extension.to_ascii_lowercase(), content);
            }
        }
    }
    (parts, extensions)
}

fn extension(path: &str) -> &str {
    path.rsplit_once('.').map_or("", |(_, extension)| extension)
}

/// Put the changes into the opened package. `None` if that does not work.
pub(super) fn write(mut plan: Plan<'_>, rebuilt: &[u8]) -> Option<Vec<u8>> {
    let mut rebuilt = Archive::open(rebuilt, &plan.wb.limits)?;
    let wb = plan.wb;
    pivots::update(&mut plan)?;
    let old_book = plan.archive.links(BOOK);

    // Formats and strings first, because the cells need them.
    let new_styles = rebuilt.text(STYLES)?;
    let theme = crate::styles::THEME;
    let update_theme = wb.theme_changed || (wb.names_changed && !plan.archive.has(theme));
    let styles = match plan.archive.has(STYLES) {
        true => styles::extend(wb, plan.source, &plan.archive.text(STYLES)?, &new_styles)?,
        false => {
            let needed = wb.names_changed
                || wb.styles.len() > plan.source.formats
                || new_styles.contains("<dxf>");
            needed.then_some(new_styles)
        }
    };
    let old_strings = match plan.archive.has(STRINGS) {
        true => Some(plan.archive.text(STRINGS)?),
        false => None,
    };
    let new_strings = rebuilt.text(STRINGS)?;
    let mut strings = Strings::new(&plan, old_strings.as_deref(), &new_strings)?;
    let old_link = old_book.iter().find(|link| link.is("sheetMetadata"));
    let metadata_path = old_link
        .and_then(|link| link.part.clone())
        .unwrap_or_else(|| METADATA.to_owned());
    let mut cells = wb.sheets.iter().flat_map(|sheet| sheet.cells.busy());
    let new_metadata = match cells.any(|(_, cell)| cell.spill.is_some()) {
        true => {
            let old = plan.archive.text(&metadata_path);
            let found = old.and_then(|xml| metadata::extend(&xml));
            let (xml, mark) = found.unwrap_or((rebuilt.text(METADATA), 1));
            strings.spills = mark;
            xml
        }
        false => None,
    };

    // The sheets, with the links that the model has for them.
    let mut names: HashSet<String> = plan
        .source
        .part_names()
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let mut book_ids: HashSet<String> = old_book
        .iter()
        .map(|link| link.id.to_ascii_lowercase())
        .collect();
    let mut sheets = Vec::new();
    let mut own_parts = HashSet::new();
    let mut renamed_drawings = Vec::new();
    let mut notes = Vec::new();
    for (index, sheet) in wb.sheets.iter().enumerate() {
        let own = &plan.sheets[index];
        let new_path = format!("xl/worksheets/sheet{}.xml", index + 1);
        let old_path = own.kept.map(|kept| kept.path.clone());
        let old_links = match &old_path {
            Some(path) => plan.archive.links(path),
            None => Vec::new(),
        };
        let path = match old_path.as_ref().filter(|_| !own.copy) {
            Some(path) => path.clone(),
            None => {
                let mut number = wb.sheets.len().max(index + 1);
                loop {
                    let path = format!("xl/worksheets/sheet{number}.xml");
                    if names.insert(path.clone()) {
                        break path;
                    }
                    number += 1;
                }
            }
        };

        let moved = old_path
            .as_ref()
            .is_some_and(|old| directory(old) != directory(&path));
        let mut links: Vec<Link> = own.links.clone();
        for link in &mut links {
            if let Some(xml) = own.notes.get(&link.id) {
                let (stem, ext, mime) = if link.is("comments") {
                    ("xl/comments", "xml", format!("{SHEET_TYPE}.comments+xml"))
                } else {
                    (
                        "xl/drawings/vmlDrawing",
                        "vml",
                        "application/vnd.openxmlformats-officedocument.vmlDrawing".into(),
                    )
                };
                let path = (1..)
                    .map(|n| format!("{stem}{n}.{ext}"))
                    .find(|p| names.insert(p.to_ascii_lowercase()))?;
                link.part = Some(path.clone());
                notes.push((path, xml.clone(), mime));
            }
            if let Some(part) = link.part.as_ref().filter(|_| moved || own.copy) {
                link.target = format!("/{part}");
            }
        }
        let mut used: HashSet<String> = links.iter().map(|l| l.id.to_ascii_lowercase()).collect();
        let same_pictures = own
            .kept
            .and_then(|k| k.model.as_deref())
            .is_some_and(|old| old.page_parts.pictures == sheet.page_parts.pictures);
        if !same_pictures && !sheet.page_parts.pictures.is_empty() {
            if let Some(kept) = own.kept {
                let doc = Document::parse(&kept.shell).ok()?;
                let id = child(doc.root_element(), "legacyDrawingHF")
                    .and_then(|n| n.attribute((R, "id")));
                links.retain(|l| Some(l.id.as_str()) != id);
            }
        }
        let note_id = if sheet.comments.is_empty() {
            None
        } else {
            let drawing = own.kept.and_then(|k| {
                let doc = Document::parse(&k.shell).ok()?;
                child(doc.root_element(), "legacyDrawing")?
                    .attribute((R, "id"))
                    .map(str::to_owned)
            });
            notes::update(
                sheet,
                &mut plan.archive,
                &mut plan.edited,
                &mut links,
                &mut used,
                &mut names,
                &mut notes,
                drawing.as_deref(),
            )?
        };
        let mut ids = Ids {
            notes: note_id,
            page_images: None,
            drawing: None,
            tables: Vec::new(),
        };
        let mut own_drawing = false;
        for mut link in rebuilt.links(&new_path) {
            if link.is("vmlDrawing") && link.id == "pageImages" && same_pictures {
                continue;
            }
            let old_drawing = old_links.iter().find(|l| l.is("drawing"));
            if link.is("drawing") {
                if own.same_drawing {
                    continue;
                }
                own_drawing = true;
                // The drawing of the sheet keeps its name.
                let old = old_drawing.filter(|_| !own.copy);
                let old = old.filter(|l| {
                    let part = l.lower().unwrap_or_default();
                    directory(&part) == "xl/drawings" && plan.archive.has(&part)
                });
                if let (Some(old), Some(part)) = (old, link.part.clone()) {
                    renamed_drawings.push((part, old.part.clone()?));
                    link.part = old.part.clone();
                    link.target = old.target.clone();
                    link.kind = old.kind.clone();
                    if !used.contains(&old.id.to_ascii_lowercase()) {
                        link.id = old.id.clone();
                    }
                }
            }
            if directory(&path) != "xl/worksheets" && !link.target.starts_with('/') {
                let old = old_links.iter().find(|l| l.part == link.part);
                link.target = match (old, &link.part) {
                    (Some(old), _) => old.target.clone(),
                    (None, Some(part)) => format!("/{part}"),
                    (None, None) => link.target,
                };
            }
            if !used.insert(link.id.to_ascii_lowercase()) {
                link.id = new_id(&mut used);
            }
            if link.is("pivotTable") {
                links.push(link);
                continue;
            }
            if link.is("vmlDrawing") {
                ids.page_images = Some(link.id.clone());
                links.push(link);
                continue;
            }
            match link.is("drawing") {
                true => ids.drawing = Some(link.id.clone()),
                false => ids.tables.push(link.id.clone()),
            }
            links.push(link);
        }
        if own.same_drawing {
            for link in old_links.iter().filter(|l| l.is("drawing")) {
                let mut link = link.clone();
                own_parts.extend(reachable(
                    &mut plan.archive,
                    link.part.iter().cloned().collect(),
                ));
                if !used.insert(link.id.to_ascii_lowercase()) {
                    link.id = new_id(&mut used);
                }
                ids.drawing = Some(link.id.clone());
                links.push(link);
            }
        }
        // The same links in the order of the file.
        let places: HashMap<&str, usize> = old_links
            .iter()
            .enumerate()
            .rev()
            .map(|(place, link)| (&*link.id, place))
            .collect();
        links.sort_by_key(|link| places.get(&*link.id).copied().unwrap_or(usize::MAX));

        let old_ids: Vec<&String> = old_links
            .iter()
            .filter(|l| l.is("table") || l.is("drawing"))
            .map(|l| &l.id)
            .collect();
        let mut now: Vec<&String> = ids.tables.iter().chain(&ids.drawing).collect();
        now.sort_by_key(|id| old_ids.iter().position(|old| old == id));
        // A link that leads nowhere may be there without a table or drawing.
        let same_ids = now.iter().all(|id| old_ids.contains(id))
            && old_ids.iter().all(|id| {
                now.contains(id)
                    || !old_links.iter().any(|l| {
                        &&l.id == id && l.part.as_ref().is_some_and(|p| plan.archive.has(p))
                    })
            });
        let body = match own.kept {
            Some(_) if ids.notes.is_none() && own.same && (same_ids || own.is_foreign()) => {
                Body::Source
            }
            kept => {
                // The cells of a sheet may take most of the memory, so they are there once.
                let kept = kept.filter(|_| own.same_cells);
                let new = super::sheet::Rebuilt::new(rebuilt.text(&new_path)?, kept.is_none())?;
                let old = match kept {
                    Some(kept) => Some((plan.archive.text(&kept.path)?, &kept.cells)),
                    None => None,
                };
                let cells = match &old {
                    Some((xml, cells)) => Some(xml.get(Range::clone(cells))?),
                    None => None,
                };
                Body::Packed(super::sheet::write(
                    wb,
                    sheet,
                    own,
                    cells,
                    &new,
                    &ids,
                    &mut strings,
                )?)
            }
        };
        let old_link = old_path.filter(|_| !own.copy).and_then(|old| {
            old_book
                .iter()
                .find(|l| l.lower() == Some(old.to_ascii_lowercase()))
        });
        let link = match old_link {
            Some(link) => link.clone(),
            None => Link {
                target: path.trim_start_matches("xl/").to_owned(),
                ..Link::new(new_id(&mut book_ids), "worksheet", &path)
            },
        };
        sheets.push(NewSheet {
            path,
            body,
            links,
            link,
            own_drawing,
        });
    }
    let here = plan.sheets.iter().filter(|s| s.kept.is_some() && !s.copy);
    let edited =
        here.count() < plan.source.names.len() || plan.sheets.iter().any(|sheet| !sheet.same_cells);
    let strings = strings.finish(old_strings.as_deref(), edited)?;

    // The workbook, and the links from there.
    let changed = strings.is_some()
        || styles.is_some()
        || new_metadata.is_some()
        || sheets.iter().any(|s| !matches!(s.body, Body::Source));
    let sheet_kinds = ["worksheet", "chartsheet", "dialogsheet", "macrosheet"];
    let mut book_links: Vec<Link> = Vec::new();
    let mut gone = HashSet::new();
    for link in &old_book {
        let part = link.lower().unwrap_or_default();
        let is_sheet = sheet_kinds
            .iter()
            .any(|kind| link.kind.to_ascii_lowercase().ends_with(kind))
            && !link.external;
        let stays = if is_sheet {
            sheets.iter().any(|sheet| sheet.link.id == link.id)
        } else {
            !plan.dropped.contains(&part)
        };
        if stays {
            book_links.push(link.clone());
        } else {
            gone.insert(link.id.clone());
        }
    }
    let old_xml = plan.archive.text(BOOK)?;
    let new_xml = rebuilt.text(BOOK)?;
    let sheet_ids: Vec<&str> = sheets.iter().map(|sheet| &*sheet.link.id).collect();
    let mut book = workbook::write(&plan, &old_xml, &new_xml, &sheet_ids, &gone, changed)?;
    let mut added = String::new();
    for mut link in rebuilt
        .links(BOOK)
        .into_iter()
        .filter(|link| link.is("pivotCacheDefinition"))
    {
        let cache_id = link.id.strip_prefix("cache")?.parse::<usize>().ok()?;
        if !book_ids.insert(link.id.to_ascii_lowercase()) {
            link.id = new_id(&mut book_ids);
        }
        added.push_str(&format!(
            r#"<pivotCache xmlns="{MAIN}" xmlns:r="{R}" cacheId="{cache_id}" r:id="{}"/>"#,
            escape(&link.id)
        ));
        book_links.push(link);
    }
    if !added.is_empty() {
        let xml = book.as_deref().unwrap_or(&old_xml);
        let doc = Document::parse(xml).ok()?;
        let root = doc.root_element();
        let mut edits = Edits::new(xml);
        if let Some(caches) = child(root, "pivotCaches") {
            edits.append(caches, &added);
        } else {
            let at = super::xml::place(root, &workbook::ORDER, "pivotCaches");
            edits.replace(
                at..at,
                format!(r#"<pivotCaches xmlns="{MAIN}">{added}</pivotCaches>"#),
            );
        }
        book = Some(edits.finish());
    }
    if book.is_some() || changed {
        // Excel makes the order of calculation anew.
        book_links.retain(|link| !link.is("calcChain"));
    }
    for sheet in &sheets {
        if !book_links.iter().any(|link| link.id == sheet.link.id) {
            book_links.push(sheet.link.clone());
        }
    }
    for (path, kind, there) in [
        (theme, "theme", update_theme),
        (STYLES, "styles", styles.is_some()),
        (STRINGS, "sharedStrings", strings.is_some()),
        (&*metadata_path, "sheetMetadata", new_metadata.is_some()),
    ] {
        if there && !book_links.iter().any(|link| link.is(kind)) {
            book_links.push(Link {
                target: path.trim_start_matches("xl/").to_owned(),
                ..Link::new(new_id(&mut book_ids), kind, path)
            });
        }
    }

    use crate::controls::{BAG, MIME, PATH, REL};
    let add_boxes =
        wb.styles.iter().any(|s| s.checkbox) && !book_links.iter().any(|l| l.kind == REL);
    if add_boxes {
        book_links.push(Link {
            kind: REL.into(),
            ..Link::new(new_id(&mut book_ids), "FeaturePropertyBag", PATH)
        });
    }
    // All parts that belong to the new file.
    let mut package = Package {
        plan: &mut plan,
        rebuilt,
        parts: BTreeMap::new(),
        types: HashMap::new(),
        queue: VecDeque::new(),
    };
    package.add(
        BOOK,
        book.map_or(Body::Source, |xml| Body::New(xml.into_bytes())),
    );
    if add_boxes {
        package.add(PATH, Body::New(BAG.as_bytes().to_vec()));
        package.types.insert(PATH.to_ascii_lowercase(), MIME.into());
    }
    if update_theme {
        let bytes = package.rebuilt.bytes(theme)?;
        package.put(theme, bytes);
        package
            .types
            .insert(theme.to_owned(), crate::styles::MIME.to_owned());
        package.follow_known(theme);
    }
    for (path, xml) in [(STYLES, styles), (STRINGS, strings)] {
        if let Some(xml) = xml {
            package.add(path, Body::New(xml.into_bytes()));
            package.follow_known(path);
        } else if package.plan.archive.has(path) {
            package.copy(path);
        }
    }
    if let Some(xml) = new_metadata {
        package.add(&metadata_path, Body::New(xml.into_bytes()));
        package.types.insert(
            metadata_path.to_ascii_lowercase(),
            format!("{SHEET_TYPE}.sheetMetadata+xml"),
        );
    } else if package.plan.archive.has(&metadata_path) {
        // The rebuilt file may have one too, which knows less.
        package.copy(&metadata_path);
    }
    for (path, xml, mime) in notes {
        package.add(&path, Body::New(xml.into_bytes()));
        package.types.insert(path.to_ascii_lowercase(), mime);
    }
    for sheet in &mut sheets {
        let body = std::mem::replace(&mut sheet.body, Body::Source);
        package.add(&sheet.path, body);
        let path = sheet.path.to_ascii_lowercase();
        if !package.plan.archive.has(&path) {
            package
                .types
                .insert(path, format!("{SHEET_TYPE}.worksheet+xml"));
        }
        package.put_links(&sheet.path, &sheet.links);
    }
    // Drawings under the names they had. Objects that need a missing part are left out.
    for sheet in sheets.iter().filter(|sheet| sheet.own_drawing) {
        let link = sheet.links.iter().find(|link| link.is("drawing"))?;
        let path = link.part.clone()?;
        let new = renamed_drawings.iter().find(|(_, old)| *old == path);
        let new = new.map_or(&path, |(new, _)| new).clone();
        let mut xml = package.rebuilt.text(&new)?;
        for (kind, object) in [("slicer", "slicer"), ("timeline", "timeslicer")] {
            if !sheet.links.iter().any(|link| link.is(kind)) {
                if let Some(rest) = without(&xml, object) {
                    xml = rest;
                }
            }
        }
        package.put(&path, xml.into_bytes());
        let links = package.rebuilt.links(&new);
        if package.plan.archive.links(&path) == links {
            package.put_links(&path, &links);
        } else if let Some(bytes) = package.rebuilt.bytes(&links_path(&new)) {
            package.put(&links_path(&path), bytes);
            package.follow(&links);
        }
        if !package.plan.archive.has(&path) {
            let drawing = "application/vnd.openxmlformats-officedocument.drawing+xml";
            package
                .types
                .insert(path.to_ascii_lowercase(), drawing.to_owned());
        }
    }
    package.put_links(BOOK, &book_links);

    let mut root_links = package.plan.archive.links("");
    root_links.retain(|link| {
        let dropped = &package.plan.dropped;
        !link.lower().is_some_and(|part| dropped.contains(&part))
    });
    for (path, xml) in &wb.properties {
        package.put(path, xml.clone().into_bytes());
    }
    package.put_links("", &root_links);
    package.collect(&own_parts)?;

    // Parts that nothing in the file led to are none of our business, so they stay.
    let known = reachable(&mut package.plan.archive, vec![String::new()]);
    let all: Vec<String> = package.plan.archive.names().map(str::to_owned).collect();
    let lonely = all.iter().filter(|name| {
        let lower = name.to_ascii_lowercase();
        !known.contains(&lower) && !lower.ends_with(".rels") && *name != TYPES
    });
    package.queue.extend(lonely.cloned());
    package.collect(&own_parts)?;
    package.strip_drawings();
    let saved = package.finish(&all);
    saved.filter(|_| !plan.archive.exhausted)
}

struct NewSheet {
    path: String,
    body: Body,
    links: Vec<Link>,
    /// The link from the workbook.
    link: Link,
    /// Whether the model writes the drawing.
    own_drawing: bool,
}

/// A drawing without the objects that have an element with this name in them.
fn without(xml: &str, object: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let mut edits = Edits::new(xml);
    let mut any = false;
    for anchor in elements(doc.root_element()) {
        let is_object = |node: roxmltree::Node<'_, '_>| {
            let name = node.tag_name();
            name.name() == object && name.namespace().is_some_and(|n| n.contains("/drawing/"))
        };
        if anchor.descendants().any(is_object) {
            edits.remove(anchor);
            any = true;
        }
    }
    any.then(|| edits.finish())
}

impl Package<'_, '_> {
    /// Take the frames of slicers that are not there any more out of the drawings that
    /// are copied. They go all together.
    fn strip_drawings(&mut self) {
        for (part, object) in [("xl/slicer", "slicer"), ("xl/timeline", "timeslicer")] {
            if !self.plan.dropped.iter().any(|name| name.starts_with(part)) {
                continue;
            }
            for (lower, (_, body)) in &mut self.parts {
                if !lower.starts_with("xl/drawings/") || !lower.ends_with(".xml") {
                    continue;
                }
                let xml = match body {
                    Body::Source => self.plan.archive.text(lower),
                    Body::New(bytes) => String::from_utf8(bytes.clone()).ok(),
                    Body::Packed(_) => None,
                };
                if let Some(rest) = xml.and_then(|xml| without(&xml, object)) {
                    *body = Body::New(rest.into_bytes());
                }
            }
        }
    }

    /// Take along what a part links to in the file.
    fn follow_known(&mut self, path: &str) {
        let links = self.plan.archive.links(path);
        self.put_links(path, &links);
    }

    /// The types of all parts, as they are in the file or with changes.
    fn write_types(&mut self) -> Option<Body> {
        let xml = self.plan.archive.text(TYPES)?;
        let (known, extensions) = read_types(&xml);
        let (new, new_extensions) = read_types(&self.rebuilt.text(TYPES)?);
        let doc = Document::parse(&xml).ok()?;
        let root = doc.root_element();
        let mut edits = Edits::new(&xml);
        let mut changed = false;
        let book = self.plan.kind.content_type();
        for node in elements(root) {
            let Some(name) = node.attribute("PartName") else {
                continue;
            };
            let lower = name.trim_start_matches('/').to_ascii_lowercase();
            // A type for a part that was never there does no harm.
            if !self.parts.contains_key(&lower) && self.plan.archive.has(&lower) {
                edits.remove(node);
                changed = true;
            } else if lower == BOOK && node.attribute("ContentType") != Some(book) {
                // The file may have been a template, or one with macros.
                edits.attribute(node, "ContentType", Some(book));
                changed = true;
            }
        }
        let mut added = String::new();
        let prefix = match super::xml::tag_name(&raw(root)[1..]).split_once(':') {
            Some((prefix, _)) => format!("{prefix}:"),
            None => String::new(),
        };
        for (lower, (name, _)) in &self.parts {
            if known.contains_key(lower) {
                continue;
            }
            let extension = extension(lower);
            let wanted = if lower == BOOK {
                Some(book)
            } else if self.plan.archive.has(lower) {
                None
            } else {
                let own = self.types.get(lower).or_else(|| new.get(lower));
                let own = own.or_else(|| new_extensions.get(extension));
                own.map(String::as_str)
            };
            let usual = extensions.get(extension).map(String::as_str);
            if let Some(wanted) = wanted.filter(|w| usual != Some(*w)) {
                added += &format!(
                    r#"<{prefix}Override PartName="/{}" ContentType="{}"/>"#,
                    escape(name),
                    escape(wanted)
                );
            }
        }
        if !changed && added.is_empty() {
            return Some(Body::Source);
        }
        edits.append(root, &added);
        Some(Body::New(edits.finish().into_bytes()))
    }

    fn finish(mut self, order: &[String]) -> Option<Vec<u8>> {
        let types = self.write_types()?;
        self.add(TYPES, types);
        // Nothing changed at all.
        let mut bodies = self.parts.values().map(|(_, body)| body);
        if self.parts.len() == self.plan.archive.zip.len()
            && bodies.all(|body| matches!(body, Body::Source))
        {
            return Some(self.plan.source.bytes.to_vec());
        }
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        // In the order of the file. What is new comes last.
        let first = [TYPES.to_ascii_lowercase()].into_iter();
        let names = first.chain(order.iter().map(|name| name.to_ascii_lowercase()));
        let mut names: Vec<String> = names.collect();
        names.extend(self.parts.keys().cloned());
        for lower in names {
            let Some((name, body)) = self.parts.remove(&lower) else {
                continue;
            };
            match body {
                Body::Source => {
                    let &(_, index) = self.plan.archive.parts.get(&lower)?;
                    let entry = self.plan.archive.zip.by_index_raw(index).ok()?;
                    zip.raw_copy_file_rename(entry, name).ok()?;
                }
                Body::New(bytes) => {
                    crate::write::write_drawing_part(&mut zip, &name, &bytes).ok()?;
                }
                Body::Packed(part) => {
                    crate::write::add_packed_part(&mut zip, &name, &part).ok()?;
                }
            }
        }
        Some(zip.finish().ok()?.into_inner())
    }
}
