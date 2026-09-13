use crate::sync::relay_journal::{JournalStore, Result};
use rusqlite::{Connection, OptionalExtension};

// Reuses app_metadata, whose unique key and CAS are supported on both native databases.
// Namespace is persisted by the caller for one target/space/epoch/device, not regenerated per run.
pub struct SqliteJournal<'a> {
    pub db: &'a Connection,
    pub namespace: &'a str,
}
impl SqliteJournal<'_> {
    fn key(&self) -> Result<String> {
        if uuid::Uuid::parse_str(self.namespace)
            .map_err(|_| "invalid")?
            .to_string()
            != self.namespace
        {
            return Err("invalid");
        }
        Ok(format!("s3_journal_v1:{}", self.namespace))
    }
}
impl JournalStore for SqliteJournal<'_> {
    fn read(&self) -> Result<Option<String>> {
        self.db
            .query_row(
                "SELECT value FROM app_metadata WHERE key=?1",
                [self.key()?],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| "storage")
    }
    fn compare_and_set(&self, old: Option<&str>, next: &str) -> Result<()> {
        let count = match old {
            None => self.db.execute(
                "INSERT OR IGNORE INTO app_metadata(key,value,updated_at) VALUES (?1,?2,?3)",
                rusqlite::params![
                    self.key()?,
                    next,
                    crate::settings::now_ms().map_err(|_| "storage")?
                ],
            ),
            Some(value) => self.db.execute(
                "UPDATE app_metadata SET value=?2,updated_at=?3 WHERE key=?1 AND value=?4",
                rusqlite::params![
                    self.key()?,
                    next,
                    crate::settings::now_ms().map_err(|_| "storage")?,
                    value
                ],
            ),
        }
        .map_err(|_| "storage")?;
        if count != 1 {
            return Err("stale");
        }
        Ok(())
    }
}
