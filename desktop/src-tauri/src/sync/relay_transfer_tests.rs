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
async fn durable_partial_pages_cannot_promote_backlog_to_live_and_duplicates_are_not_candidates() {
    use crate::sync::relay_realtime::Realtime;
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
    for seq in 1..=9 {
        a.enqueue(&event(seq, &ia), NOW).unwrap();
        a.upload_one(NOW).await.unwrap();
    }
    let cursors = || {
        let mut values = std::collections::BTreeMap::<String, u64>::new();
        for seen in journal::load(&sb).unwrap().1.seen {
            let v = values.entry(seen.device_id).or_default();
            *v = (*v).max(seen.seq);
        }
        values
    };
    let mut realtime = Realtime::default();
    let pass = realtime.begin("scope".into(), 0, NOW, Some(1), cursors());
    let page = b
        .receive_page_events(A, ia.public_key(), 0, NOW, 0)
        .await
        .unwrap();
    assert_eq!(page.events.len(), 8);
    assert!(!page.complete);
    assert_eq!(
        realtime.finish(
            &pass,
            &page
                .events
                .iter()
                .map(|v| v.header.clone())
                .collect::<Vec<_>>(),
            page.complete,
            1,
            NOW + 1,
            Some(1)
        ),
        None
    );
    assert!(journal::load(&sb).unwrap().1.history.is_empty());
    let pass = realtime.begin("scope".into(), 1000, NOW + 1000, Some(1), cursors());
    let page = b
        .receive_page_events(A, ia.public_key(), 0, NOW + 1000, 0)
        .await
        .unwrap();
    assert_eq!(page.events.len(), 1);
    assert!(page.complete);
    assert_eq!(
        realtime.finish(
            &pass,
            &page
                .events
                .iter()
                .map(|v| v.header.clone())
                .collect::<Vec<_>>(),
            page.complete,
            1001,
            NOW + 1001,
            Some(1)
        ),
        None
    );
    let mut header = event(10, &ia).header;
    header.created_at = NOW + 1500;
    header.expires_at = header.created_at + objects::TTL;
    let live = objects::seal_event(header, "synthetic live", 0, &[7; 32], &ia).unwrap();
    a.enqueue(&live, NOW + 1500).unwrap();
    a.upload_one(NOW + 1500).await.unwrap();
    let pass = realtime.begin("scope".into(), 2000, NOW + 2000, Some(1), cursors());
    let page = b
        .receive_page_events(A, ia.public_key(), 0, NOW + 2000, 0)
        .await
        .unwrap();
    assert_eq!(page.events.len(), 1);
    assert!(page.complete);
    assert_eq!(
        realtime.finish(
            &pass,
            &page
                .events
                .iter()
                .map(|v| v.header.clone())
                .collect::<Vec<_>>(),
            page.complete,
            2001,
            NOW + 2001,
            Some(1)
        ),
        Some(0)
    );
    let duplicate = b
        .receive_page_events(A, ia.public_key(), 0, NOW + 2001, 0)
        .await
        .unwrap();
    assert!(duplicate.events.is_empty());
    assert!(duplicate.complete);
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
    assert!(!service.upload_one(NOW + objects::TTL).await.unwrap());
    assert_eq!(journal::load(&store).unwrap().1.outbox.len(), 0);
    assert!(journal::load(&store).unwrap().1.expired_events.is_empty());
}

#[tokio::test]
async fn expired_outbox_and_ack_do_not_block_fresh_delivery_after_restart() {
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
    a.enqueue(&event(1, &ia), NOW).unwrap();
    a.upload_one(NOW).await.unwrap();
    b.receive_page(A, ia.public_key(), 0, NOW, 50)
        .await
        .unwrap();
    let old_ack = journal::load(&sb).unwrap().1.acknowledgements[0]
        .wire
        .clone();
    let expired = event(2, &ia);
    a.enqueue_with_history(&expired, NOW, 50, 0).unwrap();
    let later = NOW + objects::TTL + 1;
    let mut h = event(3, &ia).header;
    h.created_at = later;
    h.expires_at = later + objects::TTL;
    let fresh = objects::seal_event(h, "fresh synthetic", 0, &[7; 32], &ia).unwrap();
    a.enqueue_with_history(&fresh, later, 50, 0).unwrap();
    let s = journal::load(&sa).unwrap().1;
    assert_eq!(s.outbox.len(), 1);
    assert_eq!(s.expired_events, vec![expired.header.object_id.clone()]);
    a.upload_one(later).await.unwrap();
    assert!(!net
        .values
        .borrow()
        .contains_key(&expired.header.path().unwrap()));
    assert_eq!(
        b.receive_page(A, ia.public_key(), 0, later, 50)
            .await
            .unwrap(),
        1
    );
    b.flush_ack(later).await.unwrap();
    assert!(journal::load(&sb).unwrap().1.acknowledgements.is_empty());
    let h = objects::parse_object(&old_ack).unwrap().header;
    let ack = net
        .values
        .borrow()
        .get(&h.path().unwrap())
        .unwrap()
        .0
        .clone();
    assert_ne!(old_ack, ack);
    assert!(objects::parse_object(&ack).unwrap().header.revision > h.revision);
    assert!(a.receive_ack(B, ib.public_key(), later).await.unwrap());
    let s = journal::load(&sa).unwrap().1;
    assert!(s.outbox.is_empty());
    assert_eq!(s.published_seq, 3);
    assert_eq!(s.expired_events, vec![expired.header.object_id]);
    journal::update(&sa, |s| journal::retain_received(s, 0, 0)).unwrap();
    assert!(journal::load(&sa).unwrap().1.expired_events.is_empty());
}

#[test]
fn legacy_journal_migrates_terminal_outcomes_without_resetting_state() {
    let c = db();
    let store = SqliteJournal {
        db: &c,
        namespace: A,
    };
    let mut legacy = serde_json::to_value(journal::Journal::default()).unwrap();
    legacy.as_object_mut().unwrap().remove("expiredEvents");
    legacy["publishedSeq"] = serde_json::json!(7);
    store.compare_and_set(None, &legacy.to_string()).unwrap();
    let state = journal::load(&store).unwrap().1;
    assert_eq!(state.published_seq, 7);
    assert!(state.expired_events.is_empty());
    journal::update(&store, |_| Ok(())).unwrap();
    assert!(store.read().unwrap().unwrap().contains("expiredEvents"));
}

#[test]
fn expired_retirement_does_not_bypass_authentication() {
    let c = db();
    let store = SqliteJournal {
        db: &c,
        namespace: A,
    };
    let net = Network::new();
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
    service
        .enqueue_with_history(&event(1, &id), NOW, 50, 0)
        .unwrap();
    journal::update(&store, |s| {
        let mut bad = objects::parse_object(&s.outbox[0].event)?;
        bad.header.revision += 1;
        s.outbox[0].event = serde_json::to_string(&bad).unwrap();
        Ok(())
    })
    .unwrap();
    assert_eq!(service.retire_expired(NOW + objects::TTL), Err("signature"));
    let state = journal::load(&store).unwrap().1;
    assert_eq!(state.outbox.len(), 1);
    assert!(state.expired_events.is_empty());
    assert_eq!(net.counter.get(), 0);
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
