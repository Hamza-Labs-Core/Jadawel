// SPDX-License-Identifier: MPL-2.0
//! Slicers of pivot tables: cards with the items of one field that filter every pivot table
//! that is connected to them. The choice itself is the filter of those pivot tables.
use std::collections::{hash_map::Entry, BTreeMap, BTreeSet, HashMap};

use crate::keep::{child, elements};
use crate::model::{MergedRange, PivotSummary, Workbook};
use crate::pivot_calc::CALCULATED;
use crate::pivot_show::{key, Key};
use crate::{CalculatedField, CellValue};
use roxmltree::Node;

/// How many slicers a workbook can have.
pub const MAX_SLICERS: usize = 256;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Slicer {
    /// Pivot tables have this number in their list.
    pub id: u32,
    /// What files call it. No other slicer has the same.
    pub name: String,
    pub caption: String,
    /// The column of the source.
    pub field: u32,
    /// The cell under its first corner.
    pub anchor: (u32, u32),
    /// The part of the opened file with its choice.
    pub cache: Option<String>,
    pub changed: bool,
}

/// One card with the items of a field.
#[derive(Debug, Clone, PartialEq)]
pub struct SlicerCard {
    pub id: u32,
    pub caption: String,
    pub field: String,
    /// The sheet that it is on.
    pub sheet: usize,
    pub items: Vec<SlicerItem>,
    /// How many pivot tables it filters.
    pub targets: usize,
    /// Whether some items are left out.
    pub is_filtered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlicerItem {
    /// As the cells show it. It is empty for cells without a value.
    pub name: String,
    pub selected: bool,
    /// Whether a connected pivot table has a value for it with its other filters.
    pub has_data: bool,
}

/// A pivot table that a slicer can filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlicerTarget {
    pub sheet: usize,
    /// The first cell of its report.
    pub cell: (u32, u32),
    /// The sheet and the cell for people.
    pub name: String,
    pub connected: bool,
}

/// Whether one slicer can filter both. They need the same numbers in the file.
pub(crate) fn share_data(a: &PivotSummary, b: &PivotSummary) -> bool {
    let cache = |own: &PivotSummary| own.origin.as_ref().map(|o| o.cache.to_ascii_lowercase());
    a.source.eq_ignore_ascii_case(&b.source) && a.range == b.range && cache(a) == cache(b)
}

impl PivotSummary {
    /// Whether a slicer has this field, so that nobody needs its filter above the report.
    pub(crate) fn is_sliced(&self, field: u32, wb: &Workbook) -> bool {
        !self.slicers.is_empty()
            && wb.sheets.iter().any(|sheet| {
                let mut all = sheet.slicers.iter();
                all.any(|own| own.field == field && self.slicers.contains(&own.id))
            })
    }
}

impl Workbook {
    /// The sheet and the first cell of each pivot table that a slicer filters.
    pub(crate) fn sliced_by(&self, id: u32) -> Vec<(usize, (u32, u32))> {
        let sheets = self.sheets.iter().enumerate();
        sheets
            .flat_map(|(index, sheet)| {
                let own = sheet.summaries.iter();
                let own = own.filter(move |(_, pivot)| pivot.slicers.contains(&id));
                own.map(move |(cell, _)| (index, *cell))
            })
            .collect()
    }

    pub(crate) fn slicer(&self, id: u32) -> Option<(usize, &crate::slicer::Slicer)> {
        let mut sheets = self.sheets.iter().enumerate();
        sheets.find_map(|(index, sheet)| {
            let own = sheet.slicers.iter().find(|own| own.id == id)?;
            Some((index, own))
        })
    }

    /// Whether a save cannot keep all slicers when their parts have to go.
    pub(crate) fn loses_slicers(&self) -> bool {
        let mut all = self.sheets.iter().flat_map(|sheet| &sheet.slicers);
        self.read_slicers.is_empty()
            || self.unread_slicers
            || all.any(|own| self.sliced_by(own.id).is_empty())
    }

    /// Every slicer with its items, in the order of the sheets.
    pub fn slicer_cards(&self) -> Vec<SlicerCard> {
        let sheets = self.sheets.iter().enumerate();
        let all = sheets.flat_map(|(at, sheet)| sheet.slicers.iter().map(move |own| (at, own)));
        all.filter_map(|(sheet, own)| self.slicer_card(sheet, own))
            .collect()
    }

    fn slicer_card(&self, sheet: usize, slicer: &Slicer) -> Option<SlicerCard> {
        let targets = self.sliced_by(slicer.id);
        let pivots = targets
            .iter()
            .filter_map(|(at, cell)| self.sheets[*at].summaries.get(cell));
        let pivots: Vec<&PivotSummary> = pivots.collect();
        let first = *pivots.first()?;
        let source = self.sheets.iter().find(|s| s.name == first.source)?;
        let area = first.range;
        let cell = |r: u32, c: u32| {
            let cell = source.get_cell(r, c);
            cell.map_or(&CellValue::Empty, |cell| &cell.value)
        };
        let chosen = first.filters.get(&slicer.field);
        let chosen = chosen.map_or(&[][..], Vec::as_slice);
        let mut keys: BTreeSet<Key> = BTreeSet::new();
        let mut with_data: BTreeSet<String> = BTreeSet::new();
        for r in area.start_row + 1..=area.end_row {
            let own = cell(r, slicer.field);
            let is_shown = |pivot: &&PivotSummary| {
                let mut others = pivot.filters.iter();
                others.all(|(c, items)| {
                    *c == slicer.field
                        || items.is_empty()
                        || items.contains(&cell(r, *c).to_plain_string())
                })
            };
            if pivots.iter().any(is_shown) {
                with_data.insert(own.to_plain_string());
            }
            keys.insert(key(own));
        }
        let order = crate::pivot_show::places(first.order_of(slicer.field));
        let mut keys: Vec<Key> = keys.into_iter().collect();
        keys.sort_by_key(|own| order.get(own).copied().unwrap_or(usize::MAX));
        let mut names: Vec<String> = Vec::with_capacity(keys.len());
        let mut known = BTreeSet::new();
        for (_, _, name) in keys {
            if known.insert(name.clone()) {
                names.push(name);
            }
        }
        // One that is chosen and gone can still be let go.
        for name in chosen {
            if known.insert(name.clone()) {
                names.push(name.clone());
            }
        }
        let items = names.into_iter().map(|name| SlicerItem {
            selected: chosen.is_empty() || chosen.contains(&name),
            has_data: with_data.contains(&name),
            name,
        });
        Some(SlicerCard {
            id: slicer.id,
            caption: slicer.caption.clone(),
            field: cell(area.start_row, slicer.field).to_plain_string(),
            sheet,
            items: items.collect(),
            targets: pivots.len(),
            is_filtered: !chosen.is_empty(),
        })
    }

    /// Connect the slicers of a file with what they filter. `found` has the sheet of each one,
    /// its element, its cell and the part with its choice.
    pub(crate) fn read_slicer(
        &mut self,
        sheet: usize,
        slicer: Node<'_, '_>,
        anchor: (u32, u32),
        (path, cache): (&str, Node<'_, '_>),
        numbers: &HashMap<String, usize>,
    ) -> Option<()> {
        let name = slicer.attribute("name")?.to_owned();
        let is_taken = |own: &Slicer| own.name.eq_ignore_ascii_case(&name);
        let mut all = self.sheets.iter().flat_map(|sheet| &sheet.slicers);
        if all.clone().count() >= MAX_SLICERS || all.any(is_taken) {
            return None;
        }
        // Those of tables have no such list.
        let list = child(cache, "pivotTables")?;
        let mut targets = Vec::new();
        for node in elements(list) {
            let at = *numbers.get(node.attribute("tabId")?)?;
            let wanted = node.attribute("name")?;
            let mut own = self.sheets.get(at)?.summaries.iter();
            let (cell, _) = own.find(|(_, pivot)| {
                let origin = pivot.origin.as_ref();
                origin.is_some_and(|origin| origin.name == wanted)
            })?;
            targets.push((at, *cell));
        }
        let (at, cell) = targets.first()?;
        let first = self.sheets[*at].summaries.get(cell)?;
        let field = cache.attribute("sourceName")?;
        let field = crate::xml_text::from_file(field).into_owned();
        let source = self.sheets.iter().find(|s| s.name == first.source)?;
        let MergedRange {
            start_row,
            start_col,
            end_col,
            ..
        } = first.range;
        let field = (start_col..=end_col).find(|c| {
            let cell = source.get_cell(start_row, *c);
            cell.is_some_and(|cell| cell.value.to_plain_string() == field)
        })?;
        for (at, cell) in &targets {
            if !share_data(first, self.sheets[*at].summaries.get(cell)?) {
                return None;
            }
        }
        let id = self.free_slicer();
        let caption = slicer.attribute("caption").unwrap_or(&name).to_owned();
        for (at, cell) in targets {
            if let Some(pivot) = self.sheets[at].summaries.get_mut(&cell) {
                pivot.slicers.push(id);
            }
        }
        self.read_slicers.push(name.clone());
        self.sheets[sheet].slicers.push(Slicer {
            id,
            name,
            caption,
            field,
            anchor,
            cache: Some(path.to_owned()),
            changed: false,
        });
        Some(())
    }

    /// A number that no slicer has.
    pub(crate) fn free_slicer(&self) -> u32 {
        let own = self.sheets.iter().flat_map(|sheet| {
            let slicers = sheet.slicers.iter().map(|own| own.id);
            // A pivot table can still have the number of one that went with its sheet.
            let lists = sheet.summaries.values();
            slicers.chain(lists.flat_map(|pivot| pivot.slicers.iter().copied()))
        });
        own.max().unwrap_or(0).saturating_add(1)
    }
}

/// The values of one field, and the place of each.
pub(crate) type Shared = (HashMap<Key, usize>, Vec<CellValue>);

/// The numbers of new pivot tables, as a file needs them.
pub(crate) struct Cache {
    members: Vec<(usize, (u32, u32))>,
    /// The number of the first report that was written with it.
    pub number: Option<usize>,
    /// The fields that a formula makes, each with a name of its own.
    pub calculated: Vec<CalculatedField>,
    /// The same fields with the names that the reports have for them.
    known: Vec<CalculatedField>,
    /// The fields whose items are listed.
    pub shared: BTreeMap<u32, Shared>,
}

impl Cache {
    /// The place of a field in the file.
    pub fn number_of(&self, pivot: &PivotSummary, field: u32) -> u32 {
        let own = field.checked_sub(CALCULATED);
        let own = own.and_then(|at| pivot.calculated.get(at as usize));
        let at = own.and_then(|own| self.known.iter().position(|known| known == own));
        match at {
            Some(at) => pivot.range.end_col - pivot.range.start_col + 1 + at as u32,
            None => pivot.number_of(field),
        }
    }
}

/// All of them. Reports with slicers over the same cells have one together.
pub(crate) struct Caches(Vec<Cache>);

impl Caches {
    pub fn of(wb: &Workbook) -> Self {
        let mut all: Vec<Cache> = Vec::new();
        let pivot = |(at, cell): &(usize, (u32, u32))| &wb.sheets[*at].summaries[cell];
        for (at, sheet) in wb.sheets.iter().enumerate() {
            for (cell, own) in sheet.summaries.iter().filter(|(_, p)| p.origin.is_none()) {
                let fits = |cache: &&mut Cache| {
                    let first = pivot(&cache.members[0]);
                    !own.slicers.is_empty() && !first.slicers.is_empty() && share_data(own, first)
                };
                match all.iter_mut().find(fits) {
                    Some(cache) => cache.members.push((at, *cell)),
                    None => all.push(Cache {
                        members: vec![(at, *cell)],
                        number: None,
                        calculated: Vec::new(),
                        known: Vec::new(),
                        shared: BTreeMap::new(),
                    }),
                }
            }
        }
        for cache in &mut all {
            let pivots: Vec<&PivotSummary> = cache.members.iter().map(pivot).collect();
            for field in pivots.iter().flat_map(|own| &own.calculated) {
                if cache.known.contains(field) {
                    continue;
                }
                let mut new = field.clone();
                let mut next = 2;
                let is_taken = |name: &str, all: &[CalculatedField]| {
                    let name = name.to_lowercase();
                    all.iter().any(|own| own.name.to_lowercase() == name)
                };
                while is_taken(&new.name, &cache.calculated) {
                    new.name = format!("{} {next}", field.name);
                    next += 1;
                }
                cache.calculated.push(new);
                cache.known.push(field.clone());
            }
            cache.shared = shared(wb, &pivots);
        }
        Self(all)
    }

    pub fn find(&mut self, member: (usize, (u32, u32))) -> Option<&mut Cache> {
        let mut all = self.0.iter_mut();
        all.find(|cache| cache.members.contains(&member))
    }
}

fn shared(wb: &Workbook, pivots: &[&PivotSummary]) -> BTreeMap<u32, Shared> {
    let mut shared = BTreeMap::new();
    let Some(first) = pivots.first() else {
        return shared;
    };
    let Some(source) = wb.sheets.iter().find(|s| s.name == first.source) else {
        return shared;
    };
    let a = first.range;
    for c in a.start_col..=a.end_col {
        let compared: Vec<_> = pivots
            .iter()
            .flat_map(|own| crate::pivot_show::items_of(&own.measures, c))
            .collect();
        // Items are only listed if something about them is not the usual.
        let has_items = !compared.is_empty()
            || pivots.iter().any(|own| {
                own.filters.contains_key(&c) || !own.order_of(c).is_empty() || own.is_sliced(c, wb)
            });
        if !has_items {
            continue;
        }
        let mut ids = HashMap::new();
        let mut values = Vec::new();
        let cells = (a.start_row + 1..=a.end_row).map(|r| {
            let cell = source.get_cell(r, c);
            cell.map_or(&CellValue::Empty, |cell| &cell.value)
        });
        let ordered = pivots.iter().flat_map(|own| own.order_of(c));
        // Items that left keep their places, and the kind of value they are.
        for v in cells.chain(ordered) {
            if let Entry::Vacant(slot) = ids.entry(key(v)) {
                slot.insert(values.len());
                values.push(v.clone());
            }
        }
        // Values can be compared with an item that is gone.
        for item in compared {
            if item.found_in(ids.keys()).is_some() {
                continue;
            }
            if let Some(gone) = item.value() {
                ids.insert(key(&gone), values.len());
                values.push(gone);
            }
        }
        shared.insert(c, (ids, values));
    }
    shared
}
