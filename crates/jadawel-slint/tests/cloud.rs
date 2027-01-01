// SPDX-License-Identifier: MPL-2.0
//! A shared workbook in the real editor window, with the replicated document and the sealed
//! store that the app would use. There is no account and no server here: what a host checks
//! before it shares a workbook is made up by these tests.
#![cfg(feature = "cloud")]
#[path = "support/platform.rs"]
mod test_platform;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use jadawel_core::{write_xlsx, EditSession};
use jadawel_slint::{
    bind_shared_workbook, open_editor_file, AxisOrder, ClipboardProvider, EditAction as A,
    JadawelEditor, RemoteUpdate, SharedDocument, SharedEditor, SharedError, SharedState,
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
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};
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

    fn cells(&self) -> BTreeMap<String, String> {
        let doc = self.0.project().unwrap();
        let cells = doc.nodes[&sheet()].attrs.iter();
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

const FIRST: [(u32, u32, &str); 3] = [(0, 0, "Rent"), (0, 1, "1200"), (1, 1, "=B1*2")];

/// Two people with the same first document, and the workbook that it stands for.
fn joined() -> (Person, Person) {
    let (mut me, mut peer) = (Person::new(ME), Person::new(PEER));
    let mut attrs = map(&[("c:0:0", "Rent"), ("c:0:1", "1200"), ("c:1:1", "=B1*2")]);
    attrs.insert("name".into(), "Sheet1".into());
    let first = peer.edit(Intent::Compound(vec![
        Intent::SetMetadata {
            key: "app".into(),
            value: Some("jadawel".into()),
        },
        Intent::CreateNode {
            id: sheet(),
            parent: None,
            index: Some(0),
            node_kind: "sheet".into(),
            attrs,
        },
    ]));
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

fn document(engine: Person, access: Access) -> SharedDocument {
    SharedDocument {
        session: Session::attach(binding(), access, 0),
        engine: engine.0,
        actor: ActorId(Uuid::from_u128(u128::from(ME))),
        role: DocumentRole::Editor,
        manifest: b"manifest".to_vec(),
    }
}

fn share(w: &JadawelEditor, me: Person) -> SharedEditor {
    let document = document(me, Access::Editable);
    let shared = bind_shared_workbook(w, book(&FIRST), document, Arc::new(NoClipboard)).unwrap();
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
    RemoteUpdate {
        binding: binding(),
        sequence,
        delta,
        projection: write_xlsx(book(cells).workbook()).unwrap(),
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
    assert!(!w.get_read_only() && shared.can_close());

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
    assert!(!enter(&w, 0, 0, &"x".repeat(40_000)));
    assert!(!w.get_message().is_empty());
    assert_eq!(shared.state(), Ok(SharedState::Ready));
    assert!(shared.can_close());
    shared.flush(&mut store.db, 5).unwrap();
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
    let edits: [(&str, fn(&JadawelEditor) -> bool); 3] = [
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
        let document = document(engine, access);
        let result = bind_shared_workbook(&w, book(cells), document, Arc::new(NoClipboard));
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
