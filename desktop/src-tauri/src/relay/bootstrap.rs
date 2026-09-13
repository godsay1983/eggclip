//! Relay enrollment wire contract. Never log these structures or expose grants to a WebView.
use super::{signing::Credentials, S3RelayConfig};
use crate::crypto::{self, Ed25519Identity, X25519Secret};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;
use zeroize::Zeroizing;

pub const MAX_JOIN_BYTES: usize = 8192;
pub const INVITATION_LIFETIME_MS: u64 = 300_000;
pub type JoinResult<T> = Result<T, &'static str>;

#[cfg(test)]
#[path = "bootstrap_tests.rs"]
mod tests;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JoinInvitation {
    pub version: u32,
    pub invitation_id: String,
    pub space_id: String,
    pub owner_id: String,
    pub owner_identity: String,
    pub owner_ephemeral: String,
    pub created_at: u64,
    pub expires_at: u64,
    pub secret: String,
    pub request_url: String,
    pub response_url: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JoinRequest {
    pub version: u32,
    pub invitation_id: String,
    pub client_id: String,
    pub client_identity: String,
    pub client_ephemeral: String,
    pub nonce: String,
    pub signature: String,
    pub proof: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JoinResponse {
    pub version: u32,
    pub invitation_id: String,
    pub nonce: String,
    pub body: String,
    pub tag: String,
    pub signature: String,
}
// This plaintext exists only within the service during authenticated grant import/export.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JoinGrant {
    pub config: S3RelayConfig,
    pub access_key: String,
    pub secret_key: String,
    pub space_key: String,
    pub key_version: u32,
}

pub fn fixed<const N: usize>(value: &str) -> JoinResult<[u8; N]> {
    if value.len() > (N * 4).div_ceil(3) {
        return Err("invalid");
    }
    let bytes = crypto::decode_base64url(value).map_err(|_| "invalid")?;
    if crypto::encode_base64url(&bytes) != value {
        return Err("invalid");
    }
    crypto::fixed_bytes::<N>(&bytes, "join").map_err(|_| "invalid")
}
fn uuid(value: &str) -> JoinResult<()> {
    if Uuid::parse_str(value).map_err(|_| "invalid")?.to_string() != value {
        return Err("invalid");
    }
    Ok(())
}
pub fn parse<T: serde::de::DeserializeOwned>(wire: &str) -> JoinResult<T> {
    if wire.len() > MAX_JOIN_BYTES {
        return Err("tooLarge");
    }
    serde_json::from_str(wire).map_err(|_| "invalid")
}

// Exact URL shape: no redirects, credentials, arbitrary query additions or path escapes.
fn capability(
    value: &str,
    invitation: &JoinInvitation,
    leaf: &str,
) -> JoinResult<(String, String)> {
    if value.len() > 2048 || !value.is_ascii() {
        return Err("invalid");
    }
    let (base, query) = value.split_once('?').ok_or("invalid")?;
    let url = reqwest::Url::parse(value).map_err(|_| "invalid")?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.as_str() != value
    {
        return Err("invalid");
    }
    let authority = base
        .strip_prefix("https://")
        .ok_or("invalid")?
        .split('/')
        .next()
        .ok_or("invalid")?;
    let endpoint = format!("https://{authority}");
    S3RelayConfig {
        schema_version: 1,
        endpoint: endpoint.clone(),
        region: "test".into(),
        bucket: "test-bucket".into(),
        prefix: "eggclip/".into(),
        path_style: true,
    }
    .validate()
    .map_err(|_| "invalid")?;
    let path = &base[endpoint.len()..];
    let suffix = format!("bootstrap/{}/{leaf}", invitation.invitation_id);
    if !path.ends_with(&suffix)
        || !path.contains("/eggclip/")
        || path.contains("//")
        || path.split('/').any(|p| p == "." || p == "..")
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b))
    {
        return Err("invalid");
    }
    let mut fields = std::collections::BTreeMap::new();
    for (key, value) in url.query_pairs() {
        if fields.insert(key.to_string(), value.to_string()).is_some() {
            return Err("invalid");
        }
    }
    let allowed = [
        "X-Amz-Algorithm",
        "X-Amz-Credential",
        "X-Amz-Date",
        "X-Amz-Expires",
        "X-Amz-SignedHeaders",
        "X-Amz-Signature",
    ];
    if fields.len() != allowed.len()
        || !allowed.iter().all(|k| fields.contains_key(*k))
        || query.contains('+')
    {
        return Err("invalid");
    }
    let get = |name| fields.get(name).map(String::as_str).ok_or("invalid");
    if get("X-Amz-Algorithm")? != "AWS4-HMAC-SHA256"
        || get("X-Amz-SignedHeaders")? != "host"
        || get("X-Amz-Expires")? != "300"
    {
        return Err("invalid");
    }
    let date = time::OffsetDateTime::from_unix_timestamp((invitation.created_at / 1000) as i64)
        .map_err(|_| "invalid")?
        .format(&time::macros::format_description!(
            "[year][month][day]T[hour][minute][second]Z"
        ))
        .map_err(|_| "invalid")?;
    if get("X-Amz-Date")? != date {
        return Err("invalid");
    }
    let scope: Vec<_> = get("X-Amz-Credential")?.split('/').collect();
    if scope.len() != 5
        || scope[1] != &date[..8]
        || scope[3] != "s3"
        || scope[4] != "aws4_request"
        || scope[2].is_empty()
        || scope[2].len() > 64
        || !scope[2]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("invalid");
    }
    Credentials::new(scope[0].into(), "validation-only".into()).map_err(|_| "invalid")?;
    let signature = get("X-Amz-Signature")?;
    if signature.len() != 64
        || !signature
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("invalid");
    }
    Ok((
        base.strip_suffix(leaf).ok_or("invalid")?.into(),
        get("X-Amz-Credential")?.into(),
    ))
}

impl JoinInvitation {
    pub fn validate(&self, now: u64) -> JoinResult<()> {
        if self.version != 1 {
            return Err("version");
        }
        if self.created_at == 0
            || self.created_at % 1000 != 0
            || self.created_at.checked_add(INVITATION_LIFETIME_MS) != Some(self.expires_at)
            || self.expires_at > 253_402_300_799_000
        {
            return Err("invalid");
        }
        if now < self.created_at || now >= self.expires_at {
            return Err("expired");
        }
        uuid(&self.invitation_id)?;
        uuid(&self.space_id)?;
        uuid(&self.owner_id)?;
        fixed::<32>(&self.owner_identity)?;
        fixed::<32>(&self.owner_ephemeral)?;
        fixed::<32>(&self.secret)?;
        if capability(&self.request_url, self, "request")?
            != capability(&self.response_url, self, "response")?
        {
            return Err("invalid");
        }
        Ok(())
    }
    fn public_transcript(&self) -> String {
        format!(
            "EggClip S3 join v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            self.invitation_id,
            self.space_id,
            self.owner_id,
            self.owner_identity,
            self.owner_ephemeral,
            self.created_at,
            self.expires_at,
            self.request_url,
            self.response_url
        )
    }
}
fn transcript(i: &JoinInvitation, request: &JoinRequest, now: u64) -> JoinResult<String> {
    i.validate(now)?;
    if request.version != 1
        || request.invitation_id != i.invitation_id
        || request.client_id == i.owner_id
    {
        return Err("invalid");
    }
    uuid(&request.client_id)?;
    fixed::<32>(&request.client_identity)?;
    fixed::<32>(&request.client_ephemeral)?;
    fixed::<32>(&request.nonce)?;
    Ok(format!(
        "{}{}\n{}\n{}\n{}\n",
        i.public_transcript(),
        request.client_id,
        request.client_identity,
        request.client_ephemeral,
        request.nonce
    ))
}
fn mac(secret: &[u8], message: &[u8]) -> JoinResult<Vec<u8>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).map_err(|_| "crypto")?;
    mac.update(message);
    Ok(mac.finalize().into_bytes().to_vec())
}
pub fn sign_request(
    i: &JoinInvitation,
    mut request: JoinRequest,
    identity: &Ed25519Identity,
    now: u64,
) -> JoinResult<JoinRequest> {
    if fixed::<32>(&request.client_identity)? != identity.public_key() {
        return Err("identity");
    }
    let text = transcript(i, &request, now)?;
    request.signature =
        crypto::encode_base64url(&identity.sign(format!("{text}request-signature\n").as_bytes()));
    request.proof = crypto::encode_base64url(&mac(
        &fixed::<32>(&i.secret)?,
        format!("{text}request-proof\n").as_bytes(),
    )?);
    Ok(request)
}
pub fn verify_request(i: &JoinInvitation, request: &JoinRequest, now: u64) -> JoinResult<String> {
    let text = transcript(i, request, now)?;
    crypto::verify_ed25519_signature(
        fixed(&request.client_identity)?,
        format!("{text}request-signature\n").as_bytes(),
        fixed(&request.signature)?,
    )
    .map_err(|_| "identity")?;
    let mut check =
        Hmac::<Sha256>::new_from_slice(&fixed::<32>(&i.secret)?).map_err(|_| "crypto")?;
    check.update(format!("{text}request-proof\n").as_bytes());
    check
        .verify_slice(&fixed::<32>(&request.proof)?)
        .map_err(|_| "proof")?;
    Ok(text)
}
pub fn confirmation_code(
    i: &JoinInvitation,
    request: &JoinRequest,
    now: u64,
) -> JoinResult<String> {
    let text = verify_request(i, request, now)?;
    let bytes = mac(
        &fixed::<32>(&i.secret)?,
        format!("{text}confirmation\n").as_bytes(),
    )?;
    Ok(format!(
        "{:06}",
        u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) % 1_000_000
    ))
}
pub fn request_binding(i: &JoinInvitation, request: &JoinRequest, now: u64) -> JoinResult<String> {
    Ok(crypto::encode_base64url(&mac(
        &fixed::<32>(&i.secret)?,
        format!("{}consume\n", verify_request(i, request, now)?).as_bytes(),
    )?))
}
fn delivery_key(
    secret: &X25519Secret,
    peer: &str,
    i: &JoinInvitation,
    text: &str,
) -> JoinResult<Zeroizing<[u8; 32]>> {
    let shared = Zeroizing::new(secret.shared_secret(fixed(peer)?));
    if shared.iter().all(|v| *v == 0) {
        return Err("crypto");
    }
    let salt = Zeroizing::new(mac(&fixed::<32>(&i.secret)?, text.as_bytes())?);
    let bytes = Zeroizing::new(
        crypto::hkdf_sha256(shared.as_ref(), &salt, b"EggClip S3 join delivery v1", 32)
            .map_err(|_| "crypto")?,
    );
    Ok(Zeroizing::new(
        crypto::fixed_bytes(&bytes, "join").map_err(|_| "crypto")?,
    ))
}
impl JoinGrant {
    pub fn validate(&self) -> JoinResult<()> {
        self.config.validate().map_err(|_| "invalid")?;
        Credentials::new(self.access_key.clone(), self.secret_key.clone())
            .map_err(|_| "invalid")?;
        fixed::<32>(&self.space_key)?;
        if self.key_version == 0 {
            return Err("invalid");
        }
        Ok(())
    }

    pub fn validate_for(&self, invitation: &JoinInvitation) -> JoinResult<()> {
        self.validate()?;
        let client = super::client::S3Client::new(
            self.config.clone(),
            Credentials::new(self.access_key.clone(), self.secret_key.clone())
                .map_err(|_| "invalid")?,
        )
        .map_err(|_| "invalid")?;
        let key = format!(
            "{}bootstrap/{}/request",
            self.config.prefix, invitation.invitation_id
        );
        let (host, path) = client.target(Some(&key)).map_err(|_| "invalid")?;
        let (base, scope) = capability(&invitation.request_url, invitation, "request")?;
        let fields: Vec<_> = scope.split('/').collect();
        if base
            != format!(
                "https://{host}{}",
                path.strip_suffix("request").ok_or("invalid")?
            )
            || fields[0] != self.access_key
            || fields[2] != self.config.region
        {
            return Err("target");
        }
        Ok(())
    }
}
pub fn seal_grant(
    i: &JoinInvitation,
    request: &JoinRequest,
    ephemeral: &X25519Secret,
    identity: &Ed25519Identity,
    grant: &JoinGrant,
    nonce: [u8; 12],
    now: u64,
) -> JoinResult<JoinResponse> {
    grant.validate_for(i)?;
    if ephemeral.public_key() != fixed::<32>(&i.owner_ephemeral)?
        || identity.public_key() != fixed::<32>(&i.owner_identity)?
    {
        return Err("identity");
    }
    let text = verify_request(i, request, now)?;
    let key = delivery_key(ephemeral, &request.client_ephemeral, i, &text)?;
    let nonce_text = crypto::encode_base64url(&nonce);
    let aad = format!("{text}response\n{nonce_text}\n");
    let plaintext = Zeroizing::new(serde_json::to_vec(grant).map_err(|_| "invalid")?);
    if plaintext.len() > 4096 {
        return Err("tooLarge");
    }
    let (body, tag) = crypto::aes256_gcm_encrypt(*key, nonce, aad.as_bytes(), &plaintext)
        .map_err(|_| "crypto")?;
    let body = crypto::encode_base64url(&body);
    let tag = crypto::encode_base64url(&tag);
    let signature =
        crypto::encode_base64url(&identity.sign(format!("{aad}{body}\n{tag}\n").as_bytes()));
    Ok(JoinResponse {
        version: 1,
        invitation_id: i.invitation_id.clone(),
        nonce: nonce_text,
        body,
        tag,
        signature,
    })
}
pub fn verify_response(
    i: &JoinInvitation,
    request: &JoinRequest,
    response: &JoinResponse,
    now: u64,
) -> JoinResult<String> {
    let text = verify_request(i, request, now)?;
    if response.version != 1 || response.invitation_id != i.invitation_id {
        return Err("invalid");
    }
    if response.body.len() > 5500 {
        return Err("tooLarge");
    }
    fixed::<12>(&response.nonce)?;
    fixed::<16>(&response.tag)?;
    let aad = format!("{text}response\n{}\n", response.nonce);
    crypto::verify_ed25519_signature(
        fixed(&i.owner_identity)?,
        format!("{aad}{}\n{}\n", response.body, response.tag).as_bytes(),
        fixed(&response.signature)?,
    )
    .map_err(|_| "identity")?;
    let body = crypto::decode_base64url(&response.body).map_err(|_| "invalid")?;
    if crypto::encode_base64url(&body) != response.body {
        return Err("invalid");
    }
    Ok(text)
}

pub fn open_grant(
    i: &JoinInvitation,
    request: &JoinRequest,
    response: &JoinResponse,
    ephemeral: &X25519Secret,
    now: u64,
) -> JoinResult<JoinGrant> {
    let text = verify_response(i, request, response, now)?;
    if ephemeral.public_key() != fixed::<32>(&request.client_ephemeral)? {
        return Err("identity");
    }
    let nonce = fixed::<12>(&response.nonce)?;
    let tag = fixed::<16>(&response.tag)?;
    let body = crypto::decode_base64url(&response.body).map_err(|_| "invalid")?;
    let aad = format!("{text}response\n{}\n", response.nonce);
    let key = delivery_key(ephemeral, &i.owner_ephemeral, i, &text)?;
    let bytes = Zeroizing::new(
        crypto::aes256_gcm_decrypt(*key, nonce, aad.as_bytes(), &body, tag)
            .map_err(|_| "crypto")?,
    );
    if bytes.len() > 4096 {
        return Err("tooLarge");
    }
    let grant: JoinGrant = serde_json::from_slice(&bytes).map_err(|_| "invalid")?;
    grant.validate_for(i)?;
    Ok(grant)
}
