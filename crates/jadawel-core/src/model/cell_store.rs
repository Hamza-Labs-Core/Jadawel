// SPDX-License-Identifier: MPL-2.0
//! The cells of a sheet, row by row, in pages that copies of the sheet share.
//!
//! A copy is made for every edit, for the history and for what reads in the background. It
//! only takes a list of pages, and a change copies the one page it is in. Two copies are
//! compared by the pages that they do not share, so an edit of a million cells costs as much
//! as one of a thousand. A page holds the cells that are there and no empty places: one in
//! the last row and column of a sheet takes as much room as any other.
//!
//! Most cells of a large sheet are a value and a format. A page of such cells keeps only
//! these, which is a sixth of the room or less. It makes whole cells when somebody asks for
//! a reference to one, and keeps them until [`CellStore::pack`]. What goes through a sheet of
//! any size uses [`CellStore::scan`], which makes one cell at a time.
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::{Bound, Index, RangeBounds};
use std::sync::{Arc, OnceLock};

use super::{Cell, CellValue};

/// Row and column.
pub type CellKey = (u32, u32);

/// The most cells of a page.
const PAGE_CELLS: usize = 512;

/// Whether a cell has anything besides a value and a format.
fn is_busy(cell: &Cell) -> bool {
    cell.formula.is_some()
        || cell.hyperlink.is_some()
        || cell.array_range.is_some()
        || cell.spill.is_some()
        || cell.picture.is_some()
        || cell.worked_out.0
        || cell.worked_out.1
        || cell.inputs.0 != 0
}

/// About how many bytes the history needs for a cell with this value and nothing else.
fn value_bytes(value: &CellValue) -> usize {
    let value = match value {
        CellValue::Text(text) => text.len(),
        CellValue::RichText(runs) => runs
            .iter()
            .map(|run| 48 + run.text.len() + run.font.as_ref().map_or(0, |font| font.family.len()))
            .sum(),
        _ => 0,
    };
    128 + value
}

/// About how many bytes the history needs for a cell.
fn approx_bytes(cell: &Cell) -> usize {
    let link = cell.hyperlink.as_ref().map_or(0, |link| link.bytes());
    value_bytes(&cell.value) + link + cell.formula.as_ref().map_or(0, |formula| formula.len())
}

/// What the cells of a page have in common, so that nobody has to look at all of them.
#[derive(Debug)]
struct Summary {
    /// The places of those that are more than a value and a format.
    busy: Vec<u16>,
    max_col: u32,
    bytes: usize,
}

#[derive(Debug)]
enum Values {
    Empty,
    Numbers(Box<[f64]>),
    Any(Box<[CellValue]>),
}

#[derive(Debug)]
enum Styles {
    Same(usize),
    Each(Box<[u32]>),
}

/// Cells that are nothing but a value and a format.
#[derive(Debug)]
struct Packed {
    values: Values,
    styles: Styles,
}

impl Packed {
    /// The cells come back if they have a format with a number that is too large.
    fn of(cells: Vec<Cell>) -> Result<Self, Vec<Cell>> {
        let first = cells.first().map_or(0, |cell| cell.style_id);
        let styles = if cells.iter().all(|cell| cell.style_id == first) {
            Styles::Same(first)
        } else {
            let styles = cells.iter().map(|cell| u32::try_from(cell.style_id).ok());
            match styles.collect() {
                Some(styles) => Styles::Each(styles),
                None => return Err(cells),
            }
        };
        let number = |cell: &Cell| match cell.value {
            CellValue::Number(number) => Some(number),
            _ => None,
        };
        let values = if cells.iter().all(|cell| cell.value.is_empty()) {
            Values::Empty
        } else if let Some(numbers) = cells.iter().map(number).collect() {
            Values::Numbers(numbers)
        } else {
            Values::Any(cells.into_iter().map(|cell| cell.value).collect())
        };
        Ok(Self { values, styles })
    }

    fn cell(&self, at: usize) -> Cell {
        Cell {
            value: match &self.values {
                Values::Empty => CellValue::Empty,
                Values::Numbers(numbers) => CellValue::Number(numbers[at]),
                Values::Any(values) => values[at].clone(),
            },
            style_id: match &self.styles {
                Styles::Same(style) => *style,
                Styles::Each(styles) => styles[at] as usize,
            },
            ..Cell::default()
        }
    }

    fn bytes(&self, count: usize) -> usize {
        match &self.values {
            Values::Any(values) => values.iter().map(value_bytes).sum(),
            _ => count * value_bytes(&CellValue::Empty),
        }
    }
}

/// Cells next to each other, never none. They are in one of the two forms, or in both if
/// somebody needed the whole cells of a page that is packed.
#[derive(Debug)]
struct Page {
    keys: Vec<CellKey>,
    packed: Option<Packed>,
    full: OnceLock<Vec<Cell>>,
    /// Made when it is needed, and gone with the next change.
    summary: OnceLock<Summary>,
}

impl Clone for Page {
    fn clone(&self) -> Self {
        // Only a page that is about to change is copied.
        let cells = (0..self.keys.len()).map(|at| self.cell(at).into_owned());
        Self::new(self.keys.clone(), cells.collect())
    }
}

impl Page {
    fn new(keys: Vec<CellKey>, cells: Vec<Cell>) -> Self {
        Self {
            keys,
            packed: None,
            full: cells.into(),
            summary: OnceLock::new(),
        }
    }

    /// The whole cells, which stay in memory from now on.
    fn cells(&self) -> &[Cell] {
        self.full.get_or_init(|| {
            let packed = self.packed.iter();
            let cells = packed.flat_map(|page| (0..self.keys.len()).map(move |at| page.cell(at)));
            cells.collect()
        })
    }

    /// One cell, which is made for this if the page is packed.
    fn cell(&self, at: usize) -> Cow<'_, Cell> {
        match (self.full.get(), &self.packed) {
            (None, Some(packed)) => Cow::Owned(packed.cell(at)),
            _ => Cow::Borrowed(&self.cells()[at]),
        }
    }

    /// The places and the whole cells for a change.
    fn change(&mut self) -> (&mut Vec<CellKey>, &mut Vec<Cell>) {
        self.summary.take();
        self.cells();
        self.packed = None;
        let cells = self.full.get_mut().expect("the cells were just made");
        (&mut self.keys, cells)
    }

    /// Keep only values and formats, if the cells have nothing else.
    fn pack(&mut self) {
        if self.packed.is_none() && self.summary().busy.is_empty() {
            match Packed::of(self.full.take().unwrap_or_default()) {
                Ok(packed) => self.packed = Some(packed),
                Err(cells) => self.full = cells.into(),
            }
            self.keys.shrink_to_fit();
        } else if self.packed.is_some() {
            self.full.take();
        }
    }

    fn summary(&self) -> &Summary {
        self.summary.get_or_init(|| {
            let max_col = self.keys.iter().map(|key| key.1).max().unwrap_or(0);
            if let Some(packed) = &self.packed {
                return Summary {
                    busy: Vec::new(),
                    max_col,
                    bytes: packed.bytes(self.keys.len()),
                };
            }
            let busy = (0..).zip(self.cells()).filter(|(_, cell)| is_busy(cell));
            Summary {
                busy: busy.map(|(at, _): (u16, _)| at).collect(),
                max_col,
                bytes: self.cells().iter().map(approx_bytes).sum(),
            }
        })
    }
}

#[derive(Debug, Clone)]
struct Slot {
    /// The first key of the page.
    first: CellKey,
    page: Arc<Page>,
}

type PageMut<'a> = std::iter::Zip<std::slice::Iter<'a, CellKey>, std::slice::IterMut<'a, Cell>>;
type PageOwned = std::iter::Zip<std::vec::IntoIter<CellKey>, std::vec::IntoIter<Cell>>;

impl Slot {
    fn new(keys: Vec<CellKey>, cells: Vec<Cell>) -> Self {
        Self {
            first: keys[0],
            page: Arc::new(Page::new(keys, cells)),
        }
    }

    /// The places and cells of the page for a change, which no other copy sees.
    fn change(&mut self) -> (&mut Vec<CellKey>, &mut Vec<Cell>) {
        Arc::make_mut(&mut self.page).change()
    }

    /// See [`Page::pack`]. A page that somebody else has too stays as it is.
    fn pack(&mut self) {
        if let Some(page) = Arc::get_mut(&mut self.page) {
            page.pack();
        }
    }

    fn cells_mut(&mut self) -> PageMut<'_> {
        let (keys, cells) = self.change();
        keys.iter().zip(cells.iter_mut())
    }

    fn into_cells(self) -> PageOwned {
        let mut page = Arc::unwrap_or_clone(self.page);
        let (keys, cells) = page.change();
        let (keys, cells) = (std::mem::take(keys), std::mem::take(cells));
        keys.into_iter().zip(cells)
    }
}

/// A sorted map from row and column to cells, with the functions of a
/// [`std::collections::BTreeMap`]. A copy costs next to nothing.
#[derive(Clone, Default)]
pub struct CellStore {
    pages: Vec<Slot>,
    len: usize,
}

impl CellStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Page and place of a cell, or where it would go.
    fn locate(&self, key: &CellKey) -> Result<(usize, usize), (usize, usize)> {
        let after = self.pages.partition_point(|slot| slot.first <= *key);
        let Some(page) = after.checked_sub(1) else {
            return Err((0, 0));
        };
        match self.pages[page].page.keys.binary_search(key) {
            Ok(at) => Ok((page, at)),
            Err(at) => Err((page, at)),
        }
    }

    pub fn get(&self, key: &CellKey) -> Option<&Cell> {
        let (page, at) = self.locate(key).ok()?;
        Some(&self.pages[page].page.cells()[at])
    }

    /// The same, without whole cells for the rest of its page. This is for what looks at many
    /// cells in no order.
    pub fn look(&self, key: &CellKey) -> Option<Cow<'_, Cell>> {
        let (page, at) = self.locate(key).ok()?;
        Some(self.pages[page].page.cell(at))
    }

    /// The cell for a change, also if nothing changes then.
    pub fn get_mut(&mut self, key: &CellKey) -> Option<&mut Cell> {
        let (page, at) = self.locate(key).ok()?;
        Some(&mut self.pages[page].change().1[at])
    }

    pub fn contains_key(&self, key: &CellKey) -> bool {
        self.locate(key).is_ok()
    }

    /// Put a cell in its place and return the one that was there.
    pub fn insert(&mut self, key: CellKey, cell: Cell) -> Option<Cell> {
        let (mut page, mut at) = match self.locate(&key) {
            Ok((page, at)) => {
                let old = &mut self.pages[page].change().1[at];
                return Some(std::mem::replace(old, cell));
            }
            Err(place) => place,
        };
        self.len += 1;
        let size = |slot: &Slot| slot.page.keys.len();
        match self.pages.get(page).map(size) {
            None => {
                self.pages.push(Slot::new(vec![key], vec![cell]));
                return None;
            }
            // Cells that come in order fill one page after the other.
            Some(len) if len >= PAGE_CELLS && at == len => {
                self.pages[page].pack();
                page += 1;
                at = 0;
                if self
                    .pages
                    .get(page)
                    .is_none_or(|next| size(next) >= PAGE_CELLS)
                {
                    self.pages.insert(page, Slot::new(vec![key], vec![cell]));
                    return None;
                }
            }
            Some(len) if len >= PAGE_CELLS => {
                let (keys, cells) = self.pages[page].change();
                let half = len / 2;
                let rest = Slot::new(keys.split_off(half), cells.split_off(half));
                self.pages.insert(page + 1, rest);
                if at > half {
                    page += 1;
                    at -= half;
                }
            }
            Some(_) => {}
        }
        let slot = &mut self.pages[page];
        let (keys, cells) = slot.change();
        keys.insert(at, key);
        cells.insert(at, cell);
        slot.first = slot.first.min(key);
        None
    }

    pub fn remove(&mut self, key: &CellKey) -> Option<Cell> {
        let (page, at) = self.locate(key).ok()?;
        self.len -= 1;
        if self.pages[page].page.keys.len() == 1 {
            return self
                .pages
                .remove(page)
                .into_cells()
                .next()
                .map(|(_, cell)| cell);
        }
        let (keys, cells) = self.pages[page].change();
        keys.remove(at);
        let cell = cells.remove(at);
        let first = keys[0];
        self.pages[page].first = first;
        Some(cell)
    }

    /// Keep the cells for which this is true. All of them may be changed.
    pub fn retain(&mut self, mut keep: impl FnMut(&CellKey, &mut Cell) -> bool) {
        let cells = std::mem::take(self).into_iter();
        *self = cells
            .filter_map(|(key, mut cell)| keep(&key, &mut cell).then_some((key, cell)))
            .collect();
    }

    /// Take back the room of whole cells that somebody needed, and pack the pages that
    /// changed. Those that another copy has too stay as they are.
    pub(crate) fn pack(&mut self) {
        self.pages.iter_mut().for_each(Slot::pack);
    }

    /// The same cells as [`Self::iter`], made one after the other where the pages are packed.
    /// Afterwards a sheet takes no more room than before.
    pub fn scan(&self) -> CellScan<'_> {
        self.scan_range(..)
    }

    /// [`Self::scan`] for the cells of [`Self::range`].
    pub fn scan_range(&self, range: impl RangeBounds<CellKey>) -> CellScan<'_> {
        CellScan(self.range(range))
    }

    pub fn iter(&self) -> CellIter<'_> {
        CellIter {
            range: self.range(..),
            left: self.len,
        }
    }

    pub fn keys(&self) -> CellKeys<'_> {
        CellKeys(self.iter())
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = &Cell> + ExactSizeIterator + Clone {
        self.iter().map(|(_, cell)| cell)
    }

    /// Every cell for a change. This copies all pages that somebody else has too, so use
    /// [`Self::busy_mut`] for what only concerns formulas and links.
    pub fn iter_mut(&mut self) -> CellIterMut<'_> {
        CellIterMut {
            pages: self.pages.iter_mut(),
            now: None,
        }
    }

    /// See [`Self::iter_mut`].
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Cell> {
        self.iter_mut().map(|(_, cell)| cell)
    }

    /// The cells from one place to another, in the order of rows and then columns.
    pub fn range(&self, range: impl RangeBounds<CellKey>) -> CellRange<'_> {
        let front = match range.start_bound() {
            Bound::Unbounded => (0, 0),
            Bound::Included(key) => self.place(key, false),
            Bound::Excluded(key) => self.place(key, true),
        };
        let back = match range.end_bound() {
            Bound::Unbounded => (self.pages.len(), 0),
            Bound::Included(key) => self.place(key, true),
            Bound::Excluded(key) => self.place(key, false),
        };
        CellRange {
            pages: &self.pages,
            front,
            back,
        }
    }

    /// The first place with this key or a later one, or only with a later one.
    fn place(&self, key: &CellKey, after: bool) -> (usize, usize) {
        let (page, at) = match self.locate(key) {
            Ok((page, at)) => (page, at + usize::from(after)),
            Err(place) => place,
        };
        match self.pages.get(page) {
            Some(slot) if at >= slot.page.keys.len() => (page + 1, 0),
            _ => (page, at),
        }
    }

    pub fn last_key_value(&self) -> Option<(&CellKey, &Cell)> {
        self.iter().next_back()
    }

    /// The cells with more than a value and a format, such as all formulas and links. Pages
    /// without any are passed over.
    pub fn busy(&self) -> impl DoubleEndedIterator<Item = (&CellKey, &Cell)> + Clone {
        self.pages.iter().flat_map(|slot| {
            let page = &*slot.page;
            let places = page.summary().busy.iter().map(|&at| usize::from(at));
            places.map(move |at| (&page.keys[at], &page.cells()[at]))
        })
    }

    /// The same for a change. Pages without any stay as they are.
    pub fn busy_mut(&mut self) -> impl Iterator<Item = (&CellKey, &mut Cell)> {
        self.pages
            .iter_mut()
            .filter(|slot| !slot.page.summary().busy.is_empty())
            .flat_map(Slot::cells_mut)
            .filter(|(_, cell)| is_busy(cell))
    }

    /// The last row and the last column with a cell, or zeros.
    pub fn extent(&self) -> (u32, u32) {
        let row = self.keys().next_back().map_or(0, |key| key.0);
        let cols = self.pages.iter().map(|slot| slot.page.summary().max_col);
        (row, cols.max().unwrap_or(0))
    }

    /// About how many bytes the history needs for all cells.
    pub(crate) fn approx_bytes(&self) -> usize {
        let pages = self.pages.iter().map(|slot| slot.page.summary().bytes);
        pages.fold(0, usize::saturating_add)
    }

    /// The pages that the other one does not share.
    fn own_pages<'a>(&'a self, other: &Self) -> impl Iterator<Item = &'a Page> {
        let shared: HashSet<*const Page> = other
            .pages
            .iter()
            .map(|slot| Arc::as_ptr(&slot.page))
            .collect();
        let pages = self.pages.iter().map(|slot| &slot.page);
        pages
            .filter(move |page| !shared.contains(&Arc::as_ptr(page)))
            .map(|page| &**page)
    }

    /// The cells that the other one may not have, or may have with something else in them:
    /// those of the pages that they do not share.
    pub(crate) fn apart<'a>(
        &'a self,
        other: &Self,
    ) -> impl Iterator<Item = (&'a CellKey, Cow<'a, Cell>)> {
        self.own_pages(other).flat_map(|page| {
            let keys = page.keys.iter().enumerate();
            keys.map(move |(at, key)| (key, page.cell(at)))
        })
    }

    /// How many pages of these cells the other one does not share. A copy shares them all
    /// until one of the two changes.
    pub fn pages_apart(&self, other: &Self) -> usize {
        self.own_pages(other).count()
    }
}

impl std::fmt::Debug for CellStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.scan()).finish()
    }
}

impl PartialEq for CellStore {
    fn eq(&self, other: &Self) -> bool {
        let is_shared = |(a, b): (&Slot, &Slot)| Arc::ptr_eq(&a.page, &b.page);
        self.len == other.len
            && (self.pages.len() == other.pages.len()
                && self.pages.iter().zip(&other.pages).all(is_shared)
                || self.scan().eq(other.scan()))
    }
}

impl Index<&CellKey> for CellStore {
    type Output = Cell;

    fn index(&self, key: &CellKey) -> &Cell {
        self.get(key).expect("no cell at this place")
    }
}

impl Extend<(CellKey, Cell)> for CellStore {
    fn extend<T: IntoIterator<Item = (CellKey, Cell)>>(&mut self, cells: T) {
        // Those that come too late for their place are put in order first. Of two for the
        // same place the last one counts.
        let mut late = Vec::new();
        let mut last = self.keys().next_back().copied();
        for (key, cell) in cells {
            if last.is_none_or(|last| last < key) {
                last = Some(key);
                self.insert(key, cell);
            } else {
                late.push((key, cell));
            }
        }
        late.sort_by_key(|(key, _)| *key);
        for (key, cell) in late {
            self.insert(key, cell);
        }
    }
}

impl FromIterator<(CellKey, Cell)> for CellStore {
    fn from_iter<T: IntoIterator<Item = (CellKey, Cell)>>(cells: T) -> Self {
        let mut store = Self::default();
        store.extend(cells);
        store
    }
}

/// Some of the cells in order.
#[derive(Clone)]
pub struct CellRange<'a> {
    pages: &'a [Slot],
    /// Page and place of the next cell. The place is always one that is there, or the first
    /// one of the page after the last.
    front: (usize, usize),
    /// The same for the place after the last cell.
    back: (usize, usize),
}

impl<'a> CellRange<'a> {
    /// The page of the next cell, and the place of the cell in it.
    fn step(&mut self) -> Option<(&'a Page, usize)> {
        if self.front >= self.back {
            return None;
        }
        let (index, at) = self.front;
        let page = &*self.pages[index].page;
        self.front = if at + 1 < page.keys.len() {
            (index, at + 1)
        } else {
            (index + 1, 0)
        };
        Some((page, at))
    }

    /// The same from the other end.
    fn step_back(&mut self) -> Option<(&'a Page, usize)> {
        if self.front >= self.back {
            return None;
        }
        let (index, at) = match self.back {
            (index, 0) => (index - 1, self.pages[index - 1].page.keys.len() - 1),
            (index, at) => (index, at - 1),
        };
        self.back = (index, at);
        Some((&*self.pages[index].page, at))
    }
}

impl<'a> Iterator for CellRange<'a> {
    type Item = (&'a CellKey, &'a Cell);

    fn next(&mut self) -> Option<Self::Item> {
        let (page, at) = self.step()?;
        Some((&page.keys[at], &page.cells()[at]))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        if self.front >= self.back {
            return (0, Some(0));
        }
        if self.front.0 == self.back.0 {
            let left = self.back.1 - self.front.1;
            return (left, Some(left));
        }
        (
            self.pages[self.front.0].page.keys.len() - self.front.1,
            None,
        )
    }
}

impl DoubleEndedIterator for CellRange<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let (page, at) = self.step_back()?;
        Some((&page.keys[at], &page.cells()[at]))
    }
}

/// Some of the cells in order, see [`CellStore::scan`].
#[derive(Clone)]
pub struct CellScan<'a>(CellRange<'a>);

impl<'a> Iterator for CellScan<'a> {
    type Item = (&'a CellKey, Cow<'a, Cell>);

    fn next(&mut self) -> Option<Self::Item> {
        let (page, at) = self.0.step()?;
        Some((&page.keys[at], page.cell(at)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl DoubleEndedIterator for CellScan<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let (page, at) = self.0.step_back()?;
        Some((&page.keys[at], page.cell(at)))
    }
}

/// The places of all cells in order. No cell is made for this.
#[derive(Clone)]
pub struct CellKeys<'a>(CellIter<'a>);

impl<'a> Iterator for CellKeys<'a> {
    type Item = &'a CellKey;

    fn next(&mut self) -> Option<Self::Item> {
        let (page, at) = self.0.range.step()?;
        self.0.left -= 1;
        Some(&page.keys[at])
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl DoubleEndedIterator for CellKeys<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let (page, at) = self.0.range.step_back()?;
        self.0.left -= 1;
        Some(&page.keys[at])
    }
}

impl ExactSizeIterator for CellKeys<'_> {}

/// All cells in order.
#[derive(Clone)]
pub struct CellIter<'a> {
    range: CellRange<'a>,
    left: usize,
}

impl<'a> Iterator for CellIter<'a> {
    type Item = (&'a CellKey, &'a Cell);

    fn next(&mut self) -> Option<Self::Item> {
        let next = self.range.next();
        self.left -= usize::from(next.is_some());
        next
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl DoubleEndedIterator for CellIter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let next = self.range.next_back();
        self.left -= usize::from(next.is_some());
        next
    }
}

impl ExactSizeIterator for CellIter<'_> {}

/// All cells in order, for a change.
pub struct CellIterMut<'a> {
    pages: std::slice::IterMut<'a, Slot>,
    now: Option<PageMut<'a>>,
}

impl<'a> Iterator for CellIterMut<'a> {
    type Item = (&'a CellKey, &'a mut Cell);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(cell) = self.now.as_mut().and_then(Iterator::next) {
                return Some(cell);
            }
            self.now = Some(self.pages.next()?.cells_mut());
        }
    }
}

/// All cells in order, taken out of the store.
pub struct CellIntoIter {
    pages: std::vec::IntoIter<Slot>,
    now: Option<PageOwned>,
    left: usize,
}

impl Iterator for CellIntoIter {
    type Item = (CellKey, Cell);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(cell) = self.now.as_mut().and_then(Iterator::next) {
                self.left -= 1;
                return Some(cell);
            }
            self.now = Some(self.pages.next()?.into_cells());
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for CellIntoIter {}

impl IntoIterator for CellStore {
    type Item = (CellKey, Cell);
    type IntoIter = CellIntoIter;

    fn into_iter(self) -> CellIntoIter {
        CellIntoIter {
            pages: self.pages.into_iter(),
            now: None,
            left: self.len,
        }
    }
}

impl<'a> IntoIterator for &'a CellStore {
    type Item = (&'a CellKey, &'a Cell);
    type IntoIter = CellIter<'a>;

    fn into_iter(self) -> CellIter<'a> {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut CellStore {
    type Item = (&'a CellKey, &'a mut Cell);
    type IntoIter = CellIterMut<'a>;

    fn into_iter(self) -> CellIterMut<'a> {
        self.iter_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn cell(number: u32) -> Cell {
        Cell {
            value: CellValue::Number(f64::from(number)),
            ..Cell::default()
        }
    }

    /// The same numbers each time, in no order that shows.
    fn mixed(seed: &mut u32) -> u32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *seed >> 8
    }

    fn check(store: &CellStore, map: &BTreeMap<CellKey, Cell>) {
        assert_eq!(store.len(), map.len());
        assert!(store.iter().eq(map.iter()) && store.iter().rev().eq(map.iter().rev()));
        let sizes = store.pages.iter().map(|slot| slot.page.keys.len());
        assert!(sizes.clone().all(|size| (1..=PAGE_CELLS).contains(&size)));
        assert_eq!(sizes.sum::<usize>(), map.len());
        let is_first = |slot: &Slot| slot.first == slot.page.keys[0];
        assert!(store.pages.iter().all(is_first));
        let cols = map.keys().map(|key| key.1).max().unwrap_or(0);
        let row = map.keys().next_back().map_or(0, |key| key.0);
        assert_eq!(store.extent(), (row, cols));
    }

    #[test]
    fn it_does_what_a_sorted_map_does() {
        let (mut store, mut map) = (CellStore::new(), BTreeMap::new());
        let mut seed = 7;
        for round in 0..30_000_u32 {
            let key = (mixed(&mut seed) % 200, mixed(&mut seed) % 40);
            match round % 3 {
                0 | 1 => assert_eq!(store.insert(key, cell(round)), map.insert(key, cell(round))),
                _ => assert_eq!(store.remove(&key), map.remove(&key)),
            }
            assert_eq!(store.get(&key), map.get(&key));
            if round % 5_000 == 0 {
                check(&store, &map);
            }
        }
        check(&store, &map);
        for _ in 0..2_000 {
            let mut place = || (mixed(&mut seed) % 210, mixed(&mut seed) % 45);
            let (a, b) = (place(), place());
            let (a, b) = (a.min(b), a.max(b));
            assert!(store.range(a..=b).eq(map.range(a..=b)));
            assert!(store.range(a..b).rev().eq(map.range(a..b).rev()));
            assert!(store.range(..=b).next_back() == map.range(..=b).next_back());
            assert!(store.range(b..).next() == map.range(b..).next());
            // From both ends at once.
            let (mut both, mut same) = (store.range(a..=b), map.range(a..=b));
            while let Some(next) = both.next() {
                assert_eq!(Some(next), same.next());
                assert_eq!(both.next_back(), same.next_back());
            }
            assert_eq!(same.next(), None);
        }
        assert_eq!(store.range((5, 0)..=(4, 0)).next(), None);

        store.retain(|key, cell| {
            cell.style_id = 1;
            key.1 % 2 == 0
        });
        map.retain(|key, cell| {
            cell.style_id = 1;
            key.1 % 2 == 0
        });
        check(&store, &map);
        assert!(store.clone().into_iter().eq(map.clone()));
        let turned = |(key, cell): (CellKey, Cell)| ((key.1, key.0 / 2), cell);
        store = store.into_iter().map(turned).collect();
        map = map.into_iter().map(turned).collect();
        check(&store, &map);
        for key in map.keys() {
            store.remove(key);
        }
        check(&store, &BTreeMap::new());
    }

    #[test]
    fn a_copy_shares_all_pages_but_the_one_that_changes() {
        let mut store: CellStore = (0..100_000).map(|row| ((row, 0), cell(row))).collect();
        assert_eq!(store.pages.len(), 100_000_usize.div_ceil(PAGE_CELLS));
        let before = store.clone();
        assert_eq!((store.pages_apart(&before), store == before), (0, true));
        store.get_mut(&(50_000, 0)).unwrap().value = CellValue::Bool(true);
        assert_eq!(store.pages_apart(&before), 1);
        assert_eq!(store.apart(&before).count(), PAGE_CELLS);
        assert!(store != before);
        assert_eq!(before[&(50_000, 0)], cell(50_000));
        // The same cells in other pages are still the same.
        let again: CellStore = before
            .iter()
            .map(|(key, cell)| (*key, cell.clone()))
            .collect();
        assert!(again == before && again.pages_apart(&before) > 1);
    }

    #[test]
    fn formulas_are_found_without_looking_at_the_other_pages() {
        let mut store: CellStore = (0..10_000).map(|row| ((row, 3), cell(row))).collect();
        assert_eq!(store.busy().count(), 0);
        let before = store.clone();
        for row in [9_999, 5, 6_000] {
            store.get_mut(&(row, 3)).unwrap().formula = Some("A1".into());
        }
        let rows = |store: &CellStore| store.busy().map(|(key, _)| key.0).collect::<Vec<_>>();
        assert_eq!(rows(&store), [5, 6_000, 9_999]);
        assert_eq!(store.busy().next_back().unwrap().0, &(9_999, 3));
        assert_eq!(store.approx_bytes(), before.approx_bytes() + 6);
        for (_, cell) in store.busy_mut() {
            cell.formula = None;
        }
        assert_eq!((rows(&store).len(), store.pages_apart(&before)), (0, 3));
        assert!(store == before);
    }
}
