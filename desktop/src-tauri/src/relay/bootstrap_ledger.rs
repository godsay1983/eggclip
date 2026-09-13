//! Durable owner-side approval gate. No bearer URLs, invitation secrets or plaintext grants.
use super::bootstrap::{
    fixed, request_binding, JoinInvitation, JoinRequest, JoinResponse, JoinResult, MAX_JOIN_BYTES,
};
use serde::{Deserialize, Serialize};

pub trait JoinLedger {
    fn read(&self, id: &str) -> JoinResult<Option<String>>;
    fn compare_and_set(&self, id: &str, previous: Option<&str>, next: &str) -> JoinResult<()>;
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    version: u32,
    expires_at: u64,
    generation: u32,
    state: State,
    binding: Option<String>,
    response: Option<JoinResponse>,
}
#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum State {
    Pending,
    Approved,
    Cancelled,
}

fn read(store: &impl JoinLedger, id: &str) -> JoinResult<(String, Record)> {
    let wire = store.read(id)?.ok_or("missing")?;
    if wire.len() > MAX_JOIN_BYTES {
        return Err("storage");
    }
    let record: Record = serde_json::from_str(&wire).map_err(|_| "storage")?;
    if record.version != 1
        || (record.state == State::Approved)
            != (record.response.is_some() && record.binding.is_some())
        || (record.state != State::Approved
            && (record.response.is_some() || record.binding.is_some()))
    {
        return Err("storage");
    }
    if let Some(binding) = &record.binding {
        fixed::<32>(binding).map_err(|_| "storage")?;
    }
    Ok((wire, record))
}
fn write(
    store: &impl JoinLedger,
    id: &str,
    previous: Option<&str>,
    record: &Record,
) -> JoinResult<()> {
    let wire = serde_json::to_string(record).map_err(|_| "storage")?;
    if wire.len() > MAX_JOIN_BYTES {
        return Err("tooLarge");
    }
    store.compare_and_set(id, previous, &wire)
}
pub fn register(
    store: &impl JoinLedger,
    invitation: &JoinInvitation,
    generation: u32,
    now: u64,
) -> JoinResult<()> {
    invitation.validate(now)?;
    write(
        store,
        &invitation.invitation_id,
        None,
        &Record {
            version: 1,
            expires_at: invitation.expires_at,
            generation,
            state: State::Pending,
            binding: None,
            response: None,
        },
    )
}

/// `confirmed_binding` must be captured when the owner sees and confirms the peer code.
/// The caller must serialize configuration changes with this operation. A network retry
/// returns the exact persisted ciphertext; it never signs another recipient or nonce.
pub fn approve(
    store: &impl JoinLedger,
    invitation: &JoinInvitation,
    request: &JoinRequest,
    confirmed_binding: &str,
    generation: u32,
    clock: impl Fn() -> u64,
    seal: impl FnOnce() -> JoinResult<JoinResponse>,
) -> JoinResult<JoinResponse> {
    let binding = request_binding(invitation, request, clock())?;
    if binding != confirmed_binding {
        return Err("confirmation");
    }
    let (previous, mut record) = read(store, &invitation.invitation_id)?;
    if record.expires_at != invitation.expires_at || record.generation != generation {
        return Err("stale");
    }
    match record.state {
        State::Cancelled => return Err("cancelled"),
        State::Approved => {
            if record.binding.as_deref() != Some(binding.as_str()) {
                return Err("consumed");
            }
            let response = record.response.ok_or("storage")?;
            super::bootstrap::verify_response(invitation, request, &response, clock())?;
            return Ok(response);
        }
        State::Pending => {}
    }
    let response = seal()?;
    super::bootstrap::verify_response(invitation, request, &response, clock())?;
    if response.version != 1 || response.invitation_id != invitation.invitation_id {
        return Err("invalid");
    }
    record.state = State::Approved;
    record.binding = Some(binding);
    record.response = Some(response.clone());
    // The response must never escape before this atomic durable write succeeds.
    write(store, &invitation.invitation_id, Some(&previous), &record)?;
    Ok(response)
}
pub fn cancel(store: &impl JoinLedger, id: &str) -> JoinResult<()> {
    let (previous, mut record) = read(store, id)?;
    match record.state {
        State::Approved => return Err("consumed"),
        State::Cancelled => return Ok(()),
        State::Pending => record.state = State::Cancelled,
    }
    write(store, id, Some(&previous), &record)
}
