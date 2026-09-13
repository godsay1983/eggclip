use rusqlite::{Connection, OptionalExtension};

const KEY: &str = "s3_relay_settings_v1";

pub trait RelayMetadata {
    fn read(&self) -> Result<Option<String>, &'static str>;
    fn write(&self, value: &str) -> Result<(), &'static str>;
    fn compare_and_set(&self, _previous: Option<&str>, _value: &str) -> Result<(), &'static str> {
        Err("storage")
    }
}

impl RelayMetadata for Connection {
    fn compare_and_set(&self, previous: Option<&str>, value: &str) -> Result<(), &'static str> {
        let now = crate::settings::now_ms().map_err(|_| "storage")?;
        let changed = match previous {
            None => self.execute(
                "INSERT OR IGNORE INTO app_metadata(key,value,updated_at) VALUES (?1,?2,?3)",
                rusqlite::params![KEY, value, now],
            ),
            Some(old) => self.execute(
                "UPDATE app_metadata SET value=?2,updated_at=?3 WHERE key=?1 AND value=?4",
                rusqlite::params![KEY, value, now, old],
            ),
        }
        .map_err(|_| "storage")?;
        if changed == 1 {
            Ok(())
        } else {
            Err("stale")
        }
    }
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
