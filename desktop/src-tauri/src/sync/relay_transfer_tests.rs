use super::*;
use crate::storage::relay_journal::SqliteJournal;
use rusqlite::Connection;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
};
const A: &str = "11111111-1111-4111-8111-111111111111";
const B: &str = "22222222-2222-4222-8222-222222222222";
const SPACE: &str = "33333333-3333-4333-8333-333333333333";
const NOW: u64 = 1789257600000;
struct Network {
    values: RefCell<BTreeMap<String, (String, String)>>,
    counter: Cell<u64>,
    lose_response: Cell<bool>,
    reject_put: Cell<bool>,
}
impl Network {
    fn new() -> Self {
        Self {
            values: RefCell::new(BTreeMap::new()),
            counter: Cell::new(0),
            lose_response: Cell::new(false),
            reject_put: Cell::new(false),
        }
    }
}
impl ObjectTransport for Network {
    async fn get(&self, path: &str) -> Result<Option<Download>> {
        Ok(self.values.borrow().get(path).map(|(w, e)| Download {
            wire: w.clone(),
            etag: e.clone(),
        }))
    }
    async fn put(&self, path: &str, wire: &str, etag: Option<&str>) -> Result<()> {
        if self.reject_put.get() {
            return Err("network");
        }
        let mut map = self.values.borrow_mut();
        if map.get(path).map(|(_, e)| e.as_str()) != etag {
            return Err("conflict");
        }
        let n = self.counter.get() + 1;
        self.counter.set(n);
        map.insert(path.into(), (wire.into(), format!("\"{n}\"")));
        if self.lose_response.replace(false) {
            return Err("network");
        }
        Ok(())
    }
}
fn db() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch("CREATE TABLE app_metadata(key TEXT PRIMARY KEY,value TEXT NOT NULL,updated_at INTEGER NOT NULL)").unwrap();
    c
}
fn event(seq: u64, identity: &Ed25519Identity) -> SealedObject {
    objects::seal_event(
        ObjectHeader {
            relay_version: 1,
            kind: "event".into(),
            space_id: SPACE.into(),
            key_version: 1,
            device_id: A.into(),
            object_id: uuid::Uuid::new_v4().to_string(),
            revision: seq,
            created_at: NOW,
            expires_at: NOW + objects::TTL,
        },
        "synthetic shared text",
        0,
        &[7; 32],
        identity,
    )
    .unwrap()
}
#[tokio::test]
async fn encrypted_outbox_to_history_disabled_receiver_and_signed_ack() {
    let ca = db();
    let cb = db();
    let sa = SqliteJournal {
        db: &ca,
        namespace: A,
    };
    let sb = SqliteJournal {
        db: &cb,
        namespace: B,
    };
    let net = Network::new();
    let ia = Ed25519Identity::from_seed([11; 32]);
    let ib = Ed25519Identity::from_seed([12; 32]);
    let a = RelayTransfer {
        store: &sa,
        transport: &net,
        space_id: SPACE,
        key_version: 1,
        device_id: A,
        root: &[7; 32],
        identity: &ia,
    };
    let b = RelayTransfer {
        store: &sb,
        transport: &net,
        space_id: SPACE,
        key_version: 1,
        device_id: B,
        root: &[7; 32],
        identity: &ib,
    };
    a.enqueue_with_history(&event(1, &ia), NOW, 50, 0).unwrap();
    assert_eq!(journal::load(&sa).unwrap().1.history.len(), 1);
    assert!(journal::load(&sa).unwrap().1.latest.is_none());
    assert!(!sa
        .read()
        .unwrap()
        .unwrap()
        .contains("synthetic shared text"));
    net.lose_response.set(true);
    assert_eq!(a.upload_one(NOW).await.unwrap_err(), "network");
    assert_eq!(journal::load(&sa).unwrap().1.outbox.len(), 1);
    assert_eq!(journal::load(&sa).unwrap().1.history.len(), 1);
    a.upload_one(NOW).await.unwrap();
    assert!(journal::load(&sa).unwrap().1.outbox.is_empty());
    assert_eq!(journal::load(&sa).unwrap().1.history.len(), 1);
    assert!(journal::load(&sa).unwrap().1.receipts.is_empty());
    assert_eq!(
        b.receive_page(A, ia.public_key(), 0, NOW, 0).await.unwrap(),
        1
    );
    let state = journal::load(&sb).unwrap().1;
    assert!(state.history.is_empty());
    assert!(state.latest.is_some());
    assert_eq!(state.seen.len(), 1);
    assert_eq!(
        b.receive_page(A, ia.public_key(), 0, NOW, 0).await.unwrap(),
        0
    );
    b.flush_ack(NOW).await.unwrap();
    a.receive_ack(B, ib.public_key(), NOW).await.unwrap();
    assert_eq!(journal::load(&sa).unwrap().1.receipts.len(), 1);
    a.enqueue(&event(2, &ia), NOW).unwrap();
    a.upload_one(NOW).await.unwrap();
    assert_eq!(
        b.receive_page(A, ia.public_key(), 0, NOW, 50)
            .await
            .unwrap(),
        1
    );
    assert_eq!(journal::load(&sb).unwrap().1.history.len(), 1);
}
#[tokio::test]
async fn no_ack_or_cursor_advance_on_missing_event_and_wrong_identity() {
    let ca = db();
    let cb = db();
    let sa = SqliteJournal {
        db: &ca,
        namespace: A,
    };
    let sb = SqliteJournal {
        db: &cb,
        namespace: B,
    };
    let net = Network::new();
    let ia = Ed25519Identity::from_seed([11; 32]);
    let ib = Ed25519Identity::from_seed([12; 32]);
    let a = RelayTransfer {
        store: &sa,
        transport: &net,
        space_id: SPACE,
        key_version: 1,
        device_id: A,
        root: &[7; 32],
        identity: &ia,
    };
    let b = RelayTransfer {
        store: &sb,
        transport: &net,
        space_id: SPACE,
        key_version: 1,
        device_id: B,
        root: &[7; 32],
        identity: &ib,
    };
    let e = event(1, &ia);
    a.enqueue(&e, NOW).unwrap();
    a.upload_one(NOW).await.unwrap();
    let removed = net
        .values
        .borrow_mut()
        .remove(&e.header.path().unwrap())
        .unwrap();
    assert!(b
        .receive_page(A, ia.public_key(), 0, NOW, 50)
        .await
        .is_err());
    assert!(sb.read().unwrap().is_none());
    net.values
        .borrow_mut()
        .insert(e.header.path().unwrap(), removed);
    assert!(b
        .receive_page(A, ib.public_key(), 0, NOW, 50)
        .await
        .is_err());
    assert!(sb.read().unwrap().is_none());
    b.receive_page(A, ia.public_key(), 0, NOW, 50)
        .await
        .unwrap();
}
#[tokio::test]
async fn offline_local_queue_does_not_call_network_and_duplicate_origin_is_rejected() {
    let c = db();
    let store = SqliteJournal {
        db: &c,
        namespace: A,
    };
    let net = Network::new();
    net.reject_put.set(true);
    let id = Ed25519Identity::from_seed([11; 32]);
    let service = RelayTransfer {
        store: &store,
        transport: &net,
        space_id: SPACE,
        key_version: 1,
        device_id: A,
        root: &[7; 32],
        identity: &id,
    };
    let e = event(1, &id);
    service.enqueue(&e, NOW).unwrap();
    service.enqueue(&e, NOW).unwrap();
    assert_eq!(net.counter.get(), 0);
    assert!(service.enqueue(&event(1, &id), NOW).is_err());
    assert_eq!(journal::load(&store).unwrap().1.outbox.len(), 1);
    assert!(service.upload_one(NOW).await.is_err());
    assert!(service.upload_one(NOW + objects::TTL).await.is_err());
    assert_eq!(journal::load(&store).unwrap().1.outbox.len(), 1);
}
#[test]
fn sqlite_restart_cas_and_storage_failure_preserve_pending_content() {
    let path =
        std::env::temp_dir().join(format!("eggclip-journal-{}.sqlite", uuid::Uuid::new_v4()));
    {
        let c = Connection::open(&path).unwrap();
        c.execute_batch("CREATE TABLE app_metadata(key TEXT PRIMARY KEY,value TEXT NOT NULL,updated_at INTEGER NOT NULL)").unwrap();
        let s = SqliteJournal {
            db: &c,
            namespace: A,
        };
        journal::update(&s, |v| {
            v.published_seq = 3;
            Ok(())
        })
        .unwrap();
        let old = s.read().unwrap();
        journal::update(&s, |v| {
            v.published_seq = 4;
            Ok(())
        })
        .unwrap();
        assert!(s
            .compare_and_set(old.as_deref(), old.as_deref().unwrap())
            .is_err());
    }
    {
        let c = Connection::open(&path).unwrap();
        let s = SqliteJournal {
            db: &c,
            namespace: A,
        };
        assert_eq!(journal::load(&s).unwrap().1.published_seq, 4);
        c.execute_batch("PRAGMA query_only=ON").unwrap();
        assert!(journal::update(&s, |v| {
            v.published_seq = 5;
            Ok(())
        })
        .is_err());
        assert_eq!(journal::load(&s).unwrap().1.published_seq, 4);
    }
    std::fs::remove_file(path).unwrap();
}
