// SPDX-License-Identifier: MPL-2.0
//! A workbook that is shared on purpose, in the editor window.
//!
//! The host has signed in and joined the document before it comes here: it brings the
//! session with the checked account, access and document, and the replicated document itself.
//! Nothing here opens a connection, signs in, or looks at a file, and no local open or save
//! gets here. The app has no caller for it yet.
//!
//! Every edit sends the whole workbook along, with everything in its file that no cell shows:
//! comments, paths of queries, scenarios, and parts that Jadawel only keeps. So a workbook that
//! somebody has open never becomes the shared one, not even if its cells say the same. The only
//! source is the package that the host got with the joined document, an [`ApprovedCheckpoint`].
//! It is read here, and has to be for the same session and the same version of the document.
//!
//! What this cannot do: nothing in a package proves where it came from. That the bytes are the
//! ones the server approved for this account is for the host to check before it brings them, as
//! are sign-in, access and transport. What an approved package has besides its cells is shared
//! already, so it stays and goes along. A package is refused if a save as `.xlsx` would leave
//! something of it out, such as macros or a signature, and if it has named views.
//!
//! An edit that was accepted becomes one batch of the session, and the next one waits until
//! the batch is in the store. What the shared document cannot hold, such as a new row or a
//! format, is never told as if it could: the window keeps the edit, takes no more, and says
//! [`SharedState::Recovery`].
use std::collections::{BTreeMap as Map, BTreeSet as Set};

use jadawel_core::edit::Commit;
use jadawel_core::losses::losses_on_save;
use jadawel_core::{parse_bytes, write_xlsx, Cell, SecurityLimits, Workbook};
use maktab_collab::adapters::jadawel::{Cell as Anchor, Id, Location, Sheet as Axes};
use maktab_collab::engine::CollabEngine;
use maktab_collab::semantic::SemanticDoc;
use maktab_desktop::pilot::{Access, Binding, CommittedEdit, Host, Session};
use maktab_protocol::collab::{
    ActionSource, CollabError, Cut, EntityId, Intent, LocalOrigin, PeerId, Stamp, MAX_EXPANDED_OPS,
};
use maktab_protocol::{ActorId, DocumentRole};
use maktab_sdk::mirror::{self, Mirror};
use uuid::Uuid;

use super::*;

/// The most cells that the server takes for one workbook.
const MAX_SHARED_CELLS: usize = 100_000;
/// Axes grow by so many rows or columns, so that not every new row builds them again.
const GROWTH: usize = 256;

/// Why a shared workbook cannot be opened, or a step with it did not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedError {
    /// The account or its access does not allow it.
    Locked,
    /// The shared document cannot hold what is in the workbook or in the edit.
    Unsupported,
    /// The workbook and the shared document do not say the same.
    Mismatch,
    /// An edit waits for the store, or something is being typed or chosen.
    Busy,
    /// The update is for another session, or an older one than what is shown. Or the workbook
    /// is not the one of this session and this version of the document.
    Stale,
    /// Updates before this one are missing. Nothing of it was taken over.
    Gap,
    /// The update cannot be read.
    Corrupt,
    /// An earlier step failed. Join the document again.
    Recovery,
    Store(mirror::Error),
    /// The editor window could not show the workbook.
    Window,
}

impl std::fmt::Display for SharedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SharedError {}

type Done<T = ()> = std::result::Result<T, SharedError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedState {
    Ready,
    /// The last edit is not in the store yet.
    Pending,
    ReadOnly,
    /// The window takes no edits and no updates any more, for this reason.
    Recovery(SharedError),
}

/// The whole workbook of a joined document, as the host got it from there.
///
/// The host vouches for it: it fills this in only with what came over its signed-in connection
/// for this document, and never with a workbook or a file that somebody has open. Nothing here
/// can tell the two apart if they claim the same session and version.
pub struct ApprovedCheckpoint {
    /// The session that the host got it for.
    pub binding: Binding,
    /// The last update that is in it. Only later ones are taken over.
    pub sequence: u64,
    /// The version of the replicated document that it shows.
    pub at: Stamp,
    /// The bytes of the `.xlsx` package, unchanged.
    pub package: Vec<u8>,
}

/// What the host has checked and joined.
pub struct SharedDocument {
    pub session: Session,
    pub checkpoint: ApprovedCheckpoint,
    pub engine: Box<dyn CollabEngine>,
    pub actor: ActorId,
    pub role: DocumentRole,
    /// The preservation manifest of the shared file. It goes along with every edit.
    pub manifest: Vec<u8>,
}

/// The lasting names of the rows and columns of a sheet, in the order of the document.
pub struct AxisOrder {
    pub sheet: EntityId,
    pub rows: Vec<Id>,
    pub cols: Vec<Id>,
}

/// An update of other people that is in the store already.
pub struct RemoteUpdate {
    pub binding: Binding,
    pub sequence: u64,
    /// The update of the replicated document. It may be empty if only the order changed.
    pub delta: Vec<u8>,
    /// The whole workbook after the update. The host vouches for it as it does for an
    /// [`ApprovedCheckpoint`].
    pub projection: Vec<u8>,
    /// Sheets that are not here keep their order.
    pub order: Vec<AxisOrder>,
}

/// A sheet as both sides have it.
struct Grid {
    sheet: EntityId,
    rows: Vec<Id>,
    cols: Vec<Id>,
    /// Every row and column is still where it was first, so its name is its place.
    is_plain: bool,
    cells: Map<String, String>,
    /// Cells that others left without text. The document still counts them.
    blank: Set<String>,
}

pub(super) struct Shared {
    session: Session,
    engine: Box<dyn CollabEngine>,
    actor: ActorId,
    role: DocumentRole,
    manifest: Vec<u8>,
    grids: Vec<Grid>,
    /// Also of sheets that are gone, so that no row of them comes back as another one.
    axes: Map<EntityId, Axes>,
    sequence: u64,
    actions: u64,
    blocked: Option<SharedError>,
}

fn key(row: Id, col: Id) -> String {
    format!("c:{row}:{col}")
}

fn place(key: &str) -> Option<(Id, Id)> {
    let (row, col) = key.strip_prefix("c:")?.split_once(':')?;
    Some((row.parse().ok()?, col.parse().ok()?))
}

fn number(text: &str) -> Option<f64> {
    text.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// Whether a cell of the document means what the workbook has. Others may write a number with
/// more digits than needed.
fn is_same(shared: &str, own: &str) -> bool {
    shared == own
        || number(shared).is_some_and(|n| number(own) == Some(n))
        || (matches!(own, "TRUE" | "FALSE") && shared.eq_ignore_ascii_case(own))
}

/// What the document has for a cell, or `None` for an empty one. Anything that others would
/// read as something else is refused.
fn content(wb: &Workbook, cell: &Cell, is_plain: bool) -> Done<Option<String>> {
    if let Some(formula) = &cell.formula {
        // A reference in it names places, which are not the same for everybody after a move.
        return if is_plain && cell.fixed_array().is_none() {
            Ok(Some(format!("={formula}")))
        } else {
            Err(SharedError::Unsupported)
        };
    }
    match &cell.value {
        CellValue::Empty => Ok(None),
        CellValue::Bool(value) => Ok(Some(if *value { "TRUE" } else { "FALSE" }.into())),
        CellValue::Number(value) => {
            let code = wb.format_code_for(cell.style_id).unwrap_or("General");
            if jadawel_core::numfmt::is_date_time_format(code) || !value.is_finite() {
                return Err(SharedError::Unsupported);
            }
            Ok(Some(value.to_string()))
        }
        CellValue::Text(text) if text.is_empty() => Ok(None),
        CellValue::Text(text) if text.starts_with(['=', '\'']) => Ok(Some(format!("'{text}"))),
        // Text that looks like a number, a date or a truth value.
        CellValue::Text(text) if wb.text_needs_quote_prefix(text) || number(text).is_some() => {
            Err(SharedError::Unsupported)
        }
        CellValue::Text(text) => Ok(Some(text.to_string())),
        CellValue::RichText(_) | CellValue::Error(_) => Err(SharedError::Unsupported),
    }
}

/// Whether all of a workbook may go to everybody who has the document, and comes out of a save
/// whole. This is asked before it is shown, and again before each edit is sent.
fn eligible(wb: &Workbook) -> Done {
    // Everybody would get the named views, which are only for the person who made them.
    if wb.source_format != SourceFormat::Xlsx
        || wb.has_named_views()
        || populated(wb) > MAX_SHARED_CELLS
    {
        return Err(SharedError::Unsupported);
    }
    let losses = losses_on_save(wb);
    if !losses.is_empty() {
        let kinds: Vec<_> = losses.iter().map(|loss| loss.kind).collect();
        tracing::warn!(?kinds, "a shared workbook would lose something when saved");
        return Err(SharedError::Unsupported);
    }
    Ok(())
}

/// Read a package that the host vouches for. This is the only way for a workbook to get here.
fn read_package(package: &[u8]) -> Done<Workbook> {
    let wb = parse_bytes(package, Some("shared.xlsx"), &SecurityLimits::desktop())
        .map_err(|_| SharedError::Corrupt)?;
    let is_whole = wb.truncation_warnings.is_empty()
        && wb.sheets.iter().any(Sheet::is_visible)
        && !wb.sheets.iter().any(|sheet| sheet.truncated);
    if !is_whole {
        return Err(SharedError::Corrupt);
    }
    eligible(&wb)?;
    Ok(wb)
}

/// Whether both are the same version of the same replicated document. The frontier follows
/// from the vector, and may be written in more than one way.
fn is_same_version(a: &Stamp, b: &Stamp) -> bool {
    (a.codec, a.schema, a.epoch) == (b.codec, b.schema, b.epoch) && a.vector == b.vector
}

/// How many cells have something in them, also those that the results of a formula fill.
fn populated(wb: &Workbook) -> usize {
    let cells = wb.sheets.iter().flat_map(|sheet| sheet.cells.values());
    cells
        .filter(|cell| cell.formula.is_some() || cell.value != CellValue::Empty)
        .count()
}

/// Whether the cell only shows a result of a formula in another one.
fn is_result(sheet: &Sheet, row: u32, col: u32) -> bool {
    let area = sheet.filled_by(row, col);
    area.is_some_and(|area| !area.is_anchor(row, col))
}

impl Grid {
    /// Make room for this row and column. Whether the axes are longer now.
    fn reach(&mut self, row: usize, col: usize) -> Done<bool> {
        if row < self.rows.len() && col < self.cols.len() {
            return Ok(false);
        }
        if !self.is_plain {
            // Nobody has given a name to what is behind the last one.
            return Err(SharedError::Unsupported);
        }
        let grow = |axis: &mut Vec<Id>, place: usize, most: u32| {
            let length = (place + 1).next_multiple_of(GROWTH).min(most as usize);
            if length <= place {
                return Err(SharedError::Unsupported);
            }
            axis.extend(axis.len() as Id..length as Id);
            Ok(())
        };
        grow(&mut self.rows, row, MAX_EXCEL_ROWS)?;
        grow(&mut self.cols, col, MAX_EXCEL_COLS)?;
        Ok(true)
    }

    fn key(&self, row: u32, col: u32) -> Done<String> {
        let row = self.rows.get(row as usize);
        let col = self.cols.get(col as usize);
        match (row, col) {
            (Some(&row), Some(&col)) => Ok(key(row, col)),
            _ => Err(SharedError::Unsupported),
        }
    }

    /// Whether the sheet has exactly the cells of the document.
    fn check(&self, wb: &Workbook, sheet: &Sheet) -> Done {
        let filled: Vec<_> = (sheet.cells.busy())
            .filter(|(_, cell)| cell.spill.is_some())
            .filter_map(|(_, cell)| cell.array_range)
            .collect();
        let mut count = 0;
        for (&(row, col), cell) in &sheet.cells {
            if (filled.iter()).any(|area| area.contains(row, col) && !area.is_anchor(row, col)) {
                continue;
            }
            let Some(own) = content(wb, cell, self.is_plain)? else {
                continue;
            };
            let shared = self.cells.get(&self.key(row, col)?);
            if !shared.is_some_and(|shared| is_same(shared, &own)) {
                return Err(SharedError::Mismatch);
            }
            count += 1;
        }
        if count != self.cells.len() {
            return Err(SharedError::Mismatch);
        }
        Ok(())
    }
}

/// The sheets of the document with their order, if the workbook says the same.
fn agree(
    doc: &SemanticDoc,
    wb: &Workbook,
    order: Vec<AxisOrder>,
    before: &[Grid],
) -> Done<Vec<Grid>> {
    if doc.metadata.get("app").map(String::as_str) != Some("jadawel") {
        return Err(SharedError::Unsupported);
    }
    let mut nodes: Vec<_> = doc.nodes.values().collect();
    nodes.sort_by_key(|node| node.order);
    if nodes.len() != wb.sheets.len() {
        return Err(SharedError::Mismatch);
    }
    let mut order: Map<_, _> = (order.into_iter())
        .map(|order| (order.sheet, (order.rows, order.cols)))
        .collect();
    let mut grids = Vec::new();
    for (node, sheet) in nodes.into_iter().zip(&wb.sheets) {
        if node.parent.is_some() || node.node_kind != "sheet" {
            return Err(SharedError::Unsupported);
        }
        let is_rtl = node.attrs.get("dir").is_some_and(|dir| dir == "rtl");
        if node.attrs.get("name") != Some(&sheet.name) || is_rtl != sheet.right_to_left {
            return Err(SharedError::Mismatch);
        }
        let old = before.iter().find(|grid| grid.sheet == node.id);
        let (rows, cols) = (order.remove(&node.id))
            .or_else(|| old.map(|grid| (grid.rows.clone(), grid.cols.clone())))
            .unwrap_or_default();
        let in_place = |axis: &[Id]| axis.iter().enumerate().all(|(at, id)| *id == at as Id);
        let mut grid = Grid {
            sheet: node.id,
            is_plain: in_place(&rows) && in_place(&cols),
            rows,
            cols,
            cells: Map::new(),
            blank: Set::new(),
        };
        let mut last = (0, 0);
        for (name, text) in &node.attrs {
            if let Some((row, col)) = place(name) {
                last = (last.0.max(row), last.1.max(col));
                if text.is_empty() {
                    grid.blank.insert(name.clone());
                } else {
                    grid.cells.insert(name.clone(), text.clone());
                }
            } else if !matches!(name.as_str(), "name" | "dir" | "ref") {
                return Err(SharedError::Unsupported);
            }
        }
        if grid.is_plain {
            // The names are places here.
            let row = usize::try_from(last.0).map_err(|_| SharedError::Unsupported)?;
            let col = usize::try_from(last.1).map_err(|_| SharedError::Unsupported)?;
            if row >= MAX_EXCEL_ROWS as usize || col >= MAX_EXCEL_COLS as usize {
                return Err(SharedError::Unsupported);
            }
            grid.reach(row, col)?;
        }
        grid.check(wb, sheet)?;
        grids.push(grid);
    }
    if !order.is_empty() {
        return Err(SharedError::Mismatch);
    }
    Ok(grids)
}

impl Shared {
    /// Take over the joined document, with the workbook of its checkpoint.
    fn join(document: SharedDocument) -> Done<(Self, Workbook)> {
        let SharedDocument {
            session,
            checkpoint,
            mut engine,
            actor,
            role,
            manifest,
        } = document;
        let binding = session.binding();
        let is_editable = session.access() == Access::Editable;
        if binding.host != Host::Jadawel
            || !matches!(session.access(), Access::Editable | Access::ReadOnly)
            || i64::from(engine.stamp().epoch) != binding.epoch
        {
            return Err(SharedError::Locked);
        }
        if !session.can_close() || engine.is_poisoned() {
            return Err(SharedError::Recovery);
        }
        if manifest.is_empty() {
            return Err(SharedError::Unsupported);
        }
        // An edit must not build on a document that waits for a part of itself.
        let whole = (engine.checkpoint(Cut::Full)).map_err(|_| SharedError::Corrupt)?;
        if whole.pending.is_some() || engine.has_pending_replay() {
            return Err(SharedError::Gap);
        }
        if checkpoint.binding != binding || !is_same_version(&checkpoint.at, &whole.at) {
            return Err(SharedError::Stale);
        }
        // A session that was resumed has the workbook from its store.
        if (session.projection()).is_some_and(|own| own != checkpoint.package.as_slice()) {
            return Err(SharedError::Mismatch);
        }
        let wb = read_package(&checkpoint.package)?;
        let doc = engine.project().map_err(|_| SharedError::Corrupt)?;
        let grids = agree(&doc, &wb, Vec::new(), &[])?;
        if is_editable {
            // Whether the document takes edits of this account, before somebody makes one.
            if !PeerId(binding.peer).is_valid_writer() {
                return Err(SharedError::Locked);
            }
            let origin = origin(binding, actor, role, 0);
            let probe = Intent::SetMetadata {
                key: "app".into(),
                value: Some("jadawel".into()),
            };
            let taken = engine.prepare_transact(origin, probe).is_ok();
            engine.abort_prepared();
            if !taken {
                return Err(SharedError::Locked);
            }
        }
        let mut shared = Self {
            session,
            engine,
            actor,
            role,
            manifest,
            grids: Vec::new(),
            axes: Map::new(),
            sequence: checkpoint.sequence,
            actions: 0,
            blocked: None,
        };
        shared.put(grids)?;
        Ok((shared, wb))
    }

    /// Use these sheets and orders from here on.
    fn put(&mut self, grids: Vec<Grid>) -> Done {
        for grid in &grids {
            bind_axes(&mut self.axes, grid)?;
        }
        self.grids = grids;
        Ok(())
    }

    fn can_edit(&self) -> bool {
        self.blocked.is_none() && self.session.can_edit()
    }

    pub(super) fn can_close(&self) -> bool {
        self.blocked.is_none() && self.session.can_close()
    }

    fn state(&self) -> SharedState {
        match self.blocked {
            Some(reason) => SharedState::Recovery(reason),
            None if !self.session.can_close() => SharedState::Pending,
            None if self.session.can_edit() => SharedState::Ready,
            None => SharedState::ReadOnly,
        }
    }

    /// Hand one accepted edit to the session. An error leaves it with nothing of the edit.
    fn capture(&mut self, wb: &Workbook, cells: &[(usize, u32, u32)]) -> Done {
        if !self.can_edit() {
            return Err(SharedError::Locked);
        }
        let mut changes = Vec::new();
        for &(index, row, col) in cells {
            let sheet = wb.sheets.get(index).ok_or(SharedError::Mismatch)?;
            let grid = self.grids.get_mut(index).ok_or(SharedError::Mismatch)?;
            if grid.reach(row as usize, col as usize)? {
                bind_axes(&mut self.axes, grid)?;
            }
            let own = match sheet.get_cell(row, col) {
                Some(cell) if !is_result(sheet, row, col) => content(wb, cell, grid.is_plain)?,
                _ => None,
            };
            let key = grid.key(row, col)?;
            let is_known = match (grid.cells.get(&key), &own) {
                (Some(shared), Some(own)) => is_same(shared, own),
                (shared, own) => shared.is_none() && own.is_none(),
            };
            if !is_known {
                changes.push((index, key, own));
            }
        }
        if changes.is_empty() {
            return Ok(());
        }
        // What is there after the edit counts: another value in a cell is no new cell.
        let mut count: usize = (self.grids.iter())
            .map(|grid| grid.cells.len() + grid.blank.len())
            .sum();
        for (index, key, own) in &changes {
            let grid = &self.grids[*index];
            match (
                grid.cells.contains_key(key) || grid.blank.contains(key),
                own,
            ) {
                (false, Some(_)) => count += 1,
                (true, None) => count -= 1,
                _ => {}
            }
        }
        if changes.len() >= MAX_EXPANDED_OPS || count > MAX_SHARED_CELLS {
            return Err(SharedError::Unsupported);
        }
        eligible(wb)?;
        let intent = Intent::Compound(
            (changes.iter())
                .map(|(index, key, value)| Intent::SetAttr {
                    id: self.grids[*index].sheet,
                    key: key.clone(),
                    value: value.clone(),
                })
                .collect(),
        );
        let projection = write_xlsx(wb).map_err(|_| SharedError::Unsupported)?;
        self.actions += 1;
        let origin = origin(self.session.binding(), self.actor, self.role, self.actions);
        let prepared = (self.engine.prepare_transact(origin, intent)).map_err(refused)?;
        let edit = CommittedEdit {
            op: prepared.batch.op_id,
            delta: prepared.batch.raw.clone(),
            projection,
            manifest: self.manifest.clone(),
        };
        if let Err(error) = self.session.capture(edit) {
            self.engine.abort_prepared();
            return Err(SharedError::Store(error));
        }
        // The session has the edit from here on, and keeps it for the store.
        (self.engine.commit_prepared(prepared)).map_err(|_| SharedError::Recovery)?;
        for (index, key, value) in changes {
            let grid = &mut self.grids[index];
            grid.blank.remove(&key);
            match value {
                Some(value) => grid.cells.insert(key, value),
                None => grid.cells.remove(&key),
            };
        }
        Ok(())
    }

    /// Put an update in the document, all of it or nothing. The engine keeps what it cannot
    /// use yet, and may have applied a part of it: an edit that is made then would build on
    /// something that the window does not show. So the document goes back to what it was.
    fn import(&mut self, delta: &[u8]) -> Done {
        let before = (self.engine.checkpoint(Cut::Full)).map_err(|_| SharedError::Recovery)?;
        let dropped = self.engine.dropped_waiting_changes();
        let mut applied = self.engine.import(delta);
        while applied.is_ok() && self.engine.has_pending_replay() {
            applied = self.engine.replay_step();
        }
        let error = match applied {
            Ok(applied) if !applied.pending && self.engine.dropped_waiting_changes() == dropped => {
                return Ok(())
            }
            Ok(_) => SharedError::Gap,
            Err(_) => SharedError::Corrupt,
        };
        let is_back = self.engine.restore(&before).is_ok()
            && !self.engine.is_poisoned()
            && self.engine.stamp().vector == before.at.vector;
        if !is_back {
            self.blocked = Some(SharedError::Recovery);
            return Err(SharedError::Recovery);
        }
        Err(error)
    }

    /// Take over an update. After an error that is not [`SharedState::Recovery`] everything
    /// is as before.
    fn receive(&mut self, update: RemoteUpdate) -> Done<Workbook> {
        if self.blocked.is_some() {
            return Err(SharedError::Recovery);
        }
        if update.binding != self.session.binding() || update.sequence <= self.sequence {
            return Err(SharedError::Stale);
        }
        if !self.session.can_close() {
            return Err(SharedError::Busy);
        }
        let book = read_package(&update.projection)?;
        if !update.delta.is_empty() {
            self.import(&update.delta)?;
        }
        // The document has the update now, so a failure cannot be taken back.
        let taken = (self.engine.project())
            .map_err(|_| SharedError::Corrupt)
            .and_then(|doc| agree(&doc, &book, update.order, &self.grids))
            .and_then(|grids| self.put(grids));
        if let Err(reason) = taken {
            self.blocked = Some(reason);
            return Err(reason);
        }
        if !(self.session).apply_remote(update.binding, update.sequence, update.projection) {
            self.blocked = Some(SharedError::Stale);
            return Err(SharedError::Stale);
        }
        self.sequence = update.sequence;
        Ok(book)
    }
}

fn refused(error: CollabError) -> SharedError {
    match error {
        CollabError::PermissionDenied | CollabError::ReusedPeer { .. } => SharedError::Locked,
        CollabError::BudgetExceeded => SharedError::Unsupported,
        _ => SharedError::Recovery,
    }
}

fn origin(binding: Binding, actor: ActorId, role: DocumentRole, action: u64) -> LocalOrigin {
    LocalOrigin {
        doc_id: binding.doc,
        account_id: actor,
        peer: PeerId(binding.peer),
        action_group: Uuid::from_u64_pair(binding.instance, action),
        source: ActionSource::UserEdit,
        role,
    }
}

fn bind_axes(axes: &mut Map<EntityId, Axes>, grid: &Grid) -> Done {
    let (rows, cols) = (grid.rows.clone(), grid.cols.clone());
    let bound = match axes.get_mut(&grid.sheet) {
        Some(axes) => axes.rebind(rows, cols),
        None => Axes::new(grid.sheet.0.as_u128(), rows, cols, grid.cells.len()).map(|new| {
            axes.insert(grid.sheet, new);
        }),
    };
    bound.map_err(|_| SharedError::Mismatch)
}

impl Editor {
    /// Something is typed, chosen or dragged that is not in the workbook yet, also if it does
    /// not fit as it is.
    fn has_open_edit(&self, w: &Window) -> bool {
        w.get_inline_edit()
            || w.get_draft() != w.get_original()
            || !w.get_dialog().is_empty()
            || self.has_open_chart_edit()
            || self.has_changed_rule()
            || self.has_changed_entry()
            // A font or a size without its Enter.
            || !w.global::<crate::CellFormat>().get_waiting_kind().is_empty()
    }

    /// Calculating by command, or changing its options, is a step of its own that the shared
    /// document cannot hold, so it is refused before it changes anything. The formulas still
    /// follow every edit.
    pub(super) fn refuse_calculation(&mut self, w: &Window, kind: &str) -> JadawelError {
        let is_options = kind == "settings";
        // The options do not become available once the edit that waits is stored.
        if !is_options {
            if let Err(held) = self.tell_held() {
                return held;
            }
        }
        let text = match (is_options, w.get_ui_rtl()) {
            (true, true) => "خيارات الحساب غير متاحة في المصنف المشترك.",
            (true, false) => "Calculation options are not available in a shared workbook.",
            (false, true) => "أمر الحساب غير متاح في المصنف المشترك.",
            (false, false) => "Calculate is not available in a shared workbook.",
        };
        self.told = Some(text.into());
        invalid(text)
    }

    /// Hand what was just edited to the shared document, if the workbook is one.
    pub(super) fn capture_commit(&mut self) {
        if self.cloud.is_none() {
            return;
        }
        let commit = self.session.take_commit();
        let Some(shared) = &mut self.cloud else {
            return;
        };
        let captured = match commit {
            Commit::None => Ok(()),
            Commit::Cells(cells) => shared.capture(self.session.workbook(), &cells),
            Commit::Other => Err(SharedError::Unsupported),
        };
        if let Err(reason) = captured {
            tracing::warn!(?reason, "a shared workbook takes no more edits");
            shared.blocked.get_or_insert(reason);
        }
        // The store has every edit, so nothing here is unsaved.
        if shared.can_close() {
            self.session.mark_saved();
        }
        let can_edit = shared.can_edit();
        self.session.hold_edits(!can_edit);
    }

    /// Show whether the workbook can be edited now, and leave what is being typed.
    fn show_shared(&mut self, w: &Window) {
        self.sync_revision(w);
        let is_held = self.session.ensure_editable().is_err();
        w.set_read_only(self.viewport.selection.is_none() || is_held);
    }

    /// Show the workbook of an update in place of this one. `shown` is the open sheet and
    /// `grouped` are those that are typed in together. Others may have moved or deleted them.
    fn show_update(
        &mut self,
        w: &Window,
        book: Workbook,
        shown: Option<EntityId>,
        grouped: &[EntityId],
    ) {
        self.session.adopt(book);
        let sheets = &self.session.workbook().sheets;
        let grids = || self.cloud.iter().flat_map(|shared| &shared.grids);
        let place = |sheet: EntityId| {
            let index = grids().position(|grid| grid.sheet == sheet);
            index.filter(|&index| sheets.get(index).is_some_and(Sheet::is_visible))
        };
        let same = shown.and_then(place);
        let first = sheets.iter().position(Sheet::is_visible);
        self.group = match same {
            Some(_) => grouped.iter().filter_map(|&sheet| place(sheet)).collect(),
            // Another sheet is open now, which nobody chose to type in.
            None => Vec::new(),
        };
        self.sheet = same.or(first).unwrap_or_default();
        // These belong to places or states of the workbook from before.
        self.places.clear();
        self.copied = None;
        self.pick = None;
        self.home = None;
        self.held = None;
        self.brush = None;
        self.names = None;
        self.forget_list();
        // A sheet that is dragged in the list may be at another place now.
        w.global::<crate::SheetTools>().invoke_let_go();
        self.told_picture = None;
        self.selected_shape = None;
        self.charts = charts::State::default();
        self.lay_out();
        self.sync(w);
        self.paint(w);
    }
}

/// The handle of the host for a shared workbook in a window.
pub struct SharedEditor {
    editor: Rc<RefCell<Editor>>,
    window: slint::Weak<Window>,
}

/// Show the workbook of a joined document in this window, as it is in its checkpoint. What the
/// window had before is no part of it. Nothing happens to the window if the workbook and the
/// document do not fit together. Undo starts here.
pub fn bind_shared_workbook(
    win: &Window,
    document: SharedDocument,
    clipboard: Arc<dyn ClipboardProvider>,
) -> Done<SharedEditor> {
    let (shared, wb) = Shared::join(document)?;
    let mut book = EditSession::from_workbook(wb);
    book.start_over();
    let (editor, _) = bind_editor_parts(
        win,
        book,
        None,
        (crate::store::Document::default(), None),
        None,
        clipboard,
        Default::default(),
    )
    .map_err(|_| SharedError::Window)?;
    {
        let mut e = editor.borrow_mut();
        // No copy of a shared workbook goes to the disk unsealed.
        e.stop_recovery();
        e.cloud = Some(shared);
        e.session.watch_commits();
        win.set_shared_book(true);
        e.show_shared(win);
    }
    Ok(SharedEditor {
        editor,
        window: win.as_weak(),
    })
}

impl SharedEditor {
    /// In the middle of a command there is no answer.
    fn with<T>(&self, run: impl FnOnce(&mut Editor, &Window) -> Done<T>) -> Done<T> {
        let w = self.window.upgrade().ok_or(SharedError::Window)?;
        let mut e = (self.editor.try_borrow_mut()).map_err(|_| SharedError::Busy)?;
        run(&mut e, &w)
    }

    pub fn state(&self) -> Done<SharedState> {
        self.with(|e, _| (e.cloud.as_ref()).map_or(Err(SharedError::Window), |s| Ok(s.state())))
    }

    /// Whether nothing would be lost that the shared document does not have yet. That is also
    /// what is still being typed or chosen, in a cell, a dialog or a pane beside the sheet. In
    /// [`SharedState::Pending`] and [`SharedState::Recovery`] the answer is always no.
    pub fn can_close(&self) -> bool {
        let can = self.with(|e, w| {
            e.capture_commit();
            let is_stored = e.cloud.as_ref().is_some_and(Shared::can_close);
            Ok(is_stored && !e.has_open_edit(w))
        });
        can.unwrap_or(false)
    }

    /// Put the edit that waits in the store. It goes on waiting after an error, and the same
    /// one is tried the next time. Once it is stored the window has no unsaved changes, and what
    /// is still being typed stays as it is. This blocks as long as the store takes.
    pub fn flush(&self, store: &mut Mirror, now: i64) -> Done {
        self.with(|e, w| {
            let shared = e.cloud.as_mut().ok_or(SharedError::Window)?;
            let result = shared.session.flush(store, now).map_err(SharedError::Store);
            e.show_shared(w);
            result
        })
    }

    /// Show an update of other people. It is never taken for an edit that was made here.
    /// Undo ends at it, because going back further would undo their work.
    pub fn apply_remote(&self, update: RemoteUpdate) -> Done {
        self.with(|e, w| {
            e.capture_commit();
            // A list or a menu that is open is for a cell or a row of the sheet as it is.
            let is_busy = e.has_open_edit(w) || w.get_sheet_choice_open();
            let sheet = e.sheet;
            let shared = e.cloud.as_mut().ok_or(SharedError::Window)?;
            if is_busy && shared.blocked.is_none() {
                return Err(SharedError::Busy);
            }
            let identity = |index: usize| shared.grids.get(index).map(|grid| grid.sheet);
            let shown = identity(sheet);
            let grouped: Vec<_> = (e.group.iter())
                .filter_map(|&index| identity(index))
                .collect();
            match shared.receive(update) {
                Ok(book) => {
                    e.show_update(w, book, shown, &grouped);
                    Ok(())
                }
                Err(error) => {
                    e.show_shared(w);
                    Err(error)
                }
            }
        })
    }

    /// The lasting name of a cell. It stays with the cell when others move its row.
    pub fn anchor(&self, sheet: usize, row: u32, col: u32) -> Option<Anchor> {
        self.with(|e, _| {
            let shared = e.cloud.as_mut().ok_or(SharedError::Window)?;
            let grid = (shared.grids.get_mut(sheet)).ok_or(SharedError::Mismatch)?;
            if grid.reach(row as usize, col as usize)? {
                bind_axes(&mut shared.axes, grid)?;
            }
            let axes = shared.axes.get(&grid.sheet);
            Ok(axes.and_then(|axes| axes.anchor(row as usize, col as usize)))
        })
        .ok()
        .flatten()
    }

    /// Where that cell is now, with the index of its sheet.
    pub fn locate(&self, anchor: Anchor) -> Option<(usize, Location)> {
        self.with(|e, _| {
            let shared = e.cloud.as_ref().ok_or(SharedError::Window)?;
            let mut grids = shared.grids.iter();
            let index = grids.position(|grid| grid.sheet.0.as_u128() == anchor.sheet);
            Ok(index.and_then(|index| {
                let axes = shared.axes.get(&shared.grids[index].sheet)?;
                Some((index, axes.project(anchor)))
            }))
        })
        .ok()
        .flatten()
    }
}
