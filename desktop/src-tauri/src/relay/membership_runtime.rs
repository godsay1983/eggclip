use super::{
    bootstrap::JoinResult,
    membership::{self, Membership, MembershipStore},
    settings,
    transfer_context::{self, TransferContext, TransferScope, TrustedPeer},
};
use crate::sync::relay_transfer::ObjectTransport;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

fn key(scope: &TransferScope) -> JoinResult<String> {
    Ok(format!("s3_membership_v1:{}", scope.namespace()?))
}
fn read(db: &Connection, scope: &TransferScope) -> JoinResult<Option<String>> {
    db.query_row(
        "SELECT value FROM app_metadata WHERE key=?1",
        [key(scope)?],
        |r| r.get(0),
    )
    .optional()
    .map_err(|_| "storage")
}
fn write(db: &Connection, scope: &TransferScope, wire: &str) -> JoinResult<()> {
    db.execute("INSERT INTO app_metadata(key,value,updated_at) VALUES (?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
        rusqlite::params![key(scope)?, wire, crate::settings::now_ms().map_err(|_| "storage")?]).map_err(|_| "storage")?;
    Ok(())
}
pub(super) fn cached_peers(
    db: &Connection,
    scope: &TransferScope,
    owner: &TrustedPeer,
) -> JoinResult<Vec<TrustedPeer>> {
    if owner.device_id == scope.device_id {
        return transfer_context::peers(db, scope);
    }
    match read(db, scope)? {
        Some(raw) => {
            Membership::open(&raw, &scope.space_id, scope.key_version, owner)?.peers(&TrustedPeer {
                device_id: scope.device_id.clone(),
                identity: scope.identity.clone(),
            })
        }
        None => Ok(vec![owner.clone()]),
    }
}
struct Store<'a> {
    db: &'a Connection,
    context: &'a TransferContext,
}
impl MembershipStore for Store<'_> {
    fn read(&self) -> JoinResult<Option<String>> {
        self.context.ensure_current(self.db)?;
        read(self.db, &self.context.scope)
    }
    fn compare_and_set(&self, old: Option<&str>, next: &str) -> JoinResult<()> {
        let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
        let tx = Transaction::new_unchecked(self.db, TransactionBehavior::Immediate)
            .map_err(|_| "storage")?;
        self.context.ensure_current(&*tx)?;
        if read(&tx, &self.context.scope)?.as_deref() != old {
            return Err("stale");
        }
        write(&tx, &self.context.scope, next)?;
        tx.commit().map_err(|_| "storage")
    }
}
pub(super) fn prepare_owner(
    db: &Connection,
    c: &TransferContext,
    owner: &TrustedPeer,
) -> JoinResult<Membership> {
    let _lock = settings::SETTINGS_LOCK.lock().map_err(|_| "storage")?;
    let tx =
        Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(|_| "storage")?;
    c.ensure_current(&*tx)?;
    let mut members = transfer_context::peers(&tx, &c.scope)?;
    members.push(owner.clone());
    members.sort_by(|a, b| a.device_id.cmp(&b.device_id));
    let old = read(&tx, &c.scope)?
        .map(|w| Membership::open(&w, &c.scope.space_id, c.scope.key_version, owner))
        .transpose()?;
    if let Some(old) = &old {
        if old.members == members {
            return Ok(old.clone());
        }
    }
    let next = Membership {
        version: 1,
        space_id: c.scope.space_id.clone(),
        key_version: c.scope.key_version,
        owner_id: owner.device_id.clone(),
        revision: old.as_ref().map_or(1, |o| o.revision + 1),
        members,
        signature: String::new(),
    }
    .sign(&c.identity)?;
    next.advance(old.as_ref())?;
    write(
        &tx,
        &c.scope,
        &serde_json::to_string(&next).map_err(|_| "storage")?,
    )?;
    tx.commit().map_err(|_| "storage")?;
    Ok(next)
}
pub(super) async fn sync(
    db: &Connection,
    c: &TransferContext,
    transport: &impl ObjectTransport,
) -> JoinResult<()> {
    let owner = c.owner()?;
    if owner.device_id == c.scope.device_id {
        super::rotation_runtime::owner_sync(db, c, transport, &prepare_owner(db, c, &owner)?)
            .await?;
    } else {
        super::rotation_runtime::joined_sync(db, c, transport).await?;
        membership::refresh(
            transport,
            &Store { db, context: c },
            &c.scope.space_id,
            c.scope.key_version,
            &owner,
            &TrustedPeer {
                device_id: c.scope.device_id.clone(),
                identity: c.scope.identity.clone(),
            },
        )
        .await?;
    }
    c.ensure_current(db)
}
