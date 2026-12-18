use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, TransactionBehavior, params};
use tracker_proto::{
    AccountKey, Certificate, Ciphertext, Device, DeviceId, DeviceKey, Entry, Envelope,
    EnvelopeSignature, Sequence, StreamId, StreamKind, SyncAccountId, WireOpId,
};

use crate::storage::{
    NewAccount, Registered, Storage, StorageError, StoredAccount, StreamPage, backend,
    check_unique_op_ids, fixed, from_db, plan_append, to_db,
};

/// Applied in order, by `PRAGMA user_version`, and never edited once released.
const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE accounts (
    account_id BLOB PRIMARY KEY,
    account_key BLOB NOT NULL,
    keyring_stream BLOB NOT NULL UNIQUE,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE TABLE devices (
    account_id BLOB NOT NULL REFERENCES accounts,
    device_id BLOB NOT NULL,
    device_key BLOB NOT NULL,
    certificate BLOB NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (account_id, device_id)
);
CREATE TABLE streams (
    account_id BLOB NOT NULL REFERENCES accounts,
    stream_id BLOB NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('keyring', 'project')),
    head INTEGER NOT NULL DEFAULT 0 CHECK (head >= 0),
    head_op BLOB,
    PRIMARY KEY (account_id, stream_id),
    CHECK ((head = 0) = (head_op IS NULL))
);
CREATE TABLE entries (
    account_id BLOB NOT NULL,
    stream_id BLOB NOT NULL,
    seq INTEGER NOT NULL CHECK (seq > 0),
    op_id BLOB NOT NULL,
    v INTEGER NOT NULL,
    key_epoch INTEGER NOT NULL,
    device BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    sig BLOB NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (account_id, stream_id, seq),
    UNIQUE (account_id, stream_id, op_id),
    FOREIGN KEY (account_id, stream_id) REFERENCES streams
);
"#];

/// SQLite storage for self-hosting with no database server. Several processes
/// may share one file: appends take SQLite's write lock before reading the
/// head.
#[derive(Clone)]
pub struct SqliteStorage {
    connection: Arc<Mutex<Connection>>,
}

impl SqliteStorage {
    /// Opens or creates the database and brings the schema up to date.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref().to_owned();
        tokio::task::spawn_blocking(move || {
            let mut connection = Connection::open(path).map_err(backend)?;
            connection
                .busy_timeout(Duration::from_secs(5))
                .map_err(backend)?;
            connection
                .pragma_update(None, "journal_mode", "WAL")
                .map_err(backend)?;
            connection
                .pragma_update(None, "foreign_keys", true)
                .map_err(backend)?;
            migrate(&mut connection)?;
            Ok(Self {
                connection: Arc::new(Mutex::new(connection)),
            })
        })
        .await
        .map_err(backend)?
    }

    /// Runs blocking database work off the async runtime.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, StorageError> + Send + 'static,
    ) -> Result<T, StorageError> {
        let connection = Arc::clone(&self.connection);
        tokio::task::spawn_blocking(move || {
            let mut connection = connection
                .lock()
                .map_err(|_| backend("an earlier database call panicked"))?;
            work(&mut connection)
        })
        .await
        .map_err(backend)?
    }
}

fn migrate(connection: &mut Connection) -> Result<(), StorageError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(backend)?;
    let applied: u32 = transaction
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(backend)?;
    let applied = usize::try_from(applied).map_err(backend)?;
    if applied > MIGRATIONS.len() {
        return Err(StorageError::Backend(format!(
            "the database schema is version {applied}, newer than this server"
        )));
    }
    for migration in &MIGRATIONS[applied..] {
        transaction.execute_batch(migration).map_err(backend)?;
    }
    transaction
        .pragma_update(
            None,
            "user_version",
            u32::try_from(MIGRATIONS.len()).map_err(backend)?,
        )
        .map_err(backend)?;
    transaction.commit().map_err(backend)
}

impl Storage for SqliteStorage {
    async fn create_account(&self, account: &NewAccount) -> Result<Registered, StorageError> {
        let account = account.clone();
        self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            let created = transaction
                .execute(
                    "INSERT INTO accounts (account_id, account_key, keyring_stream)
                     VALUES (?1, ?2, ?3) ON CONFLICT (account_id) DO NOTHING",
                    params![
                        account.account_id.as_bytes(),
                        account.account_key.as_bytes(),
                        account.keyring_stream.as_bytes(),
                    ],
                )
                .map_err(conflict_or_backend)?;
            if created == 0 {
                let same = account_from(&transaction, &account.account_id)?
                    == Some(StoredAccount {
                        account_key: account.account_key,
                        keyring_stream: account.keyring_stream,
                    })
                    && device_from(
                        &transaction,
                        &account.account_id,
                        &account.first_device.device_id,
                    )?
                    .as_ref()
                        == Some(&account.first_device);
                return if same {
                    Ok(Registered::Existing)
                } else {
                    Err(StorageError::IdentityConflict)
                };
            }
            insert_device(&transaction, &account.account_id, &account.first_device)?;
            transaction
                .execute(
                    "INSERT INTO streams (account_id, stream_id, kind) VALUES (?1, ?2, 'keyring')",
                    params![
                        account.account_id.as_bytes(),
                        account.keyring_stream.as_bytes()
                    ],
                )
                .map_err(backend)?;
            transaction.commit().map_err(backend)?;
            Ok(Registered::Created)
        })
        .await
    }

    async fn account(
        &self,
        account: &SyncAccountId,
    ) -> Result<Option<StoredAccount>, StorageError> {
        let account = *account;
        self.run(move |connection| account_from(connection, &account))
            .await
    }

    async fn register_device(
        &self,
        account: &SyncAccountId,
        device: &Device,
    ) -> Result<Registered, StorageError> {
        let (account, device) = (*account, device.clone());
        self.run(move |connection| {
            if insert_device(connection, &account, &device)? {
                return Ok(Registered::Created);
            }
            match device_from(connection, &account, &device.device_id)? {
                Some(existing) if existing == device => Ok(Registered::Existing),
                _ => Err(StorageError::IdentityConflict),
            }
        })
        .await
    }

    async fn device(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> Result<Option<Device>, StorageError> {
        let (account, device) = (*account, *device);
        self.run(move |connection| device_from(connection, &account, &device))
            .await
    }

    async fn append(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        envelopes: &[Envelope],
        if_head: Option<Sequence>,
    ) -> Result<Vec<Entry>, StorageError> {
        check_unique_op_ids(envelopes)?;
        let (account, stream, envelopes) = (*account, *stream, envelopes.to_vec());
        self.run(move |connection| {
            // Taking the write lock first orders appends across processes.
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO streams (account_id, stream_id, kind) VALUES (?1, ?2, 'project')
                     ON CONFLICT (account_id, stream_id) DO NOTHING",
                    params![account.as_bytes(), stream.as_bytes()],
                )
                .map_err(|error| {
                    if is_constraint(&error, rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY) {
                        StorageError::NotFound
                    } else {
                        backend(error)
                    }
                })?;
            let head: i64 = transaction
                .query_row(
                    "SELECT head FROM streams WHERE account_id = ?1 AND stream_id = ?2",
                    params![account.as_bytes(), stream.as_bytes()],
                    |row| row.get(0),
                )
                .map_err(backend)?;
            let mut existing = HashMap::new();
            {
                let mut find = transaction
                    .prepare(
                        "SELECT seq, op_id, v, key_epoch, device, ciphertext, sig FROM entries
                         WHERE account_id = ?1 AND stream_id = ?2 AND op_id = ?3",
                    )
                    .map_err(backend)?;
                for envelope in &envelopes {
                    let found = find
                        .query_row(
                            params![account.as_bytes(), stream.as_bytes(), envelope.op_id.as_bytes()],
                            |row| Ok(entry_from(row, stream)),
                        )
                        .optional()
                        .map_err(backend)?;
                    if let Some(entry) = found.transpose()? {
                        existing.insert(entry.envelope.op_id, entry);
                    }
                }
            }
            let plan = plan_append(from_db(head)?, &envelopes, &existing, if_head)?;
            {
                let mut insert = transaction
                    .prepare(
                        "INSERT INTO entries
                            (account_id, stream_id, seq, op_id, v, key_epoch, device, ciphertext, sig)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    )
                    .map_err(backend)?;
                for &index in &plan.new {
                    let entry = &plan.entries[index];
                    let envelope = &entry.envelope;
                    insert
                        .execute(params![
                            account.as_bytes(),
                            stream.as_bytes(),
                            to_db(entry.seq),
                            envelope.op_id.as_bytes(),
                            envelope.v,
                            envelope.key_epoch,
                            envelope.device.as_bytes(),
                            envelope.ciphertext.as_bytes(),
                            envelope.sig.as_bytes(),
                        ])
                        .map_err(backend)?;
                }
            }
            if let Some((head, head_op)) = plan.head {
                transaction
                    .execute(
                        "UPDATE streams SET head = ?3, head_op = ?4
                         WHERE account_id = ?1 AND stream_id = ?2",
                        params![account.as_bytes(), stream.as_bytes(), to_db(head), head_op.as_bytes()],
                    )
                    .map_err(backend)?;
            }
            transaction.commit().map_err(backend)?;
            Ok(plan.entries)
        })
        .await
    }

    async fn read(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        after: Sequence,
        limit: u32,
    ) -> Result<Option<StreamPage>, StorageError> {
        let (account, stream) = (*account, *stream);
        self.run(move |connection| {
            // One read transaction, so the head and the entries agree.
            let transaction = connection.transaction().map_err(backend)?;
            let Some((kind, head, head_op)) = transaction
                .query_row(
                    "SELECT kind, head, head_op FROM streams WHERE account_id = ?1 AND stream_id = ?2",
                    params![account.as_bytes(), stream.as_bytes()],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, Option<Vec<u8>>>(2)?,
                        ))
                    },
                )
                .optional()
                .map_err(backend)?
            else {
                return Ok(None);
            };
            let kind = match kind.as_str() {
                "keyring" => StreamKind::Keyring,
                "project" => StreamKind::Project,
                other => {
                    return Err(StorageError::Backend(format!("unknown stream kind {other}")));
                }
            };
            let mut statement = transaction
                .prepare(
                    "SELECT seq, op_id, v, key_epoch, device, ciphertext, sig FROM entries
                     WHERE account_id = ?1 AND stream_id = ?2 AND seq > ?3
                     ORDER BY seq LIMIT ?4",
                )
                .map_err(backend)?;
            let entries = statement
                .query_map(
                    params![account.as_bytes(), stream.as_bytes(), to_db(after), limit],
                    |row| Ok(entry_from(row, stream)),
                )
                .map_err(backend)?
                .map(|row| row.map_err(backend)?)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some(StreamPage {
                kind,
                head: from_db(head)?,
                head_op: head_op
                    .map(|bytes| fixed(bytes).map(WireOpId::from_bytes))
                    .transpose()?,
                entries,
            }))
        })
        .await
    }
}

fn account_from(
    connection: &Connection,
    account: &SyncAccountId,
) -> Result<Option<StoredAccount>, StorageError> {
    connection
        .query_row(
            "SELECT account_key, keyring_stream FROM accounts WHERE account_id = ?1",
            [account.as_bytes()],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .optional()
        .map_err(backend)?
        .map(|(key, keyring)| {
            Ok(StoredAccount {
                account_key: AccountKey::from_bytes(fixed(key)?),
                keyring_stream: StreamId::from_bytes(fixed(keyring)?),
            })
        })
        .transpose()
}

/// Returns whether the device was added. An unknown account is `NotFound`.
fn insert_device(
    connection: &Connection,
    account: &SyncAccountId,
    device: &Device,
) -> Result<bool, StorageError> {
    let added = connection
        .execute(
            "INSERT INTO devices (account_id, device_id, device_key, certificate)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT (account_id, device_id) DO NOTHING",
            params![
                account.as_bytes(),
                device.device_id.as_bytes(),
                device.device_key.as_bytes(),
                device.certificate.as_bytes(),
            ],
        )
        .map_err(|error| {
            if is_constraint(&error, rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY) {
                StorageError::NotFound
            } else {
                backend(error)
            }
        })?;
    Ok(added == 1)
}

fn device_from(
    connection: &Connection,
    account: &SyncAccountId,
    device: &DeviceId,
) -> Result<Option<Device>, StorageError> {
    connection
        .query_row(
            "SELECT device_key, certificate FROM devices WHERE account_id = ?1 AND device_id = ?2",
            params![account.as_bytes(), device.as_bytes()],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .optional()
        .map_err(backend)?
        .map(|(key, certificate)| {
            Ok(Device {
                device_id: *device,
                device_key: DeviceKey::from_bytes(fixed(key)?),
                certificate: Certificate::from_bytes(fixed(certificate)?),
            })
        })
        .transpose()
}

fn entry_from(row: &Row<'_>, stream: StreamId) -> Result<Entry, StorageError> {
    let get = |index| row.get::<_, Vec<u8>>(index).map_err(backend);
    let number = |index| row.get::<_, u32>(index).map_err(backend);
    Ok(Entry {
        seq: from_db(row.get(0).map_err(backend)?)?,
        envelope: Envelope {
            v: number(2)?,
            stream,
            op_id: WireOpId::from_bytes(fixed(get(1)?)?),
            key_epoch: number(3)?,
            device: DeviceId::from_bytes(fixed(get(4)?)?),
            ciphertext: Ciphertext::try_from(get(5)?).map_err(backend)?,
            sig: EnvelopeSignature::from_bytes(fixed(get(6)?)?),
        },
    })
}

fn is_constraint(error: &rusqlite::Error, extended: i32) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.code == ErrorCode::ConstraintViolation && failure.extended_code.get() == extended
    )
}

/// Two accounts cannot share a keyring stream; the IDs are derived, so a
/// clash means conflicting registrations.
fn conflict_or_backend(error: rusqlite::Error) -> StorageError {
    if is_constraint(&error, rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE) {
        StorageError::IdentityConflict
    } else {
        backend(error)
    }
}
