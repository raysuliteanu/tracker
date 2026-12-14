use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::Connection;

use crate::{
    Error, StorePaths,
    log::LOG_SCHEMA,
    view::{DEPENDENCY_SCHEMA, FTS_SCHEMA, OCCURRENCE_SCHEMA, RECURRENCE_SCHEMA, VIEW_SCHEMA},
};

const SCHEMA_VERSION: u32 = 7;

#[derive(Debug)]
pub struct Store {
    connection: Connection,
    path: PathBuf,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(&path)?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.busy_timeout(Duration::from_secs(5))?;
        migrate(&connection)?;
        Ok(Self { connection, path })
    }

    pub fn open_default() -> Result<Self, Error> {
        Self::open(StorePaths::discover()?.database())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.connection
    }
}

fn migrate(connection: &Connection) -> Result<(), Error> {
    let version =
        connection.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
    if version > SCHEMA_VERSION {
        return Err(Error::UnsupportedSchemaVersion {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version < 1 {
        connection.pragma_update(None, "user_version", 1)?;
    }
    if version < 2 {
        connection.execute_batch(LOG_SCHEMA)?;
        connection.pragma_update(None, "user_version", 2)?;
    }
    if version < 3 {
        connection.execute_batch(VIEW_SCHEMA)?;
        connection.pragma_update(None, "user_version", 3)?;
    }
    if version < 4 {
        connection.execute_batch(FTS_SCHEMA)?;
        if version >= 3 {
            crate::view::apply_op_to(connection)?;
        }
        connection.pragma_update(None, "user_version", 4)?;
    }
    if version < 5 {
        connection.execute_batch(DEPENDENCY_SCHEMA)?;
        if version >= 4 {
            crate::view::apply_op_to(connection)?;
        }
        connection.pragma_update(None, "user_version", 5)?;
    }
    if version < 6 {
        connection.execute_batch(RECURRENCE_SCHEMA)?;
        connection.pragma_update(None, "user_version", 6)?;
    }
    if version < 7 {
        connection.execute_batch(OCCURRENCE_SCHEMA)?;
        connection.pragma_update(None, "user_version", 7)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{Store, StorePaths};

    #[test]
    fn open_creates_database_with_wal_timeout_and_schema_version() {
        let temp = tempfile::tempdir().expect("temp directory");
        let path = temp.path().join("nested").join("tracker.sqlite3");

        let store = Store::open(&path).expect("database should open");
        let journal_mode: String = store
            .connection()
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .expect("journal mode should be readable");
        let timeout: i64 = store
            .connection()
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))
            .expect("busy timeout should be readable");
        let version: u32 = store
            .connection()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("schema version should be readable");

        assert!(path.exists());
        assert_eq!(journal_mode, "wal");
        assert_eq!(timeout, 5_000);
        assert_eq!(version, 7);
    }

    #[test]
    fn paths_use_the_tracker_home_directory() {
        let paths = StorePaths::new("/tmp/tracker-test");
        assert_eq!(
            paths.database(),
            std::path::Path::new("/tmp/tracker-test/tracker.sqlite3")
        );
        assert_eq!(
            paths.config(),
            std::path::Path::new("/tmp/tracker-test/config.toml")
        );
    }
}
