//! Explicit bounded transfer operations; no clipboard API or automatic scheduler.
use super::relay_journal::{self as journal, JournalStore, Outgoing, Publication, Result};
#[cfg(test)]
#[path = "relay_transfer_tests.rs"]
mod tests;
use crate::{
    crypto::Ed25519Identity,
    relay::{
        client::{Condition, RelayError, S3Client},
        objects::{
            self, AckData, IndexData, IndexEntry, ObjectContext, ObjectHeader, SealedObject,
        },
    },
};

pub struct Download {
    pub wire: String,
    pub etag: String,
}
pub struct ReceivedPage {
    // Only authenticated, newly committed events. Partial pages are not a live baseline.
    pub events: Vec<SealedObject>,
    pub complete: bool,
}
pub trait ObjectTransport {
    fn get(&self, path: &str) -> impl std::future::Future<Output = Result<Option<Download>>>;
    fn put(
        &self,
        path: &str,
        wire: &str,
        etag: Option<&str>,
    ) -> impl std::future::Future<Output = Result<()>>;
}
pub struct NativeTransport {
    pub client: S3Client,
    pub prefix: String,
}
fn network_error(e: RelayError) -> &'static str {
    match e {
        RelayError::Conflict => "conflict",
        RelayError::NotFound => "notFound",
        RelayError::Unauthorized => "unauthorized",
        RelayError::TooLarge => "tooLarge",
        _ => "network",
    }
}
impl ObjectTransport for NativeTransport {
    async fn get(&self, path: &str) -> Result<Option<Download>> {
        match self
            .client
            .get(&format!("{}{path}", self.prefix), Condition::None)
            .await
        {
            Ok(r) => {
                if r.status != 200 {
                    return Err("network");
                }
                Ok(Some(Download {
                    wire: String::from_utf8(r.body).map_err(|_| "invalid")?,
                    etag: r.etag.ok_or("etag")?,
                }))
            }
            Err(RelayError::NotFound) => Ok(None),
            Err(e) => Err(network_error(e)),
        }
    }
    async fn put(&self, path: &str, wire: &str, etag: Option<&str>) -> Result<()> {
        let condition = etag
            .map(|s| Condition::Match(s.into()))
            .unwrap_or(Condition::NotMatch("*".into()));
        self.client
            .put(
                &format!("{}{path}", self.prefix),
                wire.as_bytes().to_vec(),
                condition,
            )
            .await
            .map_err(network_error)?;
        Ok(())
    }
}
pub struct RelayTransfer<'a, S: JournalStore, T: ObjectTransport> {
    pub store: &'a S,
    pub transport: &'a T,
    pub space_id: &'a str,
    pub key_version: u32,
    pub device_id: &'a str,
    pub root: &'a [u8; 32],
    pub identity: &'a Ed25519Identity,
}
fn wire(v: &SealedObject) -> Result<String> {
    serde_json::to_string(v).map_err(|_| "storage")
}
impl<S: JournalStore, T: ObjectTransport> RelayTransfer<'_, S, T> {
    fn context(&self, kind: &str, device: &str, id: &str, identity: [u8; 32]) -> ObjectContext {
        ObjectContext {
            kind: kind.into(),
            space_id: self.space_id.into(),
            key_version: self.key_version,
            device_id: device.into(),
            object_id: id.into(),
            identity,
        }
    }
    fn header(&self, kind: &str, id: &str, revision: u64, now: u64) -> ObjectHeader {
        ObjectHeader {
            relay_version: 1,
            kind: kind.into(),
            space_id: self.space_id.into(),
            key_version: self.key_version,
            device_id: self.device_id.into(),
            object_id: id.into(),
            revision,
            created_at: now,
            expires_at: now.saturating_add(objects::TTL),
        }
    }
    // This synchronous local commit never waits for S3. Input retains the existing global itemId/originSeq.
    pub fn enqueue(&self, event: &SealedObject, now: u64) -> Result<()> {
        self.enqueue_with_history(event, now, 0, 0)
    }
    pub fn enqueue_with_history(
        &self,
        event: &SealedObject,
        now: u64,
        limit: usize,
        cutoff: u64,
    ) -> Result<()> {
        self.retire_expired(now)?;
        let encoded = wire(event)?;
        objects::open_event(
            &encoded,
            &self.context(
                "event",
                self.device_id,
                &event.header.object_id,
                self.identity.public_key(),
            ),
            self.root,
            now,
        )?;
        journal::update(self.store, |s| {
            if journal::remember(s, event)? {
                s.outbox.push(Outgoing {
                    event: encoded.clone(),
                    index: None,
                });
                // Keep only the sealed envelope, atomically with the durable outbox.
                if limit > 0 {
                    s.history.push(encoded.clone());
                }
            }
            journal::retain_received(s, limit, cutoff)
        })
    }
    async fn put_exact(&self, path: &str, value: &str, etag: Option<&str>) -> Result<()> {
        match self.transport.put(path, value, etag).await {
            Ok(()) => Ok(()),
            Err("conflict") => {
                if self
                    .transport
                    .get(path)
                    .await?
                    .is_some_and(|v| v.wire == value)
                {
                    Ok(())
                } else {
                    Err("conflict")
                }
            }
            Err(e) => Err(e),
        }
    }
    pub fn retire_expired(&self, now: u64) -> Result<()> {
        journal::update(self.store, |s| {
            let mut remaining = vec![];
            for task in &s.outbox {
                let h = objects::parse_object(&task.event)?.header;
                if h.expires_at > now {
                    remaining.push(task.clone());
                    continue;
                }
                // Authenticate local terminal state without granting expired delivery privileges.
                objects::open_event(
                    &task.event,
                    &self.context(
                        "event",
                        self.device_id,
                        &h.object_id,
                        self.identity.public_key(),
                    ),
                    self.root,
                    h.expires_at - 1,
                )?;
                if s.history.contains(&task.event) && !s.expired_events.contains(&h.object_id) {
                    s.expired_events.push(h.object_id);
                }
            }
            s.outbox = remaining;
            Ok(())
        })
    }
    pub async fn upload_one(&self, now: u64) -> Result<bool> {
        self.retire_expired(now)?;
        let Some(task) = journal::load(self.store)?.1.outbox.first().cloned() else {
            return Ok(false);
        };
        let event = objects::parse_object(&task.event)?;
        objects::open_event(
            &task.event,
            &self.context(
                "event",
                self.device_id,
                &event.header.object_id,
                self.identity.public_key(),
            ),
            self.root,
            now,
        )?;
        self.put_exact(&event.header.path()?, &task.event, None)
            .await?;
        if task.index.is_none() {
            let page = ((event.header.revision - 1) / objects::PAGE_SIZE).to_string();
            let header = self.header("index", &page, 1, now.max(event.header.created_at));
            let path = header.path()?;
            let remote = self.transport.get(&path).await?;
            let (previous, mut data) = match &remote {
                Some(r) => {
                    // A writer authenticates expired metadata ONLY to renew this same page; never deliver its old events.
                    let parsed = objects::parse_object(&r.wire)?;
                    let (v, d) = objects::open_index(
                        &r.wire,
                        &self.context("index", self.device_id, &page, self.identity.public_key()),
                        self.root,
                        now.min(parsed.header.expires_at - 1),
                    )?;
                    (Some(v), d)
                }
                None => (None, IndexData { entries: vec![] }),
            };
            data.entries.retain(|v| v.expires_at > now);
            if let Some(old) = data
                .entries
                .iter()
                .find(|v| v.seq == event.header.revision || v.event_id == event.header.object_id)
            {
                if old.seq != event.header.revision
                    || old.event_id != event.header.object_id
                    || old.created_at != event.header.created_at
                    || old.expires_at != event.header.expires_at
                {
                    return Err("equivocation");
                }
            } else {
                data.entries.push(IndexEntry {
                    seq: event.header.revision,
                    event_id: event.header.object_id.clone(),
                    created_at: event.header.created_at,
                    expires_at: event.header.expires_at,
                });
            }
            data.entries.sort_by_key(|v| v.seq);
            journal::update(self.store, |s| {
                let Some(position) = s.outbox.iter().position(|v| v.event == task.event) else {
                    return Ok(());
                };
                if s.outbox[position].index.is_some() {
                    return Ok(());
                }
                if let Some(v) = &previous {
                    journal::checkpoint(s, v)?;
                } else if s.checkpoints.iter().any(|v| v.path == path) {
                    return Err("rollback");
                }
                let mut h = header.clone();
                h.revision = journal::revision(
                    s,
                    &path,
                    previous.as_ref().map(|v| v.header.revision).unwrap_or(0),
                )?;
                let publication = objects::seal_index(h, &data, self.root, self.identity)?;
                s.outbox[position].index = Some(Publication {
                    wire: wire(&publication)?,
                    etag: remote.as_ref().map(|v| v.etag.clone()),
                });
                Ok(())
            })?;
        }
        let Some(publication) = journal::load(self.store)?
            .1
            .outbox
            .iter()
            .find(|v| v.event == task.event)
            .and_then(|v| v.index.clone())
        else {
            return Ok(true);
        };
        let index = objects::parse_object(&publication.wire)?;
        match self
            .put_exact(
                &index.header.path()?,
                &publication.wire,
                publication.etag.as_deref(),
            )
            .await
        {
            Ok(()) => journal::update(self.store, |s| {
                journal::checkpoint(s, &index)?;
                s.outbox.retain(|v| v.event != task.event);
                s.published_seq = s.published_seq.max(event.header.revision);
                Ok(())
            })?,
            Err("conflict") => {
                // Preserve the event and reserved revision; a later call rereads/authenticates and merges.
                journal::update(self.store, |s| {
                    if let Some(v) = s.outbox.iter_mut().find(|v| v.event == task.event) {
                        if v.index.as_ref().is_some_and(|p| p.wire == publication.wire) {
                            v.index = None;
                        }
                    }
                    Ok(())
                })?;
                return Err("conflict");
            }
            Err(e) => return Err(e),
        }
        Ok(true)
    }
    pub async fn receive_page(
        &self,
        device: &str,
        identity: [u8; 32],
        page: u64,
        now: u64,
        history_limit: usize,
    ) -> Result<usize> {
        self.receive_page_events(device, identity, page, now, history_limit)
            .await
            .map(|v| v.events.len())
    }
    pub async fn receive_page_events(
        &self,
        device: &str,
        identity: [u8; 32],
        page: u64,
        now: u64,
        history_limit: usize,
    ) -> Result<ReceivedPage> {
        if device == self.device_id || history_limit > 100 {
            return Err("invalid");
        }
        let c = self.context("index", device, &page.to_string(), identity);
        let mut h = self.header("index", &page.to_string(), 1, now);
        h.device_id = device.into();
        let Some(remote) = self.transport.get(&h.path()?).await? else {
            return Ok(ReceivedPage {
                events: vec![],
                complete: true,
            });
        };
        let (index, data) = objects::open_index(&remote.wire, &c, self.root, now)?;
        let state = journal::load(self.store)?.1;
        let path = h.path()?;
        objects::next_checkpoint(&index, state.checkpoints.iter().find(|v| v.path == path))?;
        let mut received = Vec::new();
        for entry in &data.entries {
            if entry.expires_at <= now {
                continue;
            }
            let state = journal::load(self.store)?.1;
            if let Some(old) = state
                .seen
                .iter()
                .find(|v| v.device_id == device && v.seq == entry.seq)
            {
                if old.event_id != entry.event_id {
                    return Err("equivocation");
                }
                continue;
            }
            if received.len() == 8 {
                return Ok(ReceivedPage {
                    events: received,
                    complete: false,
                });
            }
            let mut e = self.header("event", &entry.event_id, entry.seq, entry.created_at);
            e.device_id = device.into();
            let content = self.transport.get(&e.path()?).await?.ok_or("notFound")?;
            let (event, _) = objects::open_event(
                &content.wire,
                &self.context("event", device, &entry.event_id, identity),
                self.root,
                now,
            )?;
            if event.header != e {
                return Err("target");
            }
            let accepted = journal::update(self.store, |s| {
                let accepted = journal::remember(s, &event)?;
                if accepted {
                    journal::record_received(s, &content.wire, history_limit)?;
                }
                Ok(accepted)
            })?;
            if accepted {
                received.push(event);
            }
        }
        journal::update(self.store, |s| journal::checkpoint(s, &index))?;
        self.prepare_ack(device, now).await?;
        Ok(ReceivedPage {
            events: received,
            complete: true,
        })
    }
    async fn prepare_ack(&self, device: &str, now: u64) -> Result<()> {
        let h = self.header("ack", device, 1, now);
        let path = h.path()?;
        if journal::load(self.store)?
            .1
            .acknowledgements
            .iter()
            .any(|v| objects::parse_object(&v.wire).is_ok_and(|o| o.header.object_id == device))
        {
            return Ok(());
        }
        let remote = self.transport.get(&path).await?;
        let mut previous_range = None;
        let previous = match &remote {
            Some(r) => {
                let parsed = objects::parse_object(&r.wire)?;
                let (object, range) = objects::open_ack(
                    &r.wire,
                    &self.context("ack", self.device_id, device, self.identity.public_key()),
                    self.root,
                    now.min(parsed.header.expires_at - 1),
                    0,
                    9_007_199_254_740_991,
                )?;
                previous_range = Some(range);
                Some(object)
            }
            None => None,
        };
        journal::update(self.store, |s| {
            if s.acknowledgements
                .iter()
                .any(|v| objects::parse_object(&v.wire).is_ok_and(|o| o.header.object_id == device))
            {
                return Ok(());
            }
            let Some((from_seq, through_seq)) = journal::acknowledged_range(s, device, now) else {
                return Ok(());
            };
            if let Some(v) = &previous {
                journal::checkpoint(s, v)?;
            } else if s.checkpoints.iter().any(|v| v.path == path) {
                return Err("rollback");
            }
            if previous_range
                .as_ref()
                .is_some_and(|v| through_seq < v.through_seq)
            {
                return Err("rollback");
            }
            if previous_range
                .as_ref()
                .is_some_and(|v| v.from_seq == from_seq && v.through_seq == through_seq)
                && previous.as_ref().is_some_and(|v| v.header.expires_at > now)
            {
                return Ok(());
            }
            let mut header = h.clone();
            header.revision = journal::revision(
                s,
                &path,
                previous.as_ref().map(|v| v.header.revision).unwrap_or(0),
            )?;
            let ack = objects::seal_ack(
                header,
                &AckData {
                    from_seq,
                    through_seq,
                },
                self.root,
                self.identity,
            )?;
            s.acknowledgements.push(Publication {
                wire: wire(&ack)?,
                etag: remote.as_ref().map(|v| v.etag.clone()),
            });
            Ok(())
        })
    }
    pub async fn flush_ack(&self, now: u64) -> Result<bool> {
        let staged = journal::load(self.store)?.1.acknowledgements;
        for old in staged {
            let h = objects::parse_object(&old.wire)?.header;
            if h.expires_at > now {
                continue;
            }
            objects::open_ack(
                &old.wire,
                &self.context(
                    "ack",
                    self.device_id,
                    &h.object_id,
                    self.identity.public_key(),
                ),
                self.root,
                h.expires_at - 1,
                0,
                9_007_199_254_740_991,
            )?;
            journal::update(self.store, |s| {
                s.acknowledgements.retain(|v| v.wire != old.wire);
                Ok(())
            })?;
            self.prepare_ack(&h.object_id, now).await?;
        }
        let Some(p) = journal::load(self.store)?
            .1
            .acknowledgements
            .first()
            .cloned()
        else {
            return Ok(false);
        };
        let ack = objects::parse_object(&p.wire)?;
        if ack.header.expires_at <= now {
            return Err("expired");
        }
        if let Err(error) = self
            .put_exact(&ack.header.path()?, &p.wire, p.etag.as_deref())
            .await
        {
            if error == "conflict" {
                let remote = self
                    .transport
                    .get(&ack.header.path()?)
                    .await?
                    .ok_or("rollback")?;
                let parsed = objects::parse_object(&remote.wire)?;
                let (verified, _) = objects::open_ack(
                    &remote.wire,
                    &self.context(
                        "ack",
                        self.device_id,
                        &ack.header.object_id,
                        self.identity.public_key(),
                    ),
                    self.root,
                    now.min(parsed.header.expires_at - 1),
                    0,
                    9_007_199_254_740_991,
                )?;
                journal::update(self.store, |s| {
                    journal::checkpoint(s, &verified)?;
                    s.acknowledgements.retain(|v| v.wire != p.wire);
                    Ok(())
                })?;
            }
            return Err(error);
        }
        journal::update(self.store, |s| {
            journal::checkpoint(s, &ack)?;
            s.acknowledgements.retain(|v| v.wire != p.wire);
            Ok(())
        })?;
        Ok(true)
    }
    pub async fn receive_ack(&self, device: &str, identity: [u8; 32], now: u64) -> Result<bool> {
        let mut h = self.header("ack", self.device_id, 1, now);
        h.device_id = device.into();
        let Some(remote) = self.transport.get(&h.path()?).await? else {
            return Ok(false);
        };
        let state = journal::load(self.store)?.1;
        let (ack, _) = objects::open_ack(
            &remote.wire,
            &self.context("ack", device, self.device_id, identity),
            self.root,
            now,
            0,
            state.published_seq,
        )?;
        journal::update(self.store, |s| {
            // Known version plus plaintext range checks run before recording a receipt.
            let previous = s
                .receipts
                .iter()
                .rev()
                .find_map(|w| {
                    let v = objects::parse_object(w).ok()?;
                    if v.header.device_id != device {
                        return None;
                    }
                    objects::open_ack(
                        w,
                        &self.context("ack", device, self.device_id, identity),
                        self.root,
                        now.min(v.header.expires_at - 1),
                        0,
                        s.published_seq,
                    )
                    .ok()
                    .map(|v| v.1.through_seq)
                })
                .unwrap_or(0);
            objects::open_ack(
                &remote.wire,
                &self.context("ack", device, self.device_id, identity),
                self.root,
                now,
                previous,
                s.published_seq,
            )?;
            journal::checkpoint(s, &ack)?;
            if !s.receipts.contains(&remote.wire) {
                s.receipts.push(remote.wire.clone());
                if s.receipts.len() > 100 {
                    s.receipts.remove(0);
                }
            }
            Ok(())
        })?;
        Ok(true)
    }
}
