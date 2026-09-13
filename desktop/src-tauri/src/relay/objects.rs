//! S3 durable objects, separate from LAN session frames. No plaintext DTO is uploaded.
use super::bootstrap::fixed;
use crate::crypto::{self, Ed25519Identity};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroizing;

pub type ObjectResult<T> = Result<T, &'static str>;
pub const MAX_TEXT: usize = 256 * 1024;
pub const MAX_WIRE: usize = 512 * 1024;
pub const PAGE_SIZE: u64 = 128;
pub const TTL: u64 = 86_400_000;
const MAX_INT: u64 = 9_007_199_254_740_991;
const MAX_TIME: u64 = 253_402_300_799_000;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectHeader {
    pub relay_version: u32,
    pub kind: String,
    pub space_id: String,
    pub key_version: u32,
    pub device_id: String,
    pub object_id: String,
    pub revision: u64,
    pub created_at: u64,
    pub expires_at: u64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SealedObject {
    pub header: ObjectHeader,
    pub nonce: String,
    pub body: String,
    pub tag: String,
    pub signature: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventData {
    pub content_type: String,
    pub text_base64: String,
    pub content_mac: String,
    pub hlc_wall: u64,
    pub hlc_counter: u32,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IndexEntry {
    pub seq: u64,
    pub event_id: String,
    pub created_at: u64,
    pub expires_at: u64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IndexData {
    pub entries: Vec<IndexEntry>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AckData {
    pub from_seq: u64,
    pub through_seq: u64,
}

// Load this from trusted local membership, NEVER from the downloaded object's identity.
pub struct ObjectContext {
    pub kind: String,
    pub space_id: String,
    pub key_version: u32,
    pub device_id: String,
    pub object_id: String,
    pub identity: [u8; 32],
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectCheckpoint {
    pub path: String,
    pub revision: u64,
    pub signature: String,
}

fn uuid(value: &str) -> ObjectResult<()> {
    if uuid::Uuid::parse_str(value)
        .map_err(|_| "invalid")?
        .to_string()
        != value
    {
        return Err("invalid");
    }
    Ok(())
}
fn number(value: u64, min: u64, max: u64) -> ObjectResult<()> {
    if value < min || value > max {
        return Err("invalid");
    }
    Ok(())
}
fn lifetime(created: u64, expires: u64) -> ObjectResult<()> {
    number(created, 1, MAX_TIME - TTL)?;
    if created.checked_add(TTL) != Some(expires) {
        return Err("invalid");
    }
    Ok(())
}
impl ObjectHeader {
    pub fn validate(&self) -> ObjectResult<()> {
        if self.relay_version != 1 {
            return Err("version");
        }
        uuid(&self.space_id)?;
        uuid(&self.device_id)?;
        number(self.key_version.into(), 1, u32::MAX.into())?;
        number(self.revision, 1, MAX_INT)?;
        lifetime(self.created_at, self.expires_at)?;
        match self.kind.as_str() {
            "event" | "ack" => uuid(&self.object_id)?,
            "index" => {
                let page = self.object_id.parse::<u64>().map_err(|_| "invalid")?;
                if page > (MAX_INT - 1) / PAGE_SIZE || page.to_string() != self.object_id {
                    return Err("invalid");
                }
            }
            _ => return Err("kind"),
        }
        if self.kind == "ack" && self.object_id == self.device_id {
            return Err("invalid");
        }
        Ok(())
    }
    pub fn path(&self) -> ObjectResult<String> {
        self.validate()?;
        let leaf = match self.kind.as_str() {
            "event" => format!("events/{}-{}.json", self.revision, self.object_id),
            "index" => format!("indexes/{}.json", self.object_id),
            _ => format!("acks/{}.json", self.object_id),
        };
        Ok(format!(
            "spaces/{}/v{}/devices/{}/{leaf}",
            self.space_id, self.key_version, self.device_id
        ))
    }
    fn aad(&self) -> ObjectResult<String> {
        self.validate()?;
        Ok(format!(
            "EggClip S3 object v1\n1\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            self.kind,
            self.space_id,
            self.key_version,
            self.device_id,
            self.object_id,
            self.revision,
            self.created_at,
            self.expires_at
        ))
    }
}
fn mac(key: &[u8], bytes: &[u8]) -> ObjectResult<[u8; 32]> {
    let mut h = <Hmac<Sha256> as Mac>::new_from_slice(key).map_err(|_| "crypto")?;
    h.update(bytes);
    Ok(h.finalize().into_bytes().into())
}
fn derive(root: &[u8; 32], h: &ObjectHeader, purpose: &str) -> ObjectResult<Zeroizing<[u8; 32]>> {
    // HUKS can compute this PRF without exporting the root key. HKDF then derives a purpose key.
    let context = format!("EggClip S3 root v1\n{}\n{}\n", h.space_id, h.key_version);
    let seed = Zeroizing::new(mac(root, context.as_bytes())?);
    let info = if purpose == "content" {
        "content".to_owned()
    } else {
        format!("cipher/{}/{}", h.kind, h.device_id)
    };
    let key = Zeroizing::new(
        crypto::hkdf_sha256(seed.as_ref(), b"EggClip S3 HKDF v1", info.as_bytes(), 32)
            .map_err(|_| "crypto")?,
    );
    Ok(Zeroizing::new(
        crypto::fixed_bytes::<32>(&key, "key").map_err(|_| "crypto")?,
    ))
}
fn content_mac(root: &[u8; 32], h: &ObjectHeader, text: &[u8]) -> ObjectResult<String> {
    let key = derive(root, h, "content")?;
    let mut input = Zeroizing::new(b"EggClip S3 content v1\n".to_vec());
    input.extend_from_slice(text);
    Ok(crypto::encode_base64url(&mac(key.as_ref(), &input)?))
}
fn signature_input(value: &SealedObject) -> ObjectResult<String> {
    Ok(format!(
        "{}{}\n{}\n{}\n",
        value.header.aad()?,
        value.nonce,
        value.body,
        value.tag
    ))
}
// Cleanup authenticates expiry without decrypting or giving expired data delivery privileges.
pub fn verify_cleanup_object(wire: &str, identity: [u8; 32]) -> ObjectResult<SealedObject> {
    let value = parse_object(wire)?;
    crypto::verify_ed25519_signature(
        identity,
        signature_input(&value)?.as_bytes(),
        fixed::<64>(&value.signature)?,
    )
    .map_err(|_| "signature")?;
    Ok(value)
}
pub fn parse_object(wire: &str) -> ObjectResult<SealedObject> {
    if wire.len() > MAX_WIRE {
        return Err("tooLarge");
    }
    let value: SealedObject = serde_json::from_str(wire).map_err(|_| "invalid")?;
    value.header.validate()?;
    // Canonical compact JSON also rejects duplicate properties and numeric aliases.
    if serde_json::to_string(&value).map_err(|_| "invalid")? != wire {
        return Err("invalid");
    }
    fixed::<12>(&value.nonce)?;
    fixed::<16>(&value.tag)?;
    fixed::<64>(&value.signature)?;
    let body = crypto::decode_base64url(&value.body).map_err(|_| "invalid")?;
    if body.is_empty() || body.len() > 360_000 || crypto::encode_base64url(&body) != value.body {
        return Err("tooLarge");
    }
    Ok(value)
}
fn seal<T: Serialize>(
    h: ObjectHeader,
    data: &T,
    root: &[u8; 32],
    identity: &Ed25519Identity,
) -> ObjectResult<SealedObject> {
    let mut nonce = [0u8; 12];
    getrandom::getrandom(&mut nonce).map_err(|_| "crypto")?;
    seal_nonce(h, data, root, identity, nonce)
}
fn seal_nonce<T: Serialize>(
    h: ObjectHeader,
    data: &T,
    root: &[u8; 32],
    identity: &Ed25519Identity,
    nonce: [u8; 12],
) -> ObjectResult<SealedObject> {
    let clear = Zeroizing::new(serde_json::to_string(data).map_err(|_| "invalid")?);
    let key = derive(root, &h, "cipher")?;
    let (body, tag) =
        crypto::aes256_gcm_encrypt(*key, nonce, h.aad()?.as_bytes(), clear.as_bytes())
            .map_err(|_| "crypto")?;
    let mut value = SealedObject {
        header: h,
        nonce: crypto::encode_base64url(&nonce),
        body: crypto::encode_base64url(&body),
        tag: crypto::encode_base64url(&tag),
        signature: String::new(),
    };
    value.signature = crypto::encode_base64url(&identity.sign(signature_input(&value)?.as_bytes()));
    parse_object(&serde_json::to_string(&value).map_err(|_| "invalid")?)
}
fn open<T: serde::de::DeserializeOwned + Serialize>(
    wire: &str,
    context: &ObjectContext,
    root: &[u8; 32],
    now: u64,
) -> ObjectResult<(SealedObject, T)> {
    let value = parse_object(wire)?;
    let h = &value.header;
    if h.kind != context.kind
        || h.space_id != context.space_id
        || h.key_version != context.key_version
        || h.device_id != context.device_id
        || h.object_id != context.object_id
    {
        return Err("target");
    }
    number(now, 1, MAX_TIME)?;
    if now >= h.expires_at {
        return Err("expired");
    }
    if h.created_at > now.saturating_add(300_000) {
        return Err("future");
    }
    crypto::verify_ed25519_signature(
        context.identity,
        signature_input(&value)?.as_bytes(),
        fixed::<64>(&value.signature)?,
    )
    .map_err(|_| "signature")?;
    let key = derive(root, h, "cipher")?;
    let bytes = Zeroizing::new(
        crypto::aes256_gcm_decrypt(
            *key,
            fixed::<12>(&value.nonce)?,
            h.aad()?.as_bytes(),
            &crypto::decode_base64url(&value.body).map_err(|_| "invalid")?,
            fixed::<16>(&value.tag)?,
        )
        .map_err(|_| "crypto")?,
    );
    let data: T = serde_json::from_slice(&bytes).map_err(|_| "invalid")?;
    if serde_json::to_vec(&data).map_err(|_| "invalid")? != *bytes {
        return Err("invalid");
    }
    Ok((value, data))
}
pub fn event_data(
    h: &ObjectHeader,
    text: &str,
    counter: u32,
    root: &[u8; 32],
) -> ObjectResult<EventData> {
    h.validate()?;
    if h.kind != "event" || text.is_empty() || text.len() > MAX_TEXT {
        return Err("tooLarge");
    }
    Ok(EventData {
        content_type: "text/plain".into(),
        text_base64: crypto::encode_base64url(text.as_bytes()),
        content_mac: content_mac(root, h, text.as_bytes())?,
        hlc_wall: h.created_at,
        hlc_counter: counter,
    })
}
pub fn seal_event(
    h: ObjectHeader,
    text: &str,
    hlc_counter: u32,
    root: &[u8; 32],
    identity: &Ed25519Identity,
) -> ObjectResult<SealedObject> {
    let data = event_data(&h, text, hlc_counter, root)?;
    seal(h, &data, root, identity)
}
pub fn open_event(
    wire: &str,
    context: &ObjectContext,
    root: &[u8; 32],
    now: u64,
) -> ObjectResult<(SealedObject, EventData)> {
    if context.kind != "event" {
        return Err("kind");
    }
    let (value, data) = open::<EventData>(wire, context, root, now)?;
    let text = Zeroizing::new(crypto::decode_base64url(&data.text_base64).map_err(|_| "invalid")?);
    let text_str = std::str::from_utf8(&text).map_err(|_| "invalid")?;
    let expected = event_data(&value.header, text_str, data.hlc_counter, root)?;
    if data.content_type != expected.content_type
        || data.hlc_wall != expected.hlc_wall
        || data.text_base64 != expected.text_base64
    {
        return Err("invalid");
    }
    let key = derive(root, &value.header, "content")?;
    let mut input = Zeroizing::new(b"EggClip S3 content v1\n".to_vec());
    input.extend_from_slice(&text);
    let mut hmac = <Hmac<Sha256> as Mac>::new_from_slice(key.as_ref()).map_err(|_| "crypto")?;
    hmac.update(&input);
    hmac.verify_slice(&fixed::<32>(&data.content_mac)?)
        .map_err(|_| "crypto")?;
    Ok((value, data))
}
pub fn validate_index(h: &ObjectHeader, data: &IndexData) -> ObjectResult<()> {
    h.validate()?;
    if h.kind != "index" || data.entries.len() > PAGE_SIZE as usize {
        return Err("tooLarge");
    }
    let page = h.object_id.parse::<u64>().map_err(|_| "invalid")?;
    let mut last = 0;
    let mut ids = std::collections::HashSet::new();
    for e in &data.entries {
        number(e.seq, 1, MAX_INT)?;
        uuid(&e.event_id)?;
        lifetime(e.created_at, e.expires_at)?;
        if (e.seq - 1) / PAGE_SIZE != page
            || e.seq <= last
            || !ids.insert(&e.event_id)
            || e.created_at > h.created_at
        {
            return Err("invalid");
        }
        last = e.seq;
    }
    Ok(())
}
pub fn seal_index(
    h: ObjectHeader,
    data: &IndexData,
    root: &[u8; 32],
    identity: &Ed25519Identity,
) -> ObjectResult<SealedObject> {
    validate_index(&h, data)?;
    seal(h, data, root, identity)
}
pub fn open_index(
    wire: &str,
    context: &ObjectContext,
    root: &[u8; 32],
    now: u64,
) -> ObjectResult<(SealedObject, IndexData)> {
    if context.kind != "index" {
        return Err("kind");
    }
    let (v, d) = open::<IndexData>(wire, context, root, now)?;
    validate_index(&v.header, &d)?;
    Ok((v, d))
}
pub fn seal_ack(
    h: ObjectHeader,
    data: &AckData,
    root: &[u8; 32],
    identity: &Ed25519Identity,
) -> ObjectResult<SealedObject> {
    if h.kind != "ack" {
        return Err("kind");
    }
    number(data.from_seq, 1, MAX_INT)?;
    number(data.through_seq, data.from_seq, MAX_INT)?;
    seal(h, data, root, identity)
}
pub fn open_ack(
    wire: &str,
    context: &ObjectContext,
    root: &[u8; 32],
    now: u64,
    previous_seq: u64,
    published_seq: u64,
) -> ObjectResult<(SealedObject, AckData)> {
    if context.kind != "ack" {
        return Err("kind");
    }
    let (v, d) = open::<AckData>(wire, context, root, now)?;
    number(d.from_seq, 1, MAX_INT)?;
    number(d.through_seq, d.from_seq, MAX_INT)?;
    number(published_seq, 0, MAX_INT)?;
    if previous_seq > published_seq || d.through_seq < previous_seq || d.through_seq > published_seq
    {
        return Err("rollback");
    }
    Ok((v, d))
}
// Call only on an authenticated object, then persist atomically with its accepted data (S3-06).
pub fn next_checkpoint(
    value: &SealedObject,
    previous: Option<&ObjectCheckpoint>,
) -> ObjectResult<ObjectCheckpoint> {
    let path = value.header.path()?;
    if let Some(old) = previous {
        if old.path != path || value.header.revision < old.revision {
            return Err("rollback");
        }
        if value.header.revision == old.revision && value.signature != old.signature {
            return Err("equivocation");
        }
    }
    Ok(ObjectCheckpoint {
        path,
        revision: value.header.revision,
        signature: value.signature.clone(),
    })
}

#[cfg(test)]
#[path = "objects_tests.rs"]
mod tests;
