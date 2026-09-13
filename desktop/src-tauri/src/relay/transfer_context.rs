//! Native-only relay recovery. Never serialize credentials or key material into a UI DTO.
use super::{
    bootstrap::{fixed, JoinResult},
    settings,
    signing::Credentials,
    S3RelayConfig,
};
use crate::{
    crypto::Ed25519Identity,
    identity::{IdentitySecretStore, LocalDeviceIdentitySummary},
    secret_store::SecretBytesStore,
    storage::relay_settings::RelayMetadata,
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TransferScope {
    pub config: S3RelayConfig,
    pub space_id: String,
    pub key_version: u32,
    pub device_id: String,
    pub identity: String,
}
impl TransferScope {
    pub fn namespace(&self) -> JoinResult<String> {
        self.config.validate().map_err(|_| "storage")?;
        for id in [&self.space_id, &self.device_id] {
            if uuid::Uuid::parse_str(id)
                .map_err(|_| "storage")?
                .to_string()
                != *id
            {
                return Err("storage");
            }
        }
        fixed::<32>(&self.identity).map_err(|_| "storage")?;
        if self.key_version == 0 {
            return Err("storage");
        }
        // Hash only public configuration/identity, never clipboard content. Deliberately excludes generation and vault references.
        let input = serde_json::to_vec(&[
            "eggclip-relay-local-scope-v1",
            &self.config.endpoint,
            &self.config.region,
            &self.config.bucket,
            &self.config.prefix,
            if self.config.path_style { "1" } else { "0" },
            &self.space_id,
            &self.key_version.to_string(),
            &self.device_id,
            &self.identity,
        ])
        .map_err(|_| "storage")?;
        let digest = Sha256::digest(input);
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&digest[..16]);
        bytes[6] = (bytes[6] & 15) | 128;
        bytes[8] = (bytes[8] & 63) | 128;
        Ok(uuid::Uuid::from_bytes(bytes).to_string())
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrustedPeer {
    pub device_id: String,
    pub identity: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PeerRecord {
    version: u32,
    peers: Vec<TrustedPeer>,
}
fn peer_key(scope: &TransferScope) -> JoinResult<String> {
    Ok(format!("s3_transfer_peers_v1:{}", scope.namespace()?))
}
pub(super) fn peers(db: &Connection, scope: &TransferScope) -> JoinResult<Vec<TrustedPeer>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT value FROM app_metadata WHERE key=?1",
            [peer_key(scope)?],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| "storage")?;
    let Some(raw) = raw else { return Ok(vec![]) };
    if raw.len() > 4096 {
        return Err("storage");
    }
    let record: PeerRecord = serde_json::from_str(&raw).map_err(|_| "storage")?;
    if record.version != 1 || record.peers.len() > 4 {
        return Err("storage");
    }
    for (n, peer) in record.peers.iter().enumerate() {
        if uuid::Uuid::parse_str(&peer.device_id)
            .map_err(|_| "storage")?
            .to_string()
            != peer.device_id
            || peer.device_id == scope.device_id
            || peer.identity == scope.identity
            || record.peers[..n]
                .iter()
                .any(|p| p.device_id == peer.device_id || p.identity == peer.identity)
        {
            return Err("storage");
        }
        fixed::<32>(&peer.identity).map_err(|_| "storage")?;
    }
    Ok(record.peers)
}
// Only called inside the same SQL transaction as a successfully verified/confirmed approval.
pub(super) fn remember_approved(
    db: &Connection,
    scope: &TransferScope,
    peer: TrustedPeer,
) -> JoinResult<()> {
    let mut list = peers(db, scope)?;
    if let Some(old) = list
        .iter()
        .find(|p| p.device_id == peer.device_id || p.identity == peer.identity)
    {
        return if old.device_id == peer.device_id && old.identity == peer.identity {
            Ok(())
        } else {
            Err("identity")
        };
    }
    if list.len() >= 4 {
        return Err("capacity");
    }
    list.push(peer);
    let record = serde_json::to_string(&PeerRecord {
        version: 1,
        peers: list,
    })
    .map_err(|_| "storage")?;
    db.execute("INSERT INTO app_metadata(key,value,updated_at) VALUES (?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
        rusqlite::params![peer_key(scope)?,record,crate::settings::now_ms().map_err(|_|"storage")?]).map_err(|_|"storage")?;
    peers(db, scope)?;
    Ok(())
}

pub struct TransferContext {
    pub scope: TransferScope,
    pub namespace: String,
    pub peers: Vec<TrustedPeer>,
    pub root: Zeroizing<[u8; 32]>,
    pub identity: Ed25519Identity,
    pub credentials: Credentials,
    settings_raw: String,
    mode_epoch: u64,
}
impl TransferContext {
    pub(super) fn owner(&self) -> JoinResult<TrustedPeer> {
        let record = settings::decode(Some(&self.settings_raw))?;
        Ok(match record.joined_space {
            Some(j) => TrustedPeer {
                device_id: j.owner_id,
                identity: j.owner_identity,
            },
            None => TrustedPeer {
                device_id: self.scope.device_id.clone(),
                identity: self.scope.identity.clone(),
            },
        })
    }
    pub(super) fn current_peers(&self, db: &Connection) -> JoinResult<Vec<TrustedPeer>> {
        super::membership_runtime::cached_peers(db, &self.scope, &self.owner()?)
    }
    pub fn ensure_current(&self, db: &impl RelayMetadata) -> JoinResult<()> {
        if !crate::sync::mode::is_s3() || self.mode_epoch != crate::sync::mode::epoch() {
            return Err("stale");
        }
        if db.read()?.as_deref() != Some(&self.settings_raw) {
            return Err("stale");
        }
        Ok(())
    }
}
// Caller holds SETTINGS_LOCK while recovering. This function is read-only: no new spaces, keys, or default writes.
pub fn restore(
    db: &Connection,
    vault: &impl SecretBytesStore,
    local: &LocalDeviceIdentitySummary,
) -> JoinResult<Option<TransferContext>> {
    let raw = RelayMetadata::read(db)?;
    let record = settings::decode(raw.as_deref())?;
    if !record.enabled || !crate::sync::mode::is_s3() {
        return Ok(None);
    }
    let config = record.config.clone().ok_or("storage")?;
    let (space_id, key_version, key_ref, remote) =
        if let Some(joined) = record.joined_space.as_ref() {
            if joined.device_id != local.device_id
                || joined.device_identity != local.identity_public_key
            {
                return Err("identity");
            }
            (
                joined.space_id.clone(),
                joined.key_version,
                joined.key_ref.clone(),
                Some(TrustedPeer {
                    device_id: joined.owner_id.clone(),
                    identity: joined.owner_identity.clone(),
                }),
            )
        } else {
            let owner = super::owner_space::restore(db, &config, local)?.ok_or("notJoined")?;
            (owner.space_id, owner.key_version, owner.key_ref, None)
        };
    let scope = TransferScope {
        config,
        space_id,
        key_version,
        device_id: local.device_id.clone(),
        identity: local.identity_public_key.clone(),
    };
    let namespace = scope.namespace()?;
    let peers = match remote {
        Some(peer) => super::membership_runtime::cached_peers(db, &scope, &peer)?,
        None => peers(db, &scope)?,
    };
    let credentials = settings::credentials(&record, vault)?;
    let bytes = Zeroizing::new(
        vault
            .load_secret(&key_ref)
            .map_err(|_| "spaceKey")?
            .ok_or("spaceKey")?,
    );
    if bytes.len() != 32 {
        return Err("spaceKey");
    }
    let mut root = Zeroizing::new([0; 32]);
    root.copy_from_slice(&bytes);
    let seed = Zeroizing::new(
        vault
            .load_seed(&local.private_key_ref)
            .map_err(|_| "identity")?
            .ok_or("identity")?,
    );
    let identity = Ed25519Identity::from_seed(*seed);
    if identity.public_key() != fixed::<32>(&local.identity_public_key)? {
        return Err("identity");
    }
    let result = TransferContext {
        scope,
        namespace,
        peers,
        root,
        identity,
        credentials,
        settings_raw: raw.ok_or("storage")?,
        mode_epoch: crate::sync::mode::epoch(),
    };
    result.ensure_current(db)?;
    Ok(Some(result))
}

#[cfg(test)]
#[path = "transfer_context_tests.rs"]
mod tests;
