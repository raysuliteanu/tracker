//! Opening the SQLite store: WAL, the busy timeout, migrations, and
//! `data_version` so front ends can notice another connection's writes.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rusqlite::{Connection, ErrorCode, TransactionBehavior};

use crate::{
    Error, StorePaths,
    log::LOG_SCHEMA,
    view::{
        DEPENDENCY_SCHEMA, ENTITY_SCHEMA, FTS_SCHEMA, NAMES_SCHEMA, OCCURRENCE_SCHEMA,
        RECURRENCE_SCHEMA, VIEW_SCHEMA,
    },
};

// Version 20 refolds for task.set version 3 and the clears restored from
// older task.set ops (ADR 0013).
// Version 19 records sync results.
// Version 18 adds quarantined and accepted future ops.
// Version 17 records the account's Inbox.
// Version 16 adds rejected sync records.
// Version 15 adds outbox envelopes and conflicts.
// Version 14 adds the keyring records.
// Version 13 adds the sync enrollment and stream cursors.
// Version 12 adds the index of entities that each op affects.
//
// Opening an older store refolds its whole log. Nothing else does, so increase
// this whenever the fold changes its result for ops that a store may already
// hold, including when it starts to support a kind or version that it skipped.
const SCHEMA_VERSION: u32 = 20;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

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
        let mut connection = Connection::open(&path)?;
        restrict_to_owner(&path)?;
        connection.busy_timeout(BUSY_TIMEOUT)?;
        enable_wal(&connection)?;
        migrate(&mut connection)?;
        Ok(Self { connection, path })
    }

    /// Opens an existing store read-only, without migrating or creating it.
    /// `None` if there is no store, or its schema is not this version's, as
    /// with a store that an installed release of another version uses.
    pub fn peek(path: impl AsRef<Path>) -> Result<Option<Self>, Error> {
        let path = path.as_ref().to_path_buf();
        if !path.exists() {
            return Ok(None);
        }
        let connection = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(BUSY_TIMEOUT)?;
        let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version != SCHEMA_VERSION {
            return Ok(None);
        }
        Ok(Some(Self { connection, path }))
    }

    pub fn open_default() -> Result<Self, Error> {
        Self::open(StorePaths::discover()?.database())
    }

    /// Changes when another connection commits to the store; this
    /// connection's own commits leave it alone.
    pub fn data_version(&self) -> Result<i64, Error> {
        Ok(self
            .connection()
            .query_row("PRAGMA data_version", [], |row| row.get(0))?)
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

/// The store holds every task in plain text, and sync state, so only its
/// owner may read it. SQLite gives its WAL files the same mode.
fn restrict_to_owner(path: &Path) -> Result<(), Error> {
    use std::os::unix::fs::PermissionsExt as _;
    let metadata = std::fs::metadata(path)?;
    if metadata.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// SQLite does not wait for its busy timeout when several connections switch a
/// new database to WAL at once, so retry here.
fn enable_wal(connection: &Connection) -> Result<(), Error> {
    let deadline = Instant::now() + BUSY_TIMEOUT;
    loop {
        match connection.pragma_update(None, "journal_mode", "WAL") {
            Err(error)
                if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => return Ok(result?),
        }
    }
}

fn schema_version(connection: &Connection) -> Result<u32, Error> {
    let version = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(Error::UnsupportedSchemaVersion {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    Ok(version)
}

fn migrate(connection: &mut Connection) -> Result<(), Error> {
    if schema_version(connection)? == SCHEMA_VERSION {
        return Ok(());
    }
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = schema_version(&transaction)?;
    if version < 2 {
        transaction.execute_batch(LOG_SCHEMA)?;
    }
    if version < 3 {
        transaction.execute_batch(VIEW_SCHEMA)?;
    }
    if version < 4 {
        transaction.execute_batch(FTS_SCHEMA)?;
    }
    if version < 5 {
        transaction.execute_batch(DEPENDENCY_SCHEMA)?;
    }
    if version < 6 {
        transaction.execute_batch(RECURRENCE_SCHEMA)?;
    }
    if version < 7 {
        transaction.execute_batch(OCCURRENCE_SCHEMA)?;
    }
    if version < 11 {
        transaction.execute_batch(NAMES_SCHEMA)?;
    }
    if version < 12 {
        transaction.execute_batch(ENTITY_SCHEMA)?;
    }
    if version < 13 {
        transaction.execute_batch(crate::sync::SYNC_SCHEMA)?;
    }
    if version < 14 {
        transaction.execute_batch(crate::sync::KEYRING_SCHEMA)?;
    }
    if version < 15 {
        transaction.execute_batch(crate::sync::OUTBOX_SCHEMA)?;
    }
    if version < 16 {
        transaction.execute_batch(crate::sync::REJECTED_SCHEMA)?;
    }
    if version < 17 {
        transaction.execute_batch(crate::sync::INBOX_SCHEMA)?;
    }
    if version < 18 {
        transaction.execute_batch(crate::sync::QUARANTINE_SCHEMA)?;
    }
    if version < 19 {
        transaction.execute_batch(crate::sync::STATUS_SCHEMA)?;
    }
    if version < SCHEMA_VERSION {
        // The fold writes the current view layout, so all DDL must run first.
        if version >= 2 {
            crate::view::reindex_and_refold_all(&transaction)?;
        }
        transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    transaction.commit()?;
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
        assert_eq!(version, 20);
    }

    #[test]
    fn paths_use_the_tracker_home_directory() {
        let paths = StorePaths::new("/tmp/tracker-test");
        assert_eq!(paths.home(), std::path::Path::new("/tmp/tracker-test"));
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
