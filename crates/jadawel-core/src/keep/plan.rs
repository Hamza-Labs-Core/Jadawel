// SPDX-License-Identifier: MPL-2.0
//! What a save keeps of the opened file. The message before a save and the save itself
//! both follow this plan, so that they cannot disagree.
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use roxmltree::Node;

use super::adjust::{self, Outcome};
use super::package::{Archive, Link};
use super::priorities;
use super::steps::{track_of, Fate, Track};
use super::xml::{child, elements, raw};
use super::{print, Family, Kept, Source, Special, R};
use crate::excel_kind::ExcelKind;
use crate::losses::{self, KindSet, LossKind as K};
use crate::model::{Hyperlink, Sheet, Workbook};

pub(super) struct Plan<'a> {
    pub wb: &'a Workbook,
    pub source: &'a Source,
    pub kind: ExcelKind,
    pub archive: Archive<'a>,
    pub sheets: Vec<SheetPlan<'a>>,
    /// Lower-case names of parts that are left out.
    pub dropped: HashSet<String>,
    /// Parts by their lower-case names that point to other cells now.
    pub edited: HashMap<String, String>,
    /// What is lost outside the sheets.
    pub lost: KindSet,
}

/// One sheet of the model.
#[derive(Default)]
pub(super) struct SheetPlan<'a> {
    /// The sheet of the file that this one starts from.
    pub kept: Option<&'a Kept>,
    /// Another sheet has the part of the file already.
    pub copy: bool,
    /// Private copies of classic note parts, keyed by worksheet relationship ID.
    pub notes: HashMap<String, String>,
    /// The cells and rows are the ones in the file.
    pub same_cells: bool,
    /// Nothing about the sheet has changed.
    pub same: bool,
    /// The drawing is written as it was, because the model could not read all of it.
    pub same_drawing: bool,
    /// Positions of elements in the sheet that are left out, and of extensions.
    pub dropped: HashSet<usize>,
    /// Changes to the elements that stay.
    pub edits: Vec<(std::ops::Range<usize>, String)>,
    /// What cells have besides the model, in their new places. Only if cells moved.
    pub special: Option<Special>,
    /// Links to other parts that are written, without tables and the drawing.
    pub links: Vec<Link>,
    /// A scenario edit needs new XML. For a pure move, adjust the original references.
    pub rebuild_scenarios: bool,
    /// The formatting rules, or `None` if they are the ones in the file.
    pub rules: Option<super::rules::Written>,
    /// The same for the rules that say what may be typed.
    pub entry_rules: Option<super::rules::Written>,
    /// The links in cells, or `None` if they are the ones in the file.
    pub hyperlinks: Option<String>,
    pub lost: KindSet,
}

impl SheetPlan<'_> {
    /// Whether this is not an ordinary sheet, but one with a single chart, for example.
    pub fn is_foreign(&self) -> bool {
        self.kept.is_some_and(|kept| kept.shell.is_empty())
    }
}

/// Whether an element of a sheet can point to cells.
fn points_to_cells(node: Node<'_, '_>) -> bool {
    match node.tag_name().name() {
        "ext" => !elements(node).all(|content| {
            matches!(
                content.tag_name().name(),
                "slicerList" | "timelineRefs" | "calcFeatures"
            )
        }),
        "sheetPr" | "dimension" | "sheetViews" | "sheetFormatPr" | "cols" | "sheetData"
        | "sheetCalcPr" | "sheetProtection" | "autoFilter" | "sortState" | "mergeCells"
        | "phoneticPr" | "hyperlinks" | "printOptions" | "pageMargins" | "pageSetup"
        | "headerFooter" | "customProperties" | "drawing" | "legacyDrawingHF" | "drawingHF"
        | "picture" | "tableParts" | "extLst" | "legacyDrawing" => false,
        _ => true,
    }
}

enum Points {
    Nowhere,
    /// To cells of sheets that it names.
    Named,
    /// Nobody knows.
    Anywhere,
}

/// Whether a part belongs to a slicer or a timeline.
fn is_sliced(path: &str) -> bool {
    path.starts_with("xl/slicer") || path.starts_with("xl/timeline")
}

fn part_points(path: &str) -> Points {
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| path.starts_with(p));
    if starts(&[
        "xl/pivotcache/pivotcachedefinition",
        "xl/pivottables/",
        "xl/slicercaches/",
        "xl/timelinecaches/",
        "xl/ctrlprops/",
        "xl/drawings/vmldrawing",
    ]) {
        Points::Named
    } else if path.ends_with(".rels")
        || path == "[content_types].xml"
        || starts(&[
            "docprops/",
            "customxml/",
            "customui/",
            "_xmlsignatures/",
            "xl/activex/",
            "xl/calcchain",
            "xl/charts/",
            "xl/chartsheets/",
            "xl/comments",
            "xl/connections",
            "xl/customdata/",
            "xl/customproperty/",
            "xl/diagrams/",
            "xl/dialogsheets/",
            "xl/drawings/",
            "xl/embeddings/",
            "xl/externallinks/",
            "xl/featurepropertybag/",
            "xl/ink/",
            "xl/macrosheets/",
            "xl/media/",
            "xl/metadata.xml",
            "xl/model/",
            "xl/namedsheetviews/",
            "xl/persons/",
            "xl/pivotcache/",
            "xl/printersettings/",
            "xl/querytables/",
            "xl/richdata/",
            "xl/sharedstrings.xml",
            "xl/slicers/",
            "xl/styles.xml",
            "xl/tables/",
            "xl/theme/",
            "xl/threadedcomments/",
            "xl/timelines/",
            "xl/vba",
            "xl/workbook.xml",
            "xl/worksheets/",
        ])
    {
        Points::Nowhere
    } else {
        Points::Anywhere
    }
}

/// The XML with every `&apos;`, `&#39;` or `&#x27;` as the character that it means.
fn decoded(xml: &str) -> Cow<'_, str> {
    if !xml.contains('&') {
        return xml.into();
    }
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        let found = end.and_then(|end| {
            let found = match &rest[1..end] {
                "apos" => '\'',
                "quot" => '"',
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                name => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix('x') {
                        Some(hex) => u32::from_str_radix(hex, 16),
                        None => number.parse(),
                    };
                    char::from_u32(code.ok()?)?
                }
            };
            Some((found, end + 1))
        });
        let (found, len) = found.unwrap_or(('&', 1));
        out.push(found);
        rest = &rest[len..];
    }
    out.push_str(rest);
    out.into()
}

/// Sheets whose cells are elsewhere now, by the names they have in the file.
#[derive(Clone)]
pub(super) struct Changed(Vec<[String; 2]>);

impl Changed {
    fn add(&mut self, name: &str) {
        let name = name.to_lowercase();
        self.0.push([name.clone(), name.replace('\'', "''")]);
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether `text` may point to one of the sheets. It may say so for others too.
    pub fn in_text(&self, text: &str) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let text = decoded(text);
        if !text.contains('!') && !text.contains("sheet") {
            return false;
        }
        let text = text.to_lowercase();
        self.0.iter().any(|[name, quoted]| {
            text.contains(&format!("{name}!"))
                || text.contains(&format!("{quoted}'!"))
                || text.match_indices("sheet").any(|(at, found)| {
                    let value = text[at + found.len()..].trim_start().strip_prefix('=');
                    let value = value.map(str::trim_start).unwrap_or_default();
                    ['"', '\''].iter().any(|quote| {
                        let value = value.strip_prefix(*quote);
                        let rest = value.and_then(|value| value.strip_prefix(&**name));
                        rest.is_some_and(|rest| rest.starts_with(*quote))
                    })
                })
                // The first sheet of several, as in `Jan:Mar!A1`.
                || text.match_indices(&format!("{quoted}:")).any(|(at, found)| {
                    let rest = &text[at + found.len()..];
                    rest.chars()
                        .take_while(|c| !matches!(c, '<' | '>' | '(' | ',' | ';'))
                        .any(|c| c == '!')
                })
        })
    }
}

fn kind_of(link: &Link) -> String {
    let kind = link.kind.rsplit('/').next().unwrap_or_default();
    let kind = kind.to_ascii_lowercase();
    // Some files name the cards of timelines in the plural.
    match kind.as_str() {
        "timelines" => "timeline".to_owned(),
        _ => kind,
    }
}

/// Links that the XML of a sheet does not mention, to parts that belong to one sheet only.
fn is_own(kind: &str) -> bool {
    matches!(
        kind,
        "comments"
            | "threadedcomment"
            | "vmldrawing"
            | "pivottable"
            | "slicer"
            | "timeline"
            | "control"
            | "ctrlprop"
            | "oleobject"
            | "package"
            | "querytable"
    )
}

/// Links to parts that point to cells of the sheet itself.
fn belongs_to_cells(kind: &str) -> bool {
    !matches!(
        kind,
        "slicer"
            | "timeline"
            | "printersettings"
            | "customproperty"
            | "image"
            | "hyperlink"
            | "vmldrawing"
    )
}

fn same_links(old: &Sheet, sheet: &Sheet) -> bool {
    old.charts == sheet.charts
        && old.drawing_parts == sheet.drawing_parts
        && old.chart_parts == sheet.chart_parts
}

/// If only addresses changed, the normal XML edits preserve Excel's extra
/// scenario settings, such as the current selection and number formats.
fn scenarios_moved(old: &Sheet, sheet: &Sheet, track: Track<'_>) -> bool {
    old.scenarios.len() == sheet.scenarios.len()
        && old.scenarios.iter().zip(&sheet.scenarios).all(|(a, b)| {
            a.name == b.name
                && a.comment == b.comment
                && a.inputs.len() == b.inputs.len()
                && a.inputs
                    .iter()
                    .zip(&b.inputs)
                    .all(|(((r, c), v), (at, w))| v == w && track.cell(*r, *c) == Fate::Stays(*at))
        })
}

/// Everything about a sheet that its XML holds, except for cells and links in them.
fn same_shell(old: &Sheet, sheet: &Sheet) -> bool {
    !sheet.sparks_changed
        && old.right_to_left == sheet.right_to_left
        && old.show_gridlines == sheet.show_gridlines
        && old.protection == sheet.protection
        && old.protected == sheet.protected
        && old.tab_color == sheet.tab_color
        && old.page_parts == sheet.page_parts
        && old.merged_cells == sheet.merged_cells
        && old.columns == sheet.columns
        && old.scenarios == sheet.scenarios
        && old.auto_filter == sheet.auto_filter
        && old.filter_parts == sheet.filter_parts
        && old.default_col_width_px == sheet.default_col_width_px
        && old.default_row_height_px == sheet.default_row_height_px
        && old.custom_default_height == sheet.custom_default_height
        && old.freeze_panes == sheet.freeze_panes
        && old.excel_view.view == sheet.excel_view.view
        && old.excel_view.pane == sheet.excel_view.pane
        && old.charts.is_empty() == sheet.charts.is_empty()
        && old.drawing_parts.is_some() == sheet.drawing_parts.is_some()
}

fn same_tables(old: &Sheet, sheet: &Sheet) -> bool {
    old.tables == sheet.tables
        && old.opaque_tables == sheet.opaque_tables
        // A damaged table is repaired, and its headers with it.
        && !sheet.tables.iter().any(|t| t.dirty)
}

impl<'a> Plan<'a> {
    pub fn new(wb: &'a Workbook, source: &'a Source, kind: ExcelKind) -> Option<Self> {
        let mut plan = Self {
            wb,
            source,
            kind,
            archive: Archive::open(&source.bytes, &wb.limits)?,
            sheets: Vec::new(),
            dropped: HashSet::new(),
            edited: HashMap::new(),
            lost: KindSet::default(),
        };
        // The part of the file belongs to the sheet that was in it, also when a copy comes
        // before it. Without that sheet, the first copy gets it.
        let part = |sheet: &Sheet| {
            let kept = sheet.kept.as_ref().filter(|kept| kept.model.is_some())?;
            Some(kept.path.to_ascii_lowercase())
        };
        let originals = wb.sheets.iter().filter(|sheet| sheet.copied.is_none());
        let originals: HashSet<String> = originals.filter_map(part).collect();
        let mut claimed = HashSet::new();
        for sheet in &wb.sheets {
            let mut own = SheetPlan {
                kept: sheet.kept.as_deref().filter(|k| k.model.is_some()),
                ..Default::default()
            };
            if let Some(kept) = own.kept {
                let path = kept.path.to_ascii_lowercase();
                own.copy =
                    (sheet.copied.is_some() && originals.contains(&path)) || !claimed.insert(path);
                let old = kept.model.as_ref()?;
                own.same_cells = kept.print == print(sheet)
                    && old.rows == sheet.rows
                    && old.hidden_row_ranges == sheet.hidden_row_ranges
                    && same_tables(old, sheet);
                own.same_drawing = !own.copy && same_links(old, sheet);
            }
            plan.sheets.push(own);
        }
        let here = plan.sheets.iter().filter(|s| s.kept.is_some() && !s.copy);
        let deleted = here.count() < source.names.len();
        // Charts show values of cells on any sheet. Otherwise the model knows better, except
        // where it does not have everything.
        let still = !deleted && plan.sheets.iter().all(|s| s.same_cells);
        for (sheet, own) in wb.sheets.iter().zip(&mut plan.sheets) {
            let nothing = sheet.charts.is_empty() && sheet.drawing_parts.is_none();
            own.same_drawing &= still || nothing || (sheet.lost_drawings && !sheet.moved);
        }
        let changed = plan.changed();
        plan.drop_parts(&changed)?;
        for index in 0..plan.sheets.len() {
            plan.sheet(index, &changed)?;
        }
        if wb.omitted_names {
            plan.lost.insert(K::Names);
        }
        (!plan.archive.exhausted).then_some(plan)
    }

    /// The sheets that the model does not have under the same name with all cells in place. A
    /// copy is not the sheet of the file, even if it has the old name of that one.
    fn changed(&self) -> Changed {
        let mut names = self.source.names.clone();
        for (sheet, own) in self.wb.sheets.iter().zip(&self.sheets) {
            if let Some(kept) = own
                .kept
                .filter(|_| sheet.copied.is_none() && !own.copy && !sheet.moved)
            {
                if names.get(&kept.position) == Some(&sheet.name) {
                    names.remove(&kept.position);
                }
            }
        }
        let names = names.into_values().map(|name| name.to_lowercase());
        Changed(
            names
                .map(|name| [name.clone(), name.replace('\'', "''")])
                .collect(),
        )
    }

    /// Decide which parts cannot be written.
    fn drop_parts(&mut self, changed: &Changed) -> Option<()> {
        let names: Vec<String> = self.source.parts.clone();
        let mut gone = HashSet::new();
        let macros = !self.kind.has_macros() && names.iter().any(|name| super::is_macro(name));
        for name in &names {
            let kind = losses::part_kind(name);
            // An `.xlsx` file must not have macros, and a signature is for the old content.
            let forbidden = kind == Some(K::Signature) || (kind == Some(K::Macros) && macros);
            let wrong = match part_points(name) {
                _ if forbidden => true,
                // Nobody but the macros themselves can change them.
                _ if super::is_macro(name) => false,
                Points::Nowhere => false,
                Points::Anywhere => !changed.is_empty(),
                Points::Named if changed.is_empty() => false,
                Points::Named => {
                    let xml = self.archive.text(name)?;
                    let is_source = name.starts_with("xl/pivotcache/");
                    let new = (is_source && changed.in_text(&xml))
                        .then(|| adjust::pivot_source(&self.wb.steps, changed, &xml))
                        .flatten();
                    match new {
                        Some(new) => {
                            if new != xml {
                                self.edited.insert(name.clone(), new);
                            }
                            false
                        }
                        // Text in a note box can look like a sheet reference.
                        // Keep checking the rest, including control formulas.
                        None if name.starts_with("xl/drawings/vmldrawing") => {
                            changed.in_text(&adjust::without_note_text(&xml))
                        }
                        None => changed.in_text(&xml),
                    }
                }
            };
            if wrong {
                gone.insert(name.clone());
            }
        }
        // What belongs to cells goes with them.
        let mut unnamed = HashSet::new();
        let paths: Vec<(String, Option<usize>)> = {
            let mut left = HashMap::new();
            for (index, own) in self.sheets.iter().enumerate() {
                if let Some(kept) = own.kept.filter(|_| !own.copy) {
                    let moved = self.wb.sheets[index].moved.then_some(index);
                    left.insert(kept.path.to_ascii_lowercase(), moved);
                }
            }
            names
                .iter()
                .filter(|n| n.starts_with("xl/worksheets/") && n.ends_with(".xml"))
                .map(|name| (name.clone(), left.get(name).copied()))
                .filter(|(_, moved)| *moved != Some(None))
                .map(|(name, moved)| (name, moved.flatten()))
                .collect()
        };
        for (path, moved) in paths {
            for link in self.archive.links(&path) {
                let kind = kind_of(&link);
                if let Some(part) = link
                    .part
                    .filter(|_| is_own(&kind) && belongs_to_cells(&kind))
                {
                    let part = part.to_ascii_lowercase();
                    let track = moved.and_then(|index| self.track(index));
                    if let Some(track) = track.filter(|_| kind == "pivottable") {
                        let xml = self.archive.text(&part)?;
                        if let Some(new) = adjust::pivot_table(track, &xml) {
                            if new != xml {
                                self.edited.insert(part, new);
                            }
                            continue;
                        }
                    }
                    // The sheet itself reports what it loses.
                    unnamed.insert(part.clone());
                    if moved.is_none() || kind == "pivottable" {
                        gone.insert(part);
                    }
                }
            }
        }
        let mut caches: HashMap<String, Vec<String>> = HashMap::new();
        for name in names.iter().filter(|n| n.starts_with("xl/pivottables/")) {
            for link in self.archive.links(name) {
                if let Some(part) = link.part.filter(|_| !name.ends_with(".rels")) {
                    let tables = caches.entry(part.to_ascii_lowercase()).or_default();
                    tables.push(name.clone());
                }
            }
        }
        // A part cannot be written without the ones it needs.
        loop {
            let before = gone.len();
            for name in &names {
                if gone.contains(name)
                    || name.ends_with(".rels")
                    || name.starts_with("xl/worksheets/")
                    || name.starts_with("xl/chartsheets/")
                    || name == "xl/workbook.xml"
                {
                    continue;
                }
                let links = self.archive.links(name);
                if links
                    .iter()
                    .filter_map(|l| l.part.as_ref())
                    .any(|part| gone.contains(&part.to_ascii_lowercase()))
                {
                    gone.insert(name.clone());
                }
            }
            // Nobody needs the numbers of pivot tables that are all gone.
            for (cache, tables) in &caches {
                if tables.iter().all(|table| gone.contains(table)) {
                    gone.insert(cache.clone());
                }
            }
            // Slicers name their tables and pivot tables without a link.
            let broken = gone
                .iter()
                .any(|n| n.starts_with("xl/pivot") || is_sliced(n))
                || self.a_table_is_gone();
            if broken {
                gone.extend(names.iter().filter(|n| is_sliced(n)).cloned());
            }
            if gone.len() == before {
                break;
            }
        }
        for name in &gone {
            if !unnamed.contains(name) && !name.ends_with(".rels") {
                // Known slicers are written again when the rest of the file is finished.
                let comes_back = is_sliced(name) && !self.wb.loses_slicers();
                if let Some(kind) = losses::part_kind(name).filter(|_| !comes_back) {
                    self.lost.insert(kind);
                }
            }
        }
        self.dropped = gone;
        Some(())
    }

    fn a_table_is_gone(&self) -> bool {
        let here: HashSet<u32> = self
            .wb
            .sheets
            .iter()
            .flat_map(|s| s.tables.iter().map(|t| t.id))
            .collect();
        // A sheet that was deleted took its tables along. Its model is gone too, so count.
        let known: HashSet<u32> = self
            .sheets
            .iter()
            .filter(|own| !own.copy)
            .filter_map(|own| own.kept?.model.as_ref())
            .flat_map(|old| old.tables.iter().map(|t| t.id))
            .collect();
        let sheets = self.sheets.iter().filter(|s| s.kept.is_some() && !s.copy);
        sheets.count() < self.source.names.len() || !known.is_subset(&here)
    }

    /// How to follow what is on a sheet, if it is the one of the file or a copy of it.
    fn track(&self, index: usize) -> Option<Track<'a>> {
        let own = &self.sheets[index];
        let wb = self.wb;
        let sheet = &wb.sheets[index];
        if own.kept.is_none() || (own.copy && sheet.copied.is_none()) {
            return None;
        }
        let track = track_of(wb, sheet)?;
        (track.name()? == sheet.name).then_some(track)
    }

    /// The parts with the notes of a sheet, for their new cells. `None` if there is
    /// something else among them.
    fn notes(
        &mut self,
        comments: &super::Comments,
        track: Track<'_>,
        links: &[Link],
        drawing: Option<&str>,
    ) -> Option<HashMap<String, String>> {
        let mut edited = HashMap::new();
        for link in links {
            let kind = kind_of(link);
            let is_drawing = kind == "vmldrawing" && Some(&*link.id) == drawing;
            if !is_drawing && !matches!(kind.as_str(), "comments" | "threadedcomment") {
                continue;
            }
            let part = link.part.as_ref()?.to_ascii_lowercase();
            let xml = self.archive.text(&part)?;
            let new = match is_drawing {
                true => adjust::notes(track, &xml)?,
                false => adjust::comments(track, &comments.corrected(&link.id, xml)?)?,
            };
            edited.insert(part, new);
        }
        Some(edited)
    }

    fn is_dropped(&self, link: &Link) -> bool {
        link.part
            .as_ref()
            .is_some_and(|part| self.dropped.contains(&part.to_ascii_lowercase()))
    }

    fn sheet(&mut self, index: usize, changed: &Changed) -> Option<()> {
        let wb = self.wb;
        let sheet = &wb.sheets[index];
        let Some(kept) = self.sheets[index].kept else {
            // A new sheet, or one without a part in the file.
            let mut own = std::mem::take(&mut self.sheets[index]);
            own.lost.add(sheet.unkept.kinds());
            for (family, kind) in [
                (Family::Formats, K::ConditionalFormatting),
                (Family::Entries, K::DataValidation),
            ] {
                if super::written(wb, index, true, family).is_some_and(|rules| rules.lost) {
                    own.lost.insert(kind);
                }
            }
            own.hyperlinks = hyperlinks(None, sheet, &[], &mut own, changed);
            self.sheets[index] = own;
            return Some(());
        };
        let old = kept.model.as_deref()?;
        let links = self.archive.links(&kept.path);
        let track = self.track(index);
        let mut own = std::mem::take(&mut self.sheets[index]);
        if kept.shell.is_empty() {
            // A chart sheet, for example. It is kept whole or not at all.
            own.same = own.same_cells && !own.copy && !sheet.moved && same_shell(old, sheet);
            own.same &= !links.iter().any(|link| self.is_dropped(link));
            // A sheet of old macros has no place in every file.
            let path = kept.path.to_ascii_lowercase();
            own.same &= !self.dropped.contains(&path);
            if own.same {
                own.links = links;
                own.links.retain(|link| !link.is("drawing"));
            } else {
                own.lost
                    .insert(losses::part_kind(&path).unwrap_or(K::OtherSheets));
                own.kept = None;
                own.hyperlinks = hyperlinks(None, sheet, &[], &mut own, changed);
            }
            self.sheets[index] = own;
            return Some(());
        }

        own.rebuild_scenarios = old.scenarios != sheet.scenarios
            && !(sheet.moved && track.is_some_and(|t| scenarios_moved(old, sheet, t)));
        if own.rebuild_scenarios && old.unkept.kinds().contains(K::Scenarios) {
            own.lost.insert(K::Scenarios);
        }
        let doc = roxmltree::Document::parse(&kept.shell).ok()?;
        let root = doc.root_element();
        // What names its own sheet still means the first one in a copy.
        let mut elsewhere = changed.clone();
        if own.copy {
            elsewhere.add(self.source.names.get(&kept.position)?);
        }
        let mut needed = HashSet::new();
        let mut unneeded = HashSet::new();
        let list = child(root, "extLst").into_iter().flat_map(elements);
        // Notes and controls are drawn by an old kind of drawing, and go with it.
        let drawing = child(root, "legacyDrawing").and_then(|node| node.attribute((R, "id")));
        let mut undrawn =
            drawing.is_some_and(|id| links.iter().any(|l| l.id == id && self.is_dropped(l)));
        if own.copy {
            // Threaded discussions carry workbook-wide identities. Only clone standalone
            // notes, with no controls or dependent parts in their VML.
            let classic = links.iter().any(|l| kind_of(l) == "comments")
                && !links.iter().any(|l| kind_of(l) == "threadedcomment");
            if let Some(track) = track.filter(|_| classic && !undrawn) {
                if let Some(parts) = self.notes(&kept.comments, track, &links, drawing) {
                    let mut notes = HashMap::new();
                    for link in &links {
                        if kind_of(link) != "comments" && Some(link.id.as_str()) != drawing {
                            continue;
                        }
                        let path = link.part.as_ref()?.to_ascii_lowercase();
                        if self.is_dropped(link) || !self.archive.links(&path).is_empty() {
                            notes.clear();
                            break;
                        }
                        notes.insert(link.id.clone(), parts.get(&path)?.clone());
                    }
                    own.notes = notes;
                }
            }
            undrawn |= drawing.is_some() && own.notes.is_empty();
        } else if sheet.moved
            || track.is_some_and(|t| t.cleared_notes())
            || kept.comments.bodies.iter().any(|b| b.changed)
        {
            let notes = track.filter(|_| !undrawn);
            match notes.and_then(|track| self.notes(&kept.comments, track, &links, drawing)) {
                Some(edited) => self.edited.extend(edited),
                None => undrawn = true,
            }
        }
        // Rules in the newer form that belong to those in the older one.
        let is_rule = |node: Node<'_, '_>| Family::Formats.has(node);
        // A rule may use a renamed definition even if no cells or sheets moved.
        let renamed_definition = track.is_some_and(|track| track.renamed_definition());
        let mut lost_rules = false;
        let mut rules = Vec::new();
        let by_id = by_id(&links);
        for node in elements(root).chain(list) {
            if sheet.sparks_changed && crate::sparkline::extension(node) {
                own.dropped.insert(node.range().start);
                continue;
            }
            let ids: Vec<&str> = node
                .descendants()
                .flat_map(|n| n.attributes())
                .filter(|a| a.namespace() == Some(R))
                .map(|a| a.value())
                .collect();
            let name = node.tag_name().name();
            if matches!(name, "extLst" | "drawing" | "tableParts" | "hyperlinks") {
                continue;
            }
            let missing = |id: &&str| match by_id.get(*id) {
                Some(link) => {
                    self.is_dropped(link)
                        || (own.copy && !own.notes.contains_key(*id) && is_own(&kind_of(link)))
                }
                None => false,
            };
            if name == "sheetViews" {
                // Which cell of a pivot table is selected. The rest of the view stays.
                for part in node.descendants() {
                    let id = part.attribute((R, "id"));
                    match id.filter(|_| part.tag_name().name() == "pivotSelection") {
                        // It counts rows and columns of the sheet.
                        Some(id) if sheet.moved && !missing(&id) => {
                            own.dropped.insert(part.range().start);
                            needed.insert(id.to_owned());
                        }
                        Some(id) if missing(&id) => {
                            own.dropped.insert(part.range().start);
                            unneeded.insert(id.to_owned());
                        }
                        _ => needed.extend(id.map(str::to_owned)),
                    }
                }
                continue;
            }
            if name == "customSheetViews" && (own.copy || wb.rewrites_views(sheet)) {
                // They are written from the model, and the copy of a sheet has none.
                own.dropped.insert(node.range().start);
                continue;
            }
            let is_new = |family: Family| family.has(node) && family.own(sheet).is_some();
            if is_new(Family::Formats) || is_new(Family::Entries) {
                own.dropped.insert(node.range().start);
                continue;
            }
            let mut outcome = Outcome::default();
            let check_names =
                renamed_definition && (Family::Entries.has(node) || Family::Formats.has(node));
            if check_names
                || (points_to_cells(node) && (sheet.moved || elsewhere.in_text(raw(node))))
            {
                outcome = track.map_or_else(Outcome::lost, |track| adjust::element(track, node));
            }
            if outcome.lost {
                own.lost.add(losses::element(node));
                lost_rules |= is_rule(node);
            }
            if outcome.gone && !outcome.lost {
                // It went with its cells.
                own.dropped.insert(node.range().start);
            } else if outcome.gone
                || (undrawn && matches!(name, "legacyDrawing" | "oleObjects" | "controls"))
                || ids.iter().any(missing)
            {
                own.dropped.insert(node.range().start);
                own.lost.add(losses::element(node));
                unneeded.extend(ids.iter().map(|id| id.to_string()));
            } else {
                rules.extend(is_rule(node).then(|| node.range()));
                own.edits.extend(outcome.edits);
                needed.extend(ids.iter().map(|id| id.to_string()));
            }
        }
        if lost_rules {
            let linked = |node: &Node<'_, '_>| {
                is_rule(*node)
                    && (node.tag_name().name() == "ext"
                        || node.descendants().any(|n| n.tag_name().name() == "id"))
            };
            let list = child(root, "extLst").into_iter().flat_map(elements);
            for node in elements(root).chain(list).filter(linked) {
                own.dropped.insert(node.range().start);
            }
            rules.retain(|rule: &std::ops::Range<usize>| !own.dropped.contains(&rule.start));
        }
        if !own.edits.is_empty() {
            let new = priorities::distinct(&kept.shell, &rules, &mut own.edits);
            let tables = links.iter().filter(|link| {
                let is_here = !new.is_empty() && !own.copy;
                is_here && kind_of(link) == "pivottable" && !self.is_dropped(link)
            });
            let tables: Vec<String> = tables
                .filter_map(|link| Some(link.part.as_ref()?.to_ascii_lowercase()))
                .collect();
            for part in tables {
                let xml = match self.edited.get(&part) {
                    Some(xml) => xml.clone(),
                    None => self.archive.text(&part)?,
                };
                if let Some(xml) = priorities::in_pivot_table(&xml, &new) {
                    self.edited.insert(part, xml);
                }
            }
        }
        for link in &links {
            let kind = kind_of(link);
            if matches!(kind.as_str(), "table" | "drawing" | "hyperlink") {
                continue;
            }
            let homeless = (own.copy && !own.notes.contains_key(&link.id) && is_own(&kind))
                || (sheet.moved
                    && belongs_to_cells(&kind)
                    && !matches!(kind.as_str(), "comments" | "threadedcomment" | "pivottable"))
                || (undrawn && matches!(kind.as_str(), "comments" | "threadedcomment"))
                || self.is_dropped(link);
            let wanted = needed.contains(&link.id) || !unneeded.contains(&link.id);
            if wanted && !homeless {
                own.links.push(link.clone());
            } else {
                own.lost.add(losses::relationship(&link.kind));
            }
        }
        own.rules = super::written(wb, index, false, Family::Formats);
        if own.rules.as_ref().is_some_and(|rules| rules.lost) {
            own.lost.insert(K::ConditionalFormatting);
        }
        own.entry_rules = super::written(wb, index, false, Family::Entries);
        if own.entry_rules.as_ref().is_some_and(|rules| rules.lost) {
            own.lost.insert(K::DataValidation);
        }
        own.hyperlinks = hyperlinks(Some(root), sheet, &links, &mut own, changed);
        // Views that nobody wrote again stay in their part.
        if sheet.lost_views && sheet.named_views_changed {
            own.lost.insert(K::CustomViews);
        }

        let same_shell = same_shell(old, sheet);
        if sheet.moved {
            let mut moved = Special::new();
            for (&(row, col), special) in sheet.special.iter() {
                let mut special = special.clone();
                let place = track.filter(|_| special.table.is_none());
                let place = place.map_or(Fate::Lost, |track| track.cell(row, col));
                let place = match place {
                    Fate::Stays(place) => place,
                    Fate::Gone => continue,
                    Fate::Lost => {
                        own.lost.add(special.kinds);
                        continue;
                    }
                };
                if let Some(formula) = &special.formula {
                    let new = track.and_then(|track| track.formula(formula));
                    special.formula = new.map_or(special.formula.clone(), |new| Some(new.into()));
                    let cell = sheet.cells.get(&place);
                    if cell.is_some_and(|c| c.formula.is_some() && !special.fits(c)) {
                        own.lost.add(special.kinds);
                        continue;
                    }
                }
                moved.insert(place, special);
            }
            own.special = Some(moved);
        } else {
            for (place, special) in sheet.special.iter() {
                if sheet.cells.get(place).is_some_and(|c| special.is_lost(c)) {
                    own.lost.add(special.kinds);
                }
            }
        }
        if !own.same_cells {
            own.lost.add(sheet.unkept.rows);
        }
        let drawings = links.iter().filter(|link| link.is("drawing"));
        let drawings: Vec<&Link> = drawings.collect();
        own.same_drawing &= !drawings.iter().any(|link| self.is_dropped(link));
        if sheet.lost_drawings && own.same_drawing {
            // What the reader does not know stays. What is damaged does not.
            let start: Vec<_> = drawings.iter().filter_map(|l| l.part.clone()).collect();
            let archive = &mut self.archive;
            own.same_drawing = start
                .iter()
                .all(|part| super::package::is_whole(archive, part))
                && !super::package::reachable(archive, start)
                    .iter()
                    .filter(|path| path.ends_with(".xml"))
                    .any(|path| changed.in_text(&archive.text(path).unwrap_or_default()));
        }
        if !own.same_drawing {
            if sheet.lost_drawings {
                own.lost.insert(K::Drawings);
            }
            // What the drawing leads to and the model does not have, such as the workbook
            // with the values of a chart that was copied from Word.
            let start = drawings.iter().filter_map(|link| link.part.clone());
            let mut parts = super::package::reachable(&mut self.archive, start.collect());
            for part in drawings.iter().filter_map(|link| link.part.as_ref()) {
                parts.remove(&part.to_ascii_lowercase());
            }
            let files = old.drawing_parts.iter().flat_map(|d| d.files.keys());
            for path in files.chain(&old.chart_paths) {
                parts.remove(&path.trim_start_matches('/').to_ascii_lowercase());
            }
            for kind in parts.iter().filter_map(|path| losses::part_kind(path)) {
                own.lost.insert(kind);
            }
        }
        own.same = own.same_cells
            && same_shell
            && !own.copy
            && !sheet.moved
            && own.dropped.is_empty()
            && own.edits.is_empty()
            && own.rules.is_none()
            && own.entry_rules.is_none()
            && own.hyperlinks.is_none();
        self.sheets[index] = own;
        Some(())
    }
}

/// The links by their ids. The first one counts.
fn by_id(links: &[Link]) -> HashMap<&str, &Link> {
    links.iter().rev().map(|link| (&*link.id, link)).collect()
}

/// The links in cells, if they are not those in the file any more.
fn hyperlinks(
    root: Option<Node<'_, '_>>,
    sheet: &Sheet,
    links: &[Link],
    own: &mut SheetPlan<'_>,
    changed: &Changed,
) -> Option<String> {
    let list = root.and_then(|root| child(root, "hyperlinks"));
    let mut done = HashSet::new();
    let mut xml = String::new();
    let mut same = true;
    let mut used = Vec::new();
    // A place in this workbook is right as long as its cells are where they were.
    let misses = |place: &str| {
        if crate::edit::is_place(place) {
            // The model has brought it up to date.
            return false;
        }
        place.contains("#REF!")
            || changed.in_text(place)
            || (sheet.moved && !place.contains('!') && place.contains(':'))
    };
    let by_id = by_id(links);
    for node in list.into_iter().flat_map(elements) {
        let id = node.attribute((R, "id"));
        let link = id.and_then(|id| by_id.get(id).copied());
        let place = node.attribute("location");
        let range = node
            .attribute("ref")
            .and_then(crate::model::parse_range_ref);
        let target = match link {
            Some(link) if link.external => Some(super::link_target(&link.target, place)),
            Some(link) => Some(link.target.clone()),
            None => place.map(str::to_owned),
        };
        let (Some(range), Some(target), false) = (range, target, sheet.moved) else {
            same = false;
            continue;
        };
        // The reader stops there too, so the rest of such a link is not known.
        let rows = u64::from(range.end_row - range.start_row) + 1;
        let cols = u64::from(range.end_col - range.start_col) + 1;
        if rows * cols > crate::parser::xlsx::MAX_HYPERLINK_RANGE_CELLS as u64 {
            same = false;
            own.lost.insert(K::Links);
            continue;
        }
        let cells: Vec<_> = (range.start_row..=range.end_row)
            .flat_map(|r| (range.start_col..=range.end_col).map(move |c| (r, c)))
            .collect();
        let whole = cells.iter().all(|&(r, c)| {
            let now = sheet
                .get_cell(r, c)
                .and_then(|cell| cell.hyperlink.as_deref());
            now.is_some_and(|now| {
                *now.target == *target
                    && now.is_external == link.is_some_and(|l| l.external)
                    && now.display.as_deref() == node.attribute("display")
                    && now.tooltip.as_deref() == node.attribute("tooltip")
            })
        });
        if !whole {
            same = false;
            continue;
        }
        done.extend(cells);
        if link.is_none_or(|l| !l.external) && misses(&target) {
            same = false;
            own.lost.insert(K::Links);
            continue;
        }
        used.extend(link.cloned());
        xml += raw(node);
    }
    let mut ids: HashSet<String> = links.iter().map(|l| l.id.to_ascii_lowercase()).collect();
    let mut made: HashMap<String, String> = HashMap::new();
    for (&(r, c), cell) in sheet.cells.busy() {
        let Some(link) = cell
            .hyperlink
            .as_deref()
            .filter(|_| !done.contains(&(r, c)))
        else {
            continue;
        };
        same = false;
        if !link.is_external && misses(&link.target) {
            own.lost.insert(K::Links);
            continue;
        }
        xml += &hyperlink(r, c, link, &mut |address| {
            let id = made.entry(address.to_owned()).or_insert_with(|| {
                let id = super::package::new_id(&mut ids);
                used.push(Link {
                    id: id.clone(),
                    kind: format!("{R}/hyperlink"),
                    target: address.to_owned(),
                    external: true,
                    part: None,
                });
                id
            });
            id.clone()
        });
    }
    own.links.extend(used);
    (!same).then(|| {
        if xml.is_empty() {
            return xml;
        }
        // The fragments may use the prefixes of the root, which the new sheet has too.
        let name = list.map_or("hyperlinks", |n| super::xml::tag_name(&raw(n)[1..]));
        let own_names = match name {
            "hyperlinks" => format!(r#" xmlns="{}""#, super::MAIN),
            _ => String::new(),
        };
        format!("<{name}{own_names}>{xml}</{name}>")
    })
}

pub(crate) fn hyperlink(
    row: u32,
    col: u32,
    link: &Hyperlink,
    id: &mut dyn FnMut(&str) -> String,
) -> String {
    use super::xml::escape;
    let cell = crate::write::cell_ref_a1(row, col);
    let mut xml = format!(r#"<hyperlink xmlns="{}" ref="{cell}""#, super::MAIN);
    let place = if link.is_external {
        let (address, place) = match link.target.split_once('#') {
            Some((address, place)) if !address.is_empty() => (address, place),
            _ => (&*link.target, ""),
        };
        xml += &format!(r#" xmlns:r="{R}" r:id="{}""#, escape(&id(address)));
        place
    } else {
        link.target.trim_start_matches('#')
    };
    for (name, value) in [
        ("location", place),
        ("tooltip", link.tooltip.as_deref().unwrap_or_default()),
        ("display", link.display.as_deref().unwrap_or_default()),
    ] {
        if !value.is_empty() {
            // The label of a link can be the text of its cell, with its line breaks.
            let value = crate::table_xml::escape_xml_attr_exact(value);
            xml += &format!(" {name}=\"{value}\"");
        }
    }
    xml + "/>"
}
