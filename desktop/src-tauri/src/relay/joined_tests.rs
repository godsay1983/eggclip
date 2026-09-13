use super::*;
use crate::secret_store::SecretStoreError;
use std::{cell::Cell, collections::HashMap};

#[derive(Default)]
struct Vault {
    values: HashMap<String, Vec<u8>>,
    fail_key: bool,
    corrupt_key: bool,
    fail_cleanup: bool,
}
impl SecretBytesStore for Vault {
    fn load_secret(&self, reference: &str) -> Result<Option<Vec<u8>>, SecretStoreError> {
        if self.corrupt_key && reference.starts_with("eggclip.relay.key.") {
            return Ok(Some(vec![0; 32]));
        }
        Ok(self.values.get(reference).cloned())
    }
    fn save_secret(&mut self, reference: &str, value: &[u8]) -> Result<(), SecretStoreError> {
        if self.fail_key && reference.starts_with("eggclip.relay.key.") {
            return Err(SecretStoreError::WriteFailed(1));
        }
        self.values.insert(reference.into(), value.to_vec());
        Ok(())
    }
    fn delete_secret(&mut self, reference: &str) -> Result<(), SecretStoreError> {
        if self.fail_cleanup {
            return Err(SecretStoreError::WriteFailed(1));
        }
        self.values.remove(reference);
        Ok(())
    }
}
fn fixture() -> (JoinInvitation, JoinRequest, JoinGrant) {
    let v: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../protocol/test-vectors/s3/bootstrap.json"
    ))
    .unwrap();
    (
        serde_json::from_value(v["invitation"].clone()).unwrap(),
        serde_json::from_value(v["request"].clone()).unwrap(),
        serde_json::from_value(v["grant"].clone()).unwrap(),
    )
}
#[test]
fn joined_restart_and_idempotent_delivery_preserve_disabled_intent() {
    let path = std::env::temp_dir().join(format!("eggclip-joined-{}.db", Uuid::new_v4()));
    let db = crate::storage::open_database(&path).unwrap();
    let (i, r, g) = fixture();
    let mut vault = Vault::default();
    let ticket = ImportTicket::capture(&db).unwrap();
    assert_eq!(
        import_grant(&db, &mut vault, &ticket, &i, &r, &g, || i.created_at),
        Ok(ImportOutcome::Imported)
    );
    let raw = db.read().unwrap().unwrap();
    for secret in [
        &g.secret_key,
        &g.access_key,
        &g.space_key,
        &i.secret,
        &i.request_url,
    ] {
        assert!(!raw.contains(secret));
    }
    let view =
        serde_json::to_string(&settings::view(settings::read(&db).unwrap(), &vault)).unwrap();
    assert!(!view.contains("keyRef") && !view.contains("requestBinding"));
    drop(db);
    let db = crate::storage::open_database(&path).unwrap();
    let joined = restore(&db, &vault).unwrap().unwrap();
    assert_eq!(joined.space_id, i.space_id);
    assert_eq!(joined.key_version, g.key_version);
    let mut disabled = settings::read(&db).unwrap();
    disabled.enabled = false;
    disabled.generation += 1;
    db.compare_and_set(Some(&raw), &serde_json::to_string(&disabled).unwrap())
        .unwrap();
    let raw = db.read().unwrap();
    assert_eq!(
        import_grant(&db, &mut vault, &ticket, &i, &r, &g, || i.created_at),
        Ok(ImportOutcome::AlreadyImported)
    );
    assert_eq!(db.read().unwrap(), raw);
    assert_eq!(vault.values.len(), 2);
    vault.values.remove(&joined.key_ref);
    assert_eq!(restore(&db, &vault).err(), Some("spaceKey"));
    assert_eq!(db.read().unwrap(), raw);
    drop(db);
    let _ = std::fs::remove_file(path);
}
struct Metadata<'a> {
    db: &'a rusqlite::Connection,
    concurrent: bool,
}
impl RelayMetadata for Metadata<'_> {
    fn read(&self) -> JoinResult<Option<String>> {
        self.db.read()
    }
    fn write(&self, value: &str) -> JoinResult<()> {
        self.db.write(value)
    }
    fn compare_and_set(&self, previous: Option<&str>, value: &str) -> JoinResult<()> {
        if !self.concurrent {
            return Err("storage");
        }
        self.db
            .write(r#"{"generation":1,"enabled":false,"config":null,"credentialRef":null}"#)?;
        self.db.compare_and_set(previous, value)
    }
}
#[test]
fn joined_failed_commit_and_concurrent_settings_change_roll_back_new_secrets_only() {
    for concurrent in [false, true] {
        let db = crate::storage::open_in_memory_database().unwrap();
        let (i, r, g) = fixture();
        let metadata = Metadata {
            db: &db,
            concurrent,
        };
        let mut vault = Vault::default();
        vault
            .values
            .insert("unrelated-existing-key".into(), vec![9; 32]);
        let ticket = ImportTicket::capture(&metadata).unwrap();
        assert_eq!(
            import_grant(&metadata, &mut vault, &ticket, &i, &r, &g, || i.created_at),
            Err(if concurrent { "stale" } else { "storage" })
        );
        assert_eq!(vault.values.len(), 1);
        assert_eq!(
            settings::read(&db).unwrap().generation,
            if concurrent { 1 } else { 0 }
        );
    }
}
#[test]
fn joined_hardware_write_or_readback_failure_keeps_previous_settings() {
    for corrupt in [false, true] {
        let db = crate::storage::open_in_memory_database().unwrap();
        let (i, r, g) = fixture();
        let mut vault = Vault {
            fail_key: !corrupt,
            corrupt_key: corrupt,
            ..Vault::default()
        };
        let ticket = ImportTicket::capture(&db).unwrap();
        assert_eq!(
            import_grant(&db, &mut vault, &ticket, &i, &r, &g, || i.created_at),
            Err("spaceKey")
        );
        assert!(db.read().unwrap().is_none());
        assert!(vault.values.is_empty());
    }
}
#[test]
fn joined_expiry_during_vault_staging_cannot_activate_configuration() {
    let db = crate::storage::open_in_memory_database().unwrap();
    let (i, r, g) = fixture();
    let mut vault = Vault::default();
    let ticket = ImportTicket::capture(&db).unwrap();
    let count = Cell::new(0);
    assert_eq!(
        import_grant(&db, &mut vault, &ticket, &i, &r, &g, || {
            let n = count.get();
            count.set(n + 1);
            if n == 0 {
                i.created_at
            } else {
                i.expires_at
            }
        }),
        Err("expired")
    );
    assert!(db.read().unwrap().is_none());
    assert!(vault.values.is_empty());
}
#[test]
fn joined_stale_ticket_cannot_rebase_and_post_commit_cleanup_failure_is_not_failure() {
    let db = crate::storage::open_in_memory_database().unwrap();
    let (i, r, g) = fixture();
    let mut vault = Vault::default();
    let stale = ImportTicket::capture(&db).unwrap();
    db.write(r#"{"generation":1,"enabled":false,"config":null,"credentialRef":null}"#)
        .unwrap();
    assert_eq!(
        import_grant(&db, &mut vault, &stale, &i, &r, &g, || i.created_at),
        Err("stale")
    );
    assert!(vault.values.is_empty());
    let ticket = ImportTicket::capture(&db).unwrap();
    vault.fail_cleanup = true;
    assert_eq!(
        import_grant(&db, &mut vault, &ticket, &i, &r, &g, || i.created_at),
        Ok(ImportOutcome::Imported)
    );
    assert!(restore(&db, &vault).unwrap().is_some());
}

#[test]
fn joined_failed_import_keeps_previous_configuration_and_credential() {
    let db = crate::storage::open_in_memory_database().unwrap();
    let (i, r, g) = fixture();
    let mut vault = Vault::default();
    let reference = format!("eggclip.s3.{}", Uuid::new_v4());
    vault
        .save_secret(&reference, br#"{"accessKey":"oldAK","secretKey":"oldSK"}"#)
        .unwrap();
    let previous = settings::Record {
        generation: 5,
        enabled: false,
        config: Some(g.config.clone()),
        credential_ref: Some(reference.clone()),
        joined_space: None,
    };
    db.write(&serde_json::to_string(&previous).unwrap())
        .unwrap();
    let ticket = ImportTicket::capture(&db).unwrap();
    let raw = db.read().unwrap();
    vault.fail_key = true;
    assert_eq!(
        import_grant(&db, &mut vault, &ticket, &i, &r, &g, || i.created_at),
        Err("spaceKey")
    );
    assert_eq!(db.read().unwrap(), raw);
    assert_eq!(vault.values.len(), 1);
    assert_eq!(
        settings::credentials(&settings::read(&db).unwrap(), &vault)
            .unwrap()
            .secret_key
            .as_str(),
        "oldSK"
    );
    vault.fail_key = false;
    vault.fail_cleanup = true;
    assert_eq!(
        import_grant(&db, &mut vault, &ticket, &i, &r, &g, || i.created_at),
        Ok(ImportOutcome::Imported)
    );
    assert!(restore(&db, &vault).unwrap().is_some());
    assert_ne!(settings::read(&db).unwrap().credential_ref, Some(reference));
}

#[cfg(windows)]
#[test]
#[ignore = "explicit Windows vault smoke; isolated database and unique synthetic credential/key references"]
fn joined_windows_vault_import_restore_smoke() {
    let db = crate::storage::open_in_memory_database().unwrap();
    let (i, r, g) = fixture();
    let mut vault = crate::secret_store::platform_secret_store();
    let ticket = ImportTicket::capture(&db).unwrap();
    let result = import_grant(&db, &mut vault, &ticket, &i, &r, &g, || i.created_at);
    let restored = restore(&db, &vault);
    // Cleanup runs before assertions, including when restore fails.
    let record = settings::read(&db).unwrap();
    let mut references = Vec::new();
    if let Some(reference) = record.credential_ref {
        references.push(reference);
    }
    if let Some(joined) = record.joined_space {
        references.push(joined.key_ref);
    }
    let mut cleanup_ok = true;
    for reference in references {
        cleanup_ok &= vault.delete_secret(&reference).is_ok();
        cleanup_ok &= vault
            .load_secret(&reference)
            .is_ok_and(|value| value.is_none());
    }
    assert_eq!(result, Ok(ImportOutcome::Imported));
    assert!(restored.unwrap().is_some());
    assert!(cleanup_ok);
}
