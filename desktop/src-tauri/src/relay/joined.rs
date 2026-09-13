//! One metadata CAS commits credentials, space key reference and the local import receipt.
//! This is relay membership only: no fake LAN endpoint or LAN active-space change.
use super::{
    bootstrap::{self, JoinGrant, JoinInvitation, JoinRequest, JoinResult},
    settings,
};
use crate::{secret_store::SecretBytesStore, storage::relay_settings::RelayMetadata};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

#[cfg(test)]
#[path = "joined_tests.rs"]
mod tests;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JoinedSpace {
    pub version: u32,
    pub space_id: String,
    pub owner_id: String,
    pub owner_identity: String,
    pub device_id: String,
    pub device_identity: String,
    pub key_version: u32,
    pub key_ref: String,
    pub invitation_id: String,
    pub request_binding: String,
    pub import_generation: u32,
}
impl JoinedSpace {
    pub(super) fn validate(&self) -> JoinResult<()> {
        if self.version != 1
            || self.key_version == 0
            || self.import_generation == 0
            || self.owner_id == self.device_id
        {
            return Err("storage");
        }
        for id in [
            &self.space_id,
            &self.owner_id,
            &self.device_id,
            &self.invitation_id,
        ] {
            if Uuid::parse_str(id).map_err(|_| "storage")?.to_string() != *id {
                return Err("storage");
            }
        }
        for key in [
            &self.owner_identity,
            &self.device_identity,
            &self.request_binding,
        ] {
            bootstrap::fixed::<32>(key).map_err(|_| "storage")?;
        }
        let id = self
            .key_ref
            .strip_prefix("eggclip.relay.key.")
            .ok_or("storage")?;
        if Uuid::parse_str(id).map_err(|_| "storage")?.to_string() != id {
            return Err("storage");
        }
        Ok(())
    }
}

// Capture before submitting the join request. Never rebase this ticket after a settings change.
pub struct ImportTicket {
    raw: Option<String>,
    generation: u32,
}
impl ImportTicket {
    pub fn capture(metadata: &impl RelayMetadata) -> JoinResult<Self> {
        let raw = metadata.read()?;
        let generation = settings::decode(raw.as_deref())?.generation;
        Ok(Self { raw, generation })
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum ImportOutcome {
    Imported,
    AlreadyImported,
}

pub fn restore(
    metadata: &impl RelayMetadata,
    vault: &impl SecretBytesStore,
) -> JoinResult<Option<JoinedSpace>> {
    let raw = metadata.read()?;
    let record = settings::decode(raw.as_deref())?;
    let Some(joined) = &record.joined_space else {
        return Ok(None);
    };
    let bytes = Zeroizing::new(
        vault
            .load_secret(&joined.key_ref)
            .map_err(|_| "spaceKey")?
            .ok_or("spaceKey")?,
    );
    if bytes.len() != 32 {
        return Err("spaceKey");
    }
    // A missing key/credential is an error, never a reason to replace configuration with defaults.
    settings::credentials(&record, vault)?;
    if metadata.read()? != raw {
        return Err("stale");
    }
    Ok(Some(joined.clone()))
}

pub(super) fn import_grant(
    metadata: &impl RelayMetadata,
    vault: &mut impl SecretBytesStore,
    ticket: &ImportTicket,
    i: &JoinInvitation,
    r: &JoinRequest,
    grant: &JoinGrant,
    clock: impl Fn() -> u64,
) -> JoinResult<ImportOutcome> {
    grant.validate_for(i)?;
    let binding = bootstrap::request_binding(i, r, clock())?;
    let raw = metadata.read()?;
    let old = settings::decode(raw.as_deref())?;
    if let Some(joined) = &old.joined_space {
        if joined.invitation_id == i.invitation_id {
            if joined.request_binding != binding
                || joined.import_generation != ticket.generation.checked_add(1).ok_or("stale")?
            {
                return Err("consumed");
            }
            restore(metadata, vault)?;
            return Ok(ImportOutcome::AlreadyImported);
        }
    }
    if raw != ticket.raw || old.generation != ticket.generation {
        return Err("stale");
    }
    let reference = format!("eggclip.s3.{}", Uuid::new_v4());
    let key_ref = format!("eggclip.relay.key.{}", Uuid::new_v4());
    let generation = old.generation.checked_add(1).ok_or("storage")?;
    let joined = JoinedSpace {
        version: 1,
        space_id: i.space_id.clone(),
        owner_id: i.owner_id.clone(),
        owner_identity: i.owner_identity.clone(),
        device_id: r.client_id.clone(),
        device_identity: r.client_identity.clone(),
        key_version: grant.key_version,
        key_ref: key_ref.clone(),
        invitation_id: i.invitation_id.clone(),
        request_binding: binding,
        import_generation: generation,
    };
    joined.validate()?;
    let next = settings::Record {
        generation,
        enabled: true,
        config: Some(grant.config.clone()),
        credential_ref: Some(reference.clone()),
        joined_space: Some(joined),
    };
    let json = serde_json::to_string(&next).map_err(|_| "storage")?;
    let key = Zeroizing::new(bootstrap::fixed::<32>(&grant.space_key)?);
    let pair = Zeroizing::new(
        serde_json::to_vec(
            &serde_json::json!({"accessKey":grant.access_key,"secretKey":grant.secret_key}),
        )
        .map_err(|_| "credentials")?,
    );
    let result = (|| {
        vault
            .save_secret(&reference, &pair)
            .map_err(|_| "credentials")?;
        let stored = settings::credentials(&next, vault)?;
        if stored.access_key.as_str() != grant.access_key
            || stored.secret_key.as_str() != grant.secret_key
        {
            return Err("credentials");
        }
        vault
            .save_secret(&key_ref, key.as_ref())
            .map_err(|_| "spaceKey")?;
        let check = Zeroizing::new(
            vault
                .load_secret(&key_ref)
                .map_err(|_| "spaceKey")?
                .ok_or("spaceKey")?,
        );
        if check.as_slice() != key.as_ref() {
            return Err("spaceKey");
        }
        i.validate(clock())?;
        metadata.compare_and_set(ticket.raw.as_deref(), &json)
    })();
    if let Err(error) = result {
        let _ = vault.delete_secret(&reference);
        let _ = vault.delete_secret(&key_ref);
        return Err(error);
    }
    // Cleanup is after the commit point; a cleanup failure must never delete the new active keys.
    if let Some(previous) = old.credential_ref {
        let _ = vault.delete_secret(&previous);
    }
    if let Some(previous) = old.joined_space {
        let _ = vault.delete_secret(&previous.key_ref);
    }
    Ok(ImportOutcome::Imported)
}
