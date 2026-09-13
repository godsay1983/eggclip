use super::*;
use crate::sync::relay_transfer::{Download, ObjectTransport};
use std::cell::RefCell;
fn fixture() -> (Membership, Membership, TrustedPeer, Ed25519Identity, String) {
    let v: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../protocol/test-vectors/s3/membership.json"
    ))
    .unwrap();
    (
        serde_json::from_value(v["membership"].clone()).unwrap(),
        serde_json::from_value(v["five"].clone()).unwrap(),
        serde_json::from_value(v["owner"].clone()).unwrap(),
        Ed25519Identity::from_seed(fixed(v["seed"].as_str().unwrap()).unwrap()),
        v["canonical"].as_str().unwrap().into(),
    )
}
#[test]
fn shared_signature_five_devices_and_pinned_identity() {
    let (m, five, owner, id, canonical) = fixture();
    assert_eq!(m.canonical().unwrap(), canonical);
    assert!(m.clone().sign(&id).unwrap() == m);
    assert!(
        Membership::open(&serde_json::to_string(&m).unwrap(), &m.space_id, 1, &owner).unwrap() == m
    );
    five.advance(Some(&m)).unwrap();
    assert_eq!(five.peers(&five.members[2]).unwrap().len(), 4);
    let mut six = five.clone();
    six.members.push(TrustedPeer {
        device_id: "00000000-0000-4000-8000-000000000006".into(),
        identity: crypto::encode_base64url(&Ed25519Identity::from_seed([12; 32]).public_key()),
    });
    assert_eq!(six.validate(), Err("capacity"));
    let mut bad = m.clone();
    bad.signature.replace_range(..1, "A");
    assert!(Membership::open(
        &serde_json::to_string(&bad).unwrap(),
        &m.space_id,
        1,
        &owner
    )
    .is_err());
    assert!(Membership::open(&serde_json::to_string(&m).unwrap(), &m.space_id, 2, &owner).is_err());
    assert!(Membership::open(
        &serde_json::to_string(&m).unwrap(),
        &m.space_id,
        1,
        &m.members[1]
    )
    .is_err());
}
#[test]
fn rejects_rollback_same_revision_forks_and_same_key_removal() {
    let (m, five, _, id, _) = fixture();
    assert_eq!(m.advance(Some(&five)), Err("rollback"));
    let mut fork = five.clone();
    fork.revision = 1;
    fork = fork.sign(&id).unwrap();
    assert_eq!(fork.advance(Some(&m)), Err("rollback"));
    let mut removed = m.clone();
    removed.revision = 3;
    removed.members.pop();
    removed = removed.sign(&id).unwrap();
    assert_eq!(removed.advance(Some(&m)), Err("rotationRequired"));
    let mut duplicate = m.clone();
    duplicate.members[2].identity = duplicate.members[1].identity.clone();
    assert_eq!(duplicate.validate(), Err("identity"));
}
#[derive(Default)]
struct Store {
    raw: RefCell<Option<String>>,
    fail: RefCell<bool>,
}
impl MembershipStore for Store {
    fn read(&self) -> JoinResult<Option<String>> {
        Ok(self.raw.borrow().clone())
    }
    fn compare_and_set(&self, old: Option<&str>, next: &str) -> JoinResult<()> {
        if *self.fail.borrow() {
            return Err("storage");
        }
        if self.raw.borrow().as_deref() != old {
            return Err("stale");
        }
        *self.raw.borrow_mut() = Some(next.into());
        Ok(())
    }
}
#[derive(Default)]
struct Network {
    raw: RefCell<Option<String>>,
    fail_put: RefCell<bool>,
    puts: RefCell<usize>,
}
impl ObjectTransport for Network {
    async fn get(&self, _: &str) -> JoinResult<Option<Download>> {
        Ok(self.raw.borrow().as_ref().map(|w| Download {
            wire: w.clone(),
            etag: "\"revision\"".into(),
        }))
    }
    async fn put(&self, _: &str, wire: &str, etag: Option<&str>) -> JoinResult<()> {
        if *self.fail_put.borrow() {
            return Err("network");
        }
        assert_eq!(etag.is_some(), self.raw.borrow().is_some());
        *self.raw.borrow_mut() = Some(wire.into());
        *self.puts.borrow_mut() += 1;
        Ok(())
    }
}
#[tokio::test]
async fn durable_membership_retries_restart_missing_and_tampered_objects() {
    let (m, five, owner, _, _) = fixture();
    let store = Store::default();
    let network = Network::default();
    let local = &m.members[1];
    assert!(refresh(&network, &store, &m.space_id, 1, &owner, local)
        .await
        .unwrap()
        .is_none());
    *network.fail_put.borrow_mut() = true;
    assert!(publish(&network, &m, &owner).await.is_err());
    *network.fail_put.borrow_mut() = false;
    publish(&network, &m, &owner).await.unwrap();
    publish(&network, &m, &owner).await.unwrap();
    assert_eq!(*network.puts.borrow(), 1);
    *store.fail.borrow_mut() = true;
    assert!(refresh(&network, &store, &m.space_id, 1, &owner, local)
        .await
        .is_err());
    assert!(store.read().unwrap().is_none());
    *store.fail.borrow_mut() = false;
    refresh(&network, &store, &m.space_id, 1, &owner, local)
        .await
        .unwrap();
    publish(&network, &five, &owner).await.unwrap();
    assert_eq!(
        refresh(&network, &store, &m.space_id, 1, &owner, local)
            .await
            .unwrap()
            .unwrap()
            .members
            .len(),
        5
    );
    assert_eq!(publish(&network, &m, &owner).await, Err("rollback"));
    *network.raw.borrow_mut() = Some(serde_json::to_string(&m).unwrap());
    assert_eq!(
        refresh(&network, &store, &m.space_id, 1, &owner, local)
            .await
            .err(),
        Some("rollback")
    );
    *network.raw.borrow_mut() = None;
    assert_eq!(
        refresh(&network, &store, &m.space_id, 1, &owner, local)
            .await
            .err(),
        Some("membershipMissing")
    );
    assert!(
        Membership::open(&store.read().unwrap().unwrap(), &m.space_id, 1, &owner).unwrap() == five
    );
}
