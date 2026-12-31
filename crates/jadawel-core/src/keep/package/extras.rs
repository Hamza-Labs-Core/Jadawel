// SPDX-License-Identifier: MPL-2.0
//! What a finished package still needs: named views, conversations, slicers and the scripts
//! of queries. A new file and one that keeps an opened one get them in the same way.
mod looks;
mod scripts;
mod slicers;
mod threads;
mod views;

use super::*;
use crate::model::Workbook;
use crate::write::write_drawing_part;

/// Put in what the model has and the package does not.
pub(super) fn attach(wb: &Workbook, saved: Vec<u8>) -> crate::Result<Vec<u8>> {
    let is_needed = views::are_needed(wb)
        || looks::are_needed(wb)
        || threads::are_needed(wb)
        || slicers::are_needed(wb)
        || scripts::are_needed(wb);
    if !is_needed {
        return Ok(saved);
    }
    build(wb, &saved).ok_or_else(|| {
        crate::JadawelError::MalformedContent("Cannot finish the saved workbook".into())
    })
}

fn build(wb: &Workbook, saved: &[u8]) -> Option<Vec<u8>> {
    let mut parts = Parts::open(saved, &wb.limits)?;
    if views::are_needed(wb) {
        views::write(wb, &mut parts)?;
    }
    if looks::are_needed(wb) {
        looks::write(wb, &mut parts)?;
    }
    if threads::are_needed(wb) {
        threads::write(wb, &mut parts)?;
    }
    if slicers::are_needed(wb) {
        slicers::write(wb, &mut parts)?;
    }
    if scripts::are_needed(wb) {
        scripts::write(wb, &mut parts)?;
    }
    if parts.are_the_same() {
        return Some(saved.to_vec());
    }
    parts.finish()
}

/// A package with changes to some of its parts.
pub(super) struct Parts<'a> {
    archive: Archive<'a>,
    /// By the names that are written.
    changes: BTreeMap<String, String>,
    gone: HashSet<String>,
}

impl<'a> Parts<'a> {
    fn open(bytes: &'a [u8], limits: &SecurityLimits) -> Option<Self> {
        Some(Self {
            archive: Archive::open(bytes, limits)?,
            changes: BTreeMap::new(),
            gone: HashSet::new(),
        })
    }

    /// The name of a part as the package has it.
    fn name(&self, path: &str) -> String {
        let known = self.changes.keys();
        let mut known = known.filter(|name| name.eq_ignore_ascii_case(path));
        match known.next() {
            Some(name) => name.clone(),
            None => self.archive.name(path).unwrap_or(path).to_owned(),
        }
    }

    pub fn has(&self, path: &str) -> bool {
        let is_new = self
            .changes
            .keys()
            .any(|name| name.eq_ignore_ascii_case(path));
        is_new || (self.archive.has(path) && !self.gone.contains(&path.to_ascii_lowercase()))
    }

    pub fn text(&mut self, path: &str) -> Option<String> {
        let name = self.name(path);
        if let Some(xml) = self.changes.get(&name) {
            return Some(xml.clone());
        }
        if self.gone.contains(&path.to_ascii_lowercase()) {
            return None;
        }
        self.archive.text(path)
    }

    pub fn put(&mut self, path: &str, xml: String) {
        let name = self.name(path);
        self.gone.remove(&path.to_ascii_lowercase());
        self.changes.insert(name, xml);
    }

    /// A name that no part has, such as `xl/slicers/slicer2.xml`.
    pub fn free(&self, stem: &str, extension: &str) -> Option<String> {
        (1..=100_000_u32)
            .map(|number| format!("{stem}{number}.{extension}"))
            .find(|path| !self.has(path) && !self.archive.has(path))
    }

    /// Add a part, or write one again.
    pub fn add(&mut self, path: &str, content: &str, xml: String) -> Option<()> {
        let types = self.text(TYPES)?;
        if !read_types(&types)
            .0
            .contains_key(&path.to_ascii_lowercase())
        {
            let new = format!(
                r#"<Override xmlns="{PACKAGE}/content-types" PartName="/{}" ContentType="{}"/>"#,
                escape(path),
                escape(content)
            );
            self.put(TYPES, appended(&types, &new)?);
        }
        self.put(path, xml);
        Some(())
    }

    pub fn remove(&mut self, path: &str) -> Option<()> {
        let types = self.text(TYPES)?;
        let doc = Document::parse(&types).ok()?;
        let mut edits = Edits::new(&types);
        for node in elements(doc.root_element()) {
            let part = node.attribute("PartName").unwrap_or_default();
            if part.trim_start_matches('/').eq_ignore_ascii_case(path) {
                edits.remove(node);
            }
        }
        let new = edits.finish();
        self.put(TYPES, new);
        for path in [path.to_owned(), links_path(path)] {
            let name = self.name(&path);
            self.changes.remove(&name);
            self.gone.insert(path.to_ascii_lowercase());
        }
        Some(())
    }

    pub fn links(&mut self, owner: &str) -> Vec<Link> {
        match self.text(&links_path(owner)) {
            Some(xml) => read_links(&xml, directory(owner)),
            None => Vec::new(),
        }
    }

    /// Link two parts. `kind` is the whole address of the relationship. Returns its id.
    pub fn link(&mut self, owner: &str, kind: &str, target: &str) -> Option<String> {
        let links = self.links(owner);
        let same = |link: &&Link| {
            let part = link.part.as_deref();
            link.kind == kind && part.is_some_and(|part| part.eq_ignore_ascii_case(target))
        };
        if let Some(link) = links.iter().find(same) {
            return Some(link.id.clone());
        }
        let mut used = links.iter().map(|link| link.id.to_lowercase()).collect();
        let id = new_id(&mut used);
        let path = links_path(owner);
        let xml = self.text(&path).unwrap_or_else(|| write_links(&[]));
        let new = format!(
            r#"<Relationship xmlns="{PACKAGE}/relationships" Id="{id}" Type="{}" Target="/{}"/>"#,
            escape(kind),
            escape(target)
        );
        self.put(&path, appended(&xml, &new)?);
        Some(id)
    }

    pub fn unlink(&mut self, owner: &str, id: &str) -> Option<()> {
        let path = links_path(owner);
        let xml = self.text(&path)?;
        let doc = Document::parse(&xml).ok()?;
        let mut edits = Edits::new(&xml);
        for node in elements(doc.root_element()) {
            if node.attribute("Id") == Some(id) {
                edits.remove(node);
            }
        }
        let new = edits.finish();
        self.put(&path, new);
        Some(())
    }

    /// The sheets in the order of the model: the number and the part of each one.
    pub fn sheets(&mut self) -> Option<Vec<(String, String)>> {
        let book = self.text(BOOK)?;
        let doc = Document::parse(&book).ok()?;
        let links = self.links(BOOK);
        elements(child(doc.root_element(), "sheets")?)
            .map(|node| {
                let id = node.attribute((R, "id"))?;
                let part = links.iter().find(|link| link.id == id)?.part.clone()?;
                Some((node.attribute("sheetId")?.to_owned(), part))
            })
            .collect()
    }

    /// Whether every part is still what the package has.
    fn are_the_same(&mut self) -> bool {
        let archive = &mut self.archive;
        let mut changes = self.changes.iter();
        self.gone.is_empty()
            && changes.all(|(name, xml)| archive.text(name).is_some_and(|old| old == *xml))
    }

    fn finish(mut self) -> Option<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for index in 0..self.archive.zip.len() {
            let part = self.archive.zip.by_index_raw(index).ok()?;
            let name = part.name().ok()?.to_string();
            let is_gone = self.gone.contains(&name.to_ascii_lowercase());
            if !is_gone && !self.changes.contains_key(&name) {
                zip.raw_copy_file(part).ok()?;
            }
        }
        for (name, xml) in &self.changes {
            write_drawing_part(&mut zip, name, xml.as_bytes()).ok()?;
        }
        Some(zip.finish().ok()?.into_inner())
    }
}

/// Add an element to the end of the first one.
pub(super) fn appended(xml: &str, body: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let mut edits = Edits::new(xml);
    edits.append(doc.root_element(), body);
    Some(edits.finish())
}

/// Put a child of the first element in its place, instead of the one that is there. An
/// empty text removes it.
pub(super) fn with_child(xml: &str, order: &[&str], name: &str, new: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let new = super::super::xml::adopt(new, root);
    let mut edits = Edits::new(xml);
    match child(root, name) {
        Some(node) => edits.replace(node.range(), new),
        None if new.is_empty() => return Some(xml.to_owned()),
        None => {
            let at = super::super::xml::place(root, order, name);
            edits.replace(at..at, new);
        }
    }
    Some(edits.finish())
}
