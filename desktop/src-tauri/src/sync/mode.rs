//! Persisted transport selection. UI selection is not permission to upload unconfigured data.
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{AppHandle, Emitter, Manager};

// Even epochs are S3, odd epochs LAN. Every actual switch invalidates captured work.
static EPOCH: AtomicU64 = AtomicU64::new(0);
static SWITCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncMode {
    #[default]
    S3,
    Lan,
}
pub fn epoch() -> u64 {
    EPOCH.load(Ordering::Acquire)
}
pub fn is_s3() -> bool {
    epoch() % 2 == 0
}
pub fn is_lan() -> bool {
    !is_s3()
}
pub fn read(db: &Connection) -> Result<SyncMode, &'static str> {
    let value: Option<String> = db
        .query_row(
            "SELECT value FROM app_metadata WHERE key='sync_mode_v1'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| "storage")?;
    match value.as_deref() {
        None | Some("s3") => Ok(SyncMode::S3),
        Some("lan") => Ok(SyncMode::Lan),
        _ => Err("storage"),
    }
}
fn database(app: &AppHandle) -> Result<Connection, &'static str> {
    crate::storage::open_database(crate::settings::database_path(app).map_err(|_| "storage")?)
        .map_err(|_| "storage")
}
pub fn initialize(app: &AppHandle) -> Result<(), &'static str> {
    EPOCH.store(
        if read(&database(app)?)? == SyncMode::Lan {
            1
        } else {
            0
        },
        Ordering::Release,
    );
    Ok(())
}
#[tauri::command]
pub fn get_sync_mode(app: AppHandle) -> Result<SyncMode, &'static str> {
    read(&database(&app)?)
}
#[tauri::command]
pub async fn set_sync_mode(app: AppHandle, mode: SyncMode) -> Result<SyncMode, &'static str> {
    let _lock = SWITCH.lock().await;
    let db = database(&app)?;
    if read(&db)? != mode {
        db.execute("INSERT INTO app_metadata(key,value,updated_at) VALUES ('sync_mode_v1',?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
            rusqlite::params![if mode==SyncMode::S3 {"s3"} else {"lan"},crate::settings::now_ms().map_err(|_|"storage")?]).map_err(|_|"storage")?;
        EPOCH.fetch_add(1, Ordering::AcqRel);
    }
    drop(db);
    crate::relay::capture::refresh(&app);
    if mode == SyncMode::S3 {
        crate::transport::stop_poc_transport(app.clone(), app.state()).map_err(|_| "network")?;
    } else {
        crate::transport::start_poc_transport(app.clone(), app.state(), None)
            .await
            .map_err(|_| "network")?;
    }
    let _ = app.emit("sync-mode-changed", mode);
    Ok(mode)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_migration_and_invalid_record_fail_closed() {
        let db = crate::storage::open_database(":memory:").unwrap();
        assert_eq!(read(&db), Ok(SyncMode::S3));
        db.execute(
            "INSERT INTO app_metadata(key,value,updated_at) VALUES ('sync_mode_v1','lan',1)",
            [],
        )
        .unwrap();
        assert_eq!(read(&db), Ok(SyncMode::Lan));
        db.execute(
            "UPDATE app_metadata SET value='invalid' WHERE key='sync_mode_v1'",
            [],
        )
        .unwrap();
        assert_eq!(read(&db), Err("storage"));
    }
}
