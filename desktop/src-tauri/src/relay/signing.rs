use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

use super::client::RelayError;

// Never derive Debug/Serialize: these values and signed URLs are bearer material.
pub struct Credentials {
    pub access_key: Zeroizing<String>,
    pub secret_key: Zeroizing<String>,
}

impl Credentials {
    pub fn new(access_key: String, secret_key: String) -> Result<Self, RelayError> {
        if access_key.is_empty()
            || access_key.len() > 128
            || !access_key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || secret_key.is_empty()
            || secret_key.len() > 256
            || !secret_key.bytes().all(|b| (33..=126).contains(&b))
        {
            return Err(RelayError::InvalidInput);
        }
        Ok(Self {
            access_key: Zeroizing::new(access_key),
            secret_key: Zeroizing::new(secret_key),
        })
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub(crate) fn hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub(crate) fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
pub(crate) fn query(pairs: &[(String, String)]) -> String {
    let mut encoded: Vec<(String, String)> =
        pairs.iter().map(|(k, v)| (encode(k), encode(v))).collect();
    encoded.sort();
    encoded
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

fn mac(key: &[u8], data: &str) -> Result<Vec<u8>, RelayError> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).map_err(|_| RelayError::Crypto)?;
    m.update(data.as_bytes());
    Ok(m.finalize().into_bytes().to_vec())
}
fn signature(
    creds: &Credentials,
    region: &str,
    date: &str,
    canonical: &str,
) -> Result<String, RelayError> {
    if !date.is_ascii()
        || date.len() != 16
        || date.as_bytes()[8] != b'T'
        || date.as_bytes()[15] != b'Z'
        || !date[..8]
            .bytes()
            .chain(date[9..15].bytes())
            .all(|c| c.is_ascii_digit())
    {
        return Err(RelayError::InvalidInput);
    }
    let scope = format!("{}/{region}/s3/aws4_request", &date[..8]);
    let seed = Zeroizing::new(format!("AWS4{}", creds.secret_key.as_str()));
    let day = Zeroizing::new(mac(seed.as_bytes(), &date[..8])?);
    let regional = Zeroizing::new(mac(&day, region)?);
    let service = Zeroizing::new(mac(&regional, "s3")?);
    let key = Zeroizing::new(mac(&service, "aws4_request")?);
    Ok(hex(&mac(
        &key,
        &format!(
            "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
            hash(canonical.as_bytes())
        ),
    )?))
}

pub(crate) fn sign(
    creds: &Credentials,
    region: &str,
    date: &str,
    method: &str,
    path: &str,
    query: &str,
    headers: &mut BTreeMap<String, String>,
    body: &[u8],
) -> Result<(), RelayError> {
    headers.insert("x-amz-date".into(), date.into());
    headers.insert("x-amz-content-sha256".into(), hash(body));
    let names = headers.keys().cloned().collect::<Vec<_>>().join(";");
    let lines = headers
        .iter()
        .map(|(k, v)| {
            format!(
                "{k}:{}\n",
                v.split_whitespace().collect::<Vec<_>>().join(" ")
            )
        })
        .collect::<String>();
    let canonical = format!(
        "{method}\n{path}\n{query}\n{lines}\n{names}\n{}",
        hash(body)
    );
    let sig = signature(creds, region, date, &canonical)?;
    headers.insert("authorization".into(), format!("AWS4-HMAC-SHA256 Credential={}/{}/{region}/s3/aws4_request, SignedHeaders={names}, Signature={sig}", creds.access_key.as_str(), &date[..8]));
    Ok(())
}

pub(crate) fn presign(
    creds: &Credentials,
    region: &str,
    date: &str,
    method: &str,
    host: &str,
    path: &str,
    expires: u32,
) -> Result<String, RelayError> {
    // Public client caps this further to the invitation's five-minute lifetime.
    if expires == 0 || expires > 604800 || date.len() != 16 || !date.is_ascii() {
        return Err(RelayError::InvalidInput);
    }
    let mut pairs = vec![
        ("X-Amz-Algorithm".into(), "AWS4-HMAC-SHA256".into()),
        (
            "X-Amz-Credential".into(),
            format!(
                "{}/{}/{region}/s3/aws4_request",
                creds.access_key.as_str(),
                &date[..8]
            ),
        ),
        ("X-Amz-Date".into(), date.into()),
        ("X-Amz-Expires".into(), expires.to_string()),
        ("X-Amz-SignedHeaders".into(), "host".into()),
    ];
    let canonical = format!(
        "{method}\n{path}\n{}\nhost:{host}\n\nhost\nUNSIGNED-PAYLOAD",
        query(&pairs)
    );
    pairs.push((
        "X-Amz-Signature".into(),
        signature(creds, region, date, &canonical)?,
    ));
    Ok(query(&pairs))
}
