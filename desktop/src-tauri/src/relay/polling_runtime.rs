//! Native lifetime: survives hiding the WebView, but stops with the process.
use super::{manual, polling::Polling, settings};
use crate::storage::repositories::SettingsRepository;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
static WAKE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(super) fn wake() {
    WAKE.store(true, std::sync::atomic::Ordering::Release);
}

fn scope(app: &AppHandle) -> Result<Option<String>, &'static str> {
    if !crate::sync::mode::is_s3() {
        return Ok(None);
    }
    let db = settings::database(app)?;
    let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
    let relay = settings::read(&db)?;
    let policy = SettingsRepository::new(&db)
        .load_app_settings()
        .map_err(|_| "storage")?
        .unwrap_or_default();
    scope_key(relay, policy)
}

fn scope_key(
    relay: settings::Record,
    policy: crate::sync::AppSettings,
) -> Result<Option<String>, &'static str> {
    if !relay.enabled || relay.config.is_none() || !policy.sync_enabled {
        return Ok(None);
    }
    // Private, local comparison only; never emit configuration or credential references.
    serde_json::to_string(&(relay, policy))
        .map(Some)
        .map_err(|_| "storage")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn configured() -> settings::Record {
        serde_json::from_str(r#"{"generation":1,"enabled":true,"config":{"schemaVersion":1,"endpoint":"https://s3.example.com","region":"us-east-1","bucket":"clip-test","prefix":"eggclip/","pathStyle":true},"credentialRef":"eggclip.s3.00000000-0000-4000-8000-000000000001"}"#).expect("synthetic settings")
    }
    #[test]
    fn disabled_or_paused_never_produces_a_poll_scope() {
        let policy = crate::sync::AppSettings::default();
        assert!(scope_key(settings::Record::default(), policy.clone())
            .unwrap()
            .is_none());
        let mut record = configured();
        record.enabled = false;
        assert!(scope_key(record, policy.clone()).unwrap().is_none());
        let mut paused = policy;
        paused.sync_enabled = false;
        assert!(scope_key(configured(), paused).unwrap().is_none());
    }
    #[test]
    fn target_or_policy_change_resets_the_poll_scope() {
        let policy = crate::sync::AppSettings::default();
        let old = scope_key(configured(), policy.clone()).unwrap();
        assert!(old.is_some());
        let mut next = configured();
        next.generation += 1;
        assert_ne!(old, scope_key(next, policy.clone()).unwrap());
        let mut next_policy = policy;
        next_policy.auto_receive_enabled = !next_policy.auto_receive_enabled;
        assert_ne!(old, scope_key(configured(), next_policy).unwrap());
    }
}

pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut policy = Polling::default();
        let mut previous_scope = None;
        let mut previous_view = String::new();
        let mut due = Instant::now();
        loop {
            let handle = app.clone();
            let current = tauri::async_runtime::spawn_blocking(move || scope(&handle)).await;
            let current = match current {
                Ok(Ok(value)) => value,
                _ => {
                    // Fail closed on a settings read error; do not reset saved data.
                    super::realtime_runtime::reset();
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            if current != previous_scope {
                super::realtime_runtime::reset();
                let _ = app.emit("s3-relay-updated", "stale");
                previous_scope = current.clone();
                previous_view.clear();
                policy = Polling::default();
                due = Instant::now();
            }
            if current.is_some()
                && (WAKE.swap(false, std::sync::atomic::Ordering::AcqRel) || Instant::now() >= due)
            {
                let result = manual::act(app.clone(), "sync".into()).await;
                let (status, fingerprint) = match &result {
                    Ok(view) => (
                        view.status.as_str(),
                        format!(
                            "{}:{}:{:?}",
                            view.status,
                            view.pending,
                            view.received.iter().map(|v| &v.id).collect::<Vec<_>>()
                        ),
                    ),
                    Err(code) => (*code, code.to_string()),
                };
                let changed = fingerprint != previous_view;
                previous_view = fingerprint;
                let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]) * 2;
                due = Instant::now() + Duration::from_millis(policy.delay(status, changed, jitter));
                if changed && status != "busy" && status != "stale" {
                    // Signal only: the view obtains fresh, guarded data through a command.
                    let _ = app.emit("s3-relay-updated", status);
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}
