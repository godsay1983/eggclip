//! Bounded local dispatch. The clipboard callback performs no database, vault or network work.
use super::{bootstrap::JoinResult, manual, settings};
use crate::{clipboard::ClipboardText, storage::repositories::SettingsRepository};
use rusqlite::OptionalExtension;
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Snapshot {
    binding: String,
    relay: bool,
    enabled: bool,
}
impl Snapshot {
    pub(super) fn binding(&self) -> &str {
        &self.binding
    }
}
static CURRENT: Mutex<Option<Snapshot>> = Mutex::new(None);
static QUEUE: OnceLock<mpsc::SyncSender<(Snapshot, ClipboardText)>> = OnceLock::new();

pub(super) fn snapshot(db: &rusqlite::Connection) -> JoinResult<Snapshot> {
    let relay = settings::read(db)?;
    let policy = SettingsRepository::new(db)
        .load_app_settings()
        .map_err(|_| "storage")?
        .unwrap_or_default();
    // An off/on change must invalidate queued captures even if the values return to the same state.
    let policy_revision: Option<u64> = db
        .query_row(
            "SELECT updated_at FROM app_metadata WHERE key='appSettings'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "storage")?;
    Ok(Snapshot {
        binding: serde_json::to_string(&(
            &relay,
            &policy,
            policy_revision,
            crate::sync::mode::epoch(),
        ))
        .map_err(|_| "storage")?,
        relay: relay.enabled && crate::sync::mode::is_s3(),
        enabled: policy.sync_enabled,
    })
}

pub(super) fn ensure(db: &rusqlite::Connection, captured: &Snapshot) -> JoinResult<()> {
    if snapshot(db)? != *captured {
        return Err("stale");
    }
    Ok(())
}

pub fn refresh(app: &AppHandle) {
    let result = (|| {
        let db = settings::database(app)?;
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        snapshot(&db)
    })();
    if let Ok(mut current) = CURRENT.lock() {
        *current = result.ok();
    }
}

pub fn schedule(app: &AppHandle, item: ClipboardText) {
    let captured = CURRENT.lock().ok().and_then(|v| v.clone());
    let status = match captured {
        Some(captured) => match QUEUE.get() {
            Some(queue) => queue.try_send((captured, item)).err().map(|_| "capacity"),
            None => Some("storage"),
        },
        None => Some("storage"),
    };
    if let Some(status) = status {
        let _ = app.emit("s3-relay-updated", status);
    }
}

pub fn start(app: AppHandle) {
    refresh(&app);
    let (sender, receiver) = mpsc::sync_channel::<(Snapshot, ClipboardText)>(16);
    if QUEUE.set(sender).is_err() {
        return;
    }
    let worker = app.clone();
    let _ = std::thread::Builder::new()
        .name("eggclip-local-dispatch".into())
        .spawn(move || {
            while let Ok((captured, item)) = receiver.recv() {
                let result = (|| {
                    let db = settings::database(&worker)?;
                    ensure(&db, &captured)?;
                    if captured.relay {
                        // Local retention is independent of pause, vault or outbox failures.
                        let _ = crate::transport::persist_local_history_fallback(&worker, &item);
                        if !captured.enabled {
                            return Err("paused");
                        }
                        manual::enqueue_captured(&worker, &item, &captured)?;
                        super::polling_runtime::wake();
                        let _ = worker.emit("s3-relay-updated", "queued");
                    } else {
                        // Do not fall back to LAN after a concurrent S3 target change.
                        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
                        ensure(&db, &captured)?;
                        crate::transport::dispatch_authenticated_local_clipboard(&worker, &item);
                    }
                    Ok(())
                })();
                if let Err(status) = result {
                    let _ = worker.emit("s3-relay-updated", status);
                }
            }
        });
    // Separate from network polling so a slow GET cannot delay target/pause observation.
    let _ = std::thread::Builder::new()
        .name("eggclip-capture-scope".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            refresh(&app);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::relay_settings::RelayMetadata;
    #[test]
    fn capture_is_pinned_to_mode_generation_and_policy() {
        let db = crate::storage::open_in_memory_database().unwrap();
        let lan = snapshot(&db).unwrap();
        assert!(!lan.relay);
        assert!(ensure(&db, &lan).is_ok());
        let raw = r#"{"generation":1,"enabled":true,"config":{"schemaVersion":1,"endpoint":"https://s3.example.com","region":"us-east-1","bucket":"clip-test","prefix":"eggclip/","pathStyle":true},"credentialRef":"eggclip.s3.00000000-0000-4000-8000-000000000001"}"#;
        db.compare_and_set(None, raw).unwrap();
        let cloud = snapshot(&db).unwrap();
        assert!(cloud.relay);
        assert_eq!(ensure(&db, &lan), Err("stale"));
        let mut policy = crate::sync::AppSettings::default();
        policy.sync_enabled = false;
        SettingsRepository::new(&db)
            .save_app_settings(&policy, 1)
            .unwrap();
        assert_eq!(ensure(&db, &cloud), Err("stale"));
        assert!(!snapshot(&db).unwrap().enabled);
        policy.sync_enabled = true;
        policy.history_enabled = false;
        SettingsRepository::new(&db)
            .save_app_settings(&policy, 2)
            .unwrap();
        assert!(snapshot(&db).unwrap().enabled);
        let current = snapshot(&db).unwrap();
        db.compare_and_set(
            Some(raw),
            &raw.replace("\"generation\":1", "\"generation\":2"),
        )
        .unwrap();
        assert_eq!(ensure(&db, &current), Err("stale"));
    }
    #[test]
    fn pause_then_resume_does_not_revalidate_a_queued_capture() {
        let db = crate::storage::open_in_memory_database().unwrap();
        let mut policy = crate::sync::AppSettings::default();
        SettingsRepository::new(&db)
            .save_app_settings(&policy, 1)
            .unwrap();
        let before = snapshot(&db).unwrap();
        policy.sync_enabled = false;
        SettingsRepository::new(&db)
            .save_app_settings(&policy, 2)
            .unwrap();
        policy.sync_enabled = true;
        SettingsRepository::new(&db)
            .save_app_settings(&policy, 3)
            .unwrap();
        assert_eq!(ensure(&db, &before), Err("stale"));
    }
    #[test]
    fn capture_queue_is_bounded_and_preserves_copy_order() {
        let (tx, rx) = mpsc::sync_channel(2);
        tx.try_send(1).unwrap();
        tx.try_send(2).unwrap();
        assert!(tx.try_send(3).is_err());
        assert_eq!(rx.recv().unwrap(), 1);
        assert_eq!(rx.recv().unwrap(), 2);
    }
}
