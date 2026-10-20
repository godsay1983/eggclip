//! Bounded S3 operations, called by explicit controls and the receive/retry scheduler.
use super::{
    bootstrap::{fixed, JoinResult},
    client::S3Client,
    objects::{self, ObjectContext, ObjectHeader},
    settings,
    signing::Credentials,
    transfer_context::{self, TransferContext},
};
use crate::{
    identity::ensure_local_device_identity,
    secret_store::platform_secret_store,
    storage::{
        relay_journal::SqliteJournal,
        repositories::{LocalIdentityRepository, SettingsRepository},
    },
    sync::relay_journal::{self, JournalStore},
    sync::relay_transfer::{Download, NativeTransport, ObjectTransport, RelayTransfer},
};
use rusqlite::Connection;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
pub(super) static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub async fn copy_received(app: AppHandle, id: String) -> JoinResult<()> {
    let current = act(app.clone(), "status".into()).await?;
    let received = current
        .received
        .into_iter()
        .find(|v| v.id == id)
        .ok_or("stale")?;
    let item = crate::clipboard::ClipboardText::parse(received.text).map_err(|_| "clipboard")?;
    // Remote history copies must not become new LAN or S3 events.
    crate::clipboard::write_remote_clipboard_text(&app, &item).map_err(|_| "clipboard")
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualView {
    pub configured: bool,
    pub status: String,
    pub pending: usize,
    pub received: Vec<ReceivedText>,
    pub members: Vec<MemberView>,
    pub space_id: String,
    pub key_version: u32,
    pub cleanup_pending: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberView {
    pub device_id: String,
    pub local: bool,
    pub owner: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedText {
    pub id: String,
    pub text: String,
    pub created_at: u64,
    pub device_id: String,
    pub direction: String,
    pub delivery: String,
}
fn now() -> JoinResult<u64> {
    crate::settings::now_ms().map_err(|_| "clock")
}
struct GuardedJournal<'a> {
    db: &'a Connection,
    context: &'a TransferContext,
    policy: &'a crate::sync::AppSettings,
}
fn ensure_policy(db: &Connection, policy: &crate::sync::AppSettings) -> JoinResult<()> {
    if SettingsRepository::new(db)
        .load_app_settings()
        .map_err(|_| "storage")?
        .unwrap_or_default()
        != *policy
    {
        return Err("stale");
    }
    Ok(())
}
impl JournalStore for GuardedJournal<'_> {
    fn read(&self) -> JoinResult<Option<String>> {
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        self.context.ensure_current(self.db)?;
        ensure_policy(self.db, self.policy)?;
        SqliteJournal {
            db: self.db,
            namespace: &self.context.namespace,
        }
        .read()
    }
    fn compare_and_set(&self, old: Option<&str>, next: &str) -> JoinResult<()> {
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        let tx = self.db.unchecked_transaction().map_err(|_| "storage")?;
        self.context.ensure_current(&*tx)?;
        ensure_policy(&tx, self.policy)?;
        SqliteJournal {
            db: &tx,
            namespace: &self.context.namespace,
        }
        .compare_and_set(old, next)?;
        tx.commit().map_err(|_| "storage")
    }
}
struct GuardedTransport<'a> {
    base: NativeTransport,
    db: &'a Connection,
    context: &'a TransferContext,
    policy: &'a crate::sync::AppSettings,
}
impl ObjectTransport for GuardedTransport<'_> {
    async fn get(&self, path: &str) -> JoinResult<Option<Download>> {
        ensure_policy(self.db, self.policy)?;
        self.context.ensure_current(self.db)?;
        let r = self.base.get(path).await;
        self.context.ensure_current(self.db)?;
        r
    }
    async fn put(&self, path: &str, wire: &str, etag: Option<&str>) -> JoinResult<()> {
        ensure_policy(self.db, self.policy)?;
        self.context.ensure_current(self.db)?;
        let r = self.base.put(path, wire, etag).await;
        self.context.ensure_current(self.db)?;
        r
    }
}

pub async fn act(app: AppHandle, action: String) -> JoinResult<ManualView> {
    if !["status", "send", "sync"].contains(&action.as_str()) {
        return Err("invalid");
    }
    // SQLite and key-store work run off the WebView/main thread, without a Send future borrowing SQLite.
    tauri::async_runtime::spawn_blocking(move || {
        // Network work must not hold up a local clipboard enqueue or status read.
        // Journal mutations are separately protected by CAS and SETTINGS_LOCK.
        let _single = if action == "sync" {
            Some(LOCK.try_lock().map_err(|_| "busy")?)
        } else {
            None
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "network")?;
        let result = runtime.block_on(run(&app, &action));
        if action == "sync" && result.is_err() {
            super::realtime_runtime::reset();
        }
        result
    })
    .await
    .map_err(|_| "storage")?
}
async fn run(app: &AppHandle, action: &str) -> JoinResult<ManualView> {
    let mut db = settings::database(app)?;
    let mut context = {
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        let mut vault = platform_secret_store();
        let local =
            ensure_local_device_identity(&mut db, &mut vault, now()?).map_err(|_| "identity")?;
        match transfer_context::restore(&db, &vault, &local) {
            Ok(Some(c)) => c,
            Ok(None) | Err("notJoined") => {
                return Ok(ManualView {
                    status: "notJoined".into(),
                    ..Default::default()
                })
            }
            Err(e) => return Err(e),
        }
    };
    let policy = SettingsRepository::new(&db)
        .load_app_settings()
        .map_err(|_| "storage")?
        .unwrap_or_default();
    if action != "status" && !policy.sync_enabled {
        return Err("paused");
    }
    relay_journal::update(
        &GuardedJournal {
            db: &db,
            context: &context,
            policy: &policy,
        },
        |s| {
            relay_journal::retain_received(
                s,
                if policy.history_enabled {
                    policy.history_limit as usize
                } else {
                    0
                },
                if policy.retention_days > 0 {
                    now()?.saturating_sub(u64::from(policy.retention_days) * 86400000)
                } else {
                    0
                },
            )
        },
    )?;
    if action == "send" {
        let item = crate::clipboard::read_clipboard_text()
            .map_err(|_| "clipboard")?
            .into_item()
            .ok_or("clipboard")?;
        enqueue_text(&mut db, &context, &policy, item.as_str())?;
        // Local enqueue is a separate command from network work. The UI can show it immediately even offline.
        return view(&db, &context, "queued", &policy);
    }
    if action == "status" {
        return view(&db, &context, "ready", &policy);
    }
    {
        let network = GuardedTransport {
            base: NativeTransport {
                client: client(&context)?,
                prefix: context.scope.config.prefix.clone(),
            },
            db: &db,
            context: &context,
            policy: &policy,
        };
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            super::membership_runtime::sync(&db, &context, &network),
        )
        .await
        .map_err(|_| "network")??;
    }
    context.peers = context.current_peers(&db)?;
    sync(app, &db, &context, &policy).await
}

pub(super) fn enqueue_captured(
    app: &AppHandle,
    item: &crate::clipboard::ClipboardText,
    captured: &super::capture::Snapshot,
) -> JoinResult<()> {
    let mut db = settings::database(app)?;
    let (context, policy) = {
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        super::capture::ensure(&db, captured)?;
        let mut vault = platform_secret_store();
        let local =
            ensure_local_device_identity(&mut db, &mut vault, now()?).map_err(|_| "identity")?;
        let context = transfer_context::restore(&db, &vault, &local)?.ok_or("notJoined")?;
        let policy = SettingsRepository::new(&db)
            .load_app_settings()
            .map_err(|_| "storage")?
            .unwrap_or_default();
        if !policy.sync_enabled {
            return Err("paused");
        }
        (context, policy)
    };
    enqueue_text(&mut db, &context, &policy, item.as_str())
}

pub(super) fn enqueue_text(
    db: &mut Connection,
    context: &TransferContext,
    policy: &crate::sync::AppSettings,
    text: &str,
) -> JoinResult<()> {
    if !policy.sync_enabled {
        return Err("paused");
    }
    if text.contains("eggclip-s3://join/") {
        return Err("clipboard");
    }
    let time = now()?;
    let seq = {
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        context.ensure_current(db)?;
        ensure_policy(db, policy)?;
        LocalIdentityRepository::new(db)
            .allocate_origin_seq(time)
            .map_err(|_| "storage")?
    };
    let event = objects::seal_event(
        ObjectHeader {
            relay_version: 1,
            kind: "event".into(),
            space_id: context.scope.space_id.clone(),
            key_version: context.scope.key_version,
            device_id: context.scope.device_id.clone(),
            object_id: uuid::Uuid::new_v4().to_string(),
            revision: seq,
            created_at: time,
            expires_at: time + objects::TTL,
        },
        text,
        0,
        &context.root,
        &context.identity,
    )?;
    let store = GuardedJournal {
        db,
        context,
        policy,
    };
    let network = NativeTransport {
        client: client(context)?,
        prefix: context.scope.config.prefix.clone(),
    };
    RelayTransfer {
        store: &store,
        transport: &network,
        space_id: &context.scope.space_id,
        key_version: context.scope.key_version,
        device_id: &context.scope.device_id,
        root: &context.root,
        identity: &context.identity,
    }
    .enqueue_with_history(
        &event,
        time,
        if policy.history_enabled {
            policy.history_limit as usize
        } else {
            0
        },
        if policy.retention_days > 0 {
            time.saturating_sub(u64::from(policy.retention_days) * 86400000)
        } else {
            0
        },
    )
}

async fn sync(
    app: &AppHandle,
    db: &Connection,
    context: &TransferContext,
    policy: &crate::sync::AppSettings,
) -> JoinResult<ManualView> {
    let store = GuardedJournal {
        db,
        context,
        policy,
    };
    let network = GuardedTransport {
        base: NativeTransport {
            client: client(context)?,
            prefix: context.scope.config.prefix.clone(),
        },
        db,
        context,
        policy,
    };
    let transfer = RelayTransfer {
        store: &store,
        transport: &network,
        space_id: &context.scope.space_id,
        key_version: context.scope.key_version,
        device_id: &context.scope.device_id,
        root: &context.root,
        identity: &context.identity,
    };
    let mut receiving = super::realtime_runtime::Session::begin(db, context, policy)?;
    let result = tokio::time::timeout(std::time::Duration::from_secs(45), async {
        let mut phase_error = None;
        for _ in 0..8 {
            match transfer.upload_one(now()?).await {
                Ok(false) => break,
                Ok(true) => {}
                Err(e @ ("network" | "conflict" | "expired")) => {
                    phase_error = Some(e);
                    break;
                }
                Err(e) => return Err(e),
            }
            // Only signal after index publication and durable local dequeue.
            // The view reads current guarded counts; no content or stale count crosses the event bus.
            let _ = app.emit("s3-relay-upload-progress", ());
        }
        if policy.auto_receive_enabled {
            for peer in &context.peers {
                let prefix = format!(
                    "{}spaces/{}/v{}/devices/{}/indexes/",
                    context.scope.config.prefix,
                    context.scope.space_id,
                    context.scope.key_version,
                    peer.device_id
                );
                context.ensure_current(db)?;
                let list = network
                    .base
                    .client
                    .list_prefix(&prefix, None)
                    .await
                    .map_err(|_| "network")?;
                context.ensure_current(db)?;
                if list.next_token.is_some() {
                    return Err("capacity");
                }
                let mut pages: Vec<u64> = vec![];
                for key in list.keys {
                    let part = key
                        .strip_prefix(&prefix)
                        .and_then(|v| v.strip_suffix(".json"))
                        .ok_or("invalid")?;
                    let page = part.parse::<u64>().map_err(|_| "invalid")?;
                    if page.to_string() != part {
                        return Err("invalid");
                    };
                    pages.push(page);
                }
                pages.sort_unstable_by(|a, b| b.cmp(a));
                for page in pages {
                    match transfer
                        .receive_page_events(
                            &peer.device_id,
                            fixed::<32>(&peer.identity)?,
                            page,
                            now()?,
                            if policy.history_enabled {
                                policy.history_limit as usize
                            } else {
                                0
                            },
                        )
                        .await
                    {
                        Ok(page) => receiving.observe(page)?,
                        Err("expired") => {}
                        Err(e @ ("network" | "notFound" | "conflict")) => {
                            phase_error = Some(e);
                        }
                        Err(e) => return Err(e),
                    }
                }
                match transfer.flush_ack(now()?).await {
                    Ok(_) => {}
                    Err(e @ ("network" | "conflict" | "expired")) => {
                        phase_error = Some(e);
                    }
                    Err(e) => return Err(e),
                }
                match transfer
                    .receive_ack(&peer.device_id, fixed::<32>(&peer.identity)?, now()?)
                    .await
                {
                    Ok(_) | Err("expired") => {}
                    Err(e @ ("network" | "conflict")) => {
                        phase_error = Some(e);
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        phase_error.map_or(Ok(()), Err)
    })
    .await
    .unwrap_or(Err("network"));
    let applied = receiving.finish(app, db, context, policy, result.is_ok());
    let result = result.and(applied);
    if result == Err("stale") {
        return Err("stale");
    }
    let cleanup_pending = {
        let published = relay_journal::load(&store)?.1.published_seq;
        !matches!(
            tokio::time::timeout(
                std::time::Duration::from_secs(8),
                super::cleanup::step(db, context, &network.base.client, published, now()?)
            )
            .await,
            Ok(Ok(()))
        )
    };
    let mut output = view(
        &db,
        &context,
        match result {
            Ok(()) => "synced",
            Err(e) => e,
        },
        &policy,
    )?;
    output.cleanup_pending |= cleanup_pending;
    Ok(output)
}
fn client(c: &TransferContext) -> JoinResult<S3Client> {
    S3Client::new(
        c.scope.config.clone(),
        Credentials::new(
            c.credentials.access_key.to_string(),
            c.credentials.secret_key.to_string(),
        )
        .map_err(|_| "credentials")?,
    )
    .map_err(|_| "network")
}
pub(super) fn view(
    db: &Connection,
    c: &TransferContext,
    status: &str,
    policy: &crate::sync::AppSettings,
) -> JoinResult<ManualView> {
    let store = GuardedJournal {
        db,
        context: c,
        policy,
    };
    let time = now()?;
    let state = relay_journal::load(&store)?.1;
    let mut wires = if policy.history_enabled {
        state.history
    } else {
        vec![]
    };
    if let Some(latest) = state.latest {
        if !wires.contains(&latest) {
            wires.push(latest)
        }
    }
    // Pending work is operational state, not retained history; keep it visible even with history off.
    for task in &state.outbox {
        if !wires.contains(&task.event) {
            wires.push(task.event.clone());
        }
    }
    let mut received = vec![];
    for wire in wires {
        let obj = objects::parse_object(&wire)?;
        let h = &obj.header;
        let pending = state.outbox.iter().any(|t| t.event == wire);
        if !pending
            && policy.retention_days > 0
            && h.created_at
                .saturating_add(u64::from(policy.retention_days) * 86400000)
                <= time
        {
            continue;
        }
        let sent = h.device_id == c.scope.device_id;
        let identity = if sent {
            c.identity.public_key()
        } else if let Some(peer) = c.peers.iter().find(|p| p.device_id == h.device_id) {
            fixed::<32>(&peer.identity)?
        } else {
            continue;
        };
        let (_, data) = objects::open_event(
            &wire,
            &ObjectContext {
                kind: "event".into(),
                space_id: c.scope.space_id.clone(),
                key_version: c.scope.key_version,
                device_id: h.device_id.clone(),
                object_id: h.object_id.clone(),
                identity,
            },
            &c.root,
            time.min(h.expires_at - 1),
        )?;
        let text = String::from_utf8(
            crate::crypto::decode_base64url(&data.text_base64).map_err(|_| "invalid")?,
        )
        .map_err(|_| "invalid")?;
        received.push(ReceivedText {
            id: h.object_id.clone(),
            text,
            created_at: h.created_at,
            device_id: h.device_id.clone(),
            direction: if sent { "sent" } else { "received" }.into(),
            delivery: if !sent {
                "received"
            } else if state.expired_events.contains(&h.object_id) {
                "expired"
            } else if pending {
                if h.expires_at <= time {
                    "expired"
                } else {
                    "pending"
                }
            } else {
                "uploaded"
            }
            .into(),
        });
    }
    received.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then(b.device_id.cmp(&a.device_id))
            .then(b.id.cmp(&a.id))
    });
    let limit = if policy.history_enabled {
        (policy.history_limit as usize).max(1)
    } else {
        1
    };
    let mut retained = 0;
    received.retain(|v| {
        if state.outbox.iter().any(|task| {
            objects::parse_object(&task.event).is_ok_and(|event| event.header.object_id == v.id)
        }) {
            return true;
        }
        retained += 1;
        retained <= limit
    });
    c.ensure_current(db)?;
    Ok(ManualView {
        configured: true,
        status: status.into(),
        pending: state.outbox.len(),
        received,
        members: {
            let owner = c.owner()?;
            let mut peers = c.peers.clone();
            peers.push(transfer_context::TrustedPeer {
                device_id: c.scope.device_id.clone(),
                identity: c.scope.identity.clone(),
            });
            peers.sort_by(|a, b| a.device_id.cmp(&b.device_id));
            peers
                .into_iter()
                .map(|p| MemberView {
                    local: p.device_id == c.scope.device_id,
                    owner: p.device_id == owner.device_id,
                    device_id: p.device_id,
                })
                .collect()
        },
        space_id: c.scope.space_id.clone(),
        key_version: c.scope.key_version,
        cleanup_pending: super::cleanup::pending(db, c),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn application_policy_change_invalidates_an_inflight_pass() {
        let db = crate::storage::open_in_memory_database().unwrap();
        let policy = crate::sync::AppSettings::default();
        assert!(ensure_policy(&db, &policy).is_ok());
        let mut changed = policy.clone();
        changed.sync_enabled = false;
        SettingsRepository::new(&db)
            .save_app_settings(&changed, 1)
            .unwrap();
        assert_eq!(ensure_policy(&db, &policy), Err("stale"));
        changed = policy.clone();
        changed.history_enabled = false;
        SettingsRepository::new(&db)
            .save_app_settings(&changed, 2)
            .unwrap();
        assert_eq!(ensure_policy(&db, &policy), Err("stale"));
    }
    #[test]
    fn received_history_order_and_retention_do_not_follow_download_order() {
        let vector: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../protocol/test-vectors/s3/objects.json"
        ))
        .unwrap();
        let mut event: objects::SealedObject =
            serde_json::from_value(vector["event"].clone()).unwrap();
        let old = serde_json::to_string(&event).unwrap();
        event.header.created_at += 1;
        event.header.expires_at += 1;
        event.header.revision += 1;
        let newer = serde_json::to_string(&event).unwrap();
        // Synthetic sealed envelopes test local ordering; authentication occurs before record_received.
        let mut journal = relay_journal::Journal::default();
        relay_journal::record_received(&mut journal, &newer, 1).unwrap();
        relay_journal::record_received(&mut journal, &old, 1).unwrap();
        assert_eq!(journal.latest.as_deref(), Some(newer.as_str()));
        assert_eq!(journal.history, vec![newer.clone()]);
        relay_journal::retain_received(&mut journal, 0, 0).unwrap();
        assert!(journal.history.is_empty());
        assert_eq!(journal.latest.as_deref(), Some(newer.as_str()));
        relay_journal::retain_received(&mut journal, 0, event.header.created_at + 1).unwrap();
        assert!(journal.latest.is_none());
    }
}
