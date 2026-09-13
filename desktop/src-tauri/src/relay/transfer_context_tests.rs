use super::*;
use crate::{
    crypto::{encode_base64url, X25519Secret},
    relay::{bootstrap, bootstrap_transport, enrollment::OwnerEnrollment},
    secret_store::SecretStoreError,
};
use std::collections::HashMap;
#[derive(Default)]
struct Vault(HashMap<String, Vec<u8>>);
impl SecretBytesStore for Vault {
    fn load_secret(&self, k: &str) -> Result<Option<Vec<u8>>, SecretStoreError> {
        Ok(self.0.get(k).cloned())
    }
    fn save_secret(&mut self, k: &str, v: &[u8]) -> Result<(), SecretStoreError> {
        self.0.insert(k.into(), v.into());
        Ok(())
    }
    fn delete_secret(&mut self, k: &str) -> Result<(), SecretStoreError> {
        self.0.remove(k);
        Ok(())
    }
}
fn fixture() -> (
    Connection,
    Vault,
    LocalDeviceIdentitySummary,
    OwnerEnrollment,
    u64,
) {
    let v: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../protocol/test-vectors/s3/bootstrap.json"
    ))
    .unwrap();
    let db = crate::storage::open_in_memory_database().unwrap();
    let mut vault = Vault::default();
    let seed = bootstrap::fixed::<32>(v["keys"]["ownerSeed"].as_str().unwrap()).unwrap();
    let local = LocalDeviceIdentitySummary {
        device_id: v["invitation"]["ownerId"].as_str().unwrap().into(),
        identity_public_key: encode_base64url(&Ed25519Identity::from_seed(seed).public_key()),
        private_key_ref: "synthetic-identity".into(),
        created_at_ms: 0,
    };
    vault.save_secret(&local.private_key_ref, &seed).unwrap();
    let key = format!("eggclip.s3.{}", uuid::Uuid::new_v4());
    vault
        .save_secret(
            &key,
            br#"{"accessKey":"syntheticAK","secretKey":"syntheticSK"}"#,
        )
        .unwrap();
    db.write(&serde_json::json!({"generation":1,"enabled":true,"config":v["grant"]["config"],"credentialRef":key}).to_string()).unwrap();
    let (space, grant, generation) =
        crate::relay::owner_space::grant(&db, &mut vault, &local).unwrap();
    let now = v["invitation"]["createdAt"].as_u64().unwrap();
    let owner = OwnerEnrollment::start(
        grant,
        space,
        local.device_id.clone(),
        Ed25519Identity::from_seed(seed),
        generation,
        &db,
        now,
    )
    .unwrap();
    (db, vault, local, owner, now)
}
fn request(
    owner: &OwnerEnrollment,
    now: u64,
    seed: u8,
    id: String,
) -> (bootstrap::JoinRequest, String) {
    let i =
        bootstrap_transport::parse_invitation_string(&owner.invitation_string(now).unwrap(), now)
            .unwrap();
    let identity = Ed25519Identity::from_seed([seed; 32]);
    let r = bootstrap::sign_request(
        &i,
        bootstrap::JoinRequest {
            version: 1,
            invitation_id: i.invitation_id.clone(),
            client_id: id,
            client_identity: encode_base64url(&identity.public_key()),
            client_ephemeral: encode_base64url(
                &X25519Secret::from_private_key([17; 32]).public_key(),
            ),
            nonce: encode_base64url(&[19; 32]),
            signature: String::new(),
            proof: String::new(),
        },
        &identity,
        now,
    )
    .unwrap();
    let binding = owner.confirmation(&r, now).unwrap().1;
    (r, binding)
}
#[test]
fn captured_text_is_encrypted_and_durable_without_network_or_history() {
    use crate::{
        storage::{relay_journal::SqliteJournal, repositories::SettingsRepository},
        sync::relay_journal,
    };
    let (mut db, vault, local, _, _) = fixture();
    let context = restore(&db, &vault, &local).unwrap().unwrap();
    let mut policy = crate::sync::AppSettings::default();
    policy.history_enabled = false;
    SettingsRepository::new(&db)
        .save_app_settings(&policy, 1)
        .unwrap();
    super::super::manual::enqueue_text(&mut db, &context, &policy, "synthetic captured first")
        .unwrap();
    super::super::manual::enqueue_text(&mut db, &context, &policy, "synthetic captured second")
        .unwrap();
    let journal = || {
        relay_journal::load(&SqliteJournal {
            db: &db,
            namespace: &context.namespace,
        })
        .unwrap()
        .1
    };
    let state = journal();
    assert_eq!(state.outbox.len(), 2);
    assert!(state.history.is_empty());
    assert!(!serde_json::to_string(&state)
        .unwrap()
        .contains("synthetic captured"));
    let first = crate::relay::objects::parse_object(&state.outbox[0].event).unwrap();
    let second = crate::relay::objects::parse_object(&state.outbox[1].event).unwrap();
    assert!(first.header.revision < second.header.revision);
    let (_, plaintext) = crate::relay::objects::open_event(
        &state.outbox[0].event,
        &crate::relay::objects::ObjectContext {
            kind: "event".into(),
            space_id: context.scope.space_id.clone(),
            key_version: context.scope.key_version,
            device_id: context.scope.device_id.clone(),
            object_id: first.header.object_id,
            identity: context.identity.public_key(),
        },
        &context.root,
        crate::settings::now_ms().unwrap(),
    )
    .unwrap();
    assert_eq!(
        crate::crypto::decode_base64url(&plaintext.text_base64).unwrap(),
        b"synthetic captured first"
    );
    policy.sync_enabled = false;
    SettingsRepository::new(&db)
        .save_app_settings(&policy, 2)
        .unwrap();
    assert_eq!(
        super::super::manual::enqueue_text(&mut db, &context, &policy, "paused"),
        Err("paused")
    );
    policy.sync_enabled = true;
    SettingsRepository::new(&db)
        .save_app_settings(&policy, 3)
        .unwrap();
    assert_eq!(
        super::super::manual::enqueue_text(
            &mut db,
            &context,
            &policy,
            "eggclip-s3://join/synthetic"
        ),
        Err("clipboard")
    );
    let raw = db.read().unwrap().unwrap();
    db.write(&raw.replace("\"generation\":1", "\"generation\":2"))
        .unwrap();
    assert_eq!(
        super::super::manual::enqueue_text(&mut db, &context, &policy, "old target"),
        Err("stale")
    );
    assert_eq!(
        relay_journal::load(&SqliteJournal {
            db: &db,
            namespace: &context.namespace
        })
        .unwrap()
        .1
        .outbox
        .len(),
        2
    );
}

#[test]
fn sent_records_are_visible_with_encrypted_storage_and_history_off_keeps_only_pending() {
    use super::super::manual;
    use crate::{
        storage::{relay_journal::SqliteJournal, repositories::SettingsRepository},
        sync::relay_journal,
    };
    let (mut db, vault, local, _, _) = fixture();
    let context = restore(&db, &vault, &local).unwrap().unwrap();
    let mut policy = crate::sync::AppSettings::default();
    manual::enqueue_text(&mut db, &context, &policy, "synthetic outgoing record").unwrap();
    let pending = manual::view(&db, &context, "network", &policy).unwrap();
    assert_eq!(pending.received.len(), 1);
    assert_eq!(pending.received[0].direction, "sent");
    assert_eq!(pending.received[0].delivery, "pending");
    assert_eq!(pending.received[0].text, "synthetic outgoing record");
    let store = SqliteJournal {
        db: &db,
        namespace: &context.namespace,
    };
    let state = relay_journal::load(&store).unwrap().1;
    assert_eq!(state.history.len(), 1);
    assert!(state.latest.is_none());
    assert!(!serde_json::to_string(&state)
        .unwrap()
        .contains("synthetic outgoing record"));
    // Simulate only the final durable dequeue; transport publication is covered by transfer tests.
    relay_journal::update(&store, |s| {
        s.outbox.clear();
        Ok(())
    })
    .unwrap();
    assert_eq!(
        manual::view(&db, &context, "ready", &policy)
            .unwrap()
            .received[0]
            .delivery,
        "uploaded"
    );
    policy.history_enabled = false;
    SettingsRepository::new(&db)
        .save_app_settings(&policy, 2)
        .unwrap();
    manual::enqueue_text(&mut db, &context, &policy, "synthetic pending only").unwrap();
    let view = manual::view(&db, &context, "ready", &policy).unwrap();
    assert_eq!(view.received.len(), 1);
    assert_eq!(view.received[0].delivery, "pending");
    let store = SqliteJournal {
        db: &db,
        namespace: &context.namespace,
    };
    assert!(relay_journal::load(&store).unwrap().1.history.is_empty());
    relay_journal::update(&store, |s| {
        s.outbox.clear();
        Ok(())
    })
    .unwrap();
    assert!(manual::view(&db, &context, "ready", &policy)
        .unwrap()
        .received
        .is_empty());
}
#[test]
fn approval_and_member_commit_are_atomic_and_retry_is_idempotent() {
    let (mut db, vault, local, owner, now) = fixture();
    let (r, binding) = request(&owner, now, 12, uuid::Uuid::new_v4().to_string());
    let initial = restore(&db, &vault, &local).unwrap().unwrap();
    assert!(initial.peers.is_empty());
    assert_eq!(
        owner
            .prepare_delivery_with_member(&r, "", 1, &mut db, || now)
            .err(),
        Some("confirmation")
    );
    db.execute_batch("CREATE TRIGGER reject_relay_peer BEFORE INSERT ON app_metadata WHEN NEW.key LIKE 's3_transfer_peers_v1:%' BEGIN SELECT RAISE(ABORT,'synthetic'); END;").unwrap();
    assert_eq!(
        owner
            .prepare_delivery_with_member(&r, &binding, 1, &mut db, || now)
            .err(),
        Some("storage")
    );
    let raw: String = db
        .query_row(
            "SELECT value FROM app_metadata WHERE key LIKE 's3_bootstrap_owner_v1:%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(raw.contains("\"state\":\"pending\""));
    assert!(peers(&db, &initial.scope).unwrap().is_empty());
    db.execute_batch("DROP TRIGGER reject_relay_peer;").unwrap();
    let first = owner
        .prepare_delivery_with_member(&r, &binding, 1, &mut db, || now)
        .unwrap();
    let second = owner
        .prepare_delivery_with_member(&r, &binding, 1, &mut db, || now)
        .unwrap();
    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
    let restored = restore(&db, &vault, &local).unwrap().unwrap();
    assert_eq!(restored.peers.len(), 1);
    assert_eq!(restored.peers[0].identity, r.client_identity);
    assert_eq!(restored.namespace, initial.namespace);
    let raw: String = db
        .query_row(
            "SELECT value FROM app_metadata WHERE key LIKE 's3_transfer_peers_v1:%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!raw.contains(&binding));
    assert!(!raw.contains("syntheticSK"));
}
#[test]
fn restore_is_read_only_fails_closed_and_generation_does_not_reset_namespace() {
    let (db, mut vault, local, _, _) = fixture();
    let context = restore(&db, &vault, &local).unwrap().unwrap();
    let raw = db.read().unwrap().unwrap();
    let mut changed: serde_json::Value = serde_json::from_str(&raw).unwrap();
    changed["generation"] = 2.into();
    db.write(&changed.to_string()).unwrap();
    assert_eq!(context.ensure_current(&db), Err("stale"));
    assert_eq!(
        restore(&db, &vault, &local).unwrap().unwrap().namespace,
        context.namespace
    );
    changed["enabled"] = false.into();
    db.write(&changed.to_string()).unwrap();
    assert!(restore(&db, &vault, &local).unwrap().is_none());
    db.write(&raw).unwrap();
    vault.0.remove(&local.private_key_ref);
    assert_eq!(restore(&db, &vault, &local).err(), Some("identity"));
    assert_eq!(db.read().unwrap().unwrap(), raw);
    changed["enabled"] = true.into();
    changed["config"]["prefix"] = "eggclip/other/".into();
    db.write(&changed.to_string()).unwrap();
    assert_eq!(restore(&db, &vault, &local).err(), Some("target"));
}
#[test]
fn member_limit_and_identity_conflicts_cannot_consume_an_invitation() {
    let (mut db, mut vault, local, owner, now) = fixture();
    let scope = restore(&db, &vault, &local).unwrap().unwrap().scope;
    for seed in 20..24 {
        remember_approved(
            &db,
            &scope,
            TrustedPeer {
                device_id: uuid::Uuid::new_v4().to_string(),
                identity: encode_base64url(&Ed25519Identity::from_seed([seed; 32]).public_key()),
            },
        )
        .unwrap();
    }
    let (r, binding) = request(&owner, now, 24, uuid::Uuid::new_v4().to_string());
    assert_eq!(
        owner
            .prepare_delivery_with_member(&r, &binding, 1, &mut db, || now)
            .err(),
        Some("capacity")
    );
    assert_eq!(peers(&db, &scope).unwrap().len(), 4);
    let raw: String = db
        .query_row(
            "SELECT value FROM app_metadata WHERE key LIKE 's3_bootstrap_owner_v1:%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(raw.contains("\"state\":\"pending\""));
    let existing = peers(&db, &scope).unwrap().remove(0);
    assert_eq!(
        remember_approved(
            &db,
            &scope,
            TrustedPeer {
                device_id: existing.device_id,
                identity: r.client_identity
            }
        ),
        Err("identity")
    );
    let key_ref = crate::relay::owner_space::restore(&db, &scope.config, &local)
        .unwrap()
        .unwrap()
        .key_ref;
    vault.0.remove(&key_ref);
    assert_eq!(restore(&db, &vault, &local).err(), Some("spaceKey"));
}
#[test]
fn shared_namespace_vector_is_stable_and_separates_targets() {
    let v: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../protocol/test-vectors/s3/transfer-scope.json"
    ))
    .unwrap();
    let scope: TransferScope = serde_json::from_value(v["scope"].clone()).unwrap();
    assert_eq!(scope.namespace().unwrap(), v["namespace"].as_str().unwrap());
    let mut other = scope.clone();
    other.config.prefix = "eggclip/other/".into();
    assert_ne!(scope.namespace().unwrap(), other.namespace().unwrap());
    other = scope.clone();
    other.key_version += 1;
    assert_ne!(scope.namespace().unwrap(), other.namespace().unwrap());
}

#[test]
fn joining_client_recovers_owner_identity_and_key_after_import() {
    let (db, mut vault, _, _, now) = fixture();
    let v: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../protocol/test-vectors/s3/bootstrap.json"
    ))
    .unwrap();
    let invitation: bootstrap::JoinInvitation =
        serde_json::from_value(v["invitation"].clone()).unwrap();
    let request: bootstrap::JoinRequest = serde_json::from_value(v["request"].clone()).unwrap();
    let grant: bootstrap::JoinGrant = serde_json::from_value(v["grant"].clone()).unwrap();
    let ticket = crate::relay::joined::ImportTicket::capture(&db).unwrap();
    crate::relay::joined::import_grant(
        &db,
        &mut vault,
        &ticket,
        &invitation,
        &request,
        &grant,
        || now,
    )
    .unwrap();
    let local = LocalDeviceIdentitySummary {
        device_id: request.client_id,
        identity_public_key: request.client_identity,
        private_key_ref: "synthetic-client-identity".into(),
        created_at_ms: now,
    };
    vault
        .save_secret(
            &local.private_key_ref,
            &bootstrap::fixed::<32>(v["keys"]["clientSeed"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
    let context = restore(&db, &vault, &local).unwrap().unwrap();
    assert_eq!(context.peers.len(), 1);
    assert_eq!(context.peers[0].device_id, invitation.owner_id);
    assert_eq!(context.peers[0].identity, invitation.owner_identity);
    assert_eq!(
        *context.root,
        bootstrap::fixed::<32>(&grant.space_key).unwrap()
    );
    assert_eq!(context.namespace, "f80d772f-64c7-8f73-a62a-7ff6458f823c");
}
