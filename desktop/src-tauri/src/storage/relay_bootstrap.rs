use crate::relay::{bootstrap::JoinResult, bootstrap_ledger::JoinLedger};
use rusqlite::{params, Connection, OptionalExtension};

fn key(id: &str) -> JoinResult<String> {
    if uuid::Uuid::parse_str(id)
        .map_err(|_| "invalid")?
        .to_string()
        != id
    {
        return Err("invalid");
    }
    Ok(format!("s3_bootstrap_owner_v1:{id}"))
}
impl JoinLedger for Connection {
    fn read(&self, id: &str) -> JoinResult<Option<String>> {
        self.query_row(
            "SELECT value FROM app_metadata WHERE key=?1",
            [key(id)?],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| "storage")
    }
    fn compare_and_set(&self, id: &str, previous: Option<&str>, next: &str) -> JoinResult<()> {
        let now = crate::settings::now_ms().map_err(|_| "storage")?;
        let count = match previous {
            None => self.execute("INSERT INTO app_metadata(key,value,updated_at) VALUES (?1,?2,?3) ON CONFLICT(key) DO NOTHING",
                params![key(id)?, next, now]),
            Some(previous) => self.execute("UPDATE app_metadata SET value=?2,updated_at=?3 WHERE key=?1 AND value=?4",
                params![key(id)?, next, now, previous]),
        }.map_err(|_| "storage")?;
        if count != 1 {
            return Err("stale");
        }
        Ok(())
    }
}
