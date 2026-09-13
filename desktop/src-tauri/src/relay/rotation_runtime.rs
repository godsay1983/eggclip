use super::{
    bootstrap::JoinResult,
    membership::{self, Membership},
    rotation::{self, KeyPacket, Registration},
    settings,
    transfer_context::{self, TransferContext, TrustedPeer},
};
use crate::{
    crypto::{self, X25519Secret},
    secret_store::{platform_secret_store, SecretBytesStore},
    storage::relay_settings::RelayMetadata,
    sync::relay_transfer::ObjectTransport,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use tauri::{AppHandle, Emitter};
use zeroize::Zeroizing;

fn read(db: &Connection, key: &str) -> JoinResult<Option<String>> {
    db.query_row("SELECT value FROM app_metadata WHERE key=?1", [key], |r| {
        r.get(0)
    })
    .optional()
    .map_err(|_| "storage")
}
fn write(db: &Connection, key: &str, value: &str) -> JoinResult<()> {
    db.execute("INSERT INTO app_metadata(key,value,updated_at) VALUES (?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
        rusqlite::params![key,value,crate::settings::now_ms().map_err(|_|"storage")?]).map_err(|_|"storage")?;
    Ok(())
}
fn wire<T: serde::Serialize>(value: &T) -> JoinResult<String> {
    serde_json::to_string(value).map_err(|_| "storage")
}
fn control_key(c: &TransferContext) -> JoinResult<String> {
    let mut scope = c.scope.clone();
    scope.key_version = 1;
    Ok(format!("s3_head_v1:{}", scope.namespace()?))
}
fn previous(db: &Connection, c: &TransferContext) -> JoinResult<Option<Membership>> {
    read(db, &control_key(c)?)?
        .map(|raw| rotation::open_head(&raw, &c.scope.space_id, &c.owner()?, 1, None))
        .transpose()
}
fn save_head(db: &Connection, c: &TransferContext, head: &Membership) -> JoinResult<()> {
    let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
    let tx =
        Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(|_| "storage")?;
    c.ensure_current(&*tx)?;
    rotation::open_head(
        &wire(head)?,
        &c.scope.space_id,
        &c.owner()?,
        c.scope.key_version,
        previous(&tx, c)?.as_ref(),
    )?;
    write(&tx, &control_key(c)?, &wire(head)?)?;
    tx.commit().map_err(|_| "storage")
}
fn head_path(c: &TransferContext) -> String {
    format!("spaces/{}/head.json", c.scope.space_id)
}
fn random<const N: usize>() -> JoinResult<Zeroizing<[u8; N]>> {
    let mut v = Zeroizing::new([0; N]);
    getrandom::getrandom(v.as_mut()).map_err(|_| "crypto")?;
    Ok(v)
}

pub(super) async fn owner_sync(
    db: &Connection,
    c: &TransferContext,
    t: &impl ObjectTransport,
    head: &Membership,
) -> JoinResult<()> {
    let owner = c.owner()?;
    let old = t.get(&head_path(c)).await?;
    if let Some(old) = &old {
        let remote = rotation::open_head(&old.wire, &c.scope.space_id, &owner, 1, None)?;
        rotation::open_head(
            &wire(head)?,
            &c.scope.space_id,
            &owner,
            remote.key_version,
            Some(&remote),
        )?;
    }
    membership::publish(t, head, &owner).await?;
    // A device that was offline at rotation registers its key on return; it never receives a new root wrapped by the revoked root.
    if head.key_version > 1 {
        for peer in head
            .members
            .iter()
            .filter(|p| p.device_id != owner.device_id)
        {
            let path = format!(
                "spaces/{}/v{}/recovery/{}.json",
                head.space_id, head.key_version, peer.device_id
            );
            let Some(download) = t.get(&path).await? else {
                continue;
            };
            let request = Registration::open(&download.wire, head, peer)?;
            let packet_path = format!(
                "spaces/{}/v{}/keys/{}/{}.json",
                head.space_id, head.key_version, peer.device_id, request.recipient_key
            );
            if let Some(old) = t.get(&packet_path).await? {
                KeyPacket::verify(&old.wire, head, &owner, &request)?;
                continue;
            }
            let cache = format!(
                "s3_key_packet_v1:{}:{}:{}",
                c.namespace, peer.device_id, request.recipient_key
            );
            let packet = if let Some(raw) = read(db, &cache)? {
                KeyPacket::verify(&raw, head, &owner, &request)?
            } else {
                let packet = rotation::seal(
                    head,
                    &request,
                    &c.root,
                    &c.identity,
                    &X25519Secret::from_private_key(*random::<32>()?),
                    *random::<12>()?,
                )?;
                let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
                c.ensure_current(db)?;
                write(db, &cache, &wire(&packet)?)?;
                packet
            };
            t.put(&packet_path, &wire(&packet)?, None).await?;
        }
    }
    let new = wire(head)?;
    if old.as_ref().is_none_or(|v| v.wire != new) {
        t.put(&head_path(c), &new, old.as_ref().map(|v| v.etag.as_str()))
            .await?;
    }
    save_head(db, c, head)
}

fn recovery_key(
    c: &TransferContext,
    vault: &mut impl SecretBytesStore,
) -> JoinResult<X25519Secret> {
    let reference = format!("eggclip.relay.recovery.{}", c.scope.device_id);
    let bytes = match vault.load_secret(&reference).map_err(|_| "recoveryKey")? {
        Some(v) => Zeroizing::new(v),
        None => {
            let v = random::<32>()?;
            vault
                .save_secret(&reference, v.as_ref())
                .map_err(|_| "recoveryKey")?;
            let check = Zeroizing::new(
                vault
                    .load_secret(&reference)
                    .map_err(|_| "recoveryKey")?
                    .ok_or("recoveryKey")?,
            );
            if check.as_slice() != v.as_ref() {
                return Err("recoveryKey");
            }
            check
        }
    };
    if bytes.len() != 32 {
        return Err("recoveryKey");
    }
    let mut key = Zeroizing::new([0; 32]);
    key.copy_from_slice(&bytes);
    Ok(X25519Secret::from_private_key(*key))
}
pub(super) async fn joined_sync(
    db: &Connection,
    c: &TransferContext,
    t: &impl ObjectTransport,
) -> JoinResult<()> {
    let old = previous(db, c)?;
    let Some(remote) = t.get(&head_path(c)).await? else {
        return if old.is_none() {
            Ok(())
        } else {
            Err("membershipMissing")
        };
    };
    let head = rotation::open_head(
        &remote.wire,
        &c.scope.space_id,
        &c.owner()?,
        c.scope.key_version,
        old.as_ref(),
    )?;
    save_head(db, c, &head)?;
    let local = TrustedPeer {
        device_id: c.scope.device_id.clone(),
        identity: c.scope.identity.clone(),
    };
    if !head.members.contains(&local) {
        return Err(if head.key_version > c.scope.key_version {
            "revoked"
        } else {
            "membershipPending"
        });
    }
    if head.key_version == c.scope.key_version {
        return Ok(());
    }
    let key = {
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        c.ensure_current(db)?;
        recovery_key(c, &mut platform_secret_store())?
    };
    let request = Registration {
        version: 1,
        space_id: head.space_id.clone(),
        key_version: head.key_version,
        device_id: local.device_id,
        recipient_key: crypto::encode_base64url(&key.public_key()),
        signature: String::new(),
    }
    .sign(&c.identity)?;
    let path = request.path()?;
    let remote = t.get(&path).await?;
    let json = wire(&request)?;
    if remote.as_ref().is_none_or(|v| v.wire != json) {
        t.put(&path, &json, remote.as_ref().map(|v| v.etag.as_str()))
            .await?;
    }
    let path = format!(
        "spaces/{}/v{}/keys/{}/{}.json",
        head.space_id, head.key_version, request.device_id, request.recipient_key
    );
    let Some(packet) = t.get(&path).await? else {
        return Err("keyPending");
    };
    let packet = KeyPacket::verify(&packet.wire, &head, &c.owner()?, &request)?;
    let root = packet.open(&key)?;
    import_key(db, c, &head, &root, &mut platform_secret_store())?;
    Err("keyUpdated")
}
fn import_key(
    db: &Connection,
    c: &TransferContext,
    head: &Membership,
    root: &[u8; 32],
    vault: &mut impl SecretBytesStore,
) -> JoinResult<()> {
    let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
    c.ensure_current(db)?;
    let old = RelayMetadata::read(db)?;
    let mut record = settings::decode(old.as_deref())?;
    if head.key_version
        <= record
            .joined_space
            .as_ref()
            .ok_or("coordinatorOnly")?
            .key_version
    {
        return Err("rollback");
    }
    let reference = format!("eggclip.relay.key.{}", uuid::Uuid::new_v4());
    vault
        .save_secret(&reference, root)
        .map_err(|_| "spaceKey")?;
    let result = (|| {
        let check = Zeroizing::new(
            vault
                .load_secret(&reference)
                .map_err(|_| "spaceKey")?
                .ok_or("spaceKey")?,
        );
        if check.as_slice() != root {
            return Err("spaceKey");
        }
        let joined = record.joined_space.as_mut().ok_or("coordinatorOnly")?;
        joined.key_ref = reference.clone();
        joined.key_version = head.key_version;
        record.generation = record.generation.checked_add(1).ok_or("storage")?;
        let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)
            .map_err(|_| "storage")?;
        c.ensure_current(&*tx)?;
        let mut scope = c.scope.clone();
        scope.key_version = head.key_version;
        write(
            &tx,
            &format!("s3_membership_v1:{}", scope.namespace()?),
            &wire(head)?,
        )?;
        RelayMetadata::compare_and_set(&*tx, old.as_deref(), &wire(&record)?)?;
        tx.commit().map_err(|_| "storage")
    })();
    if result.is_err() {
        let _ = vault.delete_secret(&reference);
    }
    result
}

pub async fn remove(
    app: AppHandle,
    device_id: String,
    space_id: String,
    key_version: u32,
) -> JoinResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let _single = super::manual::LOCK.lock().map_err(|_| "storage")?;
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        let mut db = settings::database(&app)?;
        let mut vault = platform_secret_store();
        let local = crate::identity::ensure_local_device_identity(
            &mut db,
            &mut vault,
            crate::settings::now_ms().map_err(|_| "storage")?,
        )
        .map_err(|_| "identity")?;
        let c = transfer_context::restore(&db, &vault, &local)?.ok_or("notJoined")?;
        if c.scope.space_id != space_id || c.scope.key_version != key_version {
            return Err("stale");
        }
        rotate_local(&db, &c, &local, &device_id, &mut vault)?;
        super::realtime_runtime::reset();
        let _ = app.emit("s3-relay-updated", "rotationPending");
        Ok(())
    })
    .await
    .map_err(|_| "storage")?
}
pub(super) fn rotate_local(
    db: &Connection,
    c: &TransferContext,
    local: &crate::identity::LocalDeviceIdentitySummary,
    device: &str,
    vault: &mut impl SecretBytesStore,
) -> JoinResult<()> {
    if c.owner()?.device_id != c.scope.device_id {
        return Err("coordinatorOnly");
    }
    let peers = transfer_context::peers(db, &c.scope)?;
    if device == c.scope.device_id || !peers.iter().any(|p| p.device_id == device) {
        return Err("invalid");
    }
    let mut owner = super::owner_space::restore(db, &c.scope.config, local)?.ok_or("notJoined")?;
    let old_profile = wire(&owner)?;
    let reference = format!("eggclip.relay.owner.{}", uuid::Uuid::new_v4());
    let key = random::<32>()?;
    vault
        .save_secret(&reference, key.as_ref())
        .map_err(|_| "spaceKey")?;
    let result = (|| {
        let readback = Zeroizing::new(
            vault
                .load_secret(&reference)
                .map_err(|_| "spaceKey")?
                .ok_or("spaceKey")?,
        );
        if readback.as_slice() != key.as_ref() {
            return Err("spaceKey");
        }
        owner.key_version = owner.key_version.checked_add(1).ok_or("storage")?;
        owner.key_ref = reference.clone();
        let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)
            .map_err(|_| "storage")?;
        c.ensure_current(&*tx)?;
        let raw = RelayMetadata::read(&*tx)?;
        let mut record = settings::decode(raw.as_deref())?;
        record.generation = record.generation.checked_add(1).ok_or("storage")?;
        let mut next = c.scope.clone();
        next.key_version = owner.key_version;
        for peer in peers.iter().filter(|p| p.device_id != device) {
            transfer_context::remember_approved(&tx, &next, peer.clone())?;
        }
        write(
            &tx,
            &format!("s3_retired_owner_v1:{}", c.namespace),
            &old_profile,
        )?;
        write(
            &tx,
            &format!("s3_revoked_v1:{}:{}", c.scope.space_id, device),
            &wire(&(device, c.scope.key_version, owner.key_version))?,
        )?;
        write(&tx, super::owner_space::KEY, &wire(&owner)?)?;
        RelayMetadata::compare_and_set(&*tx, raw.as_deref(), &wire(&record)?)?;
        tx.commit().map_err(|_| "storage")
    })();
    if result.is_err() {
        let _ = vault.delete_secret(&reference);
    }
    result
}
