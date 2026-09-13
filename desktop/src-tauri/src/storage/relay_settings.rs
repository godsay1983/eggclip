use rusqlite::{Connection, OptionalExtension};

const KEY: &str = "s3_relay_settings_v1";

pub trait RelayMetadata {
    fn read(&self) -> Result<Option<String>, &'static str>;
    fn write(&self, value: &str) -> Result<(), &'static str>;
}

impl RelayMetadata for Connection {
    fn read(&self) -> Result<Option<String>, &'static str> {
        self.query_row(
            "SELECT value FROM app_metadata WHERE key = ?1",
            [KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "storage")
    }
    fn write(&self, value: &str) -> Result<(), &'static str> {
        self.execute("INSERT INTO app_metadata(key,value,updated_at) VALUES (?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
            rusqlite::params![KEY, value, crate::settings::now_ms().map_err(|_| "storage")?])
            .map_err(|_| "storage")?;
        Ok(())
    }
}
