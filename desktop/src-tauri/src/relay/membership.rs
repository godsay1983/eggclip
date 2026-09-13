//! Owner-signed public membership. Storage ETags are concurrency hints, never trust anchors.
use super::{
    bootstrap::{fixed, JoinResult},
    transfer_context::TrustedPeer,
};
use crate::crypto::{self, Ed25519Identity};
use serde::{Deserialize, Serialize};

pub const MAX_WIRE: usize = 4096;
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Membership {
    pub version: u32,
    pub space_id: String,
    pub key_version: u32,
    pub owner_id: String,
    pub revision: u64,
    pub members: Vec<TrustedPeer>,
    pub signature: String,
}
fn uuid(id: &str) -> JoinResult<()> {
    if uuid::Uuid::parse_str(id)
        .map_err(|_| "invalid")?
        .to_string()
        != id
    {
        return Err("invalid");
    }
    Ok(())
}
impl Membership {
    pub fn validate(&self) -> JoinResult<()> {
        if self.version != 1 {
            return Err("version");
        }
        uuid(&self.space_id)?;
        uuid(&self.owner_id)?;
        if self.key_version == 0 || self.revision == 0 || self.revision > 9_007_199_254_740_991 {
            return Err("invalid");
        }
        if self.members.is_empty() || self.members.len() > 5 {
            return Err("capacity");
        }
        for (n, member) in self.members.iter().enumerate() {
            uuid(&member.device_id)?;
            fixed::<32>(&member.identity)?;
            if n > 0 && self.members[n - 1].device_id >= member.device_id {
                return Err("invalid");
            }
            if self.members[..n]
                .iter()
                .any(|m| m.identity == member.identity)
            {
                return Err("identity");
            }
        }
        if !self.members.iter().any(|m| m.device_id == self.owner_id) {
            return Err("identity");
        }
        Ok(())
    }
    pub fn canonical(&self) -> JoinResult<String> {
        self.validate()?;
        let members: Vec<_> = self
            .members
            .iter()
            .map(|m| (&m.device_id, &m.identity))
            .collect();
        serde_json::to_string(&(
            "eggclip-relay-members-v1",
            &self.space_id,
            self.key_version,
            &self.owner_id,
            self.revision,
            members,
        ))
        .map_err(|_| "invalid")
    }
    pub fn sign(mut self, identity: &Ed25519Identity) -> JoinResult<Self> {
        let owner = self
            .members
            .iter()
            .find(|m| m.device_id == self.owner_id)
            .ok_or("identity")?;
        if fixed::<32>(&owner.identity)? != identity.public_key() {
            return Err("identity");
        }
        self.signature = crypto::encode_base64url(&identity.sign(self.canonical()?.as_bytes()));
        Ok(self)
    }
    pub fn open(
        wire: &str,
        space: &str,
        key_version: u32,
        owner: &TrustedPeer,
    ) -> JoinResult<Self> {
        if wire.len() > MAX_WIRE {
            return Err("capacity");
        }
        let value: Self = serde_json::from_str(wire).map_err(|_| "invalid")?;
        let bytes = value.canonical()?;
        if value.space_id != space
            || value.key_version != key_version
            || value.owner_id != owner.device_id
        {
            return Err("target");
        }
        if !value.members.contains(owner) {
            return Err("identity");
        }
        crypto::verify_ed25519_signature(
            fixed::<32>(&owner.identity)?,
            bytes.as_bytes(),
            fixed::<64>(&value.signature)?,
        )
        .map_err(|_| "identity")?;
        Ok(value)
    }
    pub fn advance(&self, previous: Option<&Self>) -> JoinResult<()> {
        if let Some(old) = previous {
            if self.space_id != old.space_id
                || self.key_version != old.key_version
                || self.owner_id != old.owner_id
            {
                return Err("target");
            }
            if self.revision < old.revision || (self.revision == old.revision && self != old) {
                return Err("rollback");
            }
            // A removal is not authorized by a same-key roster: it needs the rotation protocol.
            if old.members.iter().any(|m| !self.members.contains(m)) {
                return Err("rotationRequired");
            }
        }
        Ok(())
    }
    pub fn peers(&self, local: &TrustedPeer) -> JoinResult<Vec<TrustedPeer>> {
        if !self.members.iter().any(|m| m.device_id == local.device_id) {
            return Err("membershipPending");
        }
        if !self.members.contains(local) {
            return Err("identity");
        }
        Ok(self
            .members
            .iter()
            .filter(|m| m.device_id != local.device_id)
            .cloned()
            .collect())
    }
}
pub fn path(space: &str, key_version: u32) -> JoinResult<String> {
    uuid(space)?;
    if key_version == 0 {
        return Err("invalid");
    }
    Ok(format!("spaces/{space}/v{key_version}/members.json"))
}

pub trait MembershipStore {
    fn read(&self) -> JoinResult<Option<String>>;
    fn compare_and_set(&self, old: Option<&str>, next: &str) -> JoinResult<()>;
}

// Only signed membership goes over this channel. The owner retains the exact pending version locally.
pub async fn publish(
    transport: &impl crate::sync::relay_transfer::ObjectTransport,
    local: &Membership,
    owner: &TrustedPeer,
) -> JoinResult<()> {
    let path = path(&local.space_id, local.key_version)?;
    let remote = transport.get(&path).await?;
    if let Some(remote) = &remote {
        let value = Membership::open(&remote.wire, &local.space_id, local.key_version, owner)?;
        local.advance(Some(&value))?;
        if value == *local {
            return Ok(());
        }
    }
    let wire = serde_json::to_string(local).map_err(|_| "invalid")?;
    transport
        .put(&path, &wire, remote.as_ref().map(|r| r.etag.as_str()))
        .await
}
pub async fn refresh(
    transport: &impl crate::sync::relay_transfer::ObjectTransport,
    store: &impl MembershipStore,
    space: &str,
    key_version: u32,
    owner: &TrustedPeer,
    local: &TrustedPeer,
) -> JoinResult<Option<Membership>> {
    let raw = store.read()?;
    let old = raw
        .as_ref()
        .map(|w| Membership::open(w, space, key_version, owner))
        .transpose()?;
    let remote = transport.get(&path(space, key_version)?).await?;
    let Some(remote) = remote else {
        // Old coordinators have no shared roster. Once observed, absence must not reset the checkpoint.
        return if old.is_none() {
            Ok(None)
        } else {
            Err("membershipMissing")
        };
    };
    let next = Membership::open(&remote.wire, space, key_version, owner)?;
    next.advance(old.as_ref())?;
    next.peers(local)?;
    if old.as_ref() != Some(&next) {
        store.compare_and_set(
            raw.as_deref(),
            &serde_json::to_string(&next).map_err(|_| "invalid")?,
        )?;
    }
    Ok(Some(next))
}

#[cfg(test)]
#[path = "membership_tests.rs"]
mod tests;
