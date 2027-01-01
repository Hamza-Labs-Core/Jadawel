// SPDX-License-Identifier: MPL-2.0
//! A shared workbook in the real editor window, with the replicated document and the sealed
//! store that the app would use. There is no account and no server here: what a host checks
//! before it shares a workbook is made up by these tests.
#![cfg(feature = "cloud")]
#[path = "../../jadawel-core/tests/package/mod.rs"]
mod package;
#[path = "support/platform.rs"]
mod test_platform;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use i_slint_backend_testing::ElementHandle;
use jadawel_core::model::{ChartKind, MergedRange};
use jadawel_core::validation::{EntryRule, EntryTest, ListSource};
use jadawel_core::what_if::Scenario;
use jadawel_core::{
    write_ods, write_xlsx, Cell, CellValue, EditSession, Sheet, SourceFormat, Workbook,
};
use jadawel_slint::{
    bind_shared_workbook, open_editor_file, ApprovedCheckpoint, AxisOrder, CellFormat, ChartForm,
    ClipboardContent, ClipboardProvider, CustomViews, EditAction as A, EntryForm, EntryPick,
    JadawelEditor, MemoryClipboard, RemoteUpdate, RuleForm, SharedDocument, SharedEditor,
    SharedError, SharedState, SheetTools,
};
use maktab_collab::adapters::jadawel::Location;
use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_desktop::pilot::{scope_key, Access, Binding, Host, Session};
use maktab_protocol::collab::{
    ActionSource, Codec, Digest, EntityId, Intent, LocalOrigin, PeerId, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::drive::ItemId;
use maktab_protocol::{ActorId, DocumentId, DocumentRole, HomeRegion};
use maktab_sdk::mirror::{self, Batch, Fence, Grant, Mirror, Scope, SyncState};
use package::Package;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};
use uuid::Uuid;

const ME: u64 = 9;
const PEER: u64 = 8;
/// The grant of the store ends here.
const END: i64 = 50_000;

struct NoClipboard;
impl ClipboardProvider for NoClipboard {
    fn set_text(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

fn doc() -> DocumentId {
    DocumentId(Uuid::from_u128(3))
}

fn sheet() -> EntityId {
    EntityId(Uuid::from_u128(0x77))
}

fn scope() -> Scope {
    Scope {
        environment: "test".into(),
        domain: "shared".into(),
        issuer: "issuer".into(),
        account: Uuid::from_u128(1),
        tenant: Uuid::nil(),
        workspace: Uuid::from_u128(2),
        region: HomeRegion::MeKsa,
    }
}

fn binding() -> Binding {
    Binding {
        host: Host::Jadawel,
        item: ItemId(Uuid::from_u128(5)),
        scope: scope_key(&scope()),
        region: HomeRegion::MeKsa,
        account_gen: 1,
        instance: 2,
        doc: doc(),
        epoch: 1,
        acl: 1,
        peer: ME,
    }
}

/// One person's copy of the replicated document.
struct Person(Box<dyn CollabEngine>, u64);

impl Person {
    fn new(peer: u64) -> Self {
        let config = EngineConfig {
            doc_id: doc(),
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(peer),
            manifest: Digest([4; 32]),
        };
        Self(
            open_engine(config, EngineCapabilities::default()).unwrap(),
            peer,
        )
    }

    fn edit(&mut self, intent: Intent) -> Vec<u8> {
        let origin = LocalOrigin {
            doc_id: doc(),
            account_id: ActorId(Uuid::from_u128(u128::from(self.1))),
            peer: PeerId(self.1),
            action_group: Uuid::from_u128(1),
            source: ActionSource::UserEdit,
            role: DocumentRole::Editor,
        };
        self.0.transact(origin, intent).unwrap().raw
    }

    fn set(&mut self, key: &str, value: &str) -> Vec<u8> {
        self.edit(Intent::SetAttr {
            id: sheet(),
            key: key.into(),
            value: Some(value.into()),
        })
    }

    fn take(&mut self, delta: &[u8]) {
        assert!(!self.0.import(delta).unwrap().pending);
    }

    /// Somebody else who has the same document now.
    fn copy(&mut self, peer: u64) -> Self {
        let mut other = Self::new(peer);
        let all = self.0.delta(&other.0.stamp()).unwrap();
        other.take(&all);
        other
    }

    fn cells(&self) -> BTreeMap<String, String> {
        self.cells_of(sheet())
    }

    fn cells_of(&self, sheet: EntityId) -> BTreeMap<String, String> {
        let doc = self.0.project().unwrap();
        let cells = doc.nodes[&sheet].attrs.iter();
        cells
            .filter(|(key, _)| key.starts_with("c:"))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    }
}

fn map(cells: &[(&str, &str)]) -> BTreeMap<String, String> {
    let cells = cells.iter();
    cells.map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// A workbook with these cells, by row, column and what is typed.
fn book(cells: &[(u32, u32, &str)]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (row, col, raw) in cells {
        s.set_cell_input(0, *row, *col, raw).unwrap();
    }
    s
}

/// A workbook with these sheets, by name and what is in A1.
fn sheets_book(sheets: &[(&str, &str)]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.rename_sheet(0, sheets[0].0).unwrap();
    for (name, _) in &sheets[1..] {
        s.add_sheet(name, false).unwrap();
    }
    for (at, (_, value)) in sheets.iter().enumerate() {
        s.set_cell_input(at, 0, 0, value).unwrap();
    }
    s
}

const FIRST: [(u32, u32, &str); 3] = [(0, 0, "Rent"), (0, 1, "1200"), (1, 1, "=B1*2")];

/// Two people with the same first document, and the workbook that it stands for.
fn joined() -> (Person, Person) {
    joined_with(&[])
}

/// The same with more cells.
fn joined_with(more: &[(&str, &str)]) -> (Person, Person) {
    let mut cells = map(&[("c:0:0", "Rent"), ("c:0:1", "1200"), ("c:1:1", "=B1*2")]);
    cells.extend(map(more));
    joined_sheets(vec![(sheet(), "Sheet1", cells)])
}

fn joined_sheets(sheets: Vec<(EntityId, &str, BTreeMap<String, String>)>) -> (Person, Person) {
    let (mut me, mut peer) = (Person::new(ME), Person::new(PEER));
    let mut intents = vec![Intent::SetMetadata {
        key: "app".into(),
        value: Some("jadawel".into()),
    }];
    for (index, (id, name, mut attrs)) in sheets.into_iter().enumerate() {
        attrs.insert("name".into(), name.into());
        intents.push(Intent::CreateNode {
            id,
            parent: None,
            index: Some(index as u32),
            node_kind: "sheet".into(),
            attrs,
        });
    }
    let first = peer.edit(Intent::Compound(intents));
    me.take(&first);
    (me, peer)
}

struct Store {
    db: Mirror,
    lease: Option<Fence>,
    /// The lease only takes later times.
    now: i64,
    _dir: tempfile::TempDir,
}

impl Store {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let key = zeroize::Zeroizing::new([7; 32]);
        let path = dir.path().join("mirror");
        let db = Mirror::open(&path, &scope(), key, Grant::SharedUntil(END), 0).unwrap();
        Self {
            db,
            lease: None,
            now: 10,
            _dir: dir,
        }
    }

    /// What waits to be sent, which is sent then.
    fn send(&mut self) -> Option<Batch> {
        let lease = match self.lease {
            Some(lease) => lease,
            None => self.db.acquire(self.now).unwrap(),
        };
        self.lease = Some(lease);
        self.now += 1;
        let batch = self.db.claim(lease, self.now).unwrap()?;
        self.db.ack(lease, batch.op, self.now).unwrap();
        Some(batch)
    }
}

fn window() -> JadawelEditor {
    test_platform::init_platform(false);
    let w = JadawelEditor::new().unwrap();
    w.set_ui_rtl(false);
    w.window().set_size(LogicalSize::new(1360., 840.));
    w
}

fn bytes(book: &EditSession) -> Vec<u8> {
    write_xlsx(book.workbook()).unwrap()
}

/// What a host brings that joined the document and got this workbook with it.
fn document(engine: Person, access: Access, book: &EditSession) -> SharedDocument {
    document_from(engine, access, bytes(book))
}

fn document_from(engine: Person, access: Access, package: Vec<u8>) -> SharedDocument {
    SharedDocument {
        session: Session::attach(binding(), access, 0),
        checkpoint: ApprovedCheckpoint {
            binding: binding(),
            sequence: 0,
            at: engine.0.stamp(),
            package,
        },
        engine: engine.0,
        actor: ActorId(Uuid::from_u128(u128::from(ME))),
        role: DocumentRole::Editor,
        manifest: b"manifest".to_vec(),
    }
}

fn share(w: &JadawelEditor, me: Person) -> SharedEditor {
    share_book(w, me, book(&FIRST))
}

fn bind(w: &JadawelEditor, document: SharedDocument) -> Result<SharedEditor, SharedError> {
    bind_shared_workbook(w, document, Arc::new(NoClipboard))
}

fn share_book(w: &JadawelEditor, me: Person, book: EditSession) -> SharedEditor {
    share_with(w, me, &book, Arc::new(NoClipboard))
}

fn share_with(
    w: &JadawelEditor,
    me: Person,
    book: &EditSession,
    clipboard: Arc<dyn ClipboardProvider>,
) -> SharedEditor {
    let document = document(me, Access::Editable, book);
    let shared = bind_shared_workbook(w, document, clipboard).unwrap();
    w.show().unwrap();
    w.invoke_focus_grid();
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    shared
}

fn go(w: &JadawelEditor, row: i32, col: i32) {
    let control: SharedString = Key::Control.into();
    let home: SharedString = Key::Home.into();
    let text = control.clone();
    w.window().dispatch_event(WindowEvent::KeyPressed { text });
    let text = home.clone();
    w.window().dispatch_event(WindowEvent::KeyPressed { text });
    w.window()
        .dispatch_event(WindowEvent::KeyReleased { text: home });
    let text = control;
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
    assert_eq!(w.get_address(), "A1");
    if (row, col) != (0, 0) {
        assert!(w.invoke_navigate(row, col, false));
    }
}

fn shown(w: &JadawelEditor, row: i32, col: i32) -> String {
    go(w, row, col);
    w.get_draft().into()
}

fn enter(w: &JadawelEditor, row: i32, col: i32, raw: &str) -> bool {
    go(w, row, col);
    w.set_draft(raw.into());
    w.invoke_action(A::Commit, 0)
}

fn update(sequence: u64, delta: Vec<u8>, cells: &[(u32, u32, &str)]) -> RemoteUpdate {
    update_book(sequence, delta, &book(cells))
}

fn update_book(sequence: u64, delta: Vec<u8>, book: &EditSession) -> RemoteUpdate {
    RemoteUpdate {
        binding: binding(),
        sequence,
        delta,
        projection: bytes(book),
        order: Vec::new(),
    }
}

#[test]
fn a_typed_value_reaches_the_other_person_through_the_store() {
    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    assert!(!w.get_read_only() && !w.get_dirty() && shared.can_close());

    assert!(enter(&w, 0, 1, "1500"), "{}", w.get_message());
    assert_eq!(shared.state(), Ok(SharedState::Pending));
    assert!(w.get_dirty() && !shared.can_close());
    // The next edit waits for the store.
    assert!(w.get_read_only());
    assert!(!enter(&w, 3, 3, "too early"));
    assert!(w.get_message().contains("cannot be edited right now"));
    assert!(w.invoke_action(A::Cancel, 0));

    assert!(store.send().is_none());
    shared.flush(&mut store.db, 5).unwrap();
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    assert!(!w.get_read_only() && !w.get_dirty() && shared.can_close());

    let batch = store.send().unwrap();
    assert!(store.send().is_none());
    assert!(!batch.op.0.is_nil());
    assert_eq!(batch.manifest, b"manifest");
    peer.take(&batch.delta);
    // Only the typed cell, and not the result of the formula that followed.
    assert_eq!(
        peer.cells(),
        map(&[("c:0:0", "Rent"), ("c:0:1", "1500"), ("c:1:1", "=B1*2")])
    );
    let projection = EditSession::open(&batch.projection, Some("a.xlsx"), &Default::default());
    let value = projection.unwrap().workbook().sheets[0]
        .get_cell(1, 1)
        .unwrap()
        .value
        .to_plain_string();
    assert_eq!(value, "3000");
}

#[test]
fn a_refused_edit_is_not_shared() {
    let (me, _) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    let long = "x".repeat(40_000);
    assert!(!enter(&w, 0, 0, &long));
    assert!(!w.get_message().is_empty());
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    // The text is still there to be put right, and would be lost.
    assert!(w.get_draft() == long.as_str() && !shared.can_close());
    shared.flush(&mut store.db, 5).unwrap();
    assert!(w.get_draft() == long.as_str() && !shared.can_close());
    assert!(w.invoke_action(A::Cancel, 0));
    assert_eq!(w.get_draft(), "Rent");
    assert!(shared.can_close());
    shared.flush(&mut store.db, 6).unwrap();
    assert!(store.send().is_none());
}

#[test]
fn undo_is_shared_as_a_new_edit() {
    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    assert!(enter(&w, 2, 0, "Travel"));
    shared.flush(&mut store.db, 5).unwrap();
    let first = store.send().unwrap();
    peer.take(&first.delta);
    assert_eq!(peer.cells()["c:2:0"], "Travel");

    assert!(w.invoke_action(A::Undo, 0), "{}", w.get_message());
    assert_eq!(shared.state(), Ok(SharedState::Pending));
    shared.flush(&mut store.db, 6).unwrap();
    let second = store.send().unwrap();
    assert_ne!(first.op, second.op);
    peer.take(&second.delta);
    assert!(!peer.cells().contains_key("c:2:0"));

    assert!(w.invoke_action(A::Redo, 0), "{}", w.get_message());
    shared.flush(&mut store.db, 7).unwrap();
    peer.take(&store.send().unwrap().delta);
    assert_eq!(peer.cells()["c:2:0"], "Travel");
}

#[test]
fn undo_and_redo_never_share_what_was_edited_before() {
    for is_undone in [false, true] {
        let (me, mut peer) = joined();
        let (w, mut store) = (window(), Store::new());
        let mut own = book(&FIRST);
        own.set_cell_input(0, 0, 0, "private").unwrap();
        // The workbook is the shared one again, and one step away is another.
        if is_undone {
            assert!(own.undo() && own.can_redo());
        } else {
            own.set_cell_input(0, 0, 0, "Rent").unwrap();
        }
        assert!(own.can_undo() && own.is_dirty());
        let shared = share_book(&w, me, own);
        assert!(!w.get_can_undo() && !w.get_can_redo() && !w.get_dirty());
        assert!(!w.invoke_action(A::Undo, 0));
        assert!(!w.invoke_action(A::Redo, 0));
        assert_eq!(shared.state(), Ok(SharedState::Ready));
        assert_eq!(shown(&w, 0, 0), "Rent");
        shared.flush(&mut store.db, 5).unwrap();
        assert!(store.send().is_none());

        // Undo goes back to the workbook as it was shared, and no further.
        assert!(enter(&w, 2, 0, "Travel"));
        shared.flush(&mut store.db, 6).unwrap();
        peer.take(&store.send().unwrap().delta);
        assert!(w.invoke_action(A::Undo, 0), "{}", w.get_message());
        shared.flush(&mut store.db, 7).unwrap();
        peer.take(&store.send().unwrap().delta);
        assert!(!w.get_can_undo() && !w.invoke_action(A::Undo, 0));
        assert!(shared.can_close());
        let first = map(&[("c:0:0", "Rent"), ("c:0:1", "1200"), ("c:1:1", "=B1*2")]);
        assert_eq!(peer.cells(), first);
    }
}

#[test]
fn a_store_that_fails_keeps_the_edit_for_the_next_try() {
    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    assert!(enter(&w, 2, 0, "Travel"));
    // The grant has ended.
    let failed = shared.flush(&mut store.db, END);
    assert_eq!(failed, Err(SharedError::Store(mirror::Error::Locked)));
    assert_eq!(shared.state(), Ok(SharedState::Pending));
    assert!(w.get_dirty() && w.get_read_only() && !shared.can_close());

    shared.flush(&mut store.db, 5).unwrap();
    assert_eq!(store.db.state(doc(), 6).unwrap(), SyncState::OnDevice(1));
    peer.take(&store.send().unwrap().delta);
    assert_eq!(peer.cells()["c:2:0"], "Travel");
    assert!(store.send().is_none());
}

#[test]
fn an_update_of_somebody_else_is_shown_and_not_shared_again() {
    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    assert!(enter(&w, 2, 0, "Travel"));
    shared.flush(&mut store.db, 5).unwrap();
    peer.take(&store.send().unwrap().delta);

    let after = [FIRST[0], (0, 1, "900"), FIRST[2], (2, 0, "Travel")];
    let delta = peer.set("c:0:1", "900");
    shared
        .apply_remote(update(1, delta.clone(), &after))
        .unwrap();
    assert_eq!(shown(&w, 0, 1), "900");
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    shared.flush(&mut store.db, 6).unwrap();
    assert!(store.send().is_none());
    // Undo would take back what somebody else did.
    assert!(!w.get_can_undo());

    // The same update again, and one for another session.
    let again = shared.apply_remote(update(1, delta.clone(), &after));
    assert_eq!(again, Err(SharedError::Stale));
    let mut other = update(2, delta, &after);
    other.binding.instance += 1;
    assert_eq!(shared.apply_remote(other), Err(SharedError::Stale));
    assert_eq!(shared.state(), Ok(SharedState::Ready));

    // An edit here builds on it.
    assert!(enter(&w, 0, 1, "950"));
    shared.flush(&mut store.db, 7).unwrap();
    peer.take(&store.send().unwrap().delta);
    assert_eq!(peer.cells()["c:0:1"], "950");
}

#[test]
fn an_update_waits_for_what_is_typed_and_for_the_store() {
    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    let delta = peer.set("c:0:0", "Fees");
    let after = [(0, 0, "Fees"), FIRST[1], FIRST[2]];
    go(&w, 4, 0);
    w.set_draft("half".into());
    let typing = shared.apply_remote(update(1, delta.clone(), &after));
    assert_eq!(typing, Err(SharedError::Busy));
    assert_eq!(w.get_draft(), "half");
    assert!(w.invoke_action(A::Commit, 0));
    let pending = shared.apply_remote(update(1, delta.clone(), &after));
    assert_eq!(pending, Err(SharedError::Busy));
    shared.flush(&mut store.db, 5).unwrap();
    let both = [after[0], after[1], after[2], (4, 0, "half")];
    shared.apply_remote(update(1, delta, &both)).unwrap();
    assert_eq!(shown(&w, 0, 0), "Fees");
    assert_eq!(shown(&w, 4, 0), "half");
}

#[test]
fn an_update_that_cannot_be_read_changes_nothing() {
    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    let delta = peer.set("c:0:0", "Fees");
    let after = [(0, 0, "Fees"), FIRST[1], FIRST[2]];
    let mut broken = update(1, delta.clone(), &after);
    broken.projection.truncate(40);
    assert_eq!(shared.apply_remote(broken), Err(SharedError::Corrupt));
    let noise = update(1, b"no update".to_vec(), &after);
    assert_eq!(shared.apply_remote(noise), Err(SharedError::Corrupt));
    assert_eq!(shown(&w, 0, 0), "Rent");
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    shared.flush(&mut store.db, 5).unwrap();
    assert!(store.send().is_none());
    // The right one still fits.
    shared.apply_remote(update(1, delta, &after)).unwrap();
    assert_eq!(shown(&w, 0, 0), "Fees");
}

#[test]
fn an_update_after_a_gap_leaves_nothing_in_the_document() {
    let (me, mut peer) = joined();
    let (mut third, mut witness) = (peer.copy(7), peer.copy(6));
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);

    // The second update has a change that fits, and one that needs the first update.
    let theirs = third.set("c:5:0", "theirs");
    let missing = peer.set("c:0:0", "Fees");
    let since = peer.0.stamp();
    let next = peer.set("c:0:1", "900");
    third.take(&missing);
    third.take(&next);
    let mixed = third.0.delta(&since).unwrap();
    let mine = (4, 0, "mine");
    let last = [
        (0, 0, "Fees"),
        (0, 1, "900"),
        FIRST[2],
        mine,
        (5, 0, "theirs"),
    ];
    for _ in 0..2 {
        let early = shared.apply_remote(update(2, mixed.clone(), &last));
        assert_eq!(early, Err(SharedError::Gap));
        assert_eq!(shared.state(), Ok(SharedState::Ready));
        assert_eq!(shown(&w, 0, 0), "Rent");
        assert_eq!(shown(&w, 5, 0), "");
    }

    // An edit now builds on what is shown only: somebody without the update can take it.
    assert!(enter(&w, 4, 0, "mine"), "{}", w.get_message());
    shared.flush(&mut store.db, 5).unwrap();
    let batch = store.send().unwrap();
    witness.take(&batch.delta);
    let cells = map(&[
        ("c:0:0", "Rent"),
        ("c:0:1", "1200"),
        ("c:1:1", "=B1*2"),
        ("c:4:0", "mine"),
    ]);
    assert_eq!(witness.cells(), cells);

    // In order both fit, and the document has nothing of the second one before its turn.
    let between = [(0, 0, "Fees"), FIRST[1], FIRST[2], mine];
    shared.apply_remote(update(1, missing, &between)).unwrap();
    assert_eq!(shown(&w, 0, 1), "1200");
    shared.apply_remote(update(2, mixed, &last)).unwrap();
    assert_eq!(shown(&w, 0, 1), "900");
    assert_eq!(shown(&w, 5, 0), "theirs");
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    peer.take(&theirs);
    peer.take(&batch.delta);
    assert!(enter(&w, 0, 1, "950"), "{}", w.get_message());
    shared.flush(&mut store.db, 6).unwrap();
    peer.take(&store.send().unwrap().delta);
    assert_eq!(peer.cells()["c:0:1"], "950");
}

#[test]
fn a_document_with_a_gap_is_not_shown() {
    let (mut me, mut peer) = joined();
    let _missing = peer.set("c:0:0", "Fees");
    let next = peer.set("c:0:1", "900");
    assert!(me.0.import(&next).unwrap().pending);
    let w = window();
    let result = bind(&w, document(me, Access::Editable, &book(&FIRST)));
    assert_eq!(result.err(), Some(SharedError::Gap));
    assert!(w.get_sheet_name().is_empty());
}

#[test]
fn named_views_of_a_person_are_never_shared() {
    type ViewEdit = fn(&mut EditSession);
    let edits: [(&str, ViewEdit); 2] = [
        ("sheet", |s| {
            s.save_sheet_view(0, "Mine", None).unwrap();
        }),
        ("workbook", |s| {
            s.save_custom_view("Mine", 0, 100, true, true).unwrap();
        }),
    ];
    for (scope, (name, edit)) in [(1, edits[0]), (0, edits[1])] {
        // They are there from the start, just made or from a file.
        let mut made = book(&FIRST);
        edit(&mut made);
        let bytes = write_xlsx(made.workbook()).unwrap();
        let opened = EditSession::open(&bytes, Some("a.xlsx"), &Default::default()).unwrap();
        for own in [made, opened] {
            let (me, _) = joined();
            let w = window();
            let result = bind(&w, document(me, Access::Editable, &own));
            assert_eq!(result.err(), Some(SharedError::Unsupported), "{name}");
            assert!(w.get_sheet_name().is_empty());
        }

        // Somebody else sends theirs.
        let (me, mut peer) = joined();
        let (w, mut store) = (window(), Store::new());
        let shared = share(&w, me);
        let mut theirs = book(&[(0, 0, "Fees"), FIRST[1], FIRST[2]]);
        edit(&mut theirs);
        let delta = peer.set("c:0:0", "Fees");
        let result = shared.apply_remote(update_book(1, delta, &theirs));
        assert_eq!(result, Err(SharedError::Unsupported), "{name}");
        assert_eq!(shared.state(), Ok(SharedState::Ready), "{name}");
        assert_eq!(shown(&w, 0, 0), "Rent");

        // One is made while the workbook is shared.
        let form = w.global::<CustomViews>();
        form.set_scope(scope);
        form.set_name("Mine".into());
        assert!(form.invoke_run("save".into(), 0), "{}", form.get_status());
        let state = Ok(SharedState::Recovery(SharedError::Unsupported));
        assert_eq!(shared.state(), state, "{name}");
        assert!(!enter(&w, 6, 0, "more"), "{name}");
        shared.flush(&mut store.db, 5).unwrap();
        assert!(store.send().is_none(), "{name}");
    }
}

#[test]
fn typing_on_several_sheets_follows_them_when_others_move_them() {
    let id = |number: u128| EntityId(Uuid::from_u128(0x100 + number));
    let names = ["Jan", "Feb", "Mar"];
    let sheets = (0..3).map(|at| {
        let cells = map(&[("c:0:0", ["1", "2", "3"][at])]);
        (id(at as u128), names[at], cells)
    });
    let (me, mut peer) = joined_sheets(sheets.collect());
    let (w, mut store) = (window(), Store::new());
    let first = sheets_book(&[("Jan", "1"), ("Feb", "2"), ("Mar", "3")]);
    let shared = share_book(&w, me, first);
    let tools = w.global::<SheetTools>();
    let marked = || tools.get_marked().iter().collect::<Vec<_>>();
    assert!(tools.invoke_run("group".into(), "".into()));
    assert!(w.invoke_action(A::SelectSheet, 2));
    assert!(tools.invoke_run("group".into(), "".into()));
    assert_eq!(marked(), [true, false, true]);

    // Somebody puts March first. January and March are still the two.
    let delta = peer.edit(Intent::MoveNode {
        id: id(2),
        new_parent: None,
        index: Some(0),
    });
    let moved = sheets_book(&[("Mar", "3"), ("Jan", "1"), ("Feb", "2")]);
    shared.apply_remote(update_book(1, delta, &moved)).unwrap();
    assert_eq!(w.get_sheet_name(), "Mar");
    assert_eq!(marked(), [true, true, false]);
    w.set_draft("42".into());
    assert!(w.invoke_action(A::Commit, 0), "{}", w.get_message());
    shared.flush(&mut store.db, 5).unwrap();
    peer.take(&store.send().unwrap().delta);
    let values = |peer: &Person| [0, 1, 2].map(|at| peer.cells_of(id(at))["c:0:0"].clone());
    assert_eq!(values(&peer), ["42", "2", "42"]);

    // The open sheet goes away. Nobody chose to type in the one that is open then.
    let delta = peer.edit(Intent::DeleteNode { id: id(2) });
    let left = sheets_book(&[("Jan", "42"), ("Feb", "2")]);
    shared.apply_remote(update_book(2, delta, &left)).unwrap();
    assert_eq!(w.get_sheet_name(), "Jan");
    assert_eq!(marked(), [false, false]);
    assert!(w.invoke_action(A::SelectSheet, 1));
    w.set_draft("7".into());
    assert!(w.invoke_action(A::Commit, 0), "{}", w.get_message());
    shared.flush(&mut store.db, 6).unwrap();
    peer.take(&store.send().unwrap().delta);
    assert_eq!(peer.cells_of(id(0))["c:0:0"], "42");
    assert_eq!(peer.cells_of(id(1))["c:0:0"], "7");
}

#[test]
fn a_full_workbook_still_takes_edits_that_add_no_cell() {
    // With the three other cells these are 100,000.
    let mut full = book(&FIRST);
    full.set_cell_input(0, 0, 2, "=SEQUENCE(99997)").unwrap();
    // As a file has it.
    let full = EditSession::open(&bytes(&full), Some("a.xlsx"), &Default::default()).unwrap();
    let sheet = &full.workbook().sheets[0];
    assert!(sheet.get_cell(99_996, 2).is_some());
    let formula = sheet.get_cell(0, 2).unwrap().formula.as_ref().unwrap();
    let formula = format!("={formula}");
    let (me, mut peer) = joined_with(&[("c:0:2", formula.as_str())]);
    let (w, mut store) = (window(), Store::new());
    let shared = share_book(&w, me, full);
    // Another value, an empty cell, and one in place of that.
    for (now, (row, col, raw)) in [(0, 0, "Fees"), (0, 0, ""), (2, 0, "Travel")]
        .into_iter()
        .enumerate()
    {
        assert!(enter(&w, row, col, raw), "{}", w.get_message());
        assert_eq!(shared.state(), Ok(SharedState::Pending), "{raw}");
        shared.flush(&mut store.db, 5 + now as i64).unwrap();
        peer.take(&store.send().unwrap().delta);
    }
    let cells = map(&[
        ("c:0:1", "1200"),
        ("c:0:2", formula.as_str()),
        ("c:1:1", "=B1*2"),
        ("c:2:0", "Travel"),
    ]);
    assert_eq!(peer.cells(), cells);
    assert!(enter(&w, 3, 0, "one too many"), "{}", w.get_message());
    let state = Ok(SharedState::Recovery(SharedError::Unsupported));
    assert_eq!(shared.state(), state);
    shared.flush(&mut store.db, 9).unwrap();
    assert!(store.send().is_none());
}

#[test]
fn exactly_the_cells_of_the_document_count_for_its_limit() {
    const LIMIT: usize = 100_000;
    // All but one have a number. Somebody left the last one without text, and it counts too.
    let last = LIMIT as i32 - 1;
    let mut wb = Workbook::new("Full", SourceFormat::Xlsx);
    let mut page = Sheet::new("Sheet1");
    for row in 0..last as u32 {
        let value = CellValue::Number(f64::from(row));
        let cell = Cell {
            value,
            ..Default::default()
        };
        page.set_cell(row, 0, cell);
    }
    wb.sheets.push(page);
    let full = EditSession::from_workbook(wb);
    let (mut me, mut peer) = joined_sheets(vec![(sheet(), "Sheet1", BTreeMap::new())]);
    let attrs: Vec<_> = (0..=last)
        .map(|row| Intent::SetAttr {
            id: sheet(),
            key: format!("c:{row}:0"),
            value: Some(if row == last {
                String::new()
            } else {
                row.to_string()
            }),
        })
        .collect();
    // One update takes only so many.
    for some in attrs.chunks(4_000) {
        me.take(&peer.edit(Intent::Compound(some.to_vec())));
    }
    assert_eq!(peer.cells().len(), LIMIT);

    let (w, mut store) = (window(), Store::new());
    let clipboard = Arc::new(MemoryClipboard::new());
    let shared = share_with(&w, me, &full, clipboard.clone());
    let mut now = 5;
    let mut send = |name: &str, count: usize| {
        assert_eq!(shared.state(), Ok(SharedState::Pending), "{name}");
        shared.flush(&mut store.db, now).unwrap();
        now += 1;
        peer.take(&store.send().unwrap().delta);
        assert!(store.send().is_none(), "{name}");
        let cells = peer.cells();
        assert_eq!(cells.len(), count, "{name}");
        cells
    };
    assert!(enter(&w, 0, 0, "-5"), "{}", w.get_message());
    assert_eq!(send("another value", LIMIT)["c:0:0"], "-5");
    assert!(enter(&w, last, 0, "-6"), "{}", w.get_message());
    let cells = send("a value where there was no text", LIMIT);
    assert_eq!(cells[&format!("c:{last}:0")], "-6");
    assert!(enter(&w, 1, 0, ""), "{}", w.get_message());
    assert!(!send("an empty cell", LIMIT - 1).contains_key("c:1:0"));
    assert!(enter(&w, 0, 1, "-7"), "{}", w.get_message());
    assert_eq!(send("the last one that fits", LIMIT)["c:0:1"], "-7");

    // One edit that takes a cell away and adds another.
    go(&w, 2, 0);
    clipboard.put(ClipboardContent {
        text: Some("\tswap".into()),
        ..Default::default()
    });
    assert!(w.invoke_action(A::Paste, 0), "{}", w.get_message());
    let cells = send("one for another", LIMIT);
    assert!(!cells.contains_key("c:2:0"));
    assert_eq!(cells["c:2:1"], "swap");

    assert!(enter(&w, 3, 1, "-8"), "{}", w.get_message());
    let state = Ok(SharedState::Recovery(SharedError::Unsupported));
    assert_eq!(shared.state(), state);
    shared.flush(&mut store.db, 90).unwrap();
    assert!(store.send().is_none());
}

#[test]
fn the_results_that_a_formula_fills_count_as_cells() {
    let (me, _) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    // One cell of the document, and 100,003 in the workbook of everybody.
    assert!(enter(&w, 0, 2, "=SEQUENCE(100000)"), "{}", w.get_message());
    let state = Ok(SharedState::Recovery(SharedError::Unsupported));
    assert_eq!(shared.state(), state);
    shared.flush(&mut store.db, 5).unwrap();
    assert!(store.send().is_none());
}

#[test]
fn an_update_whose_workbook_says_something_else_stops_the_window() {
    let (me, mut peer) = joined();
    let w = window();
    let shared = share(&w, me);
    let delta = peer.set("c:0:0", "Fees");
    let wrong = [(0, 0, "Wages"), FIRST[1], FIRST[2]];
    let result = shared.apply_remote(update(1, delta, &wrong));
    assert_eq!(result, Err(SharedError::Mismatch));
    assert_eq!(
        shared.state(),
        Ok(SharedState::Recovery(SharedError::Mismatch))
    );
    assert!(w.get_read_only() && w.get_dirty() && !shared.can_close());
    assert_eq!(shown(&w, 0, 0), "Rent");
}

#[test]
fn what_the_document_cannot_hold_is_never_told_as_shared() {
    type WindowEdit = fn(&JadawelEditor) -> bool;
    let edits: [(&str, WindowEdit); 3] = [
        ("row", |w| w.invoke_action(A::InsertRow, 0)),
        ("bold", |w| w.invoke_action(A::Bold, 0)),
        ("date", |w| enter(w, 5, 0, "2024-03-05")),
    ];
    for (name, edit) in edits {
        let (me, _) = joined();
        let (w, mut store) = (window(), Store::new());
        let shared = share(&w, me);
        go(&w, 0, 0);
        assert!(edit(&w), "{name}: {}", w.get_message());
        let state = Ok(SharedState::Recovery(SharedError::Unsupported));
        assert_eq!(shared.state(), state, "{name}");
        assert!(
            w.get_read_only() && w.get_dirty() && !shared.can_close(),
            "{name}"
        );
        shared.flush(&mut store.db, 5).unwrap();
        assert!(store.send().is_none(), "{name}");
        assert!(!enter(&w, 6, 0, "more"), "{name}");
    }
}

/// The cells of [`FIRST`], and what somebody has in a file besides them.
fn private_package() -> Package {
    let mut own = book(&FIRST);
    own.set_comment(0, 0, 0, Some("secret-comment")).unwrap();
    let plan = Scenario {
        name: "secret-plan".into(),
        comment: String::new(),
        inputs: vec![((0, 1), "5".into())],
    };
    own.save_scenario(0, None, plan).unwrap();
    let query = format!(
        r#"<connections xmlns="{}"><connection id="1" name="q" type="1" refreshedVersion="6"><dbPr connection="Data Source=C:\secret-folder\a.accdb" command="t"/></connection></connections>"#,
        package::MAIN
    );
    Package::read_all(&bytes(&own))
        .part("customXml/item9.xml", "application/xml", "<secret-xml/>")
        .part("xl/connections.xml", "connections", query)
}

/// The parts of a file that have something from [`private_package`] or its place.
fn secrets(file: &Package) -> Vec<(&str, &str)> {
    let words = [
        "secret-comment",
        "secret-plan",
        "secret-folder",
        "secret-xml",
        "secret-place",
    ];
    let parts = file.parts.iter();
    parts
        .flat_map(|(path, data)| {
            let text = String::from_utf8_lossy(data).into_owned();
            let found = words.into_iter().filter(move |word| text.contains(word));
            found.map(move |word| (word, path.as_str()))
        })
        .collect()
}

#[test]
fn nothing_of_another_workbook_with_the_same_cells_is_ever_shared() {
    let own = private_package();
    let mut found: Vec<_> = secrets(&own).into_iter().map(|(word, _)| word).collect();
    found.sort_unstable();
    found.dedup();
    let all = [
        "secret-comment",
        "secret-folder",
        "secret-plan",
        "secret-xml",
    ];
    // Use static messages so failures never print workbook contents.
    assert!(found == all, "unexpected markers in the private workbook");

    // It is open in the window that the shared one comes to.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secret-place.xlsx");
    let private = own.bytes();
    std::fs::write(&file, &private).unwrap();
    let w = window();
    assert!(
        open_editor_file(&w, file.clone()).is_ok(),
        "could not open the private workbook"
    );
    w.show().unwrap();
    w.invoke_focus_grid();
    assert!(
        shown(&w, 0, 0) == "Rent",
        "unexpected value in private cell A1"
    );
    let (me, mut peer) = joined();
    let mut store = Store::new();
    let shared = share(&w, me);
    assert!(enter(&w, 0, 1, "1500"), "could not edit shared cell B1");
    shared.flush(&mut store.db, 5).unwrap();
    assert!(w.invoke_action(A::Undo, 0), "could not undo the edit");
    shared.flush(&mut store.db, 6).unwrap();
    for _ in 0..2 {
        let batch = store.send().unwrap();
        let projection = Package::read_all(&batch.projection);
        let told = secrets(&projection);
        assert!(told.is_empty(), "shared projection contains private data");
        peer.take(&batch.delta);
    }
    assert!(store.send().is_none());
    assert!(peer.cells()["c:0:1"] == "1200", "undo did not restore B1");
    assert!(
        std::fs::read(&file).unwrap() == private,
        "the private workbook changed on disk"
    );
}

#[test]
fn what_the_approved_workbook_has_besides_its_cells_stays() {
    let mut approved = book(&FIRST);
    let notes = [(0, 0, "A1", "for everybody"), (1, 1, "B2", "total")];
    for (row, col, _, note) in notes {
        approved.set_comment(0, row, col, Some(note)).unwrap();
    }
    let plan = Scenario {
        name: "Lower rent".into(),
        comment: "Next year".into(),
        inputs: vec![((0, 1), "1000".into())],
    };
    approved.save_scenario(0, None, plan.clone()).unwrap();
    let (me, _) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share_book(&w, me, approved);
    assert!(enter(&w, 1, 1, "=B1*3"), "{}", w.get_message());
    assert_eq!(shared.state(), Ok(SharedState::Pending));
    shared.flush(&mut store.db, 5).unwrap();
    let batch = store.send().expect("the store should have the B2 edit");
    let after = EditSession::open(&batch.projection, Some("a.xlsx"), &Default::default()).unwrap();
    let wb = after.workbook();
    // On reopen the original notes live in the XLSX parts. Sheet::comments holds overrides.
    for (row, col, address, note) in notes {
        let text = wb.cell_comment(0, row, col).unwrap_or_else(|| {
            panic!("missing Sheet1!{address} comment after reopening the batch")
        });
        assert!(text.contains(note), "Sheet1!{address} showed {text:?}");
        assert_eq!(
            wb.comment_body(0, row, col).as_deref(),
            Some(note),
            "Sheet1!{address} comment body after reopening the batch"
        );
    }
    let page = &wb.sheets[0];
    assert_eq!(
        page.scenarios,
        [plan],
        "Sheet1 scenarios after reopening the batch"
    );
    let result = &page.get_cell(1, 1).unwrap().value;
    assert_eq!(result.to_plain_string(), "3600");
}

#[test]
fn a_checkpoint_of_another_session_or_version_is_refused() {
    type BindingEdit = fn(&mut Binding);
    let edits: [(&str, BindingEdit); 4] = [
        ("instance", |b| b.instance += 1),
        ("epoch", |b| b.epoch += 1),
        ("access", |b| b.acl += 1),
        ("document", |b| b.doc = DocumentId(Uuid::from_u128(4))),
    ];
    for (name, edit) in edits {
        let (me, _) = joined();
        let w = window();
        let mut document = document(me, Access::Editable, &book(&FIRST));
        edit(&mut document.checkpoint.binding);
        assert_eq!(bind(&w, document).err(), Some(SharedError::Stale), "{name}");
        assert!(w.get_sheet_name().is_empty(), "{name}");
    }

    // The cells are the same again, but it is not the same version.
    let (mut me, mut peer) = joined();
    let before = me.0.stamp();
    for value in ["Fees", "Rent"] {
        me.take(&peer.set("c:0:0", value));
    }
    let w = window();
    let mut document = document(me, Access::Editable, &book(&FIRST));
    document.checkpoint.at = before;
    assert_eq!(bind(&w, document).err(), Some(SharedError::Stale));
    assert!(w.get_sheet_name().is_empty());
}

#[test]
fn updates_that_the_checkpoint_has_already_are_not_taken_again() {
    let (me, mut peer) = joined();
    let w = window();
    let mut document = document(me, Access::Editable, &book(&FIRST));
    document.checkpoint.sequence = 7;
    let shared = bind(&w, document).unwrap();
    let delta = peer.set("c:0:0", "Fees");
    let after = [(0, 0, "Fees"), FIRST[1], FIRST[2]];
    let old = shared.apply_remote(update(7, delta.clone(), &after));
    assert_eq!(old, Err(SharedError::Stale));
    shared.apply_remote(update(8, delta, &after)).unwrap();
    assert_eq!(shared.state(), Ok(SharedState::Ready));
}

#[test]
fn a_session_from_the_store_only_takes_its_own_workbook() {
    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    assert!(enter(&w, 2, 0, "Travel"), "{}", w.get_message());
    shared.flush(&mut store.db, 5).unwrap();
    let resume = |store: &Store| Session::resume(binding(), Access::Editable, &store.db, 1, 6);
    let sessions = [(); 2].map(|()| resume(&store).unwrap());
    let batch = store.send().unwrap();
    peer.take(&batch.delta);

    let cells = [FIRST[0], FIRST[1], FIRST[2], (2, 0, "Travel")];
    let mut other = book(&cells);
    other.set_comment(0, 0, 0, Some("secret")).unwrap();
    let packages = [bytes(&other), batch.projection.clone()];
    let results = [Err(SharedError::Mismatch), Ok(Ok(SharedState::Ready))];
    for ((session, package), expected) in sessions.into_iter().zip(packages).zip(results) {
        let mut document = document_from(peer.copy(ME), Access::Editable, package);
        document.session = session;
        let result = bind(&window(), document).map(|shared| shared.state());
        assert_eq!(result, expected);
    }
}

#[test]
fn a_package_that_a_save_cannot_keep_whole_is_refused() {
    let plain = bytes(&book(&[(0, 0, "Fees"), FIRST[1], FIRST[2]]));
    let with = |path: &str, kind: &str| Package::read_all(&plain).part(path, kind, "<x/>");
    let macros = with("xl/vbaProject.bin", "application/vnd.ms-office.vbaProject").link(
        "xl/workbook.xml",
        "rId90",
        "http://schemas.microsoft.com/office/2006/relationships/vbaProject",
        "vbaProject.bin",
    );
    let signed = with("_xmlsignatures/sig1.xml", "application/xml");
    let ods = EditSession::open(&plain, Some("a.xlsx"), &Default::default()).unwrap();
    let ods = write_ods(ods.workbook()).unwrap();
    let packages = [
        ("macros", macros.bytes(), SharedError::Unsupported),
        ("signature", signed.bytes(), SharedError::Unsupported),
        ("another format", ods, SharedError::Unsupported),
        ("half", plain[..40].to_vec(), SharedError::Corrupt),
    ];
    for (name, package, error) in packages {
        // At the start, with the cells that the document has.
        let (mut me, mut peer) = joined();
        me.take(&peer.set("c:0:0", "Fees"));
        let w = window();
        let document = document_from(me, Access::Editable, package.clone());
        assert_eq!(bind(&w, document).err(), Some(error), "{name}");
        assert!(w.get_sheet_name().is_empty(), "{name}");

        // And from somebody else. Nothing of it stays, and the right one still fits.
        let (me, mut peer) = joined();
        let delta = peer.set("c:0:0", "Fees");
        let (w, mut store) = (window(), Store::new());
        let shared = share(&w, me);
        let update = |projection: Vec<u8>| RemoteUpdate {
            binding: binding(),
            sequence: 1,
            delta: delta.clone(),
            projection,
            order: Vec::new(),
        };
        assert_eq!(shared.apply_remote(update(package)), Err(error), "{name}");
        assert_eq!(shared.state(), Ok(SharedState::Ready), "{name}");
        assert_eq!(shown(&w, 0, 0), "Rent", "{name}");
        shared.flush(&mut store.db, 5).unwrap();
        assert!(store.send().is_none(), "{name}");
        shared.apply_remote(update(plain.clone())).unwrap();
        assert_eq!(shown(&w, 0, 0), "Fees", "{name}");
    }
}

#[test]
fn a_window_with_something_half_typed_cannot_close() {
    let (me, _) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    assert!(shared.can_close());
    go(&w, 2, 0);
    w.set_draft("half".into());
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    assert!(!shared.can_close());
    assert!(w.invoke_action(A::Cancel, 0));
    assert!(shared.can_close());

    w.set_draft("whole".into());
    assert!(!shared.can_close());
    assert!(w.invoke_action(A::Commit, 0), "{}", w.get_message());
    assert_eq!(shared.state(), Ok(SharedState::Pending));
    assert!(!shared.can_close());
    // The store takes the edit, and not what is typed since.
    w.set_draft("more".into());
    shared.flush(&mut store.db, 5).unwrap();
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    assert!(!shared.can_close());
    assert!(w.invoke_action(A::Cancel, 0));
    assert!(shared.can_close());

    // What cannot be shared is not stored by a flush either.
    assert!(w.invoke_action(A::InsertRow, 0), "{}", w.get_message());
    shared.flush(&mut store.db, 6).unwrap();
    let state = Ok(SharedState::Recovery(SharedError::Unsupported));
    assert_eq!(shared.state(), state);
    assert!(!shared.can_close());
}

#[test]
fn a_window_with_something_half_typed_for_a_chart_cannot_close() {
    let mut approved = book(&FIRST);
    let cells = MergedRange::clamped(0, 0, 1, 1);
    approved.insert_chart(0, cells, ChartKind::Column).unwrap();
    let (me, mut peer) = joined();
    let w = window();
    let shared = share_book(&w, me, approved);
    w.invoke_run_command(120);
    let form = w.global::<ChartForm>();
    assert!(form.get_open() && shared.can_close());
    // One that fits, and one that is no number.
    for (field, typed, was) in [
        ("type-title", "Harvest", form.get_title()),
        ("type-min", "many", form.get_min()),
    ] {
        assert!(form.invoke_run(field.into(), 0, typed.into()));
        assert_eq!(shared.state(), Ok(SharedState::Ready), "{field}");
        assert!(!shared.can_close(), "{field}");
        // An update would take it away.
        let delta = peer.copy(7).set("c:0:0", "Fees");
        let after = [(0, 0, "Fees"), FIRST[1], FIRST[2]];
        let busy = shared.apply_remote(update(1, delta, &after));
        assert_eq!(busy, Err(SharedError::Busy), "{field}");
        // As it was.
        assert!(form.invoke_run(field.into(), 0, was));
        assert!(shared.can_close(), "{field}");
    }
}

fn wait(ms: u64) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
}

fn press(w: &JadawelEditor, keys: &[SharedString]) {
    for text in keys.iter().cloned() {
        w.window().dispatch_event(WindowEvent::KeyPressed { text });
    }
    for text in keys.iter().rev().cloned() {
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
    wait(1);
}

const NO_OPTIONS: &str = "Calculation options are not available in a shared workbook.";
const NO_OPTIONS_AR: &str = "خيارات الحساب غير متاحة في المصنف المشترك.";

/// The open dialog with the calculation options says why they are not available, and what to
/// do, in both languages. A release build without debug info has no texts to look at.
fn assert_dialog_says(w: &JadawelEditor, english: &str, arabic: &str) {
    if !jadawel_slint::ui_has_debug_info() {
        return;
    }
    let expected = [
        (true, format!("{NO_OPTIONS_AR} {arabic}")),
        (false, format!("{NO_OPTIONS} {english}")),
    ];
    for (rtl, text) in expected {
        w.set_ui_rtl(rtl);
        let found = ElementHandle::find_by_accessible_label(w, &text).count();
        assert!(found > 0, "nothing says {text:?}");
    }
}

const PANES: [&str; 4] = ["rule", "validation", "Font size", "Font name"];

/// Change something in a pane beside the sheet that waits for its button or its Enter.
fn change_pane(w: &JadawelEditor, what: &str) {
    let (rule, entry) = (w.global::<RuleForm>(), w.global::<EntryForm>());
    match what {
        "rule" => assert!(rule.invoke_run("field".into(), 0, "2".into())),
        "validation" => assert!(entry.invoke_run("one".into(), 0, "yes, no".into())),
        _ => {
            let (kind, text) = match what {
                "Font size" => ("size", "17"),
                _ => ("font", "Courier"),
            };
            press(w, &[Key::Control.into(), "a".into()]);
            for letter in text.chars() {
                press(w, &[letter.into()]);
            }
            assert_eq!(w.global::<CellFormat>().get_waiting_kind(), kind);
        }
    }
}

/// Show a pane with nothing changed in it. The fields of the format pane are reached with the
/// keyboard, because a release build without debug info has no elements to click.
fn open_pane(w: &JadawelEditor, what: &str) {
    let (rule, entry) = (w.global::<RuleForm>(), w.global::<EntryForm>());
    match what {
        "rule" => {
            w.invoke_run_command(80);
            assert!(rule.invoke_run("new".into(), 0, "".into()));
        }
        "validation" => {
            w.invoke_run_command(113);
            assert!(entry.invoke_run("new".into(), 0, "".into()));
        }
        "Font size" => {
            w.invoke_run_command(64);
            // Number format, font, smaller, then the size.
            for _ in 0..3 {
                press(w, &[Key::Tab.into()]);
            }
        }
        _ => {
            w.invoke_run_command(64);
            // The button of the font opens the list, which begins with the field.
            press(w, &[Key::Tab.into()]);
            press(w, &[Key::Return.into()]);
            press(w, &[Key::Tab.into()]);
        }
    }
    wait(1);
}

fn cancel_pane(w: &JadawelEditor, what: &str) {
    let (rule, entry) = (w.global::<RuleForm>(), w.global::<EntryForm>());
    match what {
        "rule" => assert!(rule.invoke_run("cancel".into(), 0, "".into())),
        "validation" => assert!(entry.invoke_run("cancel".into(), 0, "".into())),
        _ => w.invoke_focus_grid(),
    }
    wait(1);
}

#[test]
fn what_waits_in_a_pane_is_not_lost_to_closing_or_to_an_update() {
    let id = |number: u128| EntityId(Uuid::from_u128(0x100 + number));
    for what in PANES {
        let cells = |value| map(&[("c:0:0", value)]);
        let sheets = vec![(id(0), "Jan", cells("1")), (id(1), "Feb", cells("2"))];
        let (me, mut peer) = joined_sheets(sheets);
        let (w, mut store) = (window(), Store::new());
        let shared = share_book(&w, me, sheets_book(&[("Jan", "1"), ("Feb", "2")]));
        // Somebody puts February first.
        let delta = peer.edit(Intent::MoveNode {
            id: id(1),
            new_parent: None,
            index: Some(0),
        });
        let moved = sheets_book(&[("Feb", "2"), ("Jan", "1")]);

        open_pane(&w, what);
        assert!(shared.can_close(), "{what}: nothing is changed yet");
        change_pane(&w, what);
        let is_kept = || {
            let waiting = w.global::<CellFormat>().get_waiting();
            match what {
                "rule" => w.global::<RuleForm>().get_editing(),
                "validation" => w.global::<EntryForm>().get_editing(),
                "Font size" => waiting == "17",
                _ => waiting == "Courier",
            }
        };
        assert!(is_kept() && !shared.can_close(), "{what}");
        for _ in 0..2 {
            let busy = shared.apply_remote(update_book(1, delta.clone(), &moved));
            assert_eq!(busy, Err(SharedError::Busy), "{what}");
            assert!(is_kept() && !shared.can_close(), "{what}");
        }
        assert_eq!(shared.state(), Ok(SharedState::Ready), "{what}");

        cancel_pane(&w, what);
        assert!(!is_kept() && shared.can_close(), "{what}");
        shared.apply_remote(update_book(1, delta, &moved)).unwrap();
        assert_eq!(w.get_sheet_name(), "Jan", "{what}");
        assert!(shared.can_close(), "{what}");
        shared.flush(&mut store.db, 5).unwrap();
        assert!(store.send().is_none(), "{what}");
    }
}

#[test]
fn a_stored_edit_is_not_asked_about_and_one_that_waits_is() {
    let (me, _) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    assert!(w.get_shared_book());
    assert!(enter(&w, 2, 0, "Travel"), "{}", w.get_message());
    assert!(shared.flush(&mut store.db, END).is_err());
    assert!(w.get_dirty());
    w.window().dispatch_event(WindowEvent::CloseRequested);
    wait(1);
    assert!(w.get_unsaved_open() && w.window().is_visible());
    press(&w, &[Key::Escape.into()]);
    assert!(!w.get_unsaved_open() && w.get_dirty());

    shared.flush(&mut store.db, 5).unwrap();
    assert!(!w.get_dirty() && shared.can_close());
    assert_eq!(w.get_save_status(), "Shared · nothing unsaved");
    w.window().dispatch_event(WindowEvent::CloseRequested);
    wait(1);
    assert!(!w.get_unsaved_open() && !w.window().is_visible());
}

/// Two sheets, and a list for A1 of the first one.
fn listed_book() -> EditSession {
    let mut s = sheets_book(&[("Jan", "1"), ("Feb", "2")]);
    let rule = EntryRule {
        test: EntryTest::List(ListSource::Items(vec!["1".into(), "5".into()])),
        ..EntryRule::default()
    };
    let cells = [MergedRange::clamped(0, 0, 0, 0)];
    s.add_entry_rule(0, &cells, &rule).unwrap();
    s
}

#[test]
fn an_item_of_an_open_list_never_goes_into_another_sheet() {
    let id = |number: u128| EntityId(Uuid::from_u128(0x100 + number));
    let cells = |value| map(&[("c:0:0", value)]);
    let sheets = vec![(id(0), "Jan", cells("1")), (id(1), "Feb", cells("2"))];
    let (me, mut peer) = joined_sheets(sheets);
    let (w, mut store) = (window(), Store::new());
    let shared = share_book(&w, me, listed_book());
    let pick = w.global::<EntryPick>();
    let left = sheets_book(&[("Feb", "2")]);

    // Somebody deletes the sheet while the list of a cell in it is open.
    go(&w, 0, 0);
    assert!(w.invoke_open_list());
    assert_eq!(pick.get_items().iter().collect::<Vec<_>>(), ["1", "5"]);
    let gone = peer.copy(7).edit(Intent::DeleteNode { id: id(0) });
    for _ in 0..2 {
        let busy = shared.apply_remote(update_book(1, gone.clone(), &left));
        assert_eq!(busy, Err(SharedError::Busy));
        assert!(pick.get_open() && w.get_sheet_name() == "Jan");
    }
    // Storing is no reason to close it.
    shared.flush(&mut store.db, 5).unwrap();
    assert!(pick.get_open());
    press(&w, &[Key::DownArrow.into()]);
    press(&w, &[Key::Return.into()]);
    assert!(!pick.get_open(), "{}", w.get_message());
    shared.flush(&mut store.db, 6).unwrap();
    peer.take(&store.send().unwrap().delta);
    assert_eq!(peer.cells_of(id(0))["c:0:0"], "5");
    assert_eq!(peer.cells_of(id(1))["c:0:0"], "2");

    // Once it is closed the update comes in, and nothing of the list is left.
    assert!(w.invoke_open_list());
    let gone = peer.edit(Intent::DeleteNode { id: id(0) });
    let busy = shared.apply_remote(update_book(1, gone.clone(), &left));
    assert_eq!(busy, Err(SharedError::Busy));
    press(&w, &[Key::Escape.into()]);
    assert!(!pick.get_open());
    shared.apply_remote(update_book(1, gone, &left)).unwrap();
    assert_eq!(w.get_sheet_name(), "Feb");
    assert!(!pick.invoke_take(1));
    assert_eq!(shown(&w, 0, 0), "2");
    assert!(shared.can_close());
    shared.flush(&mut store.db, 7).unwrap();
    assert!(store.send().is_none());
}

#[test]
fn an_update_waits_for_the_menu_of_a_header_and_ends_the_drag_of_a_sheet() {
    let (me, mut peer) = joined();
    let w = window();
    let shared = share(&w, me);
    let delta = peer.set("c:0:0", "Fees");
    let after = [(0, 0, "Fees"), FIRST[1], FIRST[2]];
    go(&w, 0, 0);
    let position = LogicalPosition::new(w.get_grid_x() + w.get_cell_x() + 20., w.get_grid_y() + 4.);
    let button = PointerEventButton::Right;
    w.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    w.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    assert!(w.get_sheet_choice_open(), "the menu is open");
    let busy = shared.apply_remote(update(1, delta.clone(), &after));
    assert_eq!(busy, Err(SharedError::Busy));
    assert!(w.get_sheet_choice_open());
    press(&w, &[Key::Escape.into()]);
    assert!(!w.get_sheet_choice_open());

    // The place in the list that was pressed can be another sheet after the update.
    let tools = w.global::<SheetTools>();
    tools.set_held(0);
    tools.set_dragging(true);
    shared.apply_remote(update(1, delta, &after)).unwrap();
    assert!(tools.get_held() == -1 && !tools.get_dragging());
}

#[test]
fn the_status_of_a_shared_workbook_names_no_disk() {
    let (me, _) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    let (clean, unsaved) = ("Shared · nothing unsaved", "Not saved");
    assert_eq!(w.get_save_status(), clean);
    go(&w, 2, 0);
    w.set_draft("Travel".into());
    assert_eq!(w.get_save_status(), unsaved);
    assert!(w.invoke_action(A::Commit, 0), "{}", w.get_message());
    assert_eq!(w.get_save_status(), unsaved);
    assert!(shared.flush(&mut store.db, END).is_err());
    assert_eq!(w.get_save_status(), unsaved);
    shared.flush(&mut store.db, 5).unwrap();
    assert_eq!(w.get_save_status(), clean);
    assert!(!w.get_on_disk() && w.get_workbook_path().is_empty());
    w.set_ui_rtl(true);
    assert_eq!(w.get_save_status(), "مشترك · لا شيء غير محفوظ");
    w.set_ui_rtl(false);

    // What the document cannot hold is not saved anywhere.
    assert!(w.invoke_action(A::InsertRow, 0), "{}", w.get_message());
    shared.flush(&mut store.db, 6).unwrap();
    assert_eq!(w.get_save_status(), unsaved);

    // A local workbook says what it did before.
    let clipboard = Arc::new(MemoryClipboard::new());
    let local = EditSession::new_blank(false);
    jadawel_slint::bind_editor_with_clipboard(&w, local, None, clipboard).unwrap();
    assert_eq!(w.get_save_status(), unsaved);
}

#[test]
fn the_calculation_options_that_somebody_chooses_stay_while_edits_are_stored() {
    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    let options = || {
        (
            w.get_calculation_mode(),
            w.get_iteration(),
            w.get_precision_shown(),
            w.get_iteration_count().to_string(),
            w.get_iteration_delta().to_string(),
        )
    };
    // The command does not open the dialog here, but it can be open from before.
    assert!(enter(&w, 2, 0, "Travel"), "{}", w.get_message());
    w.set_dialog("calculation".into());
    assert_eq!(shared.state(), Ok(SharedState::Pending));
    let first = options();
    w.set_calculation_mode(2);
    w.set_iteration(!first.1);
    w.set_precision_shown(!first.2);
    w.set_iteration_count("7x".into());
    w.set_iteration_delta("0.".into());
    let chosen = options();
    let is_kept = || {
        assert_eq!(options(), chosen);
        assert_eq!(w.get_dialog(), "calculation");
        assert!(!shared.can_close());
    };
    let is_refused = |state| {
        assert!(!w.invoke_calculate("settings".into()));
        assert_eq!(w.get_message(), NO_OPTIONS);
        assert_eq!(shared.state(), Ok(state));
        assert_dialog_says(&w, "Choose Cancel to go back.", "اختر «إلغاء» للعودة.");
        is_kept();
    };
    is_refused(SharedState::Pending);
    assert!(shared.flush(&mut store.db, END).is_err());
    is_kept();
    shared.flush(&mut store.db, 5).unwrap();
    is_refused(SharedState::Ready);
    // There is nothing left to store.
    shared.flush(&mut store.db, 6).unwrap();
    is_kept();
    peer.take(&store.send().unwrap().delta);
    let delta = peer.set("c:0:0", "Fees");
    let after = [(0, 0, "Fees"), FIRST[1], FIRST[2], (2, 0, "Travel")];
    let busy = shared.apply_remote(update(1, delta.clone(), &after));
    assert_eq!(busy, Err(SharedError::Busy));
    is_kept();
    // Neither does the window go away with them.
    w.window().dispatch_event(WindowEvent::CloseRequested);
    wait(1);
    assert!(w.window().is_visible());
    is_kept();
    assert_dialog_says(
        &w,
        "Choose Cancel before you close the window.",
        "اختر «إلغاء» قبل إغلاق النافذة.",
    );

    w.invoke_dismiss();
    assert!(shared.can_close());
    shared.apply_remote(update(1, delta, &after)).unwrap();
    // Cancel took them back.
    assert_eq!(options(), first);
    w.window().dispatch_event(WindowEvent::CloseRequested);
    wait(1);
    assert!(!w.window().is_visible());
}

#[test]
fn calculation_options_are_refused_before_they_change_a_shared_workbook() {
    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    let is_refused = |state| {
        assert_eq!(w.get_message(), NO_OPTIONS);
        assert_eq!(w.get_dialog(), "");
        assert_eq!(shared.state(), Ok(state));
        w.set_message("".into());
    };
    // As they are, changed, and with numbers that no workbook takes.
    for (mode, count) in [(0, "100"), (2, "7"), (0, "7x")] {
        w.set_calculation_mode(mode);
        w.set_iteration_count(count.into());
        assert!(!w.invoke_calculate("settings".into()));
        is_refused(SharedState::Ready);
        assert!(!w.get_read_only() && !w.get_dirty() && !w.get_can_undo());
        assert_eq!(w.get_calculation_mode(), 0);
        assert_eq!(w.get_iteration_count(), "100");
    }

    // The command leaves what is typed where it is.
    go(&w, 2, 0);
    w.set_draft("Travel".into());
    w.invoke_run_command(162);
    is_refused(SharedState::Ready);
    w.set_ui_rtl(true);
    w.invoke_run_command(162);
    assert_eq!(w.get_message(), NO_OPTIONS_AR);
    w.set_ui_rtl(false);
    assert_eq!(w.get_draft(), "Travel");
    assert!(!w.get_can_undo());

    // An edit that waits is not touched either.
    assert!(w.invoke_action(A::Commit, 0), "{}", w.get_message());
    for _ in 0..2 {
        w.invoke_run_command(162);
        is_refused(SharedState::Pending);
        assert!(!w.invoke_calculate("settings".into()));
        is_refused(SharedState::Pending);
    }
    shared.flush(&mut store.db, 5).unwrap();
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    peer.take(&store.send().unwrap().delta);
    assert!(store.send().is_none());
    assert_eq!(peer.cells()["c:2:0"], "Travel");

    // And the workbook goes on.
    assert!(enter(&w, 0, 1, "1500"), "{}", w.get_message());
    shared.flush(&mut store.db, 6).unwrap();
    peer.take(&store.send().unwrap().delta);
    assert_eq!(peer.cells()["c:0:1"], "1500");
    assert!(shared.can_close());
}

#[test]
fn calculation_options_that_were_open_before_sharing_can_only_be_cancelled() {
    let (me, _) = joined();
    let w = window();
    let clipboard = Arc::new(MemoryClipboard::new());
    let local = EditSession::new_blank(false);
    jadawel_slint::bind_editor_with_clipboard(&w, local, None, clipboard).unwrap();
    w.show().unwrap();
    w.invoke_focus_grid();
    w.invoke_run_command(162);
    assert_eq!(w.get_dialog(), "calculation");
    let shared = bind(&w, document(me, Access::Editable, &book(&FIRST))).unwrap();
    assert_eq!(w.get_dialog(), "calculation");
    w.set_calculation_mode(2);
    wait(1);
    assert_dialog_says(&w, "Choose Cancel to go back.", "اختر «إلغاء» للعودة.");
    // From the mode over the other options to Cancel: Apply is not on the way.
    for _ in 0..5 {
        press(&w, &[Key::Tab.into()]);
    }
    press(&w, &[Key::Return.into()]);
    assert_eq!(w.get_dialog(), "");
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    assert!(!w.get_can_undo() && shared.can_close());
    assert!(enter(&w, 2, 0, "Travel"), "{}", w.get_message());
    assert_eq!(shared.state(), Ok(SharedState::Pending));
}

#[test]
fn storing_an_edit_leaves_what_waits_in_a_form() {
    for what in ["rule", "validation"] {
        let (me, _) = joined();
        let (w, mut store) = (window(), Store::new());
        let shared = share(&w, me);
        open_pane(&w, what);
        change_pane(&w, what);
        w.invoke_focus_grid();
        wait(1);
        assert!(enter(&w, 2, 0, "Travel"), "{}", w.get_message());
        let is_kept = || match what {
            "rule" => w.global::<RuleForm>().get_editing(),
            _ => w.global::<EntryForm>().get_editing(),
        };
        assert!(shared.flush(&mut store.db, END).is_err());
        assert!(w.get_dirty() && is_kept() && !shared.can_close(), "{what}");
        shared.flush(&mut store.db, 5).unwrap();
        assert!(!w.get_dirty() && is_kept(), "{what}");
        assert!(!shared.can_close(), "{what}");
        cancel_pane(&w, what);
        assert!(shared.can_close(), "{what}");
    }
}

#[test]
fn calculating_by_command_is_refused_before_it_changes_a_shared_workbook() {
    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    let is_refused = |what: &str| {
        let message = w.get_message();
        let text = "not available in a shared workbook";
        assert!(message.contains(text), "{what}: {message}");
        assert_eq!(shared.state(), Ok(SharedState::Ready), "{what}");
        assert!(!w.get_read_only() && !w.get_dirty(), "{what}");
        assert!(!w.get_can_undo(), "{what}");
        w.set_message("".into());
    };
    for kind in ["book", "sheet"] {
        assert!(!w.invoke_calculate(kind.into()));
        is_refused(kind);
    }
    let (shift, f9): (SharedString, SharedString) = (Key::Shift.into(), Key::F9.into());
    press(&w, std::slice::from_ref(&f9));
    is_refused("F9");
    press(&w, &[shift, f9]);
    is_refused("Shift+F9");
    // The commands do not store what is typed on their way.
    go(&w, 2, 0);
    w.set_draft("half".into());
    for command in [163, 164] {
        w.invoke_run_command(command);
        is_refused("command");
        assert_eq!(w.get_draft(), "half");
    }
    assert!(w.invoke_action(A::Cancel, 0) && shared.can_close());

    // Formulas follow an edit as always.
    assert!(enter(&w, 0, 1, "1500"), "{}", w.get_message());
    shared.flush(&mut store.db, 5).unwrap();
    let batch = store.send().unwrap();
    assert!(store.send().is_none());
    peer.take(&batch.delta);
    assert_eq!(peer.cells()["c:0:1"], "1500");
    let stored = EditSession::open(&batch.projection, Some("a.xlsx"), &Default::default());
    let stored = stored.unwrap();
    let result = stored.workbook().sheets[0].get_cell(1, 1).unwrap();
    assert_eq!(result.value.to_plain_string(), "3000");

    // A workbook of one's own is calculated as before.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("local.xlsx");
    std::fs::write(&file, bytes(&book(&FIRST))).unwrap();
    let own = window();
    open_editor_file(&own, file).unwrap();
    assert!(!own.get_shared_book());
    for kind in ["book", "sheet", "settings"] {
        assert!(own.invoke_calculate(kind.into()), "{}", own.get_message());
    }
}

#[test]
fn calculating_changes_nothing_while_the_edits_are_held() {
    let calculate = |w: &JadawelEditor| {
        for kind in ["book", "sheet"] {
            assert!(!w.invoke_calculate(kind.into()), "{kind}");
            let message = w.get_message();
            assert!(message.contains("cannot be edited right now"), "{message}");
        }
        assert!(!w.invoke_update_link("1 C:/other.xlsx".into()));
        let message = w.get_message();
        assert!(message.contains("cannot be edited right now"), "{message}");
        let (shift, f9): (SharedString, SharedString) = (Key::Shift.into(), Key::F9.into());
        for keys in [vec![f9.clone()], vec![shift, f9]] {
            for text in keys.iter().cloned() {
                w.window().dispatch_event(WindowEvent::KeyPressed { text });
            }
            for text in keys.iter().rev().cloned() {
                w.window().dispatch_event(WindowEvent::KeyReleased { text });
            }
        }
    };

    let (me, _) = joined();
    let w = window();
    let shared = bind(&w, document(me, Access::ReadOnly, &book(&FIRST))).unwrap();
    w.show().unwrap();
    w.invoke_focus_grid();
    calculate(&w);
    assert_eq!(shared.state(), Ok(SharedState::ReadOnly));
    assert!(!w.get_dirty() && !w.get_can_undo() && shared.can_close());

    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    assert!(enter(&w, 0, 1, "1500"), "{}", w.get_message());
    calculate(&w);
    assert_eq!(shared.state(), Ok(SharedState::Pending));
    shared.flush(&mut store.db, 5).unwrap();
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    peer.take(&store.send().unwrap().delta);
    assert!(store.send().is_none());
    assert_eq!(peer.cells()["c:0:1"], "1500");
    // The edit is still the only step.
    assert!(w.invoke_action(A::Undo, 0), "{}", w.get_message());
    shared.flush(&mut store.db, 6).unwrap();
    assert!(!w.get_can_undo());
    peer.take(&store.send().unwrap().delta);
    assert_eq!(peer.cells()["c:0:1"], "1200");
}

#[test]
fn a_cell_keeps_its_name_when_others_move_its_row() {
    let (me, mut peer) = joined();
    let (w, mut store) = (window(), Store::new());
    let shared = share(&w, me);
    // No formula, which would name places.
    let delta = peer.edit(Intent::SetAttr {
        id: sheet(),
        key: "c:1:1".into(),
        value: None,
    });
    shared.apply_remote(update(1, delta, &FIRST[..2])).unwrap();
    let rent = shared.anchor(0, 0, 1).unwrap();
    assert_eq!(shared.locate(rent), Some((0, Location::Visible(0, 1))));

    // Somebody puts a row above the first one, and deletes the second one.
    let new = 1_000_001;
    let title = format!("c:{new}:0");
    let mut rows = vec![new, 0];
    rows.extend(2..40);
    let cols: Vec<u128> = (0..20).collect();
    let delta = peer.set(&title, "Title");
    let moved = [(0, 0, "Title"), (1, 0, "Rent"), (1, 1, "1200")];
    let mut update = update(2, delta, &moved);
    update.order = vec![AxisOrder {
        sheet: sheet(),
        rows,
        cols,
    }];
    shared.apply_remote(update).unwrap();
    assert_eq!(shared.locate(rent), Some((0, Location::Visible(1, 1))));
    assert_eq!(shared.anchor(0, 1, 1), Some(rent));
    assert_eq!(shown(&w, 1, 1), "1200");

    // An edit in the second row goes to the row that was the first.
    assert!(enter(&w, 1, 1, "1300"), "{}", w.get_message());
    shared.flush(&mut store.db, 5).unwrap();
    peer.take(&store.send().unwrap().delta);
    let after = map(&[
        ("c:0:0", "Rent"),
        ("c:0:1", "1300"),
        (title.as_str(), "Title"),
    ]);
    assert_eq!(peer.cells(), after);

    // A formula names places, which are not the same for everybody now.
    assert!(enter(&w, 3, 0, "=B2"));
    let state = Ok(SharedState::Recovery(SharedError::Unsupported));
    assert_eq!(shared.state(), state);
}

#[test]
fn a_document_that_does_not_fit_leaves_the_window_alone() {
    let bind = |engine: Person, access: Access, cells: &[(u32, u32, &str)]| {
        let w = window();
        let result = bind(&w, document(engine, access, &book(cells)));
        (result.map(|shared| shared.state()), w)
    };
    let (me, _) = joined();
    let (result, w) = bind(me, Access::Editable, &FIRST[..2]);
    assert_eq!(result, Err(SharedError::Mismatch));
    assert!(w.get_sheet_name().is_empty());
    for access in [Access::Locked, Access::Partial, Access::TilesOnly] {
        let (me, _) = joined();
        let (result, _) = bind(me, access, &FIRST);
        assert_eq!(result, Err(SharedError::Locked));
    }
    // An engine of somebody else.
    let (_, peer) = joined();
    let (result, _) = bind(peer, Access::Editable, &FIRST);
    assert_eq!(result, Err(SharedError::Locked));
    let (me, _) = joined();
    let (result, w) = bind(me, Access::ReadOnly, &FIRST);
    assert_eq!(result, Ok(Ok(SharedState::ReadOnly)));
    assert!(w.get_read_only());
    w.show().unwrap();
    w.invoke_focus_grid();
    assert!(!enter(&w, 0, 0, "no"));
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Everything that is traced meanwhile, with the crate that traced it.
fn traced(work: impl FnOnce()) -> String {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        tracing::callsite::rebuild_interest_cache();
        work();
    });
    let bytes = log.0.lock().unwrap().clone();
    String::from_utf8(bytes).unwrap()
}

#[test]
fn a_local_workbook_starts_nothing_of_the_cloud() {
    let cloud = ["maktab_sdk", "maktab_desktop", "maktab_collab"];
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("local.xlsx");
    std::fs::write(&file, write_xlsx(book(&FIRST).workbook()).unwrap()).unwrap();
    let copy = dir.path().join("copy.xlsx");
    let log = traced(|| {
        let w = window();
        open_editor_file(&w, file.clone()).unwrap();
        w.show().unwrap();
        w.invoke_focus_grid();
        assert!(enter(&w, 2, 0, "Travel"), "{}", w.get_message());
        assert!(w.invoke_action(A::InsertRow, 0), "{}", w.get_message());
        assert!(w.invoke_action(A::Undo, 0), "{}", w.get_message());
        assert!(!w.get_read_only());
        w.set_parameter(copy.to_string_lossy().as_ref().into());
        assert!(w.invoke_action(A::Save, 0), "{}", w.get_message());
        assert!(!w.get_dirty());
    });
    assert!(!log.is_empty());
    for name in cloud {
        assert!(!log.contains(name), "{name}: {log}");
    }
    // Only the two workbooks: no store, no key and no queue.
    let mut files: Vec<_> = (std::fs::read_dir(dir.path()).unwrap())
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files, ["copy.xlsx", "local.xlsx"]);

    // The same look finds a document that is shared on purpose.
    let (me, _) = joined();
    let log = traced(|| {
        share(&window(), me);
    });
    assert!(log.contains("maktab_sdk"), "{log}");
}
