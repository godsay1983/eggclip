//! Signed recovery registrations and recipient-bound X25519 key deliveries. No old root wraps a new root.
use super::{
    bootstrap::{fixed, JoinResult},
    membership::Membership,
    transfer_context::TrustedPeer,
};
use crate::crypto::{self, Ed25519Identity, X25519Secret};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;
pub const MAX_WIRE: usize = 4096;
#[cfg(test)]
#[path = "rotation_tests.rs"]
mod tests;
fn id(v: &str) -> JoinResult<()> {
    if uuid::Uuid::parse_str(v).map_err(|_| "invalid")?.to_string() != v {
        return Err("invalid");
    }
    Ok(())
}
fn scope(space: &str, version: u32, device: &str) -> JoinResult<()> {
    id(space)?;
    id(device)?;
    if version == 0 {
        return Err("invalid");
    }
    Ok(())
}
fn json<T: Serialize>(v: &T) -> JoinResult<String> {
    serde_json::to_string(v).map_err(|_| "invalid")
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Registration {
    pub version: u32,
    pub space_id: String,
    pub key_version: u32,
    pub device_id: String,
    pub recipient_key: String,
    pub signature: String,
}
impl Registration {
    pub fn canonical(&self) -> JoinResult<String> {
        if self.version != 1 {
            return Err("version");
        }
        scope(&self.space_id, self.key_version, &self.device_id)?;
        fixed::<32>(&self.recipient_key)?;
        json(&(
            "eggclip-relay-recovery-v1",
            &self.space_id,
            self.key_version,
            &self.device_id,
            &self.recipient_key,
        ))
    }
    pub fn sign(mut self, key: &Ed25519Identity) -> JoinResult<Self> {
        self.signature = crypto::encode_base64url(&key.sign(self.canonical()?.as_bytes()));
        Ok(self)
    }
    pub fn open(wire: &str, head: &Membership, peer: &TrustedPeer) -> JoinResult<Self> {
        if wire.len() > MAX_WIRE {
            return Err("capacity");
        }
        let r: Self = serde_json::from_str(wire).map_err(|_| "invalid")?;
        if !head.members.contains(peer)
            || r.space_id != head.space_id
            || r.key_version != head.key_version
            || r.device_id != peer.device_id
        {
            return Err("target");
        }
        crypto::verify_ed25519_signature(
            fixed(&peer.identity)?,
            r.canonical()?.as_bytes(),
            fixed(&r.signature)?,
        )
        .map_err(|_| "identity")?;
        Ok(r)
    }
    pub fn path(&self) -> JoinResult<String> {
        self.canonical()?;
        Ok(format!(
            "spaces/{}/v{}/recovery/{}.json",
            self.space_id, self.key_version, self.device_id
        ))
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyPacket {
    pub version: u32,
    pub space_id: String,
    pub key_version: u32,
    pub owner_id: String,
    pub device_id: String,
    pub recipient_key: String,
    pub ephemeral_key: String,
    pub nonce: String,
    pub body: String,
    pub tag: String,
    pub signature: String,
}
impl KeyPacket {
    pub fn aad(&self) -> JoinResult<String> {
        if self.version != 1 {
            return Err("version");
        }
        scope(&self.space_id, self.key_version, &self.device_id)?;
        id(&self.owner_id)?;
        fixed::<32>(&self.recipient_key)?;
        fixed::<32>(&self.ephemeral_key)?;
        fixed::<12>(&self.nonce)?;
        json(&(
            "eggclip-relay-key-v1",
            &self.space_id,
            self.key_version,
            &self.owner_id,
            &self.device_id,
            &self.recipient_key,
            &self.ephemeral_key,
            &self.nonce,
        ))
    }
    fn signed(&self) -> JoinResult<String> {
        if crypto::decode_base64url(&self.body)
            .map_err(|_| "invalid")?
            .len()
            != 43
        {
            return Err("invalid");
        }
        fixed::<16>(&self.tag)?;
        json(&(
            "eggclip-relay-key-signature-v1",
            self.aad()?,
            &self.body,
            &self.tag,
        ))
    }
    pub fn path(&self) -> JoinResult<String> {
        self.aad()?;
        Ok(format!(
            "spaces/{}/v{}/keys/{}/{}.json",
            self.space_id, self.key_version, self.device_id, self.recipient_key
        ))
    }
    pub fn verify(
        wire: &str,
        head: &Membership,
        owner: &TrustedPeer,
        recipient: &Registration,
    ) -> JoinResult<Self> {
        if wire.len() > MAX_WIRE {
            return Err("capacity");
        }
        let p: Self = serde_json::from_str(wire).map_err(|_| "invalid")?;
        if p.space_id != head.space_id
            || p.key_version != head.key_version
            || p.owner_id != owner.device_id
            || p.device_id != recipient.device_id
            || p.recipient_key != recipient.recipient_key
            || !head.members.contains(owner)
            || !head.members.iter().any(|m| m.device_id == p.device_id)
        {
            return Err("target");
        }
        crypto::verify_ed25519_signature(
            fixed(&owner.identity)?,
            p.signed()?.as_bytes(),
            fixed(&p.signature)?,
        )
        .map_err(|_| "identity")?;
        Ok(p)
    }
    pub fn open(&self, recipient: &X25519Secret) -> JoinResult<Zeroizing<[u8; 32]>> {
        if crypto::encode_base64url(&recipient.public_key()) != self.recipient_key {
            return Err("target");
        }
        let key = delivery_key(recipient, fixed(&self.ephemeral_key)?, &self.aad()?)?;
        let plain = Zeroizing::new(
            crypto::aes256_gcm_decrypt(
                *key,
                fixed(&self.nonce)?,
                self.aad()?.as_bytes(),
                &crypto::decode_base64url(&self.body).map_err(|_| "invalid")?,
                fixed(&self.tag)?,
            )
            .map_err(|_| "crypto")?,
        );
        Ok(Zeroizing::new(fixed(
            std::str::from_utf8(&plain).map_err(|_| "invalid")?,
        )?))
    }
}
fn delivery_key(
    secret: &X25519Secret,
    public: [u8; 32],
    aad: &str,
) -> JoinResult<Zeroizing<[u8; 32]>> {
    let shared = Zeroizing::new(secret.shared_secret(public));
    if shared.iter().all(|v| *v == 0) {
        return Err("crypto");
    }
    let bytes = Zeroizing::new(
        crypto::hkdf_sha256(
            shared.as_ref(),
            &Sha256::digest(aad.as_bytes()),
            b"EggClip S3 rotation delivery v1",
            32,
        )
        .map_err(|_| "crypto")?,
    );
    let mut result = Zeroizing::new([0; 32]);
    result.copy_from_slice(&bytes);
    Ok(result)
}
pub fn seal(
    head: &Membership,
    request: &Registration,
    root: &[u8; 32],
    owner: &Ed25519Identity,
    ephemeral: &X25519Secret,
    nonce: [u8; 12],
) -> JoinResult<KeyPacket> {
    let peer = head
        .members
        .iter()
        .find(|m| m.device_id == request.device_id)
        .ok_or("revoked")?;
    Registration::open(&json(request)?, head, peer)?;
    let pinned = head
        .members
        .iter()
        .find(|m| m.device_id == head.owner_id)
        .ok_or("identity")?;
    if fixed::<32>(&pinned.identity)? != owner.public_key() {
        return Err("identity");
    }
    let mut p = KeyPacket {
        version: 1,
        space_id: head.space_id.clone(),
        key_version: head.key_version,
        owner_id: head.owner_id.clone(),
        device_id: request.device_id.clone(),
        recipient_key: request.recipient_key.clone(),
        ephemeral_key: crypto::encode_base64url(&ephemeral.public_key()),
        nonce: crypto::encode_base64url(&nonce),
        body: String::new(),
        tag: String::new(),
        signature: String::new(),
    };
    let aad = p.aad()?;
    let key = delivery_key(ephemeral, fixed(&p.recipient_key)?, &aad)?;
    let plain = Zeroizing::new(crypto::encode_base64url(root));
    let (body, tag) = crypto::aes256_gcm_encrypt(*key, nonce, aad.as_bytes(), plain.as_bytes())
        .map_err(|_| "crypto")?;
    p.body = crypto::encode_base64url(&body);
    p.tag = crypto::encode_base64url(&tag);
    p.signature = crypto::encode_base64url(&owner.sign(p.signed()?.as_bytes()));
    Ok(p)
}
pub fn open_head(
    wire: &str,
    space: &str,
    owner: &TrustedPeer,
    minimum: u32,
    previous: Option<&Membership>,
) -> JoinResult<Membership> {
    if wire.len() > MAX_WIRE {
        return Err("capacity");
    }
    let parsed: Membership = serde_json::from_str(wire).map_err(|_| "invalid")?;
    let next = Membership::open(wire, space, parsed.key_version, owner)?;
    if next.key_version < minimum {
        return Err("rollback");
    }
    if let Some(old) = previous {
        if next.key_version < old.key_version {
            return Err("rollback");
        }
        if next.key_version == old.key_version {
            next.advance(Some(old))?;
        }
    }
    Ok(next)
}
