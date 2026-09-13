use super::{
    signing::{self, Credentials},
    S3RelayConfig,
};
use serde::Deserialize;
use std::{collections::BTreeMap, time::Duration};

pub const MAX_OBJECT_BYTES: usize = 1024 * 1024;
pub const MAX_LIST_KEYS: usize = 100;
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayError {
    InvalidInput,
    Crypto,
    Network,
    Timeout,
    TooLarge,
    Unauthorized,
    NotFound,
    Conflict,
    Throttled,
    Unavailable,
    Redirect,
    InvalidResponse,
}

#[derive(Clone, Default)]
pub enum Condition {
    #[default]
    None,
    Match(String),
    NotMatch(String),
}

pub struct RelayResponse {
    pub status: u16,
    pub etag: Option<String>,
    pub body: Vec<u8>,
}
pub struct ListPage {
    pub keys: Vec<String>,
    pub next_token: Option<String>,
}

// Not exposed as a Tauri command; callers must supply already-encrypted bytes.
pub struct S3Client {
    config: S3RelayConfig,
    credentials: Credentials,
    http: reqwest::Client,
    object_limit: usize,
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

impl S3Client {
    #[cfg(test)]
    pub(crate) fn use_test_http(&mut self, http: reqwest::Client) {
        self.http = http;
    }
    pub fn new(config: S3RelayConfig, credentials: Credentials) -> Result<Self, RelayError> {
        config.validate().map_err(|_| RelayError::InvalidInput)?;
        if !config.path_style
            && (config.bucket.contains('.')
                || config.endpoint[8..]
                    .trim_end_matches('/')
                    .split(':')
                    .next()
                    .unwrap_or("")
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b == b'.'))
        {
            return Err(RelayError::InvalidInput);
        }
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(TIMEOUT)
            .https_only(true)
            .build()
            .map_err(|_| RelayError::Network)?;
        Ok(Self {
            config,
            credentials,
            http,
            object_limit: MAX_OBJECT_BYTES,
        })
    }

    pub fn with_object_limit(mut self, limit: usize) -> Result<Self, RelayError> {
        if limit == 0 || limit > MAX_OBJECT_BYTES {
            return Err(RelayError::InvalidInput);
        }
        self.object_limit = limit;
        Ok(self)
    }

    pub(crate) fn target(&self, key: Option<&str>) -> Result<(String, String), RelayError> {
        let authority = self.config.endpoint[8..]
            .trim_end_matches('/')
            .to_ascii_lowercase();
        // URL implementations omit a default TLS port; canonical Host must match.
        let authority = if let Some((host, port)) = authority.split_once(':') {
            let port = port.parse::<u16>().map_err(|_| RelayError::InvalidInput)?;
            if port == 443 {
                host.to_string()
            } else {
                format!("{host}:{port}")
            }
        } else {
            authority
        };
        let host = if self.config.path_style {
            authority.to_string()
        } else {
            format!("{}.{authority}", self.config.bucket)
        };
        let encoded = if let Some(key) = key {
            validate_key(key, &self.config.prefix)?;
            key.split('/')
                .map(signing::encode)
                .collect::<Vec<_>>()
                .join("/")
        } else {
            String::new()
        };
        let path = if self.config.path_style {
            format!("/{}/{encoded}", self.config.bucket)
        } else {
            format!("/{encoded}")
        };
        Ok((host, path))
    }

    async fn request(
        &self,
        method: &str,
        key: Option<&str>,
        query: String,
        body: Vec<u8>,
        condition: Condition,
    ) -> Result<RelayResponse, RelayError> {
        if body.len() > self.object_limit {
            return Err(RelayError::TooLarge);
        }
        let (host, path) = self.target(key)?;
        let mut headers = BTreeMap::from([("host".into(), host.clone())]);
        let allow_not_modified = method == "GET" && matches!(condition, Condition::NotMatch(_));
        let allow_empty = method == "PUT" || method == "DELETE";
        match condition {
            Condition::None => (),
            Condition::Match(value) => {
                validate_etag(&value)?;
                headers.insert("if-match".into(), value);
            }
            Condition::NotMatch(value) => {
                validate_etag(&value)?;
                headers.insert("if-none-match".into(), value);
            }
        }
        let date = time::OffsetDateTime::now_utc()
            .format(time::macros::format_description!(
                "[year][month][day]T[hour][minute][second]Z"
            ))
            .map_err(|_| RelayError::InvalidInput)?;
        signing::sign(
            &self.credentials,
            &self.config.region,
            &date,
            method,
            &path,
            &query,
            &mut headers,
            &body,
        )?;
        let url = format!(
            "https://{host}{path}{}",
            if query.is_empty() {
                String::new()
            } else {
                format!("?{query}")
            }
        );
        let method =
            reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| RelayError::InvalidInput)?;
        let head = method == reqwest::Method::HEAD;
        let mut request = self.http.request(method, url).body(body);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let mut response = request.send().await.map_err(network_error)?;
        let status = response.status().as_u16();
        classify_status(status)?;
        if (status == 304 && !allow_not_modified) || (status == 204 && !allow_empty) {
            return Err(RelayError::InvalidResponse);
        }
        if !head
            && response
                .content_length()
                .is_some_and(|n| n > self.object_limit as u64)
        {
            return Err(RelayError::TooLarge);
        }
        let etag = response
            .headers()
            .get("etag")
            .map(|v| v.to_str().map(str::to_owned))
            .transpose()
            .map_err(|_| RelayError::InvalidResponse)?;
        if let Some(value) = &etag {
            validate_etag(value).map_err(|_| RelayError::InvalidResponse)?;
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network_error)? {
            if body.len() + chunk.len() > self.object_limit {
                return Err(RelayError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(RelayResponse { status, etag, body })
    }

    pub async fn get(&self, key: &str, condition: Condition) -> Result<RelayResponse, RelayError> {
        self.request("GET", Some(key), String::new(), vec![], condition)
            .await
    }
    pub async fn head(&self, key: &str) -> Result<RelayResponse, RelayError> {
        self.request("HEAD", Some(key), String::new(), vec![], Condition::None)
            .await
    }
    pub async fn put(
        &self,
        key: &str,
        ciphertext: Vec<u8>,
        condition: Condition,
    ) -> Result<RelayResponse, RelayError> {
        self.request("PUT", Some(key), String::new(), ciphertext, condition)
            .await
    }
    pub async fn delete(&self, key: &str) -> Result<RelayResponse, RelayError> {
        self.request("DELETE", Some(key), String::new(), vec![], Condition::None)
            .await
    }
    pub async fn delete_matching(
        &self,
        key: &str,
        etag: &str,
    ) -> Result<RelayResponse, RelayError> {
        self.request(
            "DELETE",
            Some(key),
            String::new(),
            vec![],
            Condition::Match(etag.into()),
        )
        .await
    }
    pub async fn list(&self, token: Option<&str>) -> Result<ListPage, RelayError> {
        self.list_prefix(&self.config.prefix, token).await
    }
    pub async fn list_prefix(
        &self,
        prefix: &str,
        token: Option<&str>,
    ) -> Result<ListPage, RelayError> {
        if prefix != self.config.prefix {
            if !prefix.ends_with('/') {
                return Err(RelayError::InvalidInput);
            }
            validate_key(prefix.trim_end_matches('/'), &self.config.prefix)?;
        }
        let mut pairs = vec![
            ("list-type".into(), "2".into()),
            ("max-keys".into(), MAX_LIST_KEYS.to_string()),
            ("prefix".into(), prefix.to_string()),
        ];
        if let Some(token) = token {
            validate_token(token)?;
            pairs.push(("continuation-token".into(), token.into()));
        }
        let response = self
            .request("GET", None, signing::query(&pairs), vec![], Condition::None)
            .await?;
        if response.status != 200 {
            return Err(RelayError::InvalidResponse);
        }
        parse_list(&response.body, prefix, token)
    }
    pub fn invitation_url(
        &self,
        key: &str,
        method: &str,
        expires: u32,
    ) -> Result<String, RelayError> {
        self.invitation_url_at(
            key,
            method,
            expires,
            time::OffsetDateTime::now_utc().unix_timestamp(),
        )
    }

    pub(crate) fn invitation_url_at(
        &self,
        key: &str,
        method: &str,
        expires: u32,
        timestamp: i64,
    ) -> Result<String, RelayError> {
        if !["GET", "PUT"].contains(&method) || !(1..=300).contains(&expires) {
            return Err(RelayError::InvalidInput);
        }
        let (host, path) = self.target(Some(key))?;
        let date = time::OffsetDateTime::from_unix_timestamp(timestamp)
            .map_err(|_| RelayError::InvalidInput)?
            .format(time::macros::format_description!(
                "[year][month][day]T[hour][minute][second]Z"
            ))
            .map_err(|_| RelayError::InvalidInput)?;
        let query = signing::presign(
            &self.credentials,
            &self.config.region,
            &date,
            method,
            &host,
            &path,
            expires,
        )?;
        Ok(format!("https://{host}{path}?{query}"))
    }
}

pub(crate) fn validate_key(key: &str, prefix: &str) -> Result<(), RelayError> {
    if !key.starts_with(prefix)
        || key.len() <= prefix.len()
        || key.len() > 512
        || !key.split('/').all(|s| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
    {
        return Err(RelayError::InvalidInput);
    }
    Ok(())
}
fn validate_etag(value: &str) -> Result<(), RelayError> {
    if value.is_empty() || value.len() > 256 || !value.bytes().all(|b| (33..=126).contains(&b)) {
        Err(RelayError::InvalidInput)
    } else {
        Ok(())
    }
}
fn validate_token(value: &str) -> Result<(), RelayError> {
    if value.is_empty() || value.len() > 2048 || !value.bytes().all(|b| (32..=126).contains(&b)) {
        Err(RelayError::InvalidInput)
    } else {
        Ok(())
    }
}
pub(crate) fn classify_status(status: u16) -> Result<(), RelayError> {
    match status {
        200 | 204 | 304 => Ok(()),
        401 | 403 => Err(RelayError::Unauthorized),
        404 => Err(RelayError::NotFound),
        409 | 412 => Err(RelayError::Conflict),
        408 => Err(RelayError::Timeout),
        429 => Err(RelayError::Throttled),
        500..=599 => Err(RelayError::Unavailable),
        300..=399 => Err(RelayError::Redirect),
        _ => Err(RelayError::InvalidResponse),
    }
}
fn network_error(error: reqwest::Error) -> RelayError {
    if error.is_timeout() {
        RelayError::Timeout
    } else {
        RelayError::Network
    }
}

#[derive(Deserialize)]
#[serde(rename = "ListBucketResult")]
struct XmlList {
    #[serde(rename = "IsTruncated")]
    truncated: bool,
    #[serde(rename = "Contents", default)]
    contents: Vec<XmlObject>,
    #[serde(rename = "NextContinuationToken")]
    token: Option<String>,
}
#[derive(Deserialize)]
struct XmlObject {
    #[serde(rename = "Key")]
    key: String,
}

pub(crate) fn parse_list(
    body: &[u8],
    prefix: &str,
    previous: Option<&str>,
) -> Result<ListPage, RelayError> {
    if body.len() > MAX_OBJECT_BYTES {
        return Err(RelayError::TooLarge);
    }
    let text = std::str::from_utf8(body).map_err(|_| RelayError::InvalidResponse)?;
    if text.contains("<!") || !text.contains("<ListBucketResult") {
        return Err(RelayError::InvalidResponse);
    }
    let mut reader = quick_xml::Reader::from_str(text);
    let mut depth = 0usize;
    let mut roots = 0;
    loop {
        use quick_xml::events::Event;
        match reader
            .read_event()
            .map_err(|_| RelayError::InvalidResponse)?
        {
            Event::Start(e) if depth == 0 => {
                if roots != 0 || e.name().as_ref() != b"ListBucketResult" {
                    return Err(RelayError::InvalidResponse);
                }
                roots += 1;
                depth += 1;
            }
            Event::Empty(_) if depth == 0 => return Err(RelayError::InvalidResponse),
            Event::Start(_) => {
                depth += 1;
                if depth > 8 {
                    return Err(RelayError::InvalidResponse);
                }
            }
            Event::End(_) => {
                depth = depth.checked_sub(1).ok_or(RelayError::InvalidResponse)?;
            }
            Event::Text(e) if depth == 0 => {
                if !e.iter().all(u8::is_ascii_whitespace) {
                    return Err(RelayError::InvalidResponse);
                }
            }
            Event::Eof => break,
            _ => (),
        }
    }
    if roots != 1 || depth != 0 {
        return Err(RelayError::InvalidResponse);
    }
    let list: XmlList = quick_xml::de::from_str(text).map_err(|_| RelayError::InvalidResponse)?;
    if list.contents.len() > MAX_LIST_KEYS {
        return Err(RelayError::TooLarge);
    }
    let mut keys = Vec::new();
    for item in list.contents {
        validate_key(&item.key, prefix).map_err(|_| RelayError::InvalidResponse)?;
        if keys.contains(&item.key) {
            return Err(RelayError::InvalidResponse);
        }
        keys.push(item.key);
    }
    if list.truncated {
        let token = list.token.as_deref().ok_or(RelayError::InvalidResponse)?;
        validate_token(token).map_err(|_| RelayError::InvalidResponse)?;
        if Some(token) == previous {
            return Err(RelayError::InvalidResponse);
        }
    } else if list.token.is_some() {
        return Err(RelayError::InvalidResponse);
    }
    Ok(ListPage {
        keys,
        next_token: list.token,
    })
}
