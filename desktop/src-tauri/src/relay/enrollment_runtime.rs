use super::{
    bootstrap::{JoinRequest, JoinResult},
    enrollment::{JoiningEnrollment, OwnerEnrollment},
    settings,
};
use crate::{
    identity::{ensure_local_device_identity, IdentitySecretStore},
    secret_store::platform_secret_store,
};
use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use zeroize::Zeroizing;

#[derive(Default)]
pub struct EnrollmentRuntime(tokio::sync::Mutex<Option<Attempt>>);
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationQr {
    images: Vec<String>,
    expires_at: u64,
}
#[tauri::command]
pub async fn s3_invitation_qr(
    runtime: tauri::State<'_, EnrollmentRuntime>,
) -> JoinResult<InvitationQr> {
    if !crate::sync::mode::is_s3() {
        return Err("stale");
    }
    let state = runtime.0.try_lock().map_err(|_| "busy")?;
    let attempt = state.as_ref().ok_or("stale")?;
    if attempt.view.phase != "waiting" {
        return Err("stale");
    }
    let owner = attempt.owner.as_ref().ok_or("stale")?;
    let text = Zeroizing::new(owner.invitation_string(now())?);
    Ok(InvitationQr {
        images: super::qr::images(&text, &uuid::Uuid::new_v4().to_string())?,
        expires_at: attempt.view.expires_at,
    })
}
struct Attempt {
    owner: Option<OwnerEnrollment>,
    joiner: Option<JoiningEnrollment>,
    request: Option<JoinRequest>,
    binding: String,
    view: EnrollmentView,
}
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrollmentView {
    phase: String,
    code: String,
    expires_at: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EnrollmentAction {
    Create,
    Copy,
    Join,
    Confirm,
    Poll,
    Cancel,
    Status,
}
fn now() -> u64 {
    crate::settings::now_ms().unwrap_or(u64::MAX)
}

pub async fn act(
    app: AppHandle,
    runtime: &EnrollmentRuntime,
    action: EnrollmentAction,
    input: Option<String>,
) -> JoinResult<EnrollmentView> {
    if !crate::sync::mode::is_s3() {
        return Err("stale");
    }
    let mut state = runtime.0.try_lock().map_err(|_| "busy")?;
    let mode_epoch = crate::sync::mode::epoch();
    if matches!(action, EnrollmentAction::Status) {
        return Ok(state.as_ref().map(|v| v.view.clone()).unwrap_or_default());
    }
    if matches!(action, EnrollmentAction::Create | EnrollmentAction::Join) {
        if state.is_some() {
            return Err("busy");
        }
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        let mut db = settings::database(&app)?;
        let mut vault = platform_secret_store();
        let local =
            ensure_local_device_identity(&mut db, &mut vault, now()).map_err(|_| "identity")?;
        let seed = Zeroizing::new(
            vault
                .load_seed(&local.private_key_ref)
                .map_err(|_| "identity")?
                .ok_or("identity")?,
        );
        let identity = crate::crypto::Ed25519Identity::from_seed(*seed);
        let attempt = if matches!(action, EnrollmentAction::Create) {
            let (space, grant, generation) = super::owner_space::grant(&db, &mut vault, &local)?;
            let owner = OwnerEnrollment::start(
                grant,
                space,
                local.device_id,
                identity,
                generation,
                &db,
                now(),
            )?;
            let view = EnrollmentView {
                phase: "waiting".into(),
                code: String::new(),
                expires_at: owner.expires_at(),
            };
            Attempt {
                owner: Some(owner),
                joiner: None,
                request: None,
                binding: String::new(),
                view,
            }
        } else {
            let input = Zeroizing::new(input.ok_or("invalid")?);
            let joiner = JoiningEnrollment::from_string_for_import(
                input.trim(),
                local.device_id,
                &identity,
                &db,
                now(),
            )?;
            let view = EnrollmentView {
                phase: "review".into(),
                code: joiner.confirmation_code(now())?,
                expires_at: joiner.expires_at(),
            };
            Attempt {
                owner: None,
                joiner: Some(joiner),
                request: None,
                binding: String::new(),
                view,
            }
        };
        let view = attempt.view.clone();
        *state = Some(attempt);
        return Ok(view);
    }
    let Some(attempt) = state.as_mut() else {
        return Ok(EnrollmentView::default());
    };
    if matches!(action, EnrollmentAction::Cancel) {
        if let Some(owner) = &attempt.owner {
            let result = {
                let db = settings::database(&app)?;
                owner.cancel_local(&db)
            };
            if result != Err("consumed") {
                result?;
                // Approved response must remain available until expiry even if the owner closes this panel.
                let _ = owner.cleanup().await;
            }
        }
        *state = None;
        return Ok(EnrollmentView::default());
    }
    if now() >= attempt.view.expires_at {
        return Err("expired");
    }
    if let Some(owner) = &attempt.owner {
        match action {
            EnrollmentAction::Copy => {
                let text = Zeroizing::new(owner.invitation_string(now())?);
                crate::clipboard::write_private_invitation(&app, text.to_string())
                    .map_err(|_| "clipboard")?;
            }
            EnrollmentAction::Poll if attempt.view.phase == "waiting" => {
                if let Some(request) = owner.poll_request(now).await? {
                    if mode_epoch != crate::sync::mode::epoch() {
                        return Err("stale");
                    }
                    let (code, binding) = owner.confirmation(&request, now())?;
                    attempt.view.code = code;
                    attempt.binding = binding;
                    attempt.request = Some(request);
                    attempt.view.phase = "approve".into();
                }
            }
            EnrollmentAction::Confirm if attempt.view.phase == "approve" => {
                let response = {
                    let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
                    let mut db = settings::database(&app)?;
                    owner.prepare_delivery_with_member(
                        attempt.request.as_ref().ok_or("invalid")?,
                        &attempt.binding,
                        settings::read(&db)?.generation,
                        &mut db,
                        now,
                    )?
                };
                owner.deliver(&response, now).await?;
                if mode_epoch != crate::sync::mode::epoch() {
                    return Err("stale");
                }
                attempt.view.phase = "delivered".into();
                attempt.owner = None;
                attempt.request = None;
                attempt.binding.clear();
            }
            _ => {}
        }
    } else if let Some(joiner) = &attempt.joiner {
        match action {
            EnrollmentAction::Confirm if attempt.view.phase == "review" => {
                match joiner.submit(now).await {
                    Ok(()) | Err("conflict") => {}
                    Err(error) => return Err(error),
                }
                if mode_epoch != crate::sync::mode::epoch() {
                    return Err("stale");
                }
                attempt.view.phase = "receiving".into();
            }
            EnrollmentAction::Poll if attempt.view.phase == "receiving" => {
                if let Some(grant) = joiner.poll_grant(now).await? {
                    if mode_epoch != crate::sync::mode::epoch() {
                        return Err("stale");
                    }
                    let db = settings::database(&app)?;
                    joiner.import_received(&db, &mut platform_secret_store(), &grant, now)?;
                    attempt.view.phase = "joined".into();
                    attempt.joiner = None;
                }
            }
            _ => {}
        }
    }
    Ok(attempt.view.clone())
}
