// SPDX-License-Identifier: MPL-2.0
//! Two people with the same replicated document, and the window that one of them has it in.
//! Everything here is used by each test binary that shares a workbook.
#[path = "platform.rs"]
mod platform;

use std::collections::BTreeMap;
use std::sync::Arc;

use jadawel_core::{write_xlsx, EditSession};
use jadawel_slint::{
    bind_shared_workbook, ApprovedCheckpoint, ClipboardProvider, EditAction as A, JadawelEditor,
    SharedDocument, SharedEditor, SharedState,
};
use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_desktop::pilot::{scope_key, Access, Binding, Host, Session};
use maktab_protocol::collab::{
    ActionSource, Codec, Digest, EntityId, Intent, LocalOrigin, PeerId, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::drive::ItemId;
use maktab_protocol::{ActorId, DocumentId, DocumentRole, HomeRegion};
use maktab_sdk::mirror::Scope;
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};
use uuid::Uuid;

pub const ME: u64 = 9;
pub const PEER: u64 = 8;

pub struct NoClipboard;
impl ClipboardProvider for NoClipboard {
    fn set_text(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

pub fn doc() -> DocumentId {
    DocumentId(Uuid::from_u128(3))
}

pub fn sheet() -> EntityId {
    EntityId(Uuid::from_u128(0x77))
}

pub fn scope() -> Scope {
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

pub fn binding() -> Binding {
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
pub struct Person(pub Box<dyn CollabEngine>, pub u64);

impl Person {
    pub fn new(peer: u64) -> Self {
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

    pub fn edit(&mut self, intent: Intent) -> Vec<u8> {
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

    pub fn take(&mut self, delta: &[u8]) {
        assert!(!self.0.import(delta).unwrap().pending);
    }
}

pub fn map(cells: &[(&str, &str)]) -> BTreeMap<String, String> {
    let cells = cells.iter();
    cells.map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// A workbook with these cells, by row, column and what is typed.
pub fn book(cells: &[(u32, u32, &str)]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (row, col, raw) in cells {
        s.set_cell_input(0, *row, *col, raw).unwrap();
    }
    s
}

pub const FIRST: [(u32, u32, &str); 3] = [(0, 0, "Rent"), (0, 1, "1200"), (1, 1, "=B1*2")];

/// Two people with the same first document, and the workbook that it stands for.
pub fn joined() -> (Person, Person) {
    joined_with(&[])
}

/// The same with more cells.
pub fn joined_with(more: &[(&str, &str)]) -> (Person, Person) {
    let mut cells = map(&[("c:0:0", "Rent"), ("c:0:1", "1200"), ("c:1:1", "=B1*2")]);
    cells.extend(map(more));
    joined_sheets(vec![(sheet(), "Sheet1", cells)])
}

pub fn joined_sheets(sheets: Vec<(EntityId, &str, BTreeMap<String, String>)>) -> (Person, Person) {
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

pub fn window() -> JadawelEditor {
    platform::init_platform(false);
    let w = JadawelEditor::new().unwrap();
    w.set_ui_rtl(false);
    w.window().set_size(LogicalSize::new(1360., 840.));
    w
}

pub fn bytes(book: &EditSession) -> Vec<u8> {
    write_xlsx(book.workbook()).unwrap()
}

/// What a host brings that joined the document and got this workbook with it.
pub fn document(engine: Person, access: Access, book: &EditSession) -> SharedDocument {
    document_from(engine, access, bytes(book))
}

pub fn document_from(engine: Person, access: Access, package: Vec<u8>) -> SharedDocument {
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

pub fn share(w: &JadawelEditor, me: Person) -> SharedEditor {
    share_book(w, me, book(&FIRST))
}

pub fn share_book(w: &JadawelEditor, me: Person, book: EditSession) -> SharedEditor {
    share_with(w, me, &book, Arc::new(NoClipboard))
}

pub fn share_with(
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

pub fn go(w: &JadawelEditor, row: i32, col: i32) {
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

pub fn enter(w: &JadawelEditor, row: i32, col: i32, raw: &str) -> bool {
    go(w, row, col);
    w.set_draft(raw.into());
    w.invoke_action(A::Commit, 0)
}
