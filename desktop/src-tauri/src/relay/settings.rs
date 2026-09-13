//! Optional relay configuration, shared by enrollment and guarded receive/retry scheduling.
use super::{
    client::{Condition, RelayError, S3Client},
    signing::Credentials,
    S3RelayConfig,
};
use crate::{
    secret_store::{platform_secret_store, SecretBytesStore},
    storage::relay_settings::RelayMetadata,
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::AppHandle;
use uuid::Uuid;
use zeroize::Zeroizing;

pub(super) static SETTINGS_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Record {
    pub generation: u32,
    pub enabled: bool,
    pub config: Option<S3RelayConfig>,
    pub credential_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_space: Option<super::joined::JoinedSpace>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    generation: u32,
    enabled: bool,
    config: Option<S3RelayConfig>,
    credentials_configured: bool,
}

// Input-only, never returned or logged.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialInput {
    access_key: String,
    secret_key: String,
}

pub(super) fn read(metadata: &impl RelayMetadata) -> Result<Record, &'static str> {
    decode(metadata.read()?.as_deref())
}
pub(super) fn decode(raw: Option<&str>) -> Result<Record, &'static str> {
    let record: Record = match raw {
        None => Record::default(),
        Some(value) => serde_json::from_str(&value).map_err(|_| "storage")?,
    };
    if let Some(joined) = &record.joined_space {
        joined.validate()?;
        if record.config.is_none() || joined.import_generation > record.generation {
            return Err("storage");
        }
    }
    if let Some(config) = &record.config {
        config.validate().map_err(|_| "storage")?;
    }
    if record.config.is_some() != record.credential_ref.is_some()
        || (record.enabled && record.config.is_none())
    {
        return Err("storage");
    }
    if let Some(reference) = &record.credential_ref {
        if !reference.starts_with("eggclip.s3.") || Uuid::parse_str(&reference[11..]).is_err() {
            return Err("storage");
        }
    }
    Ok(record)
}

pub(super) fn credentials(
    record: &Record,
    vault: &impl SecretBytesStore,
) -> Result<Credentials, &'static str> {
    let reference = record.credential_ref.as_ref().ok_or("credentials")?;
    let bytes = Zeroizing::new(
        vault
            .load_secret(reference)
            .map_err(|_| "credentials")?
            .ok_or("credentials")?,
    );
    let input: CredentialInput = serde_json::from_slice(&bytes).map_err(|_| "credentials")?;
    Credentials::new(input.access_key, input.secret_key).map_err(|_| "credentials")
}

pub(super) fn view(record: Record, vault: &impl SecretBytesStore) -> SettingsView {
    let configured = credentials(&record, vault).is_ok();
    SettingsView {
        generation: record.generation,
        enabled: record.enabled,
        config: record.config,
        credentials_configured: configured,
    }
}

fn save(
    metadata: &impl RelayMetadata,
    vault: &mut impl SecretBytesStore,
    expected: u32,
    config: S3RelayConfig,
    input: Option<CredentialInput>,
    enabled: bool,
) -> Result<SettingsView, &'static str> {
    config.validate().map_err(|_| "invalidInput")?;
    let raw = metadata.read()?;
    let old = decode(raw.as_deref())?;
    if old.generation != expected {
        return Err("stale");
    }
    let supplied = input.is_some();
    // Never silently reuse credentials when endpoint, region, bucket or prefix changes.
    let pair = match input {
        Some(input) => {
            Credentials::new(input.access_key, input.secret_key).map_err(|_| "credentials")?
        }
        None => {
            if serde_json::to_string(&old.config).ok() != serde_json::to_string(&Some(&config)).ok()
            {
                return Err("credentials");
            }
            credentials(&old, vault)?
        }
    };
    // Validate addressing constraints before writing anything.
    S3Client::new(
        config.clone(),
        Credentials::new(pair.access_key.to_string(), pair.secret_key.to_string())
            .map_err(|_| "credentials")?,
    )
    .map_err(|_| "invalidInput")?;
    let reference = if supplied {
        format!("eggclip.s3.{}", Uuid::new_v4())
    } else {
        old.credential_ref.clone().ok_or("credentials")?
    };
    let next = Record {
        generation: old.generation.checked_add(1).ok_or("storage")?,
        enabled,
        joined_space: if old
            .config
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| "storage")?
            == Some(serde_json::to_string(&config).map_err(|_| "storage")?)
        {
            old.joined_space.clone()
        } else {
            None
        },
        config: Some(config),
        credential_ref: Some(reference.clone()),
    };
    let json = serde_json::to_string(&next).map_err(|_| "storage")?;
    if supplied {
        // AK/SK are a single immutable vault record; the database pointer is the commit point.
        let bytes = Zeroizing::new(serde_json::to_vec(&serde_json::json!({"accessKey": pair.access_key.as_str(), "secretKey": pair.secret_key.as_str()})).map_err(|_| "credentials")?);
        if vault.save_secret(&reference, &bytes).is_err() {
            let _ = vault.delete_secret(&reference);
            return Err("credentials");
        }
        let verified = credentials(&next, vault).is_ok_and(|stored| {
            stored.access_key.as_str() == pair.access_key.as_str()
                && stored.secret_key.as_str() == pair.secret_key.as_str()
        });
        if !verified {
            let _ = vault.delete_secret(&reference);
            return Err("credentials");
        }
    }
    if let Err(error) = metadata.compare_and_set(raw.as_deref(), &json) {
        if supplied {
            let _ = vault.delete_secret(&reference);
        }
        return Err(error);
    }
    if supplied {
        if let Some(previous) = old.credential_ref {
            let _ = vault.delete_secret(&previous);
        }
    }
    Ok(view(next, vault))
}

fn disable(
    metadata: &impl RelayMetadata,
    vault: &impl SecretBytesStore,
    expected: u32,
) -> Result<SettingsView, &'static str> {
    let raw = metadata.read()?;
    let mut record = decode(raw.as_deref())?;
    if record.generation != expected {
        return Err("stale");
    }
    record.enabled = false;
    record.generation = record.generation.checked_add(1).ok_or("storage")?;
    metadata.compare_and_set(
        raw.as_deref(),
        &serde_json::to_string(&record).map_err(|_| "storage")?,
    )?;
    Ok(view(record, vault))
}

pub(super) fn database(app: &AppHandle) -> Result<rusqlite::Connection, &'static str> {
    crate::storage::open_database(&crate::settings::database_path(app).map_err(|_| "storage")?)
        .map_err(|_| "storage")
}

pub fn load_settings(app: AppHandle) -> Result<SettingsView, &'static str> {
    let _guard = SETTINGS_LOCK.lock().map_err(|_| "storage")?;
    Ok(view(read(&database(&app)?)?, &platform_secret_store()))
}
pub fn save_settings(
    app: AppHandle,
    generation: u32,
    config: S3RelayConfig,
    input: Option<CredentialInput>,
    enabled: bool,
) -> Result<SettingsView, &'static str> {
    let _guard = SETTINGS_LOCK.lock().map_err(|_| "storage")?;
    let result = save(
        &database(&app)?,
        &mut platform_secret_store(),
        generation,
        config,
        input,
        enabled,
    );
    drop(_guard);
    super::capture::refresh(&app);
    result
}
pub fn disable_settings(app: AppHandle, generation: u32) -> Result<SettingsView, &'static str> {
    let _guard = SETTINGS_LOCK.lock().map_err(|_| "storage")?;
    let result = disable(&database(&app)?, &platform_secret_store(), generation);
    drop(_guard);
    super::capture::refresh(&app);
    result
}

pub async fn test_settings(app: AppHandle, generation: u32) -> Result<(), &'static str> {
    let (client, prefix) = {
        let _guard = SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        let record = read(&database(&app)?)?;
        if generation != record.generation {
            return Err("stale");
        }
        let pair = credentials(&record, &platform_secret_store())?;
        let config = record.config.ok_or("invalidInput")?;
        let prefix = config.prefix.clone();
        (
            S3Client::new(config, pair).map_err(|_| "invalidInput")?,
            prefix,
        )
    };
    let result = probe(&client, &prefix).await;
    let _guard = SETTINGS_LOCK.lock().map_err(|_| "storage")?;
    if read(&database(&app)?)?.generation != generation {
        return Err("stale");
    }
    result
}

async fn probe(client: &S3Client, prefix: &str) -> Result<(), &'static str> {
    let key = format!("{prefix}probes/{}", Uuid::new_v4());
    probe_at(client, &key).await
}

pub(super) async fn probe_at(client: &S3Client, key: &str) -> Result<(), &'static str> {
    let payload = b"EggClip storage permission probe v1".to_vec();
    let put = client
        .put(&key, payload.clone(), Condition::NotMatch("*".into()))
        .await;
    // A timed-out PUT may have committed remotely. Clean only this fresh random key.
    if let Err(error @ (RelayError::Conflict | RelayError::Unauthorized | RelayError::NotFound)) =
        put
    {
        return Err(error_code(error));
    }
    let result = async {
        put.map_err(error_code)?;
        client.head(&key).await.map_err(error_code)?;
        if client
            .get(&key, Condition::None)
            .await
            .map_err(error_code)?
            .body
            != payload
        {
            return Err("invalidResponse");
        }
        client.list(None).await.map_err(error_code)?;
        Ok(())
    }
    .await;
    match client.delete(&key).await {
        Ok(_) | Err(RelayError::NotFound) => result,
        Err(_) => Err("cleanup"),
    }
}

pub(super) fn error_code(error: RelayError) -> &'static str {
    match error {
        RelayError::InvalidInput => "invalidInput",
        RelayError::Crypto => "crypto",
        RelayError::Network => "network",
        RelayError::Timeout => "timeout",
        RelayError::TooLarge => "tooLarge",
        RelayError::Unauthorized => "unauthorized",
        RelayError::NotFound => "notFound",
        RelayError::Conflict => "conflict",
        RelayError::Throttled => "throttled",
        RelayError::Unavailable => "unavailable",
        RelayError::Redirect => "redirect",
        RelayError::InvalidResponse => "invalidResponse",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret_store::SecretStoreError;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Vault {
        values: HashMap<String, Vec<u8>>,
        fail_write: bool,
        fail_read: bool,
    }
    impl SecretBytesStore for Vault {
        fn load_secret(&self, key: &str) -> Result<Option<Vec<u8>>, SecretStoreError> {
            if self.fail_read {
                return Err(SecretStoreError::ReadFailed(1));
            }
            Ok(self.values.get(key).cloned())
        }
        fn save_secret(&mut self, key: &str, bytes: &[u8]) -> Result<(), SecretStoreError> {
            if self.fail_write {
                return Err(SecretStoreError::WriteFailed(1));
            }
            self.values.insert(key.into(), bytes.to_vec());
            Ok(())
        }
        fn delete_secret(&mut self, key: &str) -> Result<(), SecretStoreError> {
            self.values.remove(key);
            Ok(())
        }
    }
    struct BrokenMetadata<'a> {
        inner: &'a rusqlite::Connection,
        fail_read: bool,
    }
    impl RelayMetadata for BrokenMetadata<'_> {
        fn read(&self) -> Result<Option<String>, &'static str> {
            if self.fail_read {
                Err("storage")
            } else {
                self.inner.read()
            }
        }
        fn write(&self, _: &str) -> Result<(), &'static str> {
            Err("storage")
        }
    }
    fn config() -> S3RelayConfig {
        S3RelayConfig {
            schema_version: 1,
            endpoint: "https://s3.example.com".into(),
            region: "us-east-1".into(),
            bucket: "clip-test".into(),
            prefix: "eggclip/".into(),
            path_style: true,
        }
    }
    fn input() -> Option<CredentialInput> {
        Some(CredentialInput {
            access_key: "syntheticAK".into(),
            secret_key: "syntheticSK".into(),
        })
    }
    fn database() -> rusqlite::Connection {
        crate::storage::open_database(std::path::Path::new(":memory:")).unwrap()
    }
    #[test]
    fn relay_settings_restart_roundtrip_keeps_secrets_out_of_database_and_ui() {
        let path = std::env::temp_dir().join(format!("eggclip-relay-{}.db", Uuid::new_v4()));
        let db = crate::storage::open_database(&path).unwrap();
        let mut vault = Vault::default();
        let saved = save(&db, &mut vault, 0, config(), input(), true).unwrap();
        assert_eq!(saved.generation, 1);
        for value in [
            db.read().unwrap().unwrap(),
            serde_json::to_string(&saved).unwrap(),
        ] {
            assert!(!value.contains("syntheticAK"));
            assert!(!value.contains("syntheticSK"));
        }
        drop(db);
        let reopened = crate::storage::open_database(&path).unwrap();
        let restored = view(read(&reopened).unwrap(), &vault);
        assert!(restored.enabled && restored.credentials_configured);
        assert_eq!(restored.config.unwrap().bucket, "clip-test");
        drop(reopened);
        let _ = std::fs::remove_file(path);
    }
    #[test]
    fn relay_settings_failed_metadata_commit_rolls_back_only_new_secret() {
        let db = database();
        let mut vault = Vault::default();
        save(&db, &mut vault, 0, config(), input(), true).unwrap();
        let previous = db.read().unwrap();
        let broken = BrokenMetadata {
            inner: &db,
            fail_read: false,
        };
        assert_eq!(
            save(&broken, &mut vault, 1, config(), input(), false).err(),
            Some("storage")
        );
        assert_eq!(previous, db.read().unwrap());
        assert_eq!(vault.values.len(), 1);
        assert!(view(read(&db).unwrap(), &vault).credentials_configured);
    }
    #[test]
    fn relay_settings_vault_write_and_readback_failures_do_not_replace_metadata() {
        let db = database();
        let mut vault = Vault::default();
        save(&db, &mut vault, 0, config(), input(), true).unwrap();
        let previous = db.read().unwrap();
        vault.fail_write = true;
        assert_eq!(
            save(&db, &mut vault, 1, config(), input(), true).err(),
            Some("credentials")
        );
        vault.fail_write = false;
        vault.fail_read = true;
        assert_eq!(
            save(&db, &mut vault, 1, config(), input(), true).err(),
            Some("credentials")
        );
        assert_eq!(previous, db.read().unwrap());
        assert_eq!(vault.values.len(), 1);
        assert!(!view(read(&db).unwrap(), &vault).credentials_configured);
        // Disabling remains available even when the keyring is locked.
        assert!(!disable(&db, &vault, 1).unwrap().enabled);
    }
    #[test]
    fn relay_settings_target_change_requires_new_credentials_and_stale_generation_is_rejected() {
        let db = database();
        let mut vault = Vault::default();
        save(&db, &mut vault, 0, config(), input(), true).unwrap();
        let mut changed = config();
        changed.prefix = "eggclip/new/".into();
        assert_eq!(
            save(&db, &mut vault, 1, changed.clone(), None, true).err(),
            Some("credentials")
        );
        assert_eq!(
            save(&db, &mut vault, 0, changed.clone(), input(), true).err(),
            Some("stale")
        );
        save(&db, &mut vault, 1, changed, input(), true).unwrap();
        assert_eq!(vault.values.len(), 1);
        assert_eq!(disable(&db, &vault, 1).err(), Some("stale"));
        let disabled = disable(&db, &vault, 2).unwrap();
        assert!(!disabled.enabled && disabled.credentials_configured);
        assert_eq!(disabled.generation, 3);
    }
    #[test]
    fn relay_settings_read_failure_and_corruption_never_overwrite_existing_record() {
        let db = database();
        let mut vault = Vault::default();
        let broken = BrokenMetadata {
            inner: &db,
            fail_read: true,
        };
        assert_eq!(
            save(&broken, &mut vault, 0, config(), input(), true).err(),
            Some("storage")
        );
        assert!(vault.values.is_empty());
        db.write("malformed").unwrap();
        assert_eq!(
            save(&db, &mut vault, 0, config(), input(), true).err(),
            Some("storage")
        );
        assert_eq!(db.read().unwrap().unwrap(), "malformed");
    }
    #[test]
    fn relay_settings_keep_credentials_for_same_target_and_reject_invalid_addressing() {
        let db = database();
        let mut vault = Vault::default();
        save(&db, &mut vault, 0, config(), input(), false).unwrap();
        assert!(
            save(&db, &mut vault, 1, config(), None, true)
                .unwrap()
                .enabled
        );
        assert_eq!(vault.values.len(), 1);
        let mut bad = config();
        bad.endpoint = "https://127.0.0.1".into();
        bad.path_style = false;
        assert_eq!(
            save(&db, &mut vault, 2, bad, input(), true).err(),
            Some("invalidInput")
        );
        assert_eq!(read(&db).unwrap().generation, 2);
    }

    #[test]
    #[ignore = "explicit local credential-vault smoke; writes and deletes a unique synthetic record"]
    fn relay_settings_platform_vault_smoke() {
        let reference = format!("eggclip.s3.{}", Uuid::new_v4());
        let mut vault = platform_secret_store();
        assert!(vault.load_secret(&reference).unwrap().is_none());
        vault
            .save_secret(&reference, b"synthetic relay vault probe")
            .unwrap();
        let loaded = vault.load_secret(&reference);
        let removed = vault.delete_secret(&reference);
        assert_eq!(loaded.unwrap().unwrap(), b"synthetic relay vault probe");
        removed.unwrap();
        assert!(vault.load_secret(&reference).unwrap().is_none());
    }
}
