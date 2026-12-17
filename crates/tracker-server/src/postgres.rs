use std::collections::HashMap;

use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use tokio_postgres::{NoTls, Row, error::SqlState};
use tracker_proto::{
    AccountKey, Certificate, Ciphertext, Device, DeviceId, DeviceKey, Entry, Envelope,
    EnvelopeSignature, Sequence, StreamId, StreamKind, SyncAccountId, WireOpId,
};

use crate::storage::{
    NewAccount, Registered, Storage, StorageError, StoredAccount, StreamPage, check_unique_op_ids,
};

/// Held while migrating, so instances that start together migrate once.
const MIGRATION_LOCK: i64 = 0x7472_6163_6b65_7231;

/// Applied in order and never edited once released.
const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE accounts (
    account_id BYTEA PRIMARY KEY,
    account_key BYTEA NOT NULL,
    keyring_stream BYTEA NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE devices (
    account_id BYTEA NOT NULL REFERENCES accounts,
    device_id BYTEA NOT NULL,
    device_key BYTEA NOT NULL,
    certificate BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, device_id)
);
CREATE TABLE streams (
    account_id BYTEA NOT NULL REFERENCES accounts,
    stream_id BYTEA NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('keyring', 'project')),
    head BIGINT NOT NULL DEFAULT 0 CHECK (head >= 0),
    head_op BYTEA,
    PRIMARY KEY (account_id, stream_id),
    CHECK ((head = 0) = (head_op IS NULL))
);
CREATE TABLE entries (
    account_id BYTEA NOT NULL,
    stream_id BYTEA NOT NULL,
    seq BIGINT NOT NULL CHECK (seq > 0),
    op_id BYTEA NOT NULL,
    v BIGINT NOT NULL,
    key_epoch BIGINT NOT NULL,
    device BYTEA NOT NULL,
    ciphertext BYTEA NOT NULL,
    sig BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, stream_id, seq),
    UNIQUE (account_id, stream_id, op_id),
    FOREIGN KEY (account_id, stream_id) REFERENCES streams
);
"#];

/// Postgres storage for the hosted service, or for self-hosting.
#[derive(Clone)]
pub struct PostgresStorage {
    pool: Pool,
}

impl PostgresStorage {
    /// Connects and brings the schema up to date.
    pub async fn connect(config: tokio_postgres::Config) -> Result<Self, StorageError> {
        let manager = Manager::from_config(
            config,
            NoTls,
            ManagerConfig {
                recycling_method: RecyclingMethod::Fast,
            },
        );
        let pool = Pool::builder(manager)
            .max_size(16)
            .build()
            .map_err(backend)?;
        let storage = Self { pool };
        storage.migrate().await?;
        Ok(storage)
    }

    async fn migrate(&self) -> Result<(), StorageError> {
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        transaction
            .execute("SELECT pg_advisory_xact_lock($1)", &[&MIGRATION_LOCK])
            .await
            .map_err(backend)?;
        transaction
            .batch_execute(
                "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY)",
            )
            .await
            .map_err(backend)?;
        let applied: i32 = transaction
            .query_one(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                &[],
            )
            .await
            .map_err(backend)?
            .get(0);
        let applied = usize::try_from(applied).map_err(backend)?;
        if applied > MIGRATIONS.len() {
            return Err(StorageError::Backend(format!(
                "the database schema is version {applied}, newer than this server"
            )));
        }
        for (index, migration) in MIGRATIONS.iter().enumerate().skip(applied) {
            let version = i32::try_from(index + 1).map_err(backend)?;
            transaction
                .batch_execute(migration)
                .await
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO schema_migrations (version) VALUES ($1)",
                    &[&version],
                )
                .await
                .map_err(backend)?;
        }
        transaction.commit().await.map_err(backend)
    }
}

impl Storage for PostgresStorage {
    async fn create_account(&self, account: &NewAccount) -> Result<Registered, StorageError> {
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        let created = transaction
            .execute(
                "INSERT INTO accounts (account_id, account_key, keyring_stream)
                 VALUES ($1, $2, $3) ON CONFLICT (account_id) DO NOTHING",
                &[
                    &account.account_id.as_bytes().as_slice(),
                    &account.account_key.as_bytes().as_slice(),
                    &account.keyring_stream.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(conflict_or_backend)?;
        if created == 0 {
            let existing = account_from(&transaction, &account.account_id).await?;
            let first_device = device_from(
                &transaction,
                &account.account_id,
                &account.first_device.device_id,
            )
            .await?;
            let same = existing
                == Some(StoredAccount {
                    account_key: account.account_key,
                    keyring_stream: account.keyring_stream,
                })
                && first_device.as_ref() == Some(&account.first_device);
            return if same {
                Ok(Registered::Existing)
            } else {
                Err(StorageError::IdentityConflict)
            };
        }
        insert_device(&transaction, &account.account_id, &account.first_device).await?;
        transaction
            .execute(
                "INSERT INTO streams (account_id, stream_id, kind) VALUES ($1, $2, 'keyring')",
                &[
                    &account.account_id.as_bytes().as_slice(),
                    &account.keyring_stream.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(backend)?;
        transaction.commit().await.map_err(backend)?;
        Ok(Registered::Created)
    }

    async fn account(
        &self,
        account: &SyncAccountId,
    ) -> Result<Option<StoredAccount>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        account_from(&client, account).await
    }

    async fn register_device(
        &self,
        account: &SyncAccountId,
        device: &Device,
    ) -> Result<Registered, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        if insert_device(&client, account, device).await? {
            return Ok(Registered::Created);
        }
        match device_from(&client, account, &device.device_id).await? {
            Some(existing) if existing == *device => Ok(Registered::Existing),
            _ => Err(StorageError::IdentityConflict),
        }
    }

    async fn device(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> Result<Option<Device>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        device_from(&client, account, device).await
    }

    async fn append(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        envelopes: &[Envelope],
        if_head: Option<Sequence>,
    ) -> Result<Vec<Entry>, StorageError> {
        check_unique_op_ids(envelopes)?;
        let account_bytes = account.as_bytes().as_slice();
        let stream_bytes = stream.as_bytes().as_slice();
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO streams (account_id, stream_id, kind) VALUES ($1, $2, 'project')
                 ON CONFLICT (account_id, stream_id) DO NOTHING",
                &[&account_bytes, &stream_bytes],
            )
            .await
            .map_err(|error| {
                if error.code() == Some(&SqlState::FOREIGN_KEY_VIOLATION) {
                    StorageError::NotFound
                } else {
                    backend(error)
                }
            })?;
        // The row lock orders appends to one stream across every instance.
        let head: i64 = transaction
            .query_one(
                "SELECT head FROM streams WHERE account_id = $1 AND stream_id = $2 FOR UPDATE",
                &[&account_bytes, &stream_bytes],
            )
            .await
            .map_err(backend)?
            .get(0);
        let op_ids: Vec<&[u8]> = envelopes
            .iter()
            .map(|envelope| envelope.op_id.as_bytes().as_slice())
            .collect();
        let mut existing: HashMap<WireOpId, Entry> = HashMap::new();
        for row in transaction
            .query(
                "SELECT seq, op_id, v, key_epoch, device, ciphertext, sig FROM entries
                 WHERE account_id = $1 AND stream_id = $2 AND op_id = ANY($3)",
                &[&account_bytes, &stream_bytes, &op_ids],
            )
            .await
            .map_err(backend)?
        {
            let entry = entry_from(&row, *stream)?;
            existing.insert(entry.envelope.op_id, entry);
        }

        let new_count = envelopes
            .iter()
            .filter(|envelope| !existing.contains_key(&envelope.op_id))
            .count();
        if new_count > 0 && if_head.is_some_and(|expected| to_db(expected) != head) {
            return Err(StorageError::HeadChanged);
        }
        let last = i64::try_from(new_count)
            .ok()
            .and_then(|count| head.checked_add(count))
            .ok_or(StorageError::SequenceExhausted)?;
        let mut next = head;
        let mut entries = Vec::with_capacity(envelopes.len());
        for envelope in envelopes {
            if let Some(entry) = existing.get(&envelope.op_id) {
                entries.push(entry.clone());
                continue;
            }
            next += 1;
            transaction
                .execute(
                    "INSERT INTO entries
                        (account_id, stream_id, seq, op_id, v, key_epoch, device, ciphertext, sig)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                    &[
                        &account_bytes,
                        &stream_bytes,
                        &next,
                        &envelope.op_id.as_bytes().as_slice(),
                        &i64::from(envelope.v),
                        &i64::from(envelope.key_epoch),
                        &envelope.device.as_bytes().as_slice(),
                        &envelope.ciphertext.as_bytes(),
                        &envelope.sig.as_bytes().as_slice(),
                    ],
                )
                .await
                .map_err(backend)?;
            entries.push(Entry {
                seq: from_db(next)?,
                envelope: envelope.clone(),
            });
        }
        if new_count > 0 {
            let head_op = entries
                .iter()
                .find(|entry| to_db(entry.seq) == last)
                .map(|entry| entry.envelope.op_id.as_bytes().to_vec());
            transaction
                .execute(
                    "UPDATE streams SET head = $3, head_op = $4
                     WHERE account_id = $1 AND stream_id = $2",
                    &[&account_bytes, &stream_bytes, &last, &head_op],
                )
                .await
                .map_err(backend)?;
        }
        transaction.commit().await.map_err(backend)?;
        Ok(entries)
    }

    async fn read(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        after: Sequence,
        limit: u32,
    ) -> Result<Option<StreamPage>, StorageError> {
        let account_bytes = account.as_bytes().as_slice();
        let stream_bytes = stream.as_bytes().as_slice();
        let client = self.pool.get().await.map_err(backend)?;
        let Some(row) = client
            .query_opt(
                "SELECT kind, head, head_op FROM streams WHERE account_id = $1 AND stream_id = $2",
                &[&account_bytes, &stream_bytes],
            )
            .await
            .map_err(backend)?
        else {
            return Ok(None);
        };
        let kind = match row.get::<_, &str>(0) {
            "keyring" => StreamKind::Keyring,
            "project" => StreamKind::Project,
            other => {
                return Err(StorageError::Backend(format!(
                    "unknown stream kind {other}"
                )));
            }
        };
        let head: i64 = row.get(1);
        let head_op = row
            .get::<_, Option<Vec<u8>>>(2)
            .map(|bytes| fixed(bytes).map(WireOpId::from_bytes))
            .transpose()?;
        // Entries up to the head read above were committed with it, so the page
        // and the head agree even while another append commits.
        let entries = client
            .query(
                "SELECT seq, op_id, v, key_epoch, device, ciphertext, sig FROM entries
                 WHERE account_id = $1 AND stream_id = $2 AND seq > $3 AND seq <= $4
                 ORDER BY seq LIMIT $5",
                &[
                    &account_bytes,
                    &stream_bytes,
                    &to_db(after),
                    &head,
                    &i64::from(limit),
                ],
            )
            .await
            .map_err(backend)?
            .iter()
            .map(|row| entry_from(row, *stream))
            .collect::<Result<_, _>>()?;
        Ok(Some(StreamPage {
            kind,
            head: from_db(head)?,
            head_op,
            entries,
        }))
    }
}

async fn account_from(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
) -> Result<Option<StoredAccount>, StorageError> {
    client
        .query_opt(
            "SELECT account_key, keyring_stream FROM accounts WHERE account_id = $1",
            &[&account.as_bytes().as_slice()],
        )
        .await
        .map_err(backend)?
        .map(|row| {
            Ok(StoredAccount {
                account_key: AccountKey::from_bytes(fixed(row.get(0))?),
                keyring_stream: StreamId::from_bytes(fixed(row.get(1))?),
            })
        })
        .transpose()
}

/// Returns whether the device was added. An unknown account is `NotFound`.
async fn insert_device(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
    device: &Device,
) -> Result<bool, StorageError> {
    let added = client
        .execute(
            "INSERT INTO devices (account_id, device_id, device_key, certificate)
             VALUES ($1, $2, $3, $4) ON CONFLICT (account_id, device_id) DO NOTHING",
            &[
                &account.as_bytes().as_slice(),
                &device.device_id.as_bytes().as_slice(),
                &device.device_key.as_bytes().as_slice(),
                &device.certificate.as_bytes().as_slice(),
            ],
        )
        .await
        .map_err(|error| {
            if error.code() == Some(&SqlState::FOREIGN_KEY_VIOLATION) {
                StorageError::NotFound
            } else {
                backend(error)
            }
        })?;
    Ok(added == 1)
}

async fn device_from(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
    device: &DeviceId,
) -> Result<Option<Device>, StorageError> {
    client
        .query_opt(
            "SELECT device_key, certificate FROM devices WHERE account_id = $1 AND device_id = $2",
            &[
                &account.as_bytes().as_slice(),
                &device.as_bytes().as_slice(),
            ],
        )
        .await
        .map_err(backend)?
        .map(|row| {
            Ok(Device {
                device_id: *device,
                device_key: DeviceKey::from_bytes(fixed(row.get(0))?),
                certificate: Certificate::from_bytes(fixed(row.get(1))?),
            })
        })
        .transpose()
}

fn entry_from(row: &Row, stream: StreamId) -> Result<Entry, StorageError> {
    let number = |index| {
        u32::try_from(row.get::<_, i64>(index))
            .map_err(|_| StorageError::Backend("stored number out of range".to_owned()))
    };
    Ok(Entry {
        seq: from_db(row.get(0))?,
        envelope: Envelope {
            v: number(2)?,
            stream,
            op_id: WireOpId::from_bytes(fixed(row.get(1))?),
            key_epoch: number(3)?,
            device: DeviceId::from_bytes(fixed(row.get(4))?),
            ciphertext: Ciphertext::try_from(row.get::<_, Vec<u8>>(5)).map_err(backend)?,
            sig: EnvelopeSignature::from_bytes(fixed(row.get(6))?),
        },
    })
}

fn fixed<const N: usize>(bytes: Vec<u8>) -> Result<[u8; N], StorageError> {
    bytes
        .try_into()
        .map_err(|_| StorageError::Backend("stored value has the wrong length".to_owned()))
}

/// Every `Sequence` fits, because it is at most `i64::MAX`.
fn to_db(sequence: Sequence) -> i64 {
    i64::try_from(sequence.get()).unwrap_or(i64::MAX)
}

fn from_db(value: i64) -> Result<Sequence, StorageError> {
    u64::try_from(value)
        .ok()
        .and_then(Sequence::new)
        .ok_or_else(|| StorageError::Backend("stored sequence out of range".to_owned()))
}

fn backend(error: impl std::fmt::Display) -> StorageError {
    StorageError::Backend(error.to_string())
}

/// Two accounts cannot share a keyring stream; the IDs are derived, so a
/// clash means conflicting registrations.
fn conflict_or_backend(error: tokio_postgres::Error) -> StorageError {
    if error.code() == Some(&SqlState::UNIQUE_VIOLATION) {
        StorageError::IdentityConflict
    } else {
        backend(error)
    }
}
