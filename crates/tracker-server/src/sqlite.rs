//! Relay storage in SQLite, for a self-hosted relay on one machine.

use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, TransactionBehavior, params};
use tracker_proto::{
    AccountKey, Certificate, Challenge, ChallengeRequest, Ciphertext, CutManifest, Device,
    DeviceCutManifest, DeviceId, DeviceKey, DeviceListChain, DeviceListEntry, DeviceListRecord,
    DeviceManifest, DeviceState, Entry, Envelope, EnvelopeDigest, EnvelopeSignature, Invitation,
    InvitationId, KeyBundle, KeyUpdate, KeyUpdateId, ManifestHash, RosterChain, RosterChange,
    RosterCut, RosterDeviceCut, RosterEntry, Sequence, StreamId, SyncAccountId, WireOpId,
};

use crate::storage::{
    BundlePut, ChallengeUse, Charge, DeviceListPage, IssuedChallenge, KeyUpdateQuota, ListStanding,
    MailboxQuota, ManifestPut, NO_CERTIFICATE, NewAccount, NewSession, Quota, Registered,
    RemovalCheck, RosterPage, RosterQuota, Storage, StorageError, StoredAccount, StoredManifest,
    StreamPage, Usage, action_from, action_name, backend, certified_device, charge_append,
    charge_bytes, check_listed, check_stream_bytes, check_unique_op_ids, count_from_db,
    device_list_change, device_list_entry_bytes, digests_from_db, digests_to_db, fixed, from_db,
    invitation_bytes, key_update_bytes, kind_from, manifest_bytes, manifest_for_cut,
    manifest_matching, new_bytes, plan_append, plan_bundle_put, plan_manifest_put, recharge_bytes,
    resumed_device_list, resumed_roster, roster_change, roster_entry_bytes, roster_epoch,
    signed_by, standing_from, state_name, stored_bundle, stored_device_list_entry,
    stored_invitation, stored_key_update, stored_roster_entry, time_to_db, to_db,
};

/// Applied in order, by `PRAGMA user_version`, and never edited once released.
const MIGRATIONS: &[&str] = &[
    r#"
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
"#,
    r#"
CREATE TABLE challenges (
    challenge BLOB PRIMARY KEY,
    action TEXT NOT NULL CHECK (action IN ('create', 'join', 'session')),
    account_id BLOB NOT NULL,
    device_id BLOB NOT NULL,
    device_key BLOB NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX challenges_expiry ON challenges (expires_at);
CREATE TABLE invites (
    digest BLOB PRIMARY KEY
);
CREATE TABLE sessions (
    token_digest BLOB PRIMARY KEY,
    account_id BLOB NOT NULL,
    device_id BLOB NOT NULL,
    expires_at INTEGER NOT NULL,
    FOREIGN KEY (account_id, device_id) REFERENCES devices
);
CREATE INDEX sessions_expiry ON sessions (expires_at);
"#,
    r#"
ALTER TABLE accounts ADD COLUMN stored_bytes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE accounts ADD COLUMN window_start INTEGER NOT NULL DEFAULT 0;
ALTER TABLE accounts ADD COLUMN window_ops INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
CREATE TABLE key_bundles (
    account_id BLOB PRIMARY KEY REFERENCES accounts,
    person_id BLOB NOT NULL,
    bundle_keys BLOB NOT NULL,
    device_id BLOB NOT NULL,
    device_key BLOB NOT NULL,
    certificate BLOB NOT NULL,
    sig BLOB NOT NULL,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX devices_key ON devices (device_key);
"#,
    r#"
CREATE TABLE rosters (
    owner_id BLOB NOT NULL REFERENCES accounts,
    stream_id BLOB NOT NULL,
    head INTEGER NOT NULL CHECK (head > 0),
    head_hash BLOB NOT NULL,
    epoch INTEGER NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (owner_id, stream_id)
);
CREATE TABLE roster_entries (
    owner_id BLOB NOT NULL,
    stream_id BLOB NOT NULL,
    idx INTEGER NOT NULL CHECK (idx > 0),
    v INTEGER NOT NULL,
    prev BLOB NOT NULL,
    device BLOB NOT NULL,
    record BLOB NOT NULL,
    sig BLOB NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (owner_id, stream_id, idx),
    FOREIGN KEY (owner_id, stream_id) REFERENCES rosters
);
CREATE TABLE roster_members (
    owner_id BLOB NOT NULL,
    stream_id BLOB NOT NULL,
    account_id BLOB NOT NULL,
    account_key BLOB NOT NULL,
    person_id BLOB NOT NULL,
    epoch INTEGER NOT NULL,
    idx INTEGER NOT NULL,
    PRIMARY KEY (owner_id, stream_id, account_id),
    UNIQUE (owner_id, stream_id, person_id),
    UNIQUE (owner_id, stream_id, idx),
    FOREIGN KEY (owner_id, stream_id, idx) REFERENCES roster_entries
);
CREATE INDEX roster_members_account ON roster_members (account_id);
"#,
    r#"
CREATE TABLE invitations (
    sender_id BLOB NOT NULL REFERENCES accounts,
    stream_id BLOB NOT NULL,
    recipient_id BLOB NOT NULL REFERENCES accounts,
    invitation_id BLOB NOT NULL,
    v INTEGER NOT NULL,
    alg INTEGER NOT NULL,
    device BLOB NOT NULL,
    kem_ct BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    sig BLOB NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (sender_id, stream_id, recipient_id),
    UNIQUE (recipient_id, invitation_id)
);
"#,
    r#"
ALTER TABLE streams ADD COLUMN stored_bytes INTEGER NOT NULL DEFAULT 0;
UPDATE streams SET stored_bytes = (
    SELECT COALESCE(SUM(length(e.ciphertext)), 0) FROM entries e
    WHERE e.account_id = streams.account_id AND e.stream_id = streams.stream_id
);
"#,
    // A member's removal: the index of the entry that removed it since it was
    // last added, or NULL while it is a current member. `epoch` and `idx` stay
    // those of the entry that first added it.
    r#"
ALTER TABLE roster_members ADD COLUMN removed_idx INTEGER;
"#,
    // Cut manifests, their digests stored one after another; and key updates.
    r#"
CREATE TABLE cut_manifests (
    owner_id BLOB NOT NULL REFERENCES accounts,
    stream_id BLOB NOT NULL,
    epoch INTEGER NOT NULL CHECK (epoch > 0),
    manifest_hash BLOB NOT NULL,
    digests BLOB NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (owner_id, stream_id, epoch)
);
CREATE TABLE key_updates (
    sender_id BLOB NOT NULL REFERENCES accounts,
    stream_id BLOB NOT NULL,
    recipient_id BLOB NOT NULL REFERENCES accounts,
    epoch INTEGER NOT NULL,
    update_id BLOB NOT NULL,
    v INTEGER NOT NULL,
    alg INTEGER NOT NULL,
    kem_key BLOB NOT NULL,
    device BLOB NOT NULL,
    kem_ct BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    sig BLOB NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (sender_id, stream_id, recipient_id, epoch),
    UNIQUE (recipient_id, update_id)
);
"#,
    // Device lists, with the state of each device they added. A device that
    // a list enrolled has no certificate: its `certificate` is empty.
    r#"
CREATE TABLE device_lists (
    account_id BLOB PRIMARY KEY REFERENCES accounts,
    head INTEGER NOT NULL CHECK (head > 0),
    head_hash BLOB NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE TABLE device_list_entries (
    account_id BLOB NOT NULL REFERENCES device_lists,
    idx INTEGER NOT NULL CHECK (idx > 0),
    v INTEGER NOT NULL,
    prev BLOB NOT NULL,
    record BLOB NOT NULL,
    sig BLOB NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (account_id, idx)
);
CREATE TABLE device_list_devices (
    account_id BLOB NOT NULL REFERENCES device_lists,
    device_id BLOB NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('live', 'retired', 'removed')),
    PRIMARY KEY (account_id, device_id)
);
"#,
    // Device manifests and device cut manifests, their digests stored one
    // after another; and the envelopes of a device in an account's streams,
    // which a removal's check reads.
    r#"
CREATE TABLE device_manifests (
    account_id BLOB NOT NULL REFERENCES accounts,
    device_id BLOB NOT NULL,
    manifest_hash BLOB NOT NULL,
    digests BLOB NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (account_id, device_id)
);
CREATE TABLE device_cut_manifests (
    owner_id BLOB NOT NULL REFERENCES accounts,
    stream_id BLOB NOT NULL,
    account_id BLOB NOT NULL,
    device_id BLOB NOT NULL,
    manifest_hash BLOB NOT NULL,
    digests BLOB NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (owner_id, stream_id, account_id, device_id)
);
CREATE INDEX entries_device ON entries (account_id, device);
"#,
];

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
    async fn put_challenge(
        &self,
        challenge: &IssuedChallenge,
        now: u64,
    ) -> Result<(), StorageError> {
        let challenge = challenge.clone();
        self.run(move |connection| {
            connection
                .execute(
                    "DELETE FROM challenges WHERE expires_at <= ?1",
                    [time_to_db(now)],
                )
                .map_err(backend)?;
            let request = &challenge.request;
            connection
                .execute(
                    "INSERT INTO challenges
                        (challenge, action, account_id, device_id, device_key, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        challenge.challenge.as_bytes(),
                        action_name(request.action),
                        request.account_id.as_bytes(),
                        request.device_id.as_bytes(),
                        request.device_key.as_bytes(),
                        time_to_db(challenge.expires_at),
                    ],
                )
                .map_err(backend)?;
            Ok(())
        })
        .await
    }

    async fn challenge(
        &self,
        challenge: &Challenge,
        now: u64,
    ) -> Result<Option<ChallengeRequest>, StorageError> {
        let challenge = *challenge;
        self.run(move |connection| {
            connection
                .query_row(
                    "SELECT action, account_id, device_id, device_key FROM challenges
                     WHERE challenge = ?1 AND expires_at > ?2",
                    params![challenge.as_bytes(), time_to_db(now)],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Vec<u8>>(1)?,
                            row.get::<_, Vec<u8>>(2)?,
                            row.get::<_, Vec<u8>>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(backend)?
                .map(|(action, account, device, key)| {
                    Ok(ChallengeRequest {
                        action: action_from(&action)?,
                        account_id: SyncAccountId::from_bytes(fixed(account)?),
                        device_id: DeviceId::from_bytes(fixed(device)?),
                        device_key: DeviceKey::from_bytes(fixed(key)?),
                    })
                })
                .transpose()
        })
        .await
    }

    async fn add_invite(&self, digest: &[u8; 32]) -> Result<(), StorageError> {
        let digest = *digest;
        self.run(move |connection| {
            connection
                .execute(
                    "INSERT INTO invites (digest) VALUES (?1) ON CONFLICT DO NOTHING",
                    [digest.as_slice()],
                )
                .map_err(backend)?;
            Ok(())
        })
        .await
    }

    async fn create_account(
        &self,
        account: &NewAccount,
        invite: Option<&[u8; 32]>,
        authorization: &ChallengeUse,
    ) -> Result<Registered, StorageError> {
        let (account, invite, authorization) = (account.clone(), invite.copied(), *authorization);
        self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            consume(&transaction, &authorization)?;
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
                if !same {
                    return Err(StorageError::IdentityConflict);
                }
                transaction.commit().map_err(backend)?;
                return Ok(Registered::Existing);
            }
            if let Some(invite) = invite {
                let redeemed = transaction
                    .execute("DELETE FROM invites WHERE digest = ?1", [invite.as_slice()])
                    .map_err(backend)?;
                if redeemed == 0 {
                    return Err(StorageError::InvalidInvite);
                }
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
        authorization: &ChallengeUse,
    ) -> Result<Registered, StorageError> {
        let (account, device, authorization) = (*account, device.clone(), *authorization);
        self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            consume(&transaction, &authorization)?;
            let registered = if insert_device(&transaction, &account, &device)? {
                Registered::Created
            } else if certify_listed_device(&transaction, &account, &device)? {
                Registered::Existing
            } else {
                match device_from(&transaction, &account, &device.device_id)? {
                    Some(existing) if existing == device => Registered::Existing,
                    _ => return Err(StorageError::IdentityConflict),
                }
            };
            transaction.commit().map_err(backend)?;
            Ok(registered)
        })
        .await
    }

    async fn list_devices(
        &self,
        account: &SyncAccountId,
        after: Option<&DeviceId>,
        limit: u32,
    ) -> Result<Vec<Device>, StorageError> {
        let (account, after) = (*account, after.copied());
        self.run(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT device_id, device_key, certificate FROM devices
                     WHERE account_id = ?1 AND (?2 IS NULL OR device_id > ?2)
                        AND length(certificate) > 0
                     ORDER BY device_id LIMIT ?3",
                )
                .map_err(backend)?;
            statement
                .query_map(
                    params![
                        account.as_bytes(),
                        after.as_ref().map(|device| device.as_bytes().as_slice()),
                        limit,
                    ],
                    |row| {
                        Ok((
                            row.get::<_, Vec<u8>>(0)?,
                            row.get::<_, Vec<u8>>(1)?,
                            row.get::<_, Vec<u8>>(2)?,
                        ))
                    },
                )
                .map_err(backend)?
                .map(|row| {
                    let (id, key, certificate) = row.map_err(backend)?;
                    Ok(Device {
                        device_id: DeviceId::from_bytes(fixed(id)?),
                        device_key: DeviceKey::from_bytes(fixed(key)?),
                        certificate: Certificate::from_bytes(fixed(certificate)?),
                    })
                })
                .collect()
        })
        .await
    }

    async fn create_session(
        &self,
        session: &NewSession,
        authorization: &ChallengeUse,
    ) -> Result<(), StorageError> {
        let (session, authorization) = (*session, *authorization);
        self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            consume(&transaction, &authorization)?;
            transaction
                .execute(
                    "DELETE FROM sessions WHERE expires_at <= ?1",
                    [time_to_db(authorization.now)],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO sessions (token_digest, account_id, device_id, expires_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        session.token_digest.as_slice(),
                        session.account.as_bytes(),
                        session.device.as_bytes(),
                        time_to_db(session.expires_at),
                    ],
                )
                .map_err(|error| {
                    if is_constraint(&error, rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY) {
                        StorageError::NotFound
                    } else {
                        backend(error)
                    }
                })?;
            transaction.commit().map_err(backend)
        })
        .await
    }

    async fn session(
        &self,
        token_digest: &[u8; 32],
        now: u64,
    ) -> Result<Option<(SyncAccountId, DeviceId)>, StorageError> {
        let token_digest = *token_digest;
        self.run(move |connection| {
            connection
                .query_row(
                    "SELECT account_id, device_id FROM sessions
                     WHERE token_digest = ?1 AND expires_at > ?2",
                    params![token_digest.as_slice(), time_to_db(now)],
                    |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
                )
                .optional()
                .map_err(backend)?
                .map(|(account, device)| {
                    Ok((
                        SyncAccountId::from_bytes(fixed(account)?),
                        DeviceId::from_bytes(fixed(device)?),
                    ))
                })
                .transpose()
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

    async fn device_key(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> Result<Option<DeviceKey>, StorageError> {
        let (account, device) = (*account, *device);
        self.run(move |connection| device_key_from(connection, &account, &device))
            .await
    }

    async fn device_list(
        &self,
        account: &SyncAccountId,
    ) -> Result<Option<DeviceListChain>, StorageError> {
        let account = *account;
        self.run(move |connection| {
            // One read transaction, so the head and the entries agree.
            let transaction = connection.transaction().map_err(backend)?;
            device_list_from(&transaction, &account)
        })
        .await
    }

    async fn device_list_page(
        &self,
        account: &SyncAccountId,
        after: Sequence,
        limit: u32,
    ) -> Result<Option<DeviceListPage>, StorageError> {
        let account = *account;
        self.run(move |connection| {
            let transaction = connection.transaction().map_err(backend)?;
            let Some(head) = transaction
                .query_row(
                    "SELECT head FROM device_lists WHERE account_id = ?1",
                    [account.as_bytes()],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(backend)?
            else {
                return Ok(None);
            };
            let mut statement = transaction
                .prepare(
                    "SELECT v, idx, prev, record, sig FROM device_list_entries
                     WHERE account_id = ?1 AND idx > ?2 ORDER BY idx LIMIT ?3",
                )
                .map_err(backend)?;
            let entries = statement
                .query_map(params![account.as_bytes(), to_db(after), limit], |row| {
                    Ok(device_list_entry_from(row, account))
                })
                .map_err(backend)?
                .map(|row| row.map_err(backend)?)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some(DeviceListPage {
                head: from_db(head)?,
                entries,
            }))
        })
        .await
    }

    async fn device_list_entry(
        &self,
        account: &SyncAccountId,
        index: Sequence,
    ) -> Result<Option<DeviceListEntry>, StorageError> {
        let account = *account;
        self.run(move |connection| device_list_entry_at(connection, &account, index))
            .await
    }

    async fn device_standing(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> Result<ListStanding, StorageError> {
        let (account, device) = (*account, *device);
        self.run(move |connection| {
            let (has_list, state): (bool, Option<String>) = connection
                .query_row(
                    "SELECT
                        EXISTS (SELECT 1 FROM device_lists WHERE account_id = ?1),
                        (SELECT state FROM device_list_devices
                            WHERE account_id = ?1 AND device_id = ?2)",
                    params![account.as_bytes(), device.as_bytes()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(backend)?;
            standing_from(has_list, state.as_deref())
        })
        .await
    }

    async fn append_device_list(
        &self,
        entry: &DeviceListEntry,
        check: RemovalCheck,
        quota: Quota,
    ) -> Result<DeviceListEntry, StorageError> {
        let entry = entry.clone();
        let change = device_list_change(&entry)?;
        let head_hash = entry.chain_hash().map_err(backend)?;
        self.run(move |connection| {
            // The write lock orders appends to the list, and the checks of
            // device keys across accounts, across processes.
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            let account = entry.account;
            if let Some(stored) = device_list_entry_at(&transaction, &account, entry.index)? {
                return if stored == entry {
                    Ok(stored)
                } else {
                    Err(StorageError::HeadChanged)
                };
            }
            let head: i64 = transaction
                .query_row(
                    "SELECT head FROM device_lists WHERE account_id = ?1",
                    [account.as_bytes()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(backend)?
                .unwrap_or(0);
            if from_db(head)?.next() != Some(entry.index) {
                return Err(StorageError::HeadChanged);
            }
            let usage = usage_from(&transaction, &account)?;
            let stored_bytes = charge_bytes(usage.bytes, device_list_entry_bytes(&entry), quota)?;
            let device = match change.record {
                DeviceListRecord::Add {
                    device_id,
                    device_key,
                    ..
                } => {
                    enroll_listed_device(&transaction, &account, &device_id, &device_key)?;
                    device_id
                }
                DeviceListRecord::Remove {
                    device_id,
                    count,
                    manifest_hash,
                    ..
                } => {
                    check_device_manifest(
                        &transaction,
                        &account,
                        &device_id,
                        count,
                        &manifest_hash,
                        check,
                    )?;
                    device_id
                }
                DeviceListRecord::Retire { device_id, .. } => device_id,
                // Refused before storage on a relay without `rekey`; the
                // transaction is dropped, so nothing is stored.
                DeviceListRecord::Generation { .. } => {
                    return Err(backend("the relay does not store keyring generations"));
                }
            };
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = ?2 WHERE account_id = ?1",
                    params![account.as_bytes(), time_to_db(stored_bytes)],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO device_lists (account_id, head, head_hash) VALUES (?1, ?2, ?3)
                     ON CONFLICT (account_id) DO UPDATE SET
                        head = excluded.head,
                        head_hash = excluded.head_hash",
                    params![account.as_bytes(), to_db(entry.index), head_hash.as_bytes()],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO device_list_entries (account_id, idx, v, prev, record, sig)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        account.as_bytes(),
                        to_db(entry.index),
                        entry.v,
                        entry.prev.as_bytes(),
                        entry.record.as_bytes(),
                        entry.sig.as_bytes(),
                    ],
                )
                .map_err(backend)?;
            let state = match change.record {
                DeviceListRecord::Add { .. } => DeviceState::Live,
                DeviceListRecord::Retire { .. } => DeviceState::Retired,
                _ => DeviceState::Removed,
            };
            transaction
                .execute(
                    "INSERT INTO device_list_devices (account_id, device_id, state)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT (account_id, device_id) DO UPDATE SET state = excluded.state",
                    params![account.as_bytes(), device.as_bytes(), state_name(state)],
                )
                .map_err(backend)?;
            if state != DeviceState::Live {
                transaction
                    .execute(
                        "DELETE FROM sessions WHERE account_id = ?1 AND device_id = ?2",
                        params![account.as_bytes(), device.as_bytes()],
                    )
                    .map_err(backend)?;
            }
            transaction.commit().map_err(backend)?;
            Ok(entry)
        })
        .await
    }

    async fn append_charged(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        envelopes: &[Envelope],
        if_head: Option<Sequence>,
        charge: Charge,
        now: u64,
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
            let (head, stream_bytes): (i64, i64) = transaction
                .query_row(
                    "SELECT head, stored_bytes FROM streams WHERE account_id = ?1 AND stream_id = ?2",
                    params![account.as_bytes(), stream.as_bytes()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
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
            let added_bytes = new_bytes(&plan);
            if !plan.new.is_empty() {
                if let Some(checked) = charge.roster_head {
                    let roster_head: Option<i64> = transaction
                        .query_row(
                            "SELECT head FROM rosters WHERE owner_id = ?1 AND stream_id = ?2",
                            params![account.as_bytes(), stream.as_bytes()],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(backend)?;
                    if roster_head != Some(to_db(checked)) {
                        return Err(StorageError::HeadChanged);
                    }
                }
                if let Some(checked) = charge.device_list_head
                    && device_list_head(&transaction, &account)? != to_db(checked)
                {
                    return Err(StorageError::DeviceListChanged);
                }
                check_stream_bytes(count_from_db(stream_bytes), added_bytes, charge.max_stream_bytes)?;
                let owner = usage_from(&transaction, &account)?;
                let pusher = if charge.pusher == account {
                    None
                } else {
                    Some(usage_from(&transaction, &charge.pusher)?)
                };
                let (owner, pusher) = charge_append(
                    owner,
                    pusher,
                    added_bytes,
                    plan.new.len() as u64,
                    charge.quota,
                    now,
                )?;
                store_usage(&transaction, &account, owner)?;
                if let Some(pusher) = pusher {
                    store_usage(&transaction, &charge.pusher, pusher)?;
                }
            }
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
                        "UPDATE streams SET head = ?3, head_op = ?4, stored_bytes = stored_bytes + ?5
                         WHERE account_id = ?1 AND stream_id = ?2",
                        params![
                            account.as_bytes(),
                            stream.as_bytes(),
                            to_db(head),
                            head_op.as_bytes(),
                            time_to_db(added_bytes),
                        ],
                    )
                    .map_err(backend)?;
            }
            transaction.commit().map_err(backend)?;
            Ok(plan.entries)
        })
        .await
    }

    async fn list_streams(
        &self,
        account: &SyncAccountId,
        after: Option<&StreamId>,
        limit: u32,
    ) -> Result<Vec<tracker_proto::Stream>, StorageError> {
        let (account, after) = (*account, after.copied());
        self.run(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT stream_id, head, head_op, kind FROM streams
                     WHERE account_id = ?1 AND (?2 IS NULL OR stream_id > ?2)
                     ORDER BY stream_id LIMIT ?3",
                )
                .map_err(backend)?;
            statement
                .query_map(
                    params![
                        account.as_bytes(),
                        after.as_ref().map(|stream| stream.as_bytes().as_slice()),
                        limit,
                    ],
                    |row| {
                        Ok((
                            row.get::<_, Vec<u8>>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, Option<Vec<u8>>>(2)?,
                            row.get::<_, String>(3)?,
                        ))
                    },
                )
                .map_err(backend)?
                .map(|row| {
                    let (id, head, head_op, kind) = row.map_err(backend)?;
                    Ok(tracker_proto::Stream {
                        id: StreamId::from_bytes(fixed(id)?),
                        head: from_db(head)?,
                        head_op: head_op
                            .map(|bytes| fixed(bytes).map(WireOpId::from_bytes))
                            .transpose()?,
                        kind: kind_from(&kind)?,
                    })
                })
                .collect()
        })
        .await
    }

    async fn op_at(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        seq: Sequence,
    ) -> Result<Option<WireOpId>, StorageError> {
        let (account, stream) = (*account, *stream);
        self.run(move |connection| {
            connection
                .query_row(
                    "SELECT op_id FROM entries WHERE account_id = ?1 AND stream_id = ?2 AND seq = ?3",
                    params![account.as_bytes(), stream.as_bytes(), to_db(seq)],
                    |row| row.get::<_, Vec<u8>>(0),
                )
                .optional()
                .map_err(backend)?
                .map(|bytes| fixed(bytes).map(WireOpId::from_bytes))
                .transpose()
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
            let kind = kind_from(&kind)?;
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

    async fn put_key_bundle(
        &self,
        bundle: &KeyBundle,
        quota: Quota,
    ) -> Result<KeyBundle, StorageError> {
        let bundle = bundle.clone();
        self.run(move |connection| {
            // The write lock orders puts by devices of one account.
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            let account = bundle.account_id;
            let stored = key_bundle_from(&transaction, &account)?;
            let added_bytes = match plan_bundle_put(stored.as_ref(), &bundle)? {
                BundlePut::Keep => {
                    return stored.ok_or_else(|| backend("kept a key bundle that is not stored"));
                }
                BundlePut::Store { added_bytes } => added_bytes,
            };
            let stored_bytes: i64 = transaction
                .query_row(
                    "SELECT stored_bytes FROM accounts WHERE account_id = ?1",
                    [account.as_bytes()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(backend)?
                .ok_or(StorageError::NotFound)?;
            let stored_bytes = charge_bytes(count_from_db(stored_bytes), added_bytes, quota)?;
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = ?2 WHERE account_id = ?1",
                    params![account.as_bytes(), time_to_db(stored_bytes)],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO key_bundles
                        (account_id, person_id, bundle_keys, device_id, device_key, certificate, sig)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT (account_id) DO UPDATE SET
                        person_id = excluded.person_id,
                        bundle_keys = excluded.bundle_keys,
                        device_id = excluded.device_id,
                        device_key = excluded.device_key,
                        certificate = excluded.certificate,
                        sig = excluded.sig,
                        updated_at = unixepoch()",
                    params![
                        account.as_bytes(),
                        bundle.person_id.as_bytes(),
                        bundle.keys.encode(),
                        bundle.device.device_id.as_bytes(),
                        bundle.device.device_key.as_bytes(),
                        bundle.device.certificate.as_bytes(),
                        bundle.sig.as_bytes(),
                    ],
                )
                .map_err(backend)?;
            transaction.commit().map_err(backend)?;
            Ok(bundle)
        })
        .await
    }

    async fn key_bundle(&self, account: &SyncAccountId) -> Result<Option<KeyBundle>, StorageError> {
        let account = *account;
        self.run(move |connection| key_bundle_from(connection, &account))
            .await
    }

    async fn register_device_record(
        &self,
        account: &SyncAccountId,
        device: &Device,
        max_devices: u32,
    ) -> Result<Registered, StorageError> {
        let (account, device) = (*account, device.clone());
        self.run(move |connection| {
            // The write lock makes the checks and the insert one step, for the
            // device cap and for keys across accounts.
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            if account_from(&transaction, &account)?.is_none() {
                return Err(StorageError::NotFound);
            }
            if certify_listed_device(&transaction, &account, &device)? {
                transaction.commit().map_err(backend)?;
                return Ok(Registered::Existing);
            }
            if let Some(existing) = device_from(&transaction, &account, &device.device_id)? {
                return if existing == device {
                    Ok(Registered::Existing)
                } else {
                    Err(StorageError::IdentityConflict)
                };
            }
            let (elsewhere, count): (bool, i64) = transaction
                .query_row(
                    "SELECT
                        EXISTS (SELECT 1 FROM devices WHERE device_key = ?2 AND account_id <> ?1),
                        (SELECT COUNT(*) FROM devices WHERE account_id = ?1)",
                    params![account.as_bytes(), device.device_key.as_bytes()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(backend)?;
            if elsewhere {
                return Err(StorageError::IdentityConflict);
            }
            if count_from_db(count) >= u64::from(max_devices) {
                return Err(StorageError::QuotaExceeded);
            }
            // A device that a device list enrolled with another key.
            if !insert_device(&transaction, &account, &device)? {
                return Err(StorageError::IdentityConflict);
            }
            transaction.commit().map_err(backend)?;
            Ok(Registered::Created)
        })
        .await
    }

    async fn are_co_members(
        &self,
        account: &SyncAccountId,
        other: &SyncAccountId,
    ) -> Result<bool, StorageError> {
        let (account, other) = (*account, *other);
        self.run(move |connection| {
            connection
                .query_row(
                    "SELECT EXISTS (
                        SELECT 1 FROM roster_members a JOIN roster_members b
                            ON b.owner_id = a.owner_id AND b.stream_id = a.stream_id
                        WHERE a.account_id = ?1 AND a.removed_idx IS NULL
                            AND b.account_id = ?2
                     )",
                    params![account.as_bytes(), other.as_bytes()],
                    |row| row.get(0),
                )
                .map_err(backend)
        })
        .await
    }

    async fn owner_has_listed(
        &self,
        owner: &SyncAccountId,
        account: &SyncAccountId,
    ) -> Result<bool, StorageError> {
        let (owner, account) = (*owner, *account);
        self.run(move |connection| {
            connection
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM roster_members
                        WHERE account_id = ?1 AND owner_id = ?2)",
                    params![account.as_bytes(), owner.as_bytes()],
                    |row| row.get(0),
                )
                .map_err(backend)
        })
        .await
    }

    async fn roster(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
    ) -> Result<Option<RosterChain>, StorageError> {
        let (owner, stream) = (*owner, *stream);
        self.run(move |connection| {
            // One read transaction, so the head and the accounts agree.
            let transaction = connection.transaction().map_err(backend)?;
            roster_from(&transaction, &owner, &stream)
        })
        .await
    }

    async fn roster_page(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        after: Sequence,
        limit: u32,
    ) -> Result<Option<RosterPage>, StorageError> {
        let (owner, stream) = (*owner, *stream);
        self.run(move |connection| {
            let transaction = connection.transaction().map_err(backend)?;
            let Some(head) = transaction
                .query_row(
                    "SELECT head FROM rosters WHERE owner_id = ?1 AND stream_id = ?2",
                    params![owner.as_bytes(), stream.as_bytes()],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(backend)?
            else {
                return Ok(None);
            };
            let mut statement = transaction
                .prepare(
                    "SELECT v, idx, prev, device, record, sig FROM roster_entries
                     WHERE owner_id = ?1 AND stream_id = ?2 AND idx > ?3
                     ORDER BY idx LIMIT ?4",
                )
                .map_err(backend)?;
            let entries = statement
                .query_map(
                    params![owner.as_bytes(), stream.as_bytes(), to_db(after), limit],
                    |row| Ok(roster_entry_from(row, owner, stream)),
                )
                .map_err(backend)?
                .map(|row| row.map_err(backend)?)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some(RosterPage {
                head: from_db(head)?,
                entries,
            }))
        })
        .await
    }

    async fn roster_entry(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        index: Sequence,
    ) -> Result<Option<RosterEntry>, StorageError> {
        let (owner, stream) = (*owner, *stream);
        self.run(move |connection| roster_entry_at(connection, &owner, &stream, index))
            .await
    }

    async fn roster_lists(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        account: &SyncAccountId,
    ) -> Result<bool, StorageError> {
        let (owner, stream, account) = (*owner, *stream, *account);
        self.run(move |connection| {
            connection
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM roster_members
                        WHERE owner_id = ?1 AND stream_id = ?2 AND account_id = ?3)",
                    params![owner.as_bytes(), stream.as_bytes(), account.as_bytes()],
                    |row| row.get(0),
                )
                .map_err(backend)
        })
        .await
    }

    async fn is_current_member(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        account: &SyncAccountId,
    ) -> Result<bool, StorageError> {
        let (owner, stream, account) = (*owner, *stream, *account);
        self.run(move |connection| {
            connection
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM roster_members
                        WHERE owner_id = ?1 AND stream_id = ?2 AND account_id = ?3
                            AND removed_idx IS NULL)",
                    params![owner.as_bytes(), stream.as_bytes(), account.as_bytes()],
                    |row| row.get(0),
                )
                .map_err(backend)
        })
        .await
    }

    async fn append_roster(
        &self,
        entry: &RosterEntry,
        check: RemovalCheck,
        limits: RosterQuota,
    ) -> Result<RosterEntry, StorageError> {
        let entry = entry.clone();
        let change = roster_change(entry.owner, &entry)?;
        let head_hash = entry.chain_hash().map_err(backend)?;
        self.run(move |connection| {
            // The write lock orders appends, and the cap on rosters, across
            // processes.
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            let (owner, stream) = (entry.owner, entry.stream);
            if let Some(stored) = roster_entry_at(&transaction, &owner, &stream, entry.index)? {
                return if stored == entry {
                    Ok(stored)
                } else {
                    Err(StorageError::HeadChanged)
                };
            }
            let head: i64 = transaction
                .query_row(
                    "SELECT head FROM rosters WHERE owner_id = ?1 AND stream_id = ?2",
                    params![owner.as_bytes(), stream.as_bytes()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(backend)?
                .unwrap_or(0);
            if from_db(head)?.next() != Some(entry.index) {
                return Err(StorageError::HeadChanged);
            }
            let (stored_bytes, rosters): (i64, i64) = transaction
                .query_row(
                    "SELECT stored_bytes,
                        (SELECT COUNT(*) FROM rosters WHERE owner_id = ?1)
                     FROM accounts WHERE account_id = ?1",
                    [owner.as_bytes()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(backend)?
                .ok_or(StorageError::NotFound)?;
            if head == 0 && count_from_db(rosters) >= u64::from(limits.max_rosters) {
                return Err(StorageError::QuotaExceeded);
            }
            match &change {
                RosterChange::Cut(cut) => check_cut(&transaction, &owner, &stream, cut, check)?,
                RosterChange::DeviceCut(cut) => {
                    check_device_cut(&transaction, &owner, &stream, cut, check)?;
                }
                RosterChange::Added(_) | RosterChange::Removed(_) => {}
            }
            // The invitation and key updates that the owner left a removed
            // account for the project, deleted below.
            let withdrawn = match change {
                RosterChange::Removed(removal) => {
                    let removed = params![
                        owner.as_bytes(),
                        stream.as_bytes(),
                        removal.account_id.as_bytes()
                    ];
                    let invitation = invitation_where(
                        &transaction,
                        "sender_id = ?1 AND stream_id = ?2 AND recipient_id = ?3",
                        removed,
                    )?;
                    let updates = key_updates_where(
                        &transaction,
                        "sender_id = ?1 AND stream_id = ?2 AND recipient_id = ?3",
                        removed,
                    )?;
                    invitation.as_ref().map_or(0, invitation_bytes)
                        + updates.iter().map(key_update_bytes).sum::<u64>()
                }
                _ => 0,
            };
            let stored_bytes = recharge_bytes(
                count_from_db(stored_bytes),
                withdrawn,
                roster_entry_bytes(&entry),
                limits.quota,
            )?;
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = ?2 WHERE account_id = ?1",
                    params![owner.as_bytes(), time_to_db(stored_bytes)],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO rosters (owner_id, stream_id, head, head_hash, epoch)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (owner_id, stream_id) DO UPDATE SET
                        head = excluded.head,
                        head_hash = excluded.head_hash,
                        epoch = max(epoch, excluded.epoch)",
                    params![
                        owner.as_bytes(),
                        stream.as_bytes(),
                        to_db(entry.index),
                        head_hash.as_bytes(),
                        roster_epoch(&change),
                    ],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO roster_entries
                        (owner_id, stream_id, idx, v, prev, device, record, sig)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        owner.as_bytes(),
                        stream.as_bytes(),
                        to_db(entry.index),
                        entry.v,
                        entry.prev.as_bytes(),
                        entry.device.as_bytes(),
                        entry.record.as_bytes(),
                        entry.sig.as_bytes(),
                    ],
                )
                .map_err(backend)?;
            match change {
                RosterChange::Added(added) => {
                    // An account added again after a removal keeps its row.
                    transaction
                        .execute(
                            "INSERT INTO roster_members
                                (owner_id, stream_id, account_id, account_key, person_id, epoch,
                                 idx)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                             ON CONFLICT (owner_id, stream_id, account_id) DO UPDATE SET
                                removed_idx = NULL",
                            params![
                                owner.as_bytes(),
                                stream.as_bytes(),
                                added.account_id.as_bytes(),
                                added.account_key.as_bytes(),
                                added.person_id.as_bytes(),
                                added.epoch,
                                to_db(added.index),
                            ],
                        )
                        .map_err(backend)?;
                }
                RosterChange::Removed(removal) => {
                    transaction
                        .execute(
                            "UPDATE roster_members SET removed_idx = ?4
                             WHERE owner_id = ?1 AND stream_id = ?2 AND account_id = ?3",
                            params![
                                owner.as_bytes(),
                                stream.as_bytes(),
                                removal.account_id.as_bytes(),
                                to_db(removal.index),
                            ],
                        )
                        .map_err(backend)?;
                    for table in ["invitations", "key_updates"] {
                        transaction
                            .execute(
                                &format!(
                                    "DELETE FROM {table}
                                     WHERE sender_id = ?1 AND stream_id = ?2 AND recipient_id = ?3"
                                ),
                                params![
                                    owner.as_bytes(),
                                    stream.as_bytes(),
                                    removal.account_id.as_bytes(),
                                ],
                            )
                            .map_err(backend)?;
                    }
                }
                RosterChange::Cut(_) | RosterChange::DeviceCut(_) => {}
            }
            transaction.commit().map_err(backend)?;
            Ok(entry)
        })
        .await
    }

    async fn post_invitation(
        &self,
        invitation: &Invitation,
        limits: MailboxQuota,
    ) -> Result<Invitation, StorageError> {
        let invitation = invitation.clone();
        self.run(move |connection| {
            // The write lock orders posts, deletions and the checks below
            // across processes.
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            let (sender, recipient) = (invitation.from, invitation.to);
            let (stored_bytes, sent): (i64, i64) = transaction
                .query_row(
                    "SELECT stored_bytes,
                        (SELECT COUNT(*) FROM invitations WHERE sender_id = ?1)
                     FROM accounts WHERE account_id = ?1",
                    [sender.as_bytes()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(backend)?
                .ok_or(StorageError::NotFound)?;
            if is_removed(&transaction, &sender, &invitation.stream, &recipient)? {
                return Err(StorageError::NotFound);
            }
            let stored = invitation_where(
                &transaction,
                "sender_id = ?1 AND stream_id = ?2 AND recipient_id = ?3",
                params![
                    sender.as_bytes(),
                    invitation.stream.as_bytes(),
                    recipient.as_bytes()
                ],
            )?;
            if let Some(stored) = &stored
                && stored.id == invitation.id
            {
                return Ok(stored.clone());
            }
            let held = invitation_where(
                &transaction,
                "recipient_id = ?1 AND invitation_id = ?2",
                params![recipient.as_bytes(), invitation.id.as_bytes()],
            )?;
            if held.is_some() {
                return Err(StorageError::IdentityConflict);
            }
            if stored.is_none() && count_from_db(sent) >= u64::from(limits.max_invitations) {
                return Err(StorageError::QuotaExceeded);
            }
            let stored_bytes = recharge_bytes(
                count_from_db(stored_bytes),
                stored.as_ref().map_or(0, invitation_bytes),
                invitation_bytes(&invitation),
                limits.quota,
            )?;
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = ?2 WHERE account_id = ?1",
                    params![sender.as_bytes(), time_to_db(stored_bytes)],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO invitations
                        (sender_id, stream_id, recipient_id, invitation_id, v, alg, device,
                         kem_ct, ciphertext, sig)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT (sender_id, stream_id, recipient_id) DO UPDATE SET
                        invitation_id = excluded.invitation_id,
                        v = excluded.v,
                        alg = excluded.alg,
                        device = excluded.device,
                        kem_ct = excluded.kem_ct,
                        ciphertext = excluded.ciphertext,
                        sig = excluded.sig,
                        created_at = unixepoch()",
                    params![
                        sender.as_bytes(),
                        invitation.stream.as_bytes(),
                        recipient.as_bytes(),
                        invitation.id.as_bytes(),
                        invitation.v,
                        invitation.alg.get(),
                        invitation.device.as_bytes(),
                        invitation.kem_ct.as_bytes(),
                        invitation.ciphertext.as_bytes(),
                        invitation.sig.as_bytes(),
                    ],
                )
                .map_err(|error| {
                    if is_constraint(&error, rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY) {
                        StorageError::NotFound
                    } else {
                        backend(error)
                    }
                })?;
            transaction.commit().map_err(backend)?;
            Ok(invitation)
        })
        .await
    }

    async fn mailbox(
        &self,
        account: &SyncAccountId,
        after: Option<&InvitationId>,
        limit: u32,
    ) -> Result<Vec<Invitation>, StorageError> {
        let (account, after) = (*account, after.copied());
        self.run(move |connection| {
            let mut statement = connection
                .prepare(&format!(
                    "SELECT {INVITATION_COLUMNS} FROM invitations
                     WHERE recipient_id = ?1 AND (?2 IS NULL OR invitation_id > ?2)
                     ORDER BY invitation_id LIMIT ?3"
                ))
                .map_err(backend)?;
            statement
                .query_map(
                    params![
                        account.as_bytes(),
                        after.as_ref().map(|id| id.as_bytes().as_slice()),
                        limit,
                    ],
                    |row| Ok(invitation_from(row)),
                )
                .map_err(backend)?
                .map(|row| row.map_err(backend)?)
                .collect()
        })
        .await
    }

    async fn roster_devices(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        device: &DeviceId,
    ) -> Result<Vec<(SyncAccountId, DeviceKey)>, StorageError> {
        let (owner, stream, device) = (*owner, *stream, *device);
        self.run(move |connection| {
            let mut statement = connection
                .prepare(&format!(
                    "SELECT d.account_id, d.device_key
                     FROM roster_members m JOIN devices d
                        ON d.account_id = m.account_id AND d.device_id = ?3
                     WHERE m.owner_id = ?1 AND m.stream_id = ?2 AND {SIGNS}
                     ORDER BY m.idx"
                ))
                .map_err(backend)?;
            statement
                .query_map(
                    params![owner.as_bytes(), stream.as_bytes(), device.as_bytes()],
                    |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
                )
                .map_err(backend)?
                .map(|row| {
                    let (account, key) = row.map_err(backend)?;
                    Ok((
                        SyncAccountId::from_bytes(fixed(account)?),
                        DeviceKey::from_bytes(fixed(key)?),
                    ))
                })
                .collect()
        })
        .await
    }

    async fn delete_invitation(
        &self,
        account: &SyncAccountId,
        id: &InvitationId,
    ) -> Result<(), StorageError> {
        let (account, id) = (*account, *id);
        self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            let Some(stored) = invitation_where(
                &transaction,
                "recipient_id = ?1 AND invitation_id = ?2",
                params![account.as_bytes(), id.as_bytes()],
            )?
            else {
                return Ok(());
            };
            transaction
                .execute(
                    "DELETE FROM invitations WHERE recipient_id = ?1 AND invitation_id = ?2",
                    params![account.as_bytes(), id.as_bytes()],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = max(stored_bytes - ?2, 0)
                     WHERE account_id = ?1",
                    params![
                        stored.from.as_bytes(),
                        time_to_db(invitation_bytes(&stored))
                    ],
                )
                .map_err(backend)?;
            transaction.commit().map_err(backend)
        })
        .await
    }

    async fn put_cut_manifest(
        &self,
        manifest: &CutManifest,
        hash: ManifestHash,
        quota: Quota,
    ) -> Result<(), StorageError> {
        let manifest = manifest.clone();
        self.run(move |connection| {
            // The write lock orders puts with the roster append that cuts.
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            let (owner, stream, epoch) = (manifest.owner, manifest.stream, manifest.epoch);
            let roster =
                roster_from(&transaction, &owner, &stream)?.ok_or(StorageError::NotFound)?;
            let count = manifest.digests.len() as u64;
            let stored: Option<(Vec<u8>, i64)> = transaction
                .query_row(
                    "SELECT manifest_hash, length(digests) / 32 FROM cut_manifests
                     WHERE owner_id = ?1 AND stream_id = ?2 AND epoch = ?3",
                    params![owner.as_bytes(), stream.as_bytes(), epoch],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(backend)?;
            match roster.cut(epoch) {
                Some(cut) if cut.count != count || cut.manifest_hash != hash => {
                    return Err(StorageError::IdentityConflict);
                }
                Some(_) if stored.is_some() => return Ok(()),
                _ => {}
            }
            if stored
                .as_ref()
                .is_some_and(|(stored, _)| stored.as_slice() == hash.as_bytes())
            {
                return Ok(());
            }
            let stored_bytes = usage_from(&transaction, &owner)?.bytes;
            let stored_bytes = recharge_bytes(
                stored_bytes,
                stored.map_or(0, |(_, count)| manifest_bytes(count_from_db(count))),
                manifest_bytes(count),
                quota,
            )?;
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = ?2 WHERE account_id = ?1",
                    params![owner.as_bytes(), time_to_db(stored_bytes)],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO cut_manifests (owner_id, stream_id, epoch, manifest_hash, digests)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (owner_id, stream_id, epoch) DO UPDATE SET
                        manifest_hash = excluded.manifest_hash,
                        digests = excluded.digests,
                        created_at = unixepoch()",
                    params![
                        owner.as_bytes(),
                        stream.as_bytes(),
                        epoch,
                        hash.as_bytes(),
                        digests_to_db(&manifest.digests),
                    ],
                )
                .map_err(backend)?;
            transaction.commit().map_err(backend)
        })
        .await
    }

    async fn cut_page(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        epoch: u32,
        after: u64,
        limit: u32,
    ) -> Result<Option<(u64, Vec<EnvelopeDigest>)>, StorageError> {
        let (owner, stream) = (*owner, *stream);
        self.run(move |connection| {
            // Past the end, substr returns nothing.
            let start = after.saturating_mul(32).saturating_add(1);
            let row: Option<(i64, Vec<u8>)> = connection
                .query_row(
                    "SELECT length(digests) / 32, substr(digests, ?4, ?5) FROM cut_manifests
                     WHERE owner_id = ?1 AND stream_id = ?2 AND epoch = ?3",
                    params![
                        owner.as_bytes(),
                        stream.as_bytes(),
                        epoch,
                        time_to_db(start),
                        i64::from(limit) * 32,
                    ],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(backend)?;
            row.map(|(count, digests)| Ok((count_from_db(count), digests_from_db(&digests)?)))
                .transpose()
        })
        .await
    }

    async fn cut_digests(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        epoch: u32,
    ) -> Result<Option<Vec<EnvelopeDigest>>, StorageError> {
        let (owner, stream) = (*owner, *stream);
        self.run(move |connection| {
            manifest_from(connection, &owner, &stream, epoch)?
                .map(|(_, digests)| digests_from_db(&digests))
                .transpose()
        })
        .await
    }

    async fn put_device_manifest(
        &self,
        manifest: &DeviceManifest,
        hash: ManifestHash,
        quota: Quota,
    ) -> Result<(), StorageError> {
        let manifest = manifest.clone();
        self.run(move |connection| {
            // The write lock orders puts with the list append that removes.
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            let (account, device) = (manifest.account, manifest.device);
            let usage = usage_from(&transaction, &account)?;
            let removal = device_list_from(&transaction, &account)?
                .and_then(|list| list.device(device).and_then(|listed| listed.removed))
                .map(|removal| (removal.count, removal.manifest_hash));
            let where_device = "account_id = ?1 AND device_id = ?2";
            let key = params![account.as_bytes(), device.as_bytes()];
            let stored = stored_count(&transaction, "device_manifests", where_device, key)?;
            let count = manifest.digests.len() as u64;
            let ManifestPut::Store { released } =
                plan_manifest_put(removal, stored.as_ref(), count, &hash)?
            else {
                return Ok(());
            };
            let stored_bytes = recharge_bytes(usage.bytes, released, manifest_bytes(count), quota)?;
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = ?2 WHERE account_id = ?1",
                    params![account.as_bytes(), time_to_db(stored_bytes)],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO device_manifests (account_id, device_id, manifest_hash, digests)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (account_id, device_id) DO UPDATE SET
                        manifest_hash = excluded.manifest_hash,
                        digests = excluded.digests,
                        created_at = unixepoch()",
                    params![
                        account.as_bytes(),
                        device.as_bytes(),
                        hash.as_bytes(),
                        digests_to_db(&manifest.digests),
                    ],
                )
                .map_err(backend)?;
            transaction.commit().map_err(backend)
        })
        .await
    }

    async fn device_manifest_page(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
        after: u64,
        limit: u32,
    ) -> Result<Option<(u64, Vec<EnvelopeDigest>)>, StorageError> {
        let (account, device) = (*account, *device);
        self.run(move |connection| {
            digest_page(
                connection,
                "device_manifests",
                "account_id = ?1 AND device_id = ?2",
                vec![account.as_bytes().to_vec(), device.as_bytes().to_vec()],
                after,
                limit,
            )
        })
        .await
    }

    async fn device_manifest_digests(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> Result<Option<Vec<EnvelopeDigest>>, StorageError> {
        let (account, device) = (*account, *device);
        self.run(move |connection| {
            device_manifest_from(connection, &account, &device)?
                .map(|(_, digests)| digests_from_db(&digests))
                .transpose()
        })
        .await
    }

    async fn put_device_cut_manifest(
        &self,
        manifest: &DeviceCutManifest,
        hash: ManifestHash,
        quota: Quota,
    ) -> Result<(), StorageError> {
        let manifest = manifest.clone();
        self.run(move |connection| {
            // The write lock orders puts with the roster append that cuts.
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            let (owner, stream) = (manifest.owner, manifest.stream);
            let (account, device) = (manifest.account, manifest.device);
            let roster =
                roster_from(&transaction, &owner, &stream)?.ok_or(StorageError::NotFound)?;
            let cut = roster
                .device_cut(&account, device)
                .map(|cut| (cut.count, cut.manifest_hash));
            let where_device =
                "owner_id = ?1 AND stream_id = ?2 AND account_id = ?3 AND device_id = ?4";
            let key = params![
                owner.as_bytes(),
                stream.as_bytes(),
                account.as_bytes(),
                device.as_bytes()
            ];
            let stored = stored_count(&transaction, "device_cut_manifests", where_device, key)?;
            let count = manifest.digests.len() as u64;
            let ManifestPut::Store { released } =
                plan_manifest_put(cut, stored.as_ref(), count, &hash)?
            else {
                return Ok(());
            };
            let stored_bytes = usage_from(&transaction, &owner)?.bytes;
            let stored_bytes =
                recharge_bytes(stored_bytes, released, manifest_bytes(count), quota)?;
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = ?2 WHERE account_id = ?1",
                    params![owner.as_bytes(), time_to_db(stored_bytes)],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO device_cut_manifests
                        (owner_id, stream_id, account_id, device_id, manifest_hash, digests)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (owner_id, stream_id, account_id, device_id) DO UPDATE SET
                        manifest_hash = excluded.manifest_hash,
                        digests = excluded.digests,
                        created_at = unixepoch()",
                    params![
                        owner.as_bytes(),
                        stream.as_bytes(),
                        account.as_bytes(),
                        device.as_bytes(),
                        hash.as_bytes(),
                        digests_to_db(&manifest.digests),
                    ],
                )
                .map_err(backend)?;
            transaction.commit().map_err(backend)
        })
        .await
    }

    async fn device_cut_page(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        account: &SyncAccountId,
        device: &DeviceId,
        after: u64,
        limit: u32,
    ) -> Result<Option<(u64, Vec<EnvelopeDigest>)>, StorageError> {
        let key = vec![
            owner.as_bytes().to_vec(),
            stream.as_bytes().to_vec(),
            account.as_bytes().to_vec(),
            device.as_bytes().to_vec(),
        ];
        self.run(move |connection| {
            digest_page(
                connection,
                "device_cut_manifests",
                "owner_id = ?1 AND stream_id = ?2 AND account_id = ?3 AND device_id = ?4",
                key,
                after,
                limit,
            )
        })
        .await
    }

    async fn device_cut_digests(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> Result<Option<Vec<EnvelopeDigest>>, StorageError> {
        let (owner, stream, account, device) = (*owner, *stream, *account, *device);
        self.run(move |connection| {
            device_cut_manifest_from(connection, &owner, &stream, &account, &device)?
                .map(|(_, digests)| digests_from_db(&digests))
                .transpose()
        })
        .await
    }

    async fn post_key_update(
        &self,
        update: &KeyUpdate,
        limits: KeyUpdateQuota,
    ) -> Result<KeyUpdate, StorageError> {
        let update = update.clone();
        self.run(move |connection| {
            // The write lock orders posts, deletions, removals and the checks
            // below across processes.
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            let (sender, recipient) = (update.from, update.to);
            let (stored_bytes, sent): (i64, i64) = transaction
                .query_row(
                    "SELECT stored_bytes,
                        (SELECT COUNT(*) FROM key_updates WHERE sender_id = ?1)
                     FROM accounts WHERE account_id = ?1",
                    [sender.as_bytes()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(backend)?
                .ok_or(StorageError::NotFound)?;
            if is_removed(&transaction, &sender, &update.stream, &recipient)? {
                return Err(StorageError::NotFound);
            }
            let stored = key_updates_where(
                &transaction,
                "sender_id = ?1 AND stream_id = ?2 AND recipient_id = ?3 AND epoch = ?4",
                params![
                    sender.as_bytes(),
                    update.stream.as_bytes(),
                    recipient.as_bytes(),
                    update.epoch
                ],
            )?
            .pop();
            if let Some(stored) = &stored
                && stored.id == update.id
            {
                return Ok(stored.clone());
            }
            let held = key_updates_where(
                &transaction,
                "recipient_id = ?1 AND update_id = ?2",
                params![recipient.as_bytes(), update.id.as_bytes()],
            )?;
            if !held.is_empty() {
                return Err(StorageError::IdentityConflict);
            }
            if stored.is_none() && count_from_db(sent) >= u64::from(limits.max_key_updates) {
                return Err(StorageError::QuotaExceeded);
            }
            let stored_bytes = recharge_bytes(
                count_from_db(stored_bytes),
                stored.as_ref().map_or(0, key_update_bytes),
                key_update_bytes(&update),
                limits.quota,
            )?;
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = ?2 WHERE account_id = ?1",
                    params![sender.as_bytes(), time_to_db(stored_bytes)],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "INSERT INTO key_updates
                        (sender_id, stream_id, recipient_id, epoch, update_id, v, alg, kem_key,
                         device, kem_ct, ciphertext, sig)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                     ON CONFLICT (sender_id, stream_id, recipient_id, epoch) DO UPDATE SET
                        update_id = excluded.update_id,
                        v = excluded.v,
                        alg = excluded.alg,
                        kem_key = excluded.kem_key,
                        device = excluded.device,
                        kem_ct = excluded.kem_ct,
                        ciphertext = excluded.ciphertext,
                        sig = excluded.sig,
                        created_at = unixepoch()",
                    params![
                        sender.as_bytes(),
                        update.stream.as_bytes(),
                        recipient.as_bytes(),
                        update.epoch,
                        update.id.as_bytes(),
                        update.v,
                        update.alg.get(),
                        update.kem_key.as_bytes(),
                        update.device.as_bytes(),
                        update.kem_ct.as_bytes(),
                        update.ciphertext.as_bytes(),
                        update.sig.as_bytes(),
                    ],
                )
                .map_err(|error| {
                    if is_constraint(&error, rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY) {
                        StorageError::NotFound
                    } else {
                        backend(error)
                    }
                })?;
            transaction.commit().map_err(backend)?;
            Ok(update)
        })
        .await
    }

    async fn key_updates(
        &self,
        account: &SyncAccountId,
        after: Option<&KeyUpdateId>,
        limit: u32,
    ) -> Result<Vec<KeyUpdate>, StorageError> {
        let (account, after) = (*account, after.copied());
        self.run(move |connection| {
            key_updates_where(
                connection,
                "recipient_id = ?1 AND (?2 IS NULL OR update_id > ?2)
                 ORDER BY update_id LIMIT ?3",
                params![
                    account.as_bytes(),
                    after.as_ref().map(|id| id.as_bytes().as_slice()),
                    limit,
                ],
            )
        })
        .await
    }

    async fn delete_key_update(
        &self,
        account: &SyncAccountId,
        id: &KeyUpdateId,
    ) -> Result<(), StorageError> {
        let (account, id) = (*account, *id);
        self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(backend)?;
            let Some(stored) = key_updates_where(
                &transaction,
                "recipient_id = ?1 AND update_id = ?2",
                params![account.as_bytes(), id.as_bytes()],
            )?
            .pop() else {
                return Ok(());
            };
            transaction
                .execute(
                    "DELETE FROM key_updates WHERE recipient_id = ?1 AND update_id = ?2",
                    params![account.as_bytes(), id.as_bytes()],
                )
                .map_err(backend)?;
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = max(stored_bytes - ?2, 0)
                     WHERE account_id = ?1",
                    params![
                        stored.from.as_bytes(),
                        time_to_db(key_update_bytes(&stored))
                    ],
                )
                .map_err(backend)?;
            transaction.commit().map_err(backend)
        })
        .await
    }
}

/// The columns that [`key_update_from`] reads, in order.
const KEY_UPDATE_COLUMNS: &str = "v, alg, epoch, sender_id, recipient_id, stream_id, update_id, \
    kem_key, device, kem_ct, ciphertext, sig";

fn key_update_from(row: &Row<'_>) -> Result<KeyUpdate, StorageError> {
    let get = |index| row.get::<_, Vec<u8>>(index).map_err(backend);
    stored_key_update(
        row.get(0).map_err(backend)?,
        row.get(1).map_err(backend)?,
        row.get(2).map_err(backend)?,
        [
            get(3)?,
            get(4)?,
            get(5)?,
            get(6)?,
            get(7)?,
            get(8)?,
            get(9)?,
            get(10)?,
            get(11)?,
        ],
    )
}

/// The key updates that `condition` selects, and orders.
fn key_updates_where(
    connection: &Connection,
    condition: &str,
    parameters: impl rusqlite::Params,
) -> Result<Vec<KeyUpdate>, StorageError> {
    connection
        .prepare(&format!(
            "SELECT {KEY_UPDATE_COLUMNS} FROM key_updates WHERE {condition}"
        ))
        .map_err(backend)?
        .query_map(parameters, |row| Ok(key_update_from(row)))
        .map_err(backend)?
        .map(|row| row.map_err(backend)?)
        .collect()
}

/// Whether `sender`'s roster for `stream` lists `recipient` as removed.
fn is_removed(
    connection: &Connection,
    sender: &SyncAccountId,
    stream: &StreamId,
    recipient: &SyncAccountId,
) -> Result<bool, StorageError> {
    connection
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM roster_members
                WHERE owner_id = ?1 AND stream_id = ?2 AND account_id = ?3
                    AND removed_idx IS NOT NULL)",
            params![sender.as_bytes(), stream.as_bytes(), recipient.as_bytes()],
            |row| row.get(0),
        )
        .map_err(backend)
}

/// The stored manifest of `epoch`: its hash and its digests.
fn manifest_from(
    connection: &Connection,
    owner: &SyncAccountId,
    stream: &StreamId,
    epoch: u32,
) -> Result<Option<StoredManifest>, StorageError> {
    connection
        .query_row(
            "SELECT manifest_hash, digests FROM cut_manifests
             WHERE owner_id = ?1 AND stream_id = ?2 AND epoch = ?3",
            params![owner.as_bytes(), stream.as_bytes(), epoch],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(backend)
}

/// Refuses `cut` unless the stored manifest of its epoch has its count and
/// hash and, unless the cut is returned, lists every envelope of that epoch
/// that the stream holds.
fn check_cut(
    connection: &Connection,
    owner: &SyncAccountId,
    stream: &StreamId,
    cut: &RosterCut,
    check: RemovalCheck,
) -> Result<(), StorageError> {
    let digests = manifest_for_cut(manifest_from(connection, owner, stream, cut.epoch)?, cut)?;
    if check == RemovalCheck::Returned {
        return Ok(());
    }
    let mut statement = connection
        .prepare(
            "SELECT seq, op_id, v, key_epoch, device, ciphertext, sig FROM entries
             WHERE account_id = ?1 AND stream_id = ?2 AND key_epoch = ?3",
        )
        .map_err(backend)?;
    let rows = statement
        .query_map(
            params![owner.as_bytes(), stream.as_bytes(), cut.epoch],
            |row| Ok(entry_from(row, *stream)),
        )
        .map_err(backend)?;
    for row in rows {
        check_listed(&digests, *owner, &row.map_err(backend)??.envelope)?;
    }
    Ok(())
}

/// The columns that [`invitation_from`] reads, in order.
const INVITATION_COLUMNS: &str = "v, alg, sender_id, recipient_id, stream_id, invitation_id, \
    device, kem_ct, ciphertext, sig";

fn invitation_from(row: &Row<'_>) -> Result<Invitation, StorageError> {
    let get = |index| row.get::<_, Vec<u8>>(index).map_err(backend);
    stored_invitation(
        row.get(0).map_err(backend)?,
        row.get(1).map_err(backend)?,
        [
            get(2)?,
            get(3)?,
            get(4)?,
            get(5)?,
            get(6)?,
            get(7)?,
            get(8)?,
            get(9)?,
        ],
    )
}

/// The one invitation that `condition` selects, if any.
fn invitation_where(
    connection: &Connection,
    condition: &str,
    parameters: impl rusqlite::Params,
) -> Result<Option<Invitation>, StorageError> {
    connection
        .query_row(
            &format!("SELECT {INVITATION_COLUMNS} FROM invitations WHERE {condition}"),
            parameters,
            |row| Ok(invitation_from(row)),
        )
        .optional()
        .map_err(backend)?
        .transpose()
}

/// An account's stored bytes and hourly op count. A missing account is
/// `NotFound`.
fn usage_from(connection: &Connection, account: &SyncAccountId) -> Result<Usage, StorageError> {
    connection
        .query_row(
            "SELECT stored_bytes, window_start, window_ops FROM accounts WHERE account_id = ?1",
            [account.as_bytes()],
            |row| {
                Ok(Usage {
                    bytes: count_from_db(row.get(0)?),
                    window_start: count_from_db(row.get(1)?),
                    window_ops: count_from_db(row.get(2)?),
                })
            },
        )
        .optional()
        .map_err(backend)?
        .ok_or(StorageError::NotFound)
}

fn store_usage(
    connection: &Connection,
    account: &SyncAccountId,
    usage: Usage,
) -> Result<(), StorageError> {
    connection
        .execute(
            "UPDATE accounts SET stored_bytes = ?2, window_start = ?3, window_ops = ?4
             WHERE account_id = ?1",
            params![
                account.as_bytes(),
                time_to_db(usage.bytes),
                time_to_db(usage.window_start),
                time_to_db(usage.window_ops),
            ],
        )
        .map_err(backend)?;
    Ok(())
}

fn roster_from(
    connection: &Connection,
    owner: &SyncAccountId,
    stream: &StreamId,
) -> Result<Option<RosterChain>, StorageError> {
    let Some((head, head_hash)) = connection
        .query_row(
            "SELECT head, head_hash FROM rosters WHERE owner_id = ?1 AND stream_id = ?2",
            params![owner.as_bytes(), stream.as_bytes()],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .optional()
        .map_err(backend)?
    else {
        return Ok(None);
    };
    let mut statement = connection
        .prepare(
            "SELECT v, idx, prev, device, record, sig FROM roster_entries
             WHERE owner_id = ?1 AND stream_id = ?2 AND idx <= ?3 ORDER BY idx",
        )
        .map_err(backend)?;
    let entries = statement
        .query_map(params![owner.as_bytes(), stream.as_bytes(), head], |row| {
            Ok(roster_entry_from(row, *owner, *stream))
        })
        .map_err(backend)?
        .map(|row| row.map_err(backend)?)
        .collect::<Result<Vec<_>, _>>()?;
    resumed_roster(*owner, *stream, head, head_hash, &entries).map(Some)
}

fn roster_entry_at(
    connection: &Connection,
    owner: &SyncAccountId,
    stream: &StreamId,
    index: Sequence,
) -> Result<Option<RosterEntry>, StorageError> {
    connection
        .query_row(
            "SELECT v, idx, prev, device, record, sig FROM roster_entries
             WHERE owner_id = ?1 AND stream_id = ?2 AND idx = ?3",
            params![owner.as_bytes(), stream.as_bytes(), to_db(index)],
            |row| Ok(roster_entry_from(row, *owner, *stream)),
        )
        .optional()
        .map_err(backend)?
        .transpose()
}

fn roster_entry_from(
    row: &Row<'_>,
    owner: SyncAccountId,
    stream: StreamId,
) -> Result<RosterEntry, StorageError> {
    let get = |index| row.get::<_, Vec<u8>>(index).map_err(backend);
    stored_roster_entry(
        owner,
        stream,
        row.get(0).map_err(backend)?,
        row.get(1).map_err(backend)?,
        [get(2)?, get(3)?, get(4)?, get(5)?],
    )
}

/// Uses up a challenge, so it authorizes this transaction and no other.
fn consume(connection: &Connection, authorization: &ChallengeUse) -> Result<(), StorageError> {
    let consumed = connection
        .execute(
            "DELETE FROM challenges WHERE challenge = ?1 AND expires_at > ?2",
            params![
                authorization.challenge.as_bytes(),
                time_to_db(authorization.now)
            ],
        )
        .map_err(backend)?;
    if consumed == 0 {
        return Err(StorageError::InvalidChallenge);
    }
    Ok(())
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
        .map_or(Ok(None), |(key, certificate)| {
            certified_device(*device, key, certificate)
        })
}

fn device_key_from(
    connection: &Connection,
    account: &SyncAccountId,
    device: &DeviceId,
) -> Result<Option<DeviceKey>, StorageError> {
    connection
        .query_row(
            "SELECT device_key FROM devices WHERE account_id = ?1 AND device_id = ?2",
            params![account.as_bytes(), device.as_bytes()],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()
        .map_err(backend)?
        .map(|key| Ok(DeviceKey::from_bytes(fixed(key)?)))
        .transpose()
}

/// Gives a device that a device list enrolled, with no certificate, the
/// certificate of `device` if its key is the same. Returns whether it did.
fn certify_listed_device(
    connection: &Connection,
    account: &SyncAccountId,
    device: &Device,
) -> Result<bool, StorageError> {
    let certified = connection
        .execute(
            "UPDATE devices SET certificate = ?4
             WHERE account_id = ?1 AND device_id = ?2 AND device_key = ?3
                AND length(certificate) = 0",
            params![
                account.as_bytes(),
                device.device_id.as_bytes(),
                device.device_key.as_bytes(),
                device.certificate.as_bytes(),
            ],
        )
        .map_err(backend)?;
    Ok(certified == 1)
}

fn device_list_from(
    connection: &Connection,
    account: &SyncAccountId,
) -> Result<Option<DeviceListChain>, StorageError> {
    let Some((account_key, head, head_hash)) = connection
        .query_row(
            "SELECT a.account_key, l.head, l.head_hash
             FROM device_lists l JOIN accounts a ON a.account_id = l.account_id
             WHERE l.account_id = ?1",
            [account.as_bytes()],
            |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            },
        )
        .optional()
        .map_err(backend)?
    else {
        return Ok(None);
    };
    let mut statement = connection
        .prepare(
            "SELECT v, idx, prev, record, sig FROM device_list_entries
             WHERE account_id = ?1 AND idx <= ?2 ORDER BY idx",
        )
        .map_err(backend)?;
    let entries = statement
        .query_map(params![account.as_bytes(), head], |row| {
            Ok(device_list_entry_from(row, *account))
        })
        .map_err(backend)?
        .map(|row| row.map_err(backend)?)
        .collect::<Result<Vec<_>, _>>()?;
    resumed_device_list(
        AccountKey::from_bytes(fixed(account_key)?),
        head,
        head_hash,
        &entries,
    )
    .map(Some)
}

fn device_list_entry_at(
    connection: &Connection,
    account: &SyncAccountId,
    index: Sequence,
) -> Result<Option<DeviceListEntry>, StorageError> {
    connection
        .query_row(
            "SELECT v, idx, prev, record, sig FROM device_list_entries
             WHERE account_id = ?1 AND idx = ?2",
            params![account.as_bytes(), to_db(index)],
            |row| Ok(device_list_entry_from(row, *account)),
        )
        .optional()
        .map_err(backend)?
        .transpose()
}

fn device_list_entry_from(
    row: &Row<'_>,
    account: SyncAccountId,
) -> Result<DeviceListEntry, StorageError> {
    let get = |index| row.get::<_, Vec<u8>>(index).map_err(backend);
    stored_device_list_entry(
        account,
        row.get(0).map_err(backend)?,
        row.get(1).map_err(backend)?,
        [get(2)?, get(3)?, get(4)?],
    )
}

/// Enrolls the device that a device list entry adds, if the relay does not
/// know it, with the key the entry gives and no certificate.
fn enroll_listed_device(
    connection: &Connection,
    account: &SyncAccountId,
    device: &DeviceId,
    key: &DeviceKey,
) -> Result<(), StorageError> {
    if let Some(known) = device_key_from(connection, account, device)? {
        return if known == *key {
            Ok(())
        } else {
            Err(StorageError::IdentityConflict)
        };
    }
    let elsewhere: bool = connection
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM devices WHERE device_key = ?2 AND account_id <> ?1)",
            params![account.as_bytes(), key.as_bytes()],
            |row| row.get(0),
        )
        .map_err(backend)?;
    if elsewhere {
        return Err(StorageError::IdentityConflict);
    }
    connection
        .execute(
            "INSERT INTO devices (account_id, device_id, device_key, certificate)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                account.as_bytes(),
                device.as_bytes(),
                key.as_bytes(),
                NO_CERTIFICATE
            ],
        )
        .map_err(backend)?;
    Ok(())
}

/// Whether the device row `d` signs for its account: one that the account's
/// device list has added, whatever its state; for an account with no list,
/// one with a certificate (docs/sync-wire-protocol.md, "Push checks").
const SIGNS: &str =
    "CASE WHEN EXISTS (SELECT 1 FROM device_lists l WHERE l.account_id = d.account_id)
    THEN EXISTS (SELECT 1 FROM device_list_devices x
        WHERE x.account_id = d.account_id AND x.device_id = d.device_id)
    ELSE length(d.certificate) > 0 END";

/// The head of `account`'s device list, or 0 if it has none.
fn device_list_head(connection: &Connection, account: &SyncAccountId) -> Result<i64, StorageError> {
    Ok(connection
        .query_row(
            "SELECT head FROM device_lists WHERE account_id = ?1",
            [account.as_bytes()],
            |row| row.get(0),
        )
        .optional()
        .map_err(backend)?
        .unwrap_or(0))
}

/// The hash and the number of digests of the manifest in `table` that
/// `condition` selects.
fn stored_count(
    connection: &Connection,
    table: &str,
    condition: &str,
    parameters: impl rusqlite::Params,
) -> Result<Option<(Vec<u8>, i64)>, StorageError> {
    connection
        .query_row(
            &format!("SELECT manifest_hash, length(digests) / 32 FROM {table} WHERE {condition}"),
            parameters,
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(backend)
}

/// The number of digests of the manifest in `table` that `condition`
/// selects with `key`, and up to `limit` of them after the first `after`.
fn digest_page(
    connection: &Connection,
    table: &str,
    condition: &str,
    key: Vec<Vec<u8>>,
    after: u64,
    limit: u32,
) -> Result<Option<(u64, Vec<EnvelopeDigest>)>, StorageError> {
    let (start, length) = (key.len() + 1, key.len() + 2);
    let mut parameters: Vec<rusqlite::types::Value> =
        key.into_iter().map(rusqlite::types::Value::Blob).collect();
    // Past the end, substr returns nothing.
    parameters.push(time_to_db(after.saturating_mul(32).saturating_add(1)).into());
    parameters.push((i64::from(limit) * 32).into());
    let row: Option<(i64, Vec<u8>)> = connection
        .query_row(
            &format!(
                "SELECT length(digests) / 32, substr(digests, ?{start}, ?{length}) FROM {table}
                 WHERE {condition}"
            ),
            rusqlite::params_from_iter(parameters),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(backend)?;
    row.map(|(count, digests)| Ok((count_from_db(count), digests_from_db(&digests)?)))
        .transpose()
}

fn device_manifest_from(
    connection: &Connection,
    account: &SyncAccountId,
    device: &DeviceId,
) -> Result<Option<StoredManifest>, StorageError> {
    connection
        .query_row(
            "SELECT manifest_hash, digests FROM device_manifests
             WHERE account_id = ?1 AND device_id = ?2",
            params![account.as_bytes(), device.as_bytes()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(backend)
}

fn device_cut_manifest_from(
    connection: &Connection,
    owner: &SyncAccountId,
    stream: &StreamId,
    account: &SyncAccountId,
    device: &DeviceId,
) -> Result<Option<StoredManifest>, StorageError> {
    connection
        .query_row(
            "SELECT manifest_hash, digests FROM device_cut_manifests
             WHERE owner_id = ?1 AND stream_id = ?2 AND account_id = ?3 AND device_id = ?4",
            params![
                owner.as_bytes(),
                stream.as_bytes(),
                account.as_bytes(),
                device.as_bytes()
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(backend)
}

/// Refuses a device's removal unless its stored device manifest has the
/// removal's count and hash and, unless the removal is returned, lists every
/// envelope whose `device` is that device in every stream the account owns.
fn check_device_manifest(
    connection: &Connection,
    account: &SyncAccountId,
    device: &DeviceId,
    count: u64,
    hash: &ManifestHash,
    check: RemovalCheck,
) -> Result<(), StorageError> {
    let digests = manifest_matching(
        device_manifest_from(connection, account, device)?,
        count,
        hash,
    )?;
    if check == RemovalCheck::Returned {
        return Ok(());
    }
    let mut statement = connection
        .prepare(
            "SELECT seq, op_id, v, key_epoch, device, ciphertext, sig, stream_id FROM entries
             WHERE account_id = ?1 AND device = ?2",
        )
        .map_err(backend)?;
    let rows = statement
        .query_map(params![account.as_bytes(), device.as_bytes()], |row| {
            let stream = row.get::<_, Vec<u8>>(7)?;
            Ok(fixed(stream).and_then(|stream| entry_from(row, StreamId::from_bytes(stream))))
        })
        .map_err(backend)?;
    for row in rows {
        check_listed(&digests, *account, &row.map_err(backend)??.envelope)?;
    }
    Ok(())
}

/// Refuses a device cut unless its stored device cut manifest has the cut's
/// count and hash and, unless the device cut is returned, lists every
/// envelope in the stream that the cut's device signed, with the key that
/// its account gives it.
fn check_device_cut(
    connection: &Connection,
    owner: &SyncAccountId,
    stream: &StreamId,
    cut: &RosterDeviceCut,
    check: RemovalCheck,
) -> Result<(), StorageError> {
    let (account, device) = (cut.account_id, cut.device_id);
    let digests = manifest_matching(
        device_cut_manifest_from(connection, owner, stream, &account, &device)?,
        cut.count,
        &cut.manifest_hash,
    )?;
    if check == RemovalCheck::Returned {
        return Ok(());
    }
    let key: Option<Vec<u8>> = connection
        .query_row(
            &format!(
                "SELECT d.device_key FROM devices d
                 WHERE d.account_id = ?1 AND d.device_id = ?2 AND {SIGNS}"
            ),
            params![account.as_bytes(), device.as_bytes()],
            |row| row.get(0),
        )
        .optional()
        .map_err(backend)?;
    // With no key, no envelope is the device's signature.
    let Some(key) = key else {
        return Ok(());
    };
    let key = DeviceKey::from_bytes(fixed(key)?);
    let mut statement = connection
        .prepare(
            "SELECT seq, op_id, v, key_epoch, device, ciphertext, sig FROM entries
             WHERE account_id = ?1 AND stream_id = ?2 AND device = ?3",
        )
        .map_err(backend)?;
    let rows = statement
        .query_map(
            params![owner.as_bytes(), stream.as_bytes(), device.as_bytes()],
            |row| Ok(entry_from(row, *stream)),
        )
        .map_err(backend)?;
    for row in rows {
        let envelope = row.map_err(backend)??.envelope;
        if signed_by(*owner, &envelope, &key) {
            check_listed(&digests, *owner, &envelope)?;
        }
    }
    Ok(())
}

fn key_bundle_from(
    connection: &Connection,
    account: &SyncAccountId,
) -> Result<Option<KeyBundle>, StorageError> {
    connection
        .query_row(
            "SELECT a.account_key, b.person_id, b.bundle_keys, b.device_id, b.device_key,
                    b.certificate, b.sig
             FROM key_bundles b JOIN accounts a ON a.account_id = b.account_id
             WHERE b.account_id = ?1",
            [account.as_bytes()],
            |row| {
                (0..7)
                    .map(|index| row.get::<_, Vec<u8>>(index))
                    .collect::<Result<Vec<_>, _>>()
            },
        )
        .optional()
        .map_err(backend)?
        .map(|columns| stored_bundle(*account, columns))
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
