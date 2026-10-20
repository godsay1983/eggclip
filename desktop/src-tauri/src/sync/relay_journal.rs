//! Durable relay state transitions. A metadata CAS commits receipts and encrypted content together.
use crate::relay::objects::{self, ObjectCheckpoint, SealedObject};
use serde::{Deserialize, Serialize};
pub type Result<T> = std::result::Result<T, &'static str>;
pub const MAX_JOURNAL_BYTES: usize = 16 * 1024 * 1024;

fn event_order(wire: &str) -> Result<(u64, String, u64, String)> {
    let h = objects::parse_object(wire)?.header;
    Ok((h.created_at, h.device_id, h.revision, h.object_id))
}
pub fn retain_received(s: &mut Journal, limit: usize, cutoff: u64) -> Result<()> {
    let mut entries = vec![];
    for wire in &s.history {
        let order = event_order(wire)?;
        if order.0 >= cutoff {
            entries.push((order, wire.clone()));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let skip = entries.len().saturating_sub(limit);
    s.history = entries
        .into_iter()
        .skip(skip)
        .map(|(_, wire)| wire)
        .collect();
    let retained_ids: Vec<String> = s
        .history
        .iter()
        .map(|wire| objects::parse_object(wire).map(|v| v.header.object_id))
        .collect::<Result<_>>()?;
    s.expired_events.retain(|id| retained_ids.contains(id));
    if let Some(latest) = &s.latest {
        if event_order(latest)?.0 < cutoff {
            s.latest = None;
        }
    }
    Ok(())
}
pub fn record_received(s: &mut Journal, wire: &str, limit: usize) -> Result<()> {
    let newer = match &s.latest {
        None => true,
        Some(old) => event_order(old)? < event_order(wire)?,
    };
    if newer {
        s.latest = Some(wire.to_owned());
    }
    if limit > 0 {
        s.history.push(wire.to_owned());
    }
    retain_received(s, limit, 0)
}

pub trait JournalStore {
    fn read(&self) -> Result<Option<String>>;
    fn compare_and_set(&self, old: Option<&str>, next: &str) -> Result<()>;
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Publication {
    pub wire: String,
    pub etag: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Outgoing {
    pub event: String,
    pub index: Option<Publication>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Seen {
    pub device_id: String,
    pub seq: u64,
    pub event_id: String,
    pub signature: String,
    pub expires_at: u64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Revision {
    pub path: String,
    pub revision: u64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Journal {
    pub version: u32,
    pub outbox: Vec<Outgoing>,
    pub seen: Vec<Seen>,
    pub latest: Option<String>,
    pub history: Vec<String>,
    pub checkpoints: Vec<ObjectCheckpoint>,
    pub revisions: Vec<Revision>,
    pub acknowledgements: Vec<Publication>,
    pub published_seq: u64,
    pub receipts: Vec<String>,
    // Local terminal outcomes only; old journals migrate on their next CAS write.
    #[serde(default)]
    pub expired_events: Vec<String>,
}
impl Default for Journal {
    fn default() -> Self {
        Self {
            version: 1,
            outbox: vec![],
            seen: vec![],
            latest: None,
            history: vec![],
            checkpoints: vec![],
            revisions: vec![],
            acknowledgements: vec![],
            published_seq: 0,
            receipts: vec![],
            expired_events: vec![],
        }
    }
}
pub fn load(store: &impl JournalStore) -> Result<(Option<String>, Journal)> {
    let raw = store.read()?;
    let journal = match &raw {
        Some(value) => {
            if value.len() > MAX_JOURNAL_BYTES {
                return Err("capacity");
            }
            serde_json::from_str::<Journal>(value).map_err(|_| "storage")?
        }
        None => Journal::default(),
    };
    validate(&journal)?;
    Ok((raw, journal))
}
fn validate(s: &Journal) -> Result<()> {
    if s.version != 1 {
        return Err("version");
    }
    if s.outbox.len() > 64
        || s.seen.len() > 2048
        || s.history.len() > 100
        || s.checkpoints.len() > 256
        || s.revisions.len() > 256
        || s.acknowledgements.len() > 64
        || s.receipts.len() > 100
        || s.expired_events.len() > 100
    {
        return Err("capacity");
    }
    Ok(())
}
pub fn update<T>(
    store: &impl JournalStore,
    mut change: impl FnMut(&mut Journal) -> Result<T>,
) -> Result<T> {
    for _ in 0..8 {
        let (raw, mut state) = load(store)?;
        let result = change(&mut state)?;
        validate(&state)?;
        let next = serde_json::to_string(&state).map_err(|_| "storage")?;
        if next.len() > MAX_JOURNAL_BYTES {
            return Err("capacity");
        }
        if raw.as_deref() == Some(next.as_str()) {
            return Ok(result);
        }
        match store.compare_and_set(raw.as_deref(), &next) {
            Ok(()) => return Ok(result),
            Err("stale") => continue,
            Err(e) => return Err(e),
        }
    }
    Err("busy")
}
pub fn remember(state: &mut Journal, event: &SealedObject) -> Result<bool> {
    let h = &event.header;
    if let Some(old) = state
        .seen
        .iter()
        .find(|v| v.device_id == h.device_id && (v.seq == h.revision || v.event_id == h.object_id))
    {
        if old.seq != h.revision || old.event_id != h.object_id || old.signature != event.signature
        {
            return Err("equivocation");
        }
        return Ok(false);
    }
    state.seen.push(Seen {
        device_id: h.device_id.clone(),
        seq: h.revision,
        event_id: h.object_id.clone(),
        signature: event.signature.clone(),
        expires_at: h.expires_at,
    });
    Ok(true)
}
pub fn checkpoint(state: &mut Journal, object: &SealedObject) -> Result<()> {
    let path = object.header.path()?;
    let next = objects::next_checkpoint(object, state.checkpoints.iter().find(|v| v.path == path))?;
    state.checkpoints.retain(|v| v.path != path);
    state.checkpoints.push(next);
    Ok(())
}
pub fn revision(state: &mut Journal, path: &str, remote: u64) -> Result<u64> {
    let last = state
        .revisions
        .iter()
        .find(|v| v.path == path)
        .map(|v| v.revision)
        .unwrap_or(0);
    let next = last
        .max(remote)
        .checked_add(1)
        .filter(|v| *v <= 9_007_199_254_740_991)
        .ok_or("capacity")?;
    state.revisions.retain(|v| v.path != path);
    state.revisions.push(Revision {
        path: path.into(),
        revision: next,
    });
    Ok(next)
}
pub fn acknowledged_range(state: &Journal, device: &str, now: u64) -> Option<(u64, u64)> {
    let mut seqs: Vec<_> = state
        .seen
        .iter()
        .filter(|v| v.device_id == device && v.expires_at > now)
        .map(|v| v.seq)
        .collect();
    seqs.sort_unstable();
    let end = *seqs.last()?;
    let mut start = end;
    for seq in seqs.into_iter().rev().skip(1) {
        if seq + 1 != start {
            break;
        }
        start = seq;
    }
    Some((start, end))
}
