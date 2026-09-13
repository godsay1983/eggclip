//! Enrollment capabilities are consumed without credentials. No arbitrary URL/method API.
use super::{
    bootstrap::{self, JoinInvitation, JoinRequest, JoinResponse, JoinResult, MAX_JOIN_BYTES},
    client::classify_status,
    settings::error_code,
};
use std::time::Duration;

const PREFIX: &str = "eggclip-s3://join/";
pub fn invitation_string(i: &JoinInvitation, now: u64) -> JoinResult<String> {
    i.validate(now)?;
    let wire = serde_json::to_vec(i).map_err(|_| "invalid")?;
    if wire.len() > MAX_JOIN_BYTES {
        return Err("tooLarge");
    }
    Ok(format!(
        "{PREFIX}{}",
        crate::crypto::encode_base64url(&wire)
    ))
}
pub fn parse_invitation_string(value: &str, now: u64) -> JoinResult<JoinInvitation> {
    if value.len() > PREFIX.len() + (MAX_JOIN_BYTES * 4).div_ceil(3) {
        return Err("tooLarge");
    }
    let encoded = value.strip_prefix(PREFIX).ok_or("invalid")?;
    let bytes = crate::crypto::decode_base64url(encoded).map_err(|_| "invalid")?;
    if crate::crypto::encode_base64url(&bytes) != encoded || bytes.len() > MAX_JOIN_BYTES {
        return Err("invalid");
    }
    let i: JoinInvitation = bootstrap::parse(std::str::from_utf8(&bytes).map_err(|_| "invalid")?)?;
    i.validate(now)?;
    Ok(i)
}

pub struct BootstrapTransport {
    http: reqwest::Client,
}
impl BootstrapTransport {
    pub fn new() -> JoinResult<Self> {
        let http = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| "network")?;
        Ok(Self { http })
    }
    #[cfg(test)]
    pub(crate) fn for_test(http: reqwest::Client) -> Self {
        Self { http }
    }

    async fn send(&self, url: &str, put: Option<Vec<u8>>) -> JoinResult<Option<Vec<u8>>> {
        let is_put = put.is_some();
        let request = match put {
            Some(body) => {
                if body.len() > MAX_JOIN_BYTES {
                    return Err("tooLarge");
                }
                // A timed-out PUT may already exist; a retry cannot replace another applicant.
                self.http.put(url).header("if-none-match", "*").body(body)
            }
            None => self.http.get(url),
        };
        let mut response = request.send().await.map_err(network)?;
        let status = response.status().as_u16();
        if status == 404 && !is_put {
            return Ok(None);
        }
        classify_status(status).map_err(error_code)?;
        if status != 200 && !(is_put && status == 204) {
            return Err("invalidResponse");
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_JOIN_BYTES as u64)
        {
            return Err("tooLarge");
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network)? {
            if body.len() + chunk.len() > MAX_JOIN_BYTES {
                return Err("tooLarge");
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Some(body))
    }
    pub async fn submit(
        &self,
        i: &JoinInvitation,
        request: &JoinRequest,
        clock: impl Fn() -> u64,
    ) -> JoinResult<()> {
        bootstrap::verify_request(i, request, clock())?;
        let wire = serde_json::to_vec(request).map_err(|_| "invalid")?;
        self.send(&i.request_url, Some(wire)).await?;
        i.validate(clock())?;
        Ok(())
    }
    pub async fn receive(
        &self,
        i: &JoinInvitation,
        request: &JoinRequest,
        clock: impl Fn() -> u64,
    ) -> JoinResult<Option<JoinResponse>> {
        bootstrap::verify_request(i, request, clock())?;
        let wire = self.send(&i.response_url, None).await?;
        i.validate(clock())?;
        match wire {
            None => Ok(None),
            Some(bytes) => {
                let response: JoinResponse =
                    bootstrap::parse(std::str::from_utf8(&bytes).map_err(|_| "invalidResponse")?)?;
                bootstrap::verify_response(i, request, &response, clock())?;
                Ok(Some(response))
            }
        }
    }
}
fn network(error: reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else {
        "network"
    }
}
