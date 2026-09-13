//! Optional S3 relay infrastructure. Automatic receive/retry never captures clipboard text.

pub mod bootstrap;
pub mod bootstrap_ledger;
pub mod bootstrap_transport;
pub mod capture;
pub mod cleanup;
pub mod client;
pub mod enrollment;
pub mod enrollment_runtime;
pub mod joined;
pub mod manual;
pub mod membership;
mod membership_runtime;
pub mod objects;
mod owner_space;
mod polling;
pub mod polling_runtime;
mod qr;
mod realtime_runtime;
pub mod rotation;
pub(crate) mod rotation_runtime;
pub mod settings;
pub mod signing;
pub mod transfer_context;

use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct S3RelayConfig {
    pub schema_version: u32,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub path_style: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    Version,
    Endpoint,
    Region,
    Bucket,
    Prefix,
}

impl ConfigError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Version => "version",
            Self::Endpoint => "endpoint",
            Self::Region => "region",
            Self::Bucket => "bucket",
            Self::Prefix => "prefix",
        }
    }
}

impl S3RelayConfig {
    // Validate before persisting, signing requests, or probing the endpoint.
    // Secrets are intentionally absent from this model and from error values.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.schema_version != 1 {
            return Err(ConfigError::Version);
        }
        if !valid_endpoint(&self.endpoint) {
            return Err(ConfigError::Endpoint);
        }
        if self.region.is_empty()
            || self.region.len() > 64
            || !self
                .region
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err(ConfigError::Region);
        }
        let bucket = self.bucket.as_bytes();
        if !(3..=63).contains(&bucket.len())
            || !bucket[0].is_ascii_alphanumeric()
            || !bucket[bucket.len() - 1].is_ascii_alphanumeric()
            || !bucket
                .iter()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'.')
            || self.bucket.contains("..")
            || self.bucket.contains(".-")
            || self.bucket.contains("-.")
            || bucket.iter().all(|c| c.is_ascii_digit() || *c == b'.')
        {
            return Err(ConfigError::Bucket);
        }
        if self.prefix.len() > 128
            || !self.prefix.starts_with("eggclip/")
            || !self.prefix.ends_with('/')
            || !self.prefix[..self.prefix.len() - 1]
                .split('/')
                .all(|segment| {
                    !segment.is_empty()
                        && segment
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                })
        {
            return Err(ConfigError::Prefix);
        }
        Ok(())
    }
}

fn valid_endpoint(value: &str) -> bool {
    if value.len() > 300 {
        return false;
    }
    let Some(rest) = value.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    let mut parts = authority.split(':');
    let host = parts.next().unwrap_or_default();
    if let Some(port) = parts.next() {
        if port.is_empty()
            || port.len() > 5
            || !port.bytes().all(|c| c.is_ascii_digit())
            || !matches!(port.parse::<u32>(), Ok(1..=65535))
        {
            return false;
        }
    }
    if parts.next().is_some() || host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        let octets: Vec<&str> = host.split('.').collect();
        return octets.len() == 4
            && octets.iter().all(|part| {
                !part.is_empty()
                    && (part.len() == 1 || !part.starts_with('0'))
                    && part.parse::<u8>().is_ok()
            });
    }
    host.split('.').all(|label| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 63
            && bytes[0].is_ascii_alphanumeric()
            && bytes[bytes.len() - 1].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || *c == b'-')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Vector {
        name: String,
        config: S3RelayConfig,
        expected: String,
    }

    #[test]
    fn config_matches_shared_harmony_vectors() {
        let vectors: Vec<Vector> = serde_json::from_str(include_str!(
            "../../../../protocol/test-vectors/s3/config.json"
        ))
        .expect("shared vectors");
        for vector in vectors {
            let actual = vector
                .config
                .validate()
                .err()
                .map(ConfigError::code)
                .unwrap_or("ok");
            assert_eq!(actual, vector.expected, "{}", vector.name);
        }
    }

    #[test]
    fn config_rejects_credentials_in_public_dto() {
        let input = r#"{"schemaVersion":1,"endpoint":"https://s3.example.com","region":"us-east-1","bucket":"clip-test","prefix":"eggclip/","pathStyle":true,"secretKey":"synthetic-test-only"}"#;
        assert!(serde_json::from_str::<S3RelayConfig>(input).is_err());
    }
}
