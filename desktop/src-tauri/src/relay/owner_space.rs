//! Local coordinator key, independent of LAN spaces and never returned to the WebView.
use super::{
    bootstrap::{JoinGrant, JoinResult},
    settings, S3RelayConfig,
};
use crate::{identity::LocalDeviceIdentitySummary, secret_store::SecretBytesStore};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;
pub(super) const KEY: &str = "s3_relay_owner_v1";
fn first_version() -> u32 {
    1
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct OwnerSpace {
    version: u32,
    config: S3RelayConfig,
    pub space_id: String,
    owner_id: String,
    owner_identity: String,
    pub key_ref: String,
    #[serde(default = "first_version")]
    pub key_version: u32,
}

pub(super) fn restore(
    db: &Connection,
    config: &S3RelayConfig,
    local: &LocalDeviceIdentitySummary,
) -> JoinResult<Option<OwnerSpace>> {
    let raw: Option<String> = db
        .query_row("SELECT value FROM app_metadata WHERE key=?1", [KEY], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|_| "storage")?;
    let Some(raw) = raw else { return Ok(None) };
    let owner: OwnerSpace = serde_json::from_str(&raw).map_err(|_| "storage")?;
    owner.config.validate().map_err(|_| "storage")?;
    let key = owner
        .key_ref
        .strip_prefix("eggclip.relay.owner.")
        .ok_or("storage")?;
    if owner.version != 1
        || owner.key_version == 0
        || uuid::Uuid::parse_str(key)
            .map_err(|_| "storage")?
            .to_string()
            != key
        || uuid::Uuid::parse_str(&owner.space_id)
            .map_err(|_| "storage")?
            .to_string()
            != owner.space_id
    {
        return Err("storage");
    }
    if serde_json::to_string(&owner.config).map_err(|_| "storage")?
        != serde_json::to_string(config).map_err(|_| "storage")?
    {
        return Err("target");
    }
    if owner.owner_id != local.device_id || owner.owner_identity != local.identity_public_key {
        return Err("identity");
    }
    Ok(Some(owner))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{secret_store::SecretStoreError, storage::relay_settings::RelayMetadata};
    use std::collections::HashMap;
    #[derive(Default)]
    struct Vault {
        values: HashMap<String, Vec<u8>>,
        fail: bool,
    }
    impl SecretBytesStore for Vault {
        fn load_secret(&self, key: &str) -> Result<Option<Vec<u8>>, SecretStoreError> {
            Ok(self.values.get(key).cloned())
        }
        fn save_secret(&mut self, key: &str, value: &[u8]) -> Result<(), SecretStoreError> {
            if self.fail {
                return Err(SecretStoreError::WriteFailed(1));
            }
            self.values.insert(key.into(), value.to_vec());
            Ok(())
        }
        fn delete_secret(&mut self, key: &str) -> Result<(), SecretStoreError> {
            self.values.remove(key);
            Ok(())
        }
    }
    fn fixture() -> (Connection, Vault, LocalDeviceIdentitySummary) {
        let db = crate::storage::open_in_memory_database().unwrap();
        let mut vault = Vault::default();
        let v: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../protocol/test-vectors/s3/bootstrap.json"
        ))
        .unwrap();
        let reference = format!("eggclip.s3.{}", uuid::Uuid::new_v4());
        vault
            .save_secret(
                &reference,
                br#"{"accessKey":"syntheticAK","secretKey":"syntheticSK"}"#,
            )
            .unwrap();
        db.write(&serde_json::json!({"generation":1,"enabled":true,"config":v["grant"]["config"],"credentialRef":reference}).to_string()).unwrap();
        let identity = LocalDeviceIdentitySummary {
            device_id: v["invitation"]["ownerId"].as_str().unwrap().into(),
            identity_public_key: v["invitation"]["ownerIdentity"].as_str().unwrap().into(),
            private_key_ref: "not-used".into(),
            created_at_ms: 0,
        };
        (db, vault, identity)
    }
    #[test]
    fn owner_space_reuses_saved_key_without_changing_lan_or_exposing_secrets() {
        let (db, mut vault, identity) = fixture();
        let original = db.read().unwrap();
        let (space, first, generation) = grant(&db, &mut vault, &identity).unwrap();
        let (again, second, _) = grant(&db, &mut vault, &identity).unwrap();
        assert_eq!(space, again);
        assert_eq!(first.space_key, second.space_key);
        assert_eq!(generation, 1);
        assert_eq!(db.read().unwrap(), original);
        assert_eq!(vault.values.len(), 2);
        let raw: String = db
            .query_row("SELECT value FROM app_metadata WHERE key=?1", [KEY], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(!raw.contains(&first.space_key));
        assert!(!raw.contains("syntheticSK"));
    }
    #[test]
    fn owner_space_rejects_missing_key_unknown_version_and_failed_vault_without_reset() {
        let (db, mut vault, identity) = fixture();
        vault.fail = true;
        assert_eq!(grant(&db, &mut vault, &identity).err(), Some("spaceKey"));
        assert_eq!(vault.values.len(), 1);
        vault.fail = false;
        grant(&db, &mut vault, &identity).unwrap();
        let raw: String = db
            .query_row("SELECT value FROM app_metadata WHERE key=?1", [KEY], |r| {
                r.get(0)
            })
            .unwrap();
        let profile: OwnerSpace = serde_json::from_str(&raw).unwrap();
        vault.values.remove(&profile.key_ref);
        assert_eq!(grant(&db, &mut vault, &identity).err(), Some("spaceKey"));
        db.execute(
            "UPDATE app_metadata SET value=?1 WHERE key=?2",
            [raw.replace("\"version\":1", "\"version\":9"), KEY.into()],
        )
        .unwrap();
        assert_eq!(grant(&db, &mut vault, &identity).err(), Some("storage"));
    }
}

// Caller holds SETTINGS_LOCK. Target changes cannot race creation or approval.
pub(super) fn grant(
    db: &Connection,
    vault: &mut impl SecretBytesStore,
    identity: &LocalDeviceIdentitySummary,
) -> JoinResult<(String, JoinGrant, u32)> {
    let settings = settings::read(db)?;
    if settings.joined_space.is_some() {
        return Err("coordinatorOnly");
    }
    let config = settings.config.ok_or("invalidInput")?;
    let pair = settings::credentials(&settings::read(db)?, vault)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT value FROM app_metadata WHERE key=?1",
            [KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "storage")?;
    let old: Option<OwnerSpace> = raw
        .map(|value| serde_json::from_str(&value).map_err(|_| "storage"))
        .transpose()?;
    if let Some(old) = &old {
        old.config.validate().map_err(|_| "storage")?;
        let key_id = old
            .key_ref
            .strip_prefix("eggclip.relay.owner.")
            .ok_or("storage")?;
        if old.version != 1
            || old.key_version == 0
            || uuid::Uuid::parse_str(key_id)
                .map_err(|_| "storage")?
                .to_string()
                != key_id
            || uuid::Uuid::parse_str(&old.space_id).is_err()
            || uuid::Uuid::parse_str(&old.owner_id).is_err()
        {
            return Err("storage");
        }
        super::bootstrap::fixed::<32>(&old.owner_identity).map_err(|_| "storage")?;
    }
    let mut key = Zeroizing::new([0u8; 32]);
    let profile = if let Some(old) = old
        .as_ref()
        .filter(|v| serde_json::to_string(&v.config).ok() == serde_json::to_string(&config).ok())
    {
        if old.version != 1
            || old.owner_id != identity.device_id
            || old.owner_identity != identity.identity_public_key
            || !old.key_ref.starts_with("eggclip.relay.owner.")
            || uuid::Uuid::parse_str(&old.space_id).is_err()
        {
            return Err("storage");
        }
        let stored = Zeroizing::new(
            vault
                .load_secret(&old.key_ref)
                .map_err(|_| "spaceKey")?
                .ok_or("spaceKey")?,
        );
        if stored.len() != 32 {
            return Err("spaceKey");
        }
        key.copy_from_slice(&stored);
        None
    } else {
        getrandom::getrandom(key.as_mut()).map_err(|_| "crypto")?;
        let next = OwnerSpace {
            version: 1,
            config: config.clone(),
            space_id: uuid::Uuid::new_v4().to_string(),
            owner_id: identity.device_id.clone(),
            owner_identity: identity.identity_public_key.clone(),
            key_ref: format!("eggclip.relay.owner.{}", uuid::Uuid::new_v4()),
            key_version: 1,
        };
        let saved = (|| {
            vault
                .save_secret(&next.key_ref, key.as_ref())
                .map_err(|_| "spaceKey")?;
            let check = Zeroizing::new(
                vault
                    .load_secret(&next.key_ref)
                    .map_err(|_| "spaceKey")?
                    .ok_or("spaceKey")?,
            );
            if check.as_slice() != key.as_ref() {
                return Err("spaceKey");
            }
            db.execute("INSERT INTO app_metadata(key,value,updated_at) VALUES (?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
                rusqlite::params![KEY,serde_json::to_string(&next).map_err(|_| "storage")?,crate::settings::now_ms().map_err(|_| "storage")?]).map_err(|_| "storage")?;
            Ok(())
        })();
        if let Err(error) = saved {
            let _ = vault.delete_secret(&next.key_ref);
            return Err(error);
        }
        if let Some(old) = &old {
            let _ = vault.delete_secret(&old.key_ref);
        }
        Some(next)
    };
    let profile = profile.as_ref().or(old.as_ref()).ok_or("storage")?;
    Ok((
        profile.space_id.clone(),
        JoinGrant {
            config,
            access_key: pair.access_key.to_string(),
            secret_key: pair.secret_key.to_string(),
            space_key: crate::crypto::encode_base64url(key.as_ref()),
            key_version: profile.key_version,
        },
        settings.generation,
    ))
}
