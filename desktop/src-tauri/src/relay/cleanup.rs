//! Each writer removes only its own authenticated expired objects; never delete a bucket prefix.
use super::{
    bootstrap::JoinResult,
    client::{Condition, RelayError, S3Client},
    objects,
    transfer_context::TransferContext,
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    keys: Vec<String>,
    token: Option<String>,
    due: u64,
    #[serde(default)]
    pending: bool,
}

pub fn eligible(
    wire: &str,
    path: &str,
    space: &str,
    device: &str,
    identity: [u8; 32],
    epoch: u32,
    published: u64,
    now: u64,
) -> JoinResult<bool> {
    let v = objects::verify_cleanup_object(wire, identity)?;
    let h = v.header;
    if h.space_id != space || h.device_id != device || h.key_version > epoch || h.path()? != path {
        return Err("target");
    }
    if now < h.expires_at {
        return Ok(false);
    }
    if h.key_version < epoch {
        return Ok(true);
    }
    // Never delete the active index or ACK; they hold anti-rollback checkpoints and may be renewed.
    Ok(h.kind == "event"
        || (h.kind == "index"
            && h.object_id.parse::<u64>().map_err(|_| "invalid")?
                < published.saturating_sub(1) / objects::PAGE_SIZE))
}
pub async fn step(
    db: &Connection,
    c: &TransferContext,
    client: &S3Client,
    published: u64,
    now: u64,
) -> JoinResult<()> {
    let key = format!("s3_cleanup_v1:{}", c.namespace);
    let raw: Option<String> = db
        .query_row("SELECT value FROM app_metadata WHERE key=?1", [&key], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|_| "storage")?;
    let mut cursor: Cursor = match raw {
        Some(v) => serde_json::from_str(&v).map_err(|_| "storage")?,
        None => Cursor::default(),
    };
    if cursor.keys.len() > 100 {
        return Err("storage");
    }
    if now < cursor.due {
        return Ok(());
    }
    cursor.pending = true;
    cursor.due = now.saturating_add(60_000);
    c.ensure_current(db)?;
    save(db, &key, &cursor)?;
    let prefix = format!("{}spaces/{}/", c.scope.config.prefix, c.scope.space_id);
    if cursor.keys.is_empty() {
        c.ensure_current(db)?;
        let page = client
            .list_prefix(&prefix, cursor.token.as_deref())
            .await
            .map_err(|_| "network")?;
        c.ensure_current(db)?;
        cursor.keys = page.keys;
        cursor.token = page.next_token;
    }
    for _ in 0..8 {
        let Some(key) = cursor.keys.first().cloned() else {
            break;
        };
        c.ensure_current(db)?;
        if !key.starts_with(&prefix) {
            return Err("target");
        }
        let owned = key.contains(&format!("/devices/{}/", c.scope.device_id));
        if owned {
            match client.get(&key, Condition::None).await {
                Ok(object) => {
                    c.ensure_current(db)?;
                    let wire = std::str::from_utf8(&object.body).map_err(|_| "invalid")?;
                    if eligible(
                        wire,
                        &key[c.scope.config.prefix.len()..],
                        &c.scope.space_id,
                        &c.scope.device_id,
                        c.identity.public_key(),
                        c.scope.key_version,
                        published,
                        now,
                    )? {
                        c.ensure_current(db)?;
                        match client
                            .delete_matching(&key, object.etag.as_deref().ok_or("etag")?)
                            .await
                        {
                            Ok(_) | Err(RelayError::NotFound) | Err(RelayError::Conflict) => (),
                            Err(_) => return Err("network"),
                        }
                    }
                }
                Err(RelayError::NotFound) => (),
                Err(_) => return Err("network"),
            }
        }
        c.ensure_current(db)?;
        cursor.keys.remove(0);
        // Per-object checkpoint means process death resumes from the last acknowledged deletion.
        save(db, &key_for(c), &cursor)?;
    }
    cursor.pending = false;
    cursor.due = now;
    if cursor.keys.is_empty() && cursor.token.is_none() {
        cursor.due = now.saturating_add(900_000);
    }
    c.ensure_current(db)?;
    save(db, &key, &cursor)
}
pub fn pending(db: &Connection, c: &TransferContext) -> bool {
    db.query_row(
        "SELECT value FROM app_metadata WHERE key=?1",
        [key_for(c)],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .and_then(|s| serde_json::from_str::<Cursor>(&s).ok())
    .is_some_and(|v| v.pending)
}
fn key_for(c: &TransferContext) -> String {
    format!("s3_cleanup_v1:{}", c.namespace)
}
fn save(db: &Connection, key: &str, cursor: &Cursor) -> JoinResult<()> {
    let value = serde_json::to_string(cursor).map_err(|_| "storage")?;
    db.execute("INSERT INTO app_metadata(key,value,updated_at) VALUES (?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",rusqlite::params![key,value,cursor.due]).map_err(|_|"storage")?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleanup_requires_own_signature_exact_path_expiry_and_closed_index() {
        let v: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../protocol/test-vectors/s3/objects.json"
        ))
        .unwrap();
        let identity = crate::crypto::Ed25519Identity::from_seed([11; 32]).public_key();
        for kind in ["event", "index", "ack"] {
            let typed: objects::SealedObject = serde_json::from_value(v[kind].clone()).unwrap();
            let wire = serde_json::to_string(&typed).unwrap();
            let object = objects::parse_object(&wire).unwrap();
            let h = object.header;
            let path = h.path().unwrap();
            let test = |wire: &str, path: &str, epoch: u32, published: u64, now: u64| {
                eligible(
                    wire,
                    path,
                    &h.space_id,
                    &h.device_id,
                    identity,
                    epoch,
                    published,
                    now,
                )
            };
            assert_eq!(
                test(&wire, &path, h.key_version, 1, h.expires_at - 1),
                Ok(false)
            );
            assert_eq!(
                test(&wire, &path, h.key_version, 1, h.expires_at),
                Ok(kind == "event")
            );
            assert_eq!(
                test(&wire, &path, h.key_version, 10000, h.expires_at),
                Ok(kind != "ack")
            );
            assert_eq!(
                test(&wire, &path, h.key_version + 1, 1, h.expires_at),
                Ok(true)
            );
            assert_eq!(
                test(&wire, "spaces/other", h.key_version, 10000, h.expires_at),
                Err("target")
            );
            let mut bad = v[kind].clone();
            bad["header"]["expiresAt"] = serde_json::json!(h.expires_at + 1);
            assert!(test(
                &bad.to_string(),
                &path,
                h.key_version,
                10000,
                h.expires_at + 1
            )
            .is_err());
            assert!(eligible(
                &wire,
                &path,
                &h.space_id,
                &h.device_id,
                [0; 32],
                h.key_version,
                10000,
                h.expires_at
            )
            .is_err());
        }
    }
}
