//! Receive-pass orchestration. No retained plaintext; process restart always resets eligibility.
use super::{
    bootstrap::{fixed, JoinResult},
    capture,
    objects::{self, ObjectContext, SealedObject},
    settings,
    transfer_context::TransferContext,
};
use crate::{
    clipboard,
    storage::{relay_journal::SqliteJournal, repositories::SettingsRepository},
    sync::{
        relay_journal,
        relay_realtime::{self, Pass, Realtime},
        AppSettings,
    },
};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
    time::Instant,
};
use tauri::AppHandle;

fn state() -> &'static Mutex<Realtime> {
    static STATE: OnceLock<Mutex<Realtime>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(Realtime::default()))
}
fn monotonic() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}
fn now() -> JoinResult<u64> {
    crate::settings::now_ms().map_err(|_| "clock")
}
pub(super) fn reset() {
    if let Ok(mut s) = state().lock() {
        s.reset();
    }
}

pub(super) struct Session {
    pass: Pass,
    snapshot: capture::Snapshot,
    candidate: Option<SealedObject>,
    complete: bool,
}
impl Session {
    pub(super) fn begin(
        db: &Connection,
        c: &TransferContext,
        policy: &AppSettings,
    ) -> JoinResult<Self> {
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        c.ensure_current(db)?;
        if SettingsRepository::new(db)
            .load_app_settings()
            .map_err(|_| "storage")?
            .unwrap_or_default()
            != *policy
        {
            return Err("stale");
        }
        let snapshot = capture::snapshot(db)?;
        let journal = relay_journal::load(&SqliteJournal {
            db,
            namespace: &c.namespace,
        })?
        .1;
        let mut cursors = BTreeMap::<String, u64>::new();
        for seen in journal.seen {
            let cursor = cursors.entry(seen.device_id).or_default();
            *cursor = (*cursor).max(seen.seq);
        }
        // Include membership, settings generation and policy revision; never emit this binding.
        let scope = serde_json::to_string(&(snapshot.binding(), &c.namespace, &c.peers))
            .map_err(|_| "storage")?;
        let pass = state().lock().map_err(|_| "storage")?.begin(
            scope,
            monotonic(),
            now()?,
            clipboard::observed_sequence(),
            cursors,
        );
        Ok(Self {
            pass,
            snapshot,
            candidate: None,
            complete: true,
        })
    }
    pub(super) fn observe(
        &mut self,
        page: crate::sync::relay_transfer::ReceivedPage,
    ) -> JoinResult<()> {
        self.complete &= page.complete;
        let wall = now()?;
        for event in page.events {
            if self.pass.eligible(&event.header, wall)
                && self.candidate.as_ref().is_none_or(|old| {
                    relay_realtime::order(&event.header) > relay_realtime::order(&old.header)
                })
            {
                self.candidate = Some(event);
            }
        }
        Ok(())
    }
    pub(super) fn finish(
        self,
        app: &AppHandle,
        db: &Connection,
        c: &TransferContext,
        policy: &AppSettings,
        success: bool,
    ) -> JoinResult<()> {
        let headers: Vec<_> = self.candidate.iter().map(|e| e.header.clone()).collect();
        let choice = state().lock().map_err(|_| "storage")?.finish(
            &self.pass,
            &headers,
            success
                && self.complete
                && policy.sync_enabled
                && policy.auto_receive_enabled
                && policy.auto_write_enabled,
            monotonic(),
            now()?,
            clipboard::observed_sequence(),
        );
        if choice.is_none() {
            return Ok(());
        }
        let Some(event) = self.candidate else {
            return Ok(());
        };
        let h = &event.header;
        let peer = c
            .peers
            .iter()
            .find(|p| p.device_id == h.device_id)
            .ok_or("identity")?;
        let wire = serde_json::to_string(&event).map_err(|_| "invalid")?;
        let (_, data) = objects::open_event(
            &wire,
            &ObjectContext {
                kind: "event".into(),
                space_id: c.scope.space_id.clone(),
                key_version: c.scope.key_version,
                device_id: peer.device_id.clone(),
                object_id: h.object_id.clone(),
                identity: fixed::<32>(&peer.identity)?,
            },
            &c.root,
            now()?,
        )?;
        let text = String::from_utf8(
            crate::crypto::decode_base64url(&data.text_base64).map_err(|_| "invalid")?,
        )
        .map_err(|_| "invalid")?;
        let item = clipboard::ClipboardText::parse(text).map_err(|_| "clipboard")?;
        // Serialize final validation with all SQLite settings writers. No network/key derivation here.
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)
            .map_err(|_| "storage")?;
        c.ensure_current(&*tx)?;
        capture::ensure(&tx, &self.snapshot)?;
        if serde_json::to_string(&super::transfer_context::peers(&tx, &c.scope)?)
            .map_err(|_| "storage")?
            != serde_json::to_string(&c.peers).map_err(|_| "storage")?
        {
            return Err("stale");
        }
        let mut state = state().lock().map_err(|_| "storage")?;
        if !state.current(&self.pass) || !self.pass.eligible(h, now()?) {
            return Ok(());
        }
        if let Some(sequence) =
            clipboard::write_remote_if_unchanged(app, &item, self.pass.sequence())?
        {
            state.applied(h, Some(sequence));
        }
        tx.commit().map_err(|_| "storage")
    }
}
