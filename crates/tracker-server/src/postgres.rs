//! Relay storage in Postgres, for a hosted relay.

use std::collections::HashMap;

use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use tokio_postgres::{NoTls, Row, error::SqlState};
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

/// Held while migrating, so instances that start together migrate once.
const MIGRATION_LOCK: i64 = 0x7472_6163_6b65_7231;

/// The first key of the two-key advisory locks taken on a device key, so that
/// two accounts cannot register one key at once.
const DEVICE_KEY_LOCK: i32 = 0x7472_6b31;

/// Applied in order and never edited once released.
const MIGRATIONS: &[&str] = &[
    r#"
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
"#,
    r#"
CREATE TABLE challenges (
    challenge BYTEA PRIMARY KEY,
    action TEXT NOT NULL CHECK (action IN ('create', 'join', 'session')),
    account_id BYTEA NOT NULL,
    device_id BYTEA NOT NULL,
    device_key BYTEA NOT NULL,
    expires_at BIGINT NOT NULL
);
CREATE INDEX challenges_expiry ON challenges (expires_at);
CREATE TABLE invites (
    digest BYTEA PRIMARY KEY
);
CREATE TABLE sessions (
    token_digest BYTEA PRIMARY KEY,
    account_id BYTEA NOT NULL,
    device_id BYTEA NOT NULL,
    expires_at BIGINT NOT NULL,
    FOREIGN KEY (account_id, device_id) REFERENCES devices
);
CREATE INDEX sessions_expiry ON sessions (expires_at);
"#,
    r#"
ALTER TABLE accounts
    ADD COLUMN stored_bytes BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN window_start BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN window_ops BIGINT NOT NULL DEFAULT 0;
"#,
    r#"
CREATE TABLE key_bundles (
    account_id BYTEA PRIMARY KEY REFERENCES accounts,
    person_id BYTEA NOT NULL,
    bundle_keys BYTEA NOT NULL,
    device_id BYTEA NOT NULL,
    device_key BYTEA NOT NULL,
    certificate BYTEA NOT NULL,
    sig BYTEA NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX devices_key ON devices (device_key);
"#,
    r#"
CREATE TABLE rosters (
    owner_id BYTEA NOT NULL REFERENCES accounts,
    stream_id BYTEA NOT NULL,
    head BIGINT NOT NULL CHECK (head > 0),
    head_hash BYTEA NOT NULL,
    epoch BIGINT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_id, stream_id)
);
CREATE TABLE roster_entries (
    owner_id BYTEA NOT NULL,
    stream_id BYTEA NOT NULL,
    idx BIGINT NOT NULL CHECK (idx > 0),
    v BIGINT NOT NULL,
    prev BYTEA NOT NULL,
    device BYTEA NOT NULL,
    record BYTEA NOT NULL,
    sig BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_id, stream_id, idx),
    FOREIGN KEY (owner_id, stream_id) REFERENCES rosters
);
CREATE TABLE roster_members (
    owner_id BYTEA NOT NULL,
    stream_id BYTEA NOT NULL,
    account_id BYTEA NOT NULL,
    account_key BYTEA NOT NULL,
    person_id BYTEA NOT NULL,
    epoch BIGINT NOT NULL,
    idx BIGINT NOT NULL,
    PRIMARY KEY (owner_id, stream_id, account_id),
    UNIQUE (owner_id, stream_id, person_id),
    UNIQUE (owner_id, stream_id, idx),
    FOREIGN KEY (owner_id, stream_id, idx) REFERENCES roster_entries
);
CREATE INDEX roster_members_account ON roster_members (account_id);
"#,
    r#"
CREATE TABLE invitations (
    sender_id BYTEA NOT NULL REFERENCES accounts,
    stream_id BYTEA NOT NULL,
    recipient_id BYTEA NOT NULL REFERENCES accounts,
    invitation_id BYTEA NOT NULL,
    v BIGINT NOT NULL,
    alg BIGINT NOT NULL,
    device BYTEA NOT NULL,
    kem_ct BYTEA NOT NULL,
    ciphertext BYTEA NOT NULL,
    sig BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (sender_id, stream_id, recipient_id),
    UNIQUE (recipient_id, invitation_id)
);
"#,
    r#"
ALTER TABLE streams ADD COLUMN stored_bytes BIGINT NOT NULL DEFAULT 0;
UPDATE streams s SET stored_bytes = COALESCE((
    SELECT SUM(octet_length(e.ciphertext)) FROM entries e
    WHERE e.account_id = s.account_id AND e.stream_id = s.stream_id
), 0);
"#,
    // A member's removal: the index of the entry that removed it since it was
    // last added, or NULL while it is a current member. `epoch` and `idx` stay
    // those of the entry that first added it.
    r#"
ALTER TABLE roster_members ADD COLUMN removed_idx BIGINT;
"#,
    // Cut manifests, their digests stored one after another; and key updates.
    r#"
CREATE TABLE cut_manifests (
    owner_id BYTEA NOT NULL REFERENCES accounts,
    stream_id BYTEA NOT NULL,
    epoch BIGINT NOT NULL CHECK (epoch > 0),
    manifest_hash BYTEA NOT NULL,
    digests BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_id, stream_id, epoch)
);
CREATE TABLE key_updates (
    sender_id BYTEA NOT NULL REFERENCES accounts,
    stream_id BYTEA NOT NULL,
    recipient_id BYTEA NOT NULL REFERENCES accounts,
    epoch BIGINT NOT NULL,
    update_id BYTEA NOT NULL,
    v BIGINT NOT NULL,
    alg BIGINT NOT NULL,
    kem_key BYTEA NOT NULL,
    device BYTEA NOT NULL,
    kem_ct BYTEA NOT NULL,
    ciphertext BYTEA NOT NULL,
    sig BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (sender_id, stream_id, recipient_id, epoch),
    UNIQUE (recipient_id, update_id)
);
"#,
    // Device lists, with the state of each device they added. A device that
    // a list enrolled has no certificate: its `certificate` is empty.
    r#"
CREATE TABLE device_lists (
    account_id BYTEA PRIMARY KEY REFERENCES accounts,
    head BIGINT NOT NULL CHECK (head > 0),
    head_hash BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE device_list_entries (
    account_id BYTEA NOT NULL REFERENCES device_lists,
    idx BIGINT NOT NULL CHECK (idx > 0),
    v BIGINT NOT NULL,
    prev BYTEA NOT NULL,
    record BYTEA NOT NULL,
    sig BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, idx)
);
CREATE TABLE device_list_devices (
    account_id BYTEA NOT NULL REFERENCES device_lists,
    device_id BYTEA NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('live', 'retired', 'removed')),
    PRIMARY KEY (account_id, device_id)
);
"#,
    // Device manifests and device cut manifests, their digests stored one
    // after another; and the envelopes of a device in an account's streams,
    // which a removal's check reads.
    r#"
CREATE TABLE device_manifests (
    account_id BYTEA NOT NULL REFERENCES accounts,
    device_id BYTEA NOT NULL,
    manifest_hash BYTEA NOT NULL,
    digests BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account_id, device_id)
);
CREATE TABLE device_cut_manifests (
    owner_id BYTEA NOT NULL REFERENCES accounts,
    stream_id BYTEA NOT NULL,
    account_id BYTEA NOT NULL,
    device_id BYTEA NOT NULL,
    manifest_hash BYTEA NOT NULL,
    digests BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_id, stream_id, account_id, device_id)
);
CREATE INDEX entries_device ON entries (account_id, device);
"#,
];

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
    async fn put_challenge(
        &self,
        challenge: &IssuedChallenge,
        now: u64,
    ) -> Result<(), StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        client
            .execute(
                "DELETE FROM challenges WHERE expires_at <= $1",
                &[&time_to_db(now)],
            )
            .await
            .map_err(backend)?;
        let request = &challenge.request;
        client
            .execute(
                "INSERT INTO challenges
                    (challenge, action, account_id, device_id, device_key, expires_at)
                 VALUES ($1, $2, $3, $4, $5, $6)",
                &[
                    &challenge.challenge.as_bytes().as_slice(),
                    &action_name(request.action),
                    &request.account_id.as_bytes().as_slice(),
                    &request.device_id.as_bytes().as_slice(),
                    &request.device_key.as_bytes().as_slice(),
                    &time_to_db(challenge.expires_at),
                ],
            )
            .await
            .map_err(backend)?;
        Ok(())
    }

    async fn challenge(
        &self,
        challenge: &Challenge,
        now: u64,
    ) -> Result<Option<ChallengeRequest>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        client
            .query_opt(
                "SELECT action, account_id, device_id, device_key FROM challenges
                 WHERE challenge = $1 AND expires_at > $2",
                &[&challenge.as_bytes().as_slice(), &time_to_db(now)],
            )
            .await
            .map_err(backend)?
            .map(|row| {
                Ok(ChallengeRequest {
                    action: action_from(row.get(0))?,
                    account_id: SyncAccountId::from_bytes(fixed(row.get(1))?),
                    device_id: DeviceId::from_bytes(fixed(row.get(2))?),
                    device_key: DeviceKey::from_bytes(fixed(row.get(3))?),
                })
            })
            .transpose()
    }

    async fn add_invite(&self, digest: &[u8; 32]) -> Result<(), StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        client
            .execute(
                "INSERT INTO invites (digest) VALUES ($1) ON CONFLICT DO NOTHING",
                &[&digest.as_slice()],
            )
            .await
            .map_err(backend)?;
        Ok(())
    }

    async fn create_account(
        &self,
        account: &NewAccount,
        invite: Option<&[u8; 32]>,
        authorization: &ChallengeUse,
    ) -> Result<Registered, StorageError> {
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        consume(&transaction, authorization).await?;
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
            if !same {
                return Err(StorageError::IdentityConflict);
            }
            transaction.commit().await.map_err(backend)?;
            return Ok(Registered::Existing);
        }
        if let Some(invite) = invite {
            let redeemed = transaction
                .execute(
                    "DELETE FROM invites WHERE digest = $1",
                    &[&invite.as_slice()],
                )
                .await
                .map_err(backend)?;
            if redeemed == 0 {
                return Err(StorageError::InvalidInvite);
            }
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
        authorization: &ChallengeUse,
    ) -> Result<Registered, StorageError> {
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        consume(&transaction, authorization).await?;
        let registered = if insert_device(&transaction, account, device).await? {
            Registered::Created
        } else if certify_listed_device(&transaction, account, device).await? {
            Registered::Existing
        } else {
            match device_from(&transaction, account, &device.device_id).await? {
                Some(existing) if existing == *device => Registered::Existing,
                _ => return Err(StorageError::IdentityConflict),
            }
        };
        transaction.commit().await.map_err(backend)?;
        Ok(registered)
    }

    async fn list_devices(
        &self,
        account: &SyncAccountId,
        after: Option<&DeviceId>,
        limit: u32,
    ) -> Result<Vec<Device>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        let after: Option<&[u8]> = after.map(|device| device.as_bytes().as_slice());
        client
            .query(
                "SELECT device_id, device_key, certificate FROM devices
                 WHERE account_id = $1 AND ($2::BYTEA IS NULL OR device_id > $2)
                    AND octet_length(certificate) > 0
                 ORDER BY device_id LIMIT $3",
                &[&account.as_bytes().as_slice(), &after, &i64::from(limit)],
            )
            .await
            .map_err(backend)?
            .iter()
            .map(|row| {
                Ok(Device {
                    device_id: DeviceId::from_bytes(fixed(row.get(0))?),
                    device_key: DeviceKey::from_bytes(fixed(row.get(1))?),
                    certificate: Certificate::from_bytes(fixed(row.get(2))?),
                })
            })
            .collect()
    }

    async fn create_session(
        &self,
        session: &NewSession,
        authorization: &ChallengeUse,
    ) -> Result<(), StorageError> {
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        consume(&transaction, authorization).await?;
        transaction
            .execute(
                "DELETE FROM sessions WHERE expires_at <= $1",
                &[&time_to_db(authorization.now)],
            )
            .await
            .map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO sessions (token_digest, account_id, device_id, expires_at)
                 VALUES ($1, $2, $3, $4)",
                &[
                    &session.token_digest.as_slice(),
                    &session.account.as_bytes().as_slice(),
                    &session.device.as_bytes().as_slice(),
                    &time_to_db(session.expires_at),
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
        transaction.commit().await.map_err(backend)
    }

    async fn session(
        &self,
        token_digest: &[u8; 32],
        now: u64,
    ) -> Result<Option<(SyncAccountId, DeviceId)>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        client
            .query_opt(
                "SELECT account_id, device_id FROM sessions
                 WHERE token_digest = $1 AND expires_at > $2",
                &[&token_digest.as_slice(), &time_to_db(now)],
            )
            .await
            .map_err(backend)?
            .map(|row| {
                Ok((
                    SyncAccountId::from_bytes(fixed(row.get(0))?),
                    DeviceId::from_bytes(fixed(row.get(1))?),
                ))
            })
            .transpose()
    }

    async fn device(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> Result<Option<Device>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        device_from(&client, account, device).await
    }

    async fn device_key(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> Result<Option<DeviceKey>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        device_key_from(&client, account, device).await
    }

    async fn device_list(
        &self,
        account: &SyncAccountId,
    ) -> Result<Option<DeviceListChain>, StorageError> {
        let mut client = self.pool.get().await.map_err(backend)?;
        // One snapshot, so the head and the entries agree.
        let transaction = client
            .build_transaction()
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await
            .map_err(backend)?;
        let list = device_list_from(&transaction, account).await?;
        transaction.commit().await.map_err(backend)?;
        Ok(list)
    }

    async fn device_list_page(
        &self,
        account: &SyncAccountId,
        after: Sequence,
        limit: u32,
    ) -> Result<Option<DeviceListPage>, StorageError> {
        let account_bytes = account.as_bytes().as_slice();
        let client = self.pool.get().await.map_err(backend)?;
        let Some(row) = client
            .query_opt(
                "SELECT head FROM device_lists WHERE account_id = $1",
                &[&account_bytes],
            )
            .await
            .map_err(backend)?
        else {
            return Ok(None);
        };
        let head: i64 = row.get(0);
        // Entries up to the head read above were committed with it, so the
        // page and the head agree even while another append commits.
        let entries = client
            .query(
                "SELECT v, idx, prev, record, sig FROM device_list_entries
                 WHERE account_id = $1 AND idx > $2 AND idx <= $3
                 ORDER BY idx LIMIT $4",
                &[&account_bytes, &to_db(after), &head, &i64::from(limit)],
            )
            .await
            .map_err(backend)?
            .iter()
            .map(|row| device_list_entry_from(row, *account))
            .collect::<Result<_, _>>()?;
        Ok(Some(DeviceListPage {
            head: from_db(head)?,
            entries,
        }))
    }

    async fn device_list_entry(
        &self,
        account: &SyncAccountId,
        index: Sequence,
    ) -> Result<Option<DeviceListEntry>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        device_list_entry_at(&client, account, index).await
    }

    async fn device_standing(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> Result<ListStanding, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        let row = client
            .query_one(
                "SELECT
                    EXISTS (SELECT 1 FROM device_lists WHERE account_id = $1),
                    (SELECT state FROM device_list_devices
                        WHERE account_id = $1 AND device_id = $2)",
                &[
                    &account.as_bytes().as_slice(),
                    &device.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(backend)?;
        let state: Option<String> = row.get(1);
        standing_from(row.get(0), state.as_deref())
    }

    async fn append_device_list(
        &self,
        entry: &DeviceListEntry,
        check: RemovalCheck,
        quota: Quota,
    ) -> Result<DeviceListEntry, StorageError> {
        let change = device_list_change(entry)?;
        let head_hash = entry.chain_hash().map_err(backend)?;
        let account = &entry.account;
        let account_bytes = account.as_bytes().as_slice();
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        // The account's row lock orders every append to its list across
        // instances, for the head and the stored bytes.
        let stored_bytes: i64 = transaction
            .query_opt(
                "SELECT stored_bytes FROM accounts WHERE account_id = $1 FOR UPDATE",
                &[&account_bytes],
            )
            .await
            .map_err(backend)?
            .ok_or(StorageError::NotFound)?
            .get(0);
        if let Some(stored) = device_list_entry_at(&transaction, account, entry.index).await? {
            return if stored == *entry {
                Ok(stored)
            } else {
                Err(StorageError::HeadChanged)
            };
        }
        let head: i64 = transaction
            .query_opt(
                "SELECT head FROM device_lists WHERE account_id = $1",
                &[&account_bytes],
            )
            .await
            .map_err(backend)?
            .map_or(0, |row| row.get(0));
        if from_db(head)?.next() != Some(entry.index) {
            return Err(StorageError::HeadChanged);
        }
        let stored_bytes = charge_bytes(
            count_from_db(stored_bytes),
            device_list_entry_bytes(entry),
            quota,
        )?;
        let (device, state) = match change.record {
            DeviceListRecord::Add {
                device_id,
                device_key,
                ..
            } => {
                enroll_listed_device(&transaction, account, &device_id, &device_key).await?;
                (device_id, DeviceState::Live)
            }
            DeviceListRecord::Remove {
                device_id,
                count,
                manifest_hash,
                ..
            } => {
                check_device_manifest(
                    &transaction,
                    account,
                    &device_id,
                    count,
                    &manifest_hash,
                    check,
                )
                .await?;
                (device_id, DeviceState::Removed)
            }
            DeviceListRecord::Retire { device_id, .. } => (device_id, DeviceState::Retired),
            // Refused before storage on a relay without `rekey`; the
            // transaction is dropped, so nothing is stored.
            DeviceListRecord::Generation { .. } => {
                return Err(backend("the relay does not store keyring generations"));
            }
        };
        transaction
            .execute(
                "UPDATE accounts SET stored_bytes = $2 WHERE account_id = $1",
                &[&account_bytes, &time_to_db(stored_bytes)],
            )
            .await
            .map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO device_lists (account_id, head, head_hash) VALUES ($1, $2, $3)
                 ON CONFLICT (account_id) DO UPDATE SET
                    head = excluded.head,
                    head_hash = excluded.head_hash",
                &[
                    &account_bytes,
                    &to_db(entry.index),
                    &head_hash.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO device_list_entries (account_id, idx, v, prev, record, sig)
                 VALUES ($1, $2, $3, $4, $5, $6)",
                &[
                    &account_bytes,
                    &to_db(entry.index),
                    &i64::from(entry.v),
                    &entry.prev.as_bytes().as_slice(),
                    &entry.record.as_bytes(),
                    &entry.sig.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(backend)?;
        let device_bytes = device.as_bytes().as_slice();
        transaction
            .execute(
                "INSERT INTO device_list_devices (account_id, device_id, state)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (account_id, device_id) DO UPDATE SET state = excluded.state",
                &[&account_bytes, &device_bytes, &state_name(state)],
            )
            .await
            .map_err(backend)?;
        if state != DeviceState::Live {
            transaction
                .execute(
                    "DELETE FROM sessions WHERE account_id = $1 AND device_id = $2",
                    &[&account_bytes, &device_bytes],
                )
                .await
                .map_err(backend)?;
        }
        transaction.commit().await.map_err(backend)?;
        Ok(entry.clone())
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
        let row = transaction
            .query_one(
                "SELECT head, stored_bytes FROM streams
                 WHERE account_id = $1 AND stream_id = $2 FOR UPDATE",
                &[&account_bytes, &stream_bytes],
            )
            .await
            .map_err(backend)?;
        let (head, stored_stream_bytes): (i64, i64) = (row.get(0), row.get(1));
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

        let plan = plan_append(from_db(head)?, envelopes, &existing, if_head)?;
        let added_bytes = new_bytes(&plan);
        if !plan.new.is_empty() {
            check_stream_bytes(
                count_from_db(stored_stream_bytes),
                added_bytes,
                charge.max_stream_bytes,
            )?;
            // The owner's and the pusher's rows, locked in ID order, so that
            // appends of two accounts to each other's streams cannot
            // deadlock. Nothing locks an account before a stream. NO KEY
            // UPDATE, since only counters change: it does not wait for the
            // key-share locks that inserts referring to an account take, which
            // FOR UPDATE would, deadlocking with them.
            let accounts: Vec<&[u8]> = if charge.pusher == *account {
                vec![account_bytes]
            } else {
                vec![account_bytes, charge.pusher.as_bytes().as_slice()]
            };
            let mut usages = HashMap::new();
            for row in transaction
                .query(
                    "SELECT account_id, stored_bytes, window_start, window_ops FROM accounts
                     WHERE account_id = ANY($1) ORDER BY account_id FOR NO KEY UPDATE",
                    &[&accounts],
                )
                .await
                .map_err(backend)?
            {
                let id: Vec<u8> = row.get(0);
                usages.insert(
                    id,
                    Usage {
                        bytes: count_from_db(row.get(1)),
                        window_start: count_from_db(row.get(2)),
                        window_ops: count_from_db(row.get(3)),
                    },
                );
            }
            // The owner's row lock, taken above, also orders this append
            // with the owner's roster appends, so the head read here is
            // current, and a cut that follows sees these entries.
            if let Some(checked) = charge.roster_head {
                let roster_head: Option<i64> = transaction
                    .query_opt(
                        "SELECT head FROM rosters WHERE owner_id = $1 AND stream_id = $2",
                        &[&account_bytes, &stream_bytes],
                    )
                    .await
                    .map_err(backend)?
                    .map(|row| row.get(0));
                if roster_head != Some(to_db(checked)) {
                    return Err(StorageError::HeadChanged);
                }
            }
            // A list append takes the owner's row lock too, so the head is
            // current, and a removal that follows sees these entries.
            if let Some(checked) = charge.device_list_head
                && device_list_head(&transaction, account).await? != to_db(checked)
            {
                return Err(StorageError::DeviceListChanged);
            }
            let mut usage_of = |id: &[u8]| usages.remove(id).ok_or(StorageError::NotFound);
            let owner = usage_of(account_bytes)?;
            let pusher = if charge.pusher == *account {
                None
            } else {
                Some(usage_of(charge.pusher.as_bytes())?)
            };
            let (owner, pusher) = charge_append(
                owner,
                pusher,
                added_bytes,
                plan.new.len() as u64,
                charge.quota,
                now,
            )?;
            store_usage(&transaction, account, owner).await?;
            if let Some(pusher) = pusher {
                store_usage(&transaction, &charge.pusher, pusher).await?;
            }
        }
        for &index in &plan.new {
            let entry = &plan.entries[index];
            let envelope = &entry.envelope;
            transaction
                .execute(
                    "INSERT INTO entries
                        (account_id, stream_id, seq, op_id, v, key_epoch, device, ciphertext, sig)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                    &[
                        &account_bytes,
                        &stream_bytes,
                        &to_db(entry.seq),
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
        }
        if let Some((head, head_op)) = plan.head {
            transaction
                .execute(
                    "UPDATE streams SET head = $3, head_op = $4, stored_bytes = stored_bytes + $5
                     WHERE account_id = $1 AND stream_id = $2",
                    &[
                        &account_bytes,
                        &stream_bytes,
                        &to_db(head),
                        &head_op.as_bytes().as_slice(),
                        &time_to_db(added_bytes),
                    ],
                )
                .await
                .map_err(backend)?;
        }
        transaction.commit().await.map_err(backend)?;
        Ok(plan.entries)
    }

    async fn list_streams(
        &self,
        account: &SyncAccountId,
        after: Option<&StreamId>,
        limit: u32,
    ) -> Result<Vec<tracker_proto::Stream>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        let after: Option<&[u8]> = after.map(|stream| stream.as_bytes().as_slice());
        client
            .query(
                "SELECT stream_id, head, head_op, kind FROM streams
                 WHERE account_id = $1 AND ($2::BYTEA IS NULL OR stream_id > $2)
                 ORDER BY stream_id LIMIT $3",
                &[&account.as_bytes().as_slice(), &after, &i64::from(limit)],
            )
            .await
            .map_err(backend)?
            .iter()
            .map(|row| {
                Ok(tracker_proto::Stream {
                    id: StreamId::from_bytes(fixed(row.get(0))?),
                    head: from_db(row.get(1))?,
                    head_op: row
                        .get::<_, Option<Vec<u8>>>(2)
                        .map(|bytes| fixed(bytes).map(WireOpId::from_bytes))
                        .transpose()?,
                    kind: kind_from(row.get(3))?,
                })
            })
            .collect()
    }

    async fn op_at(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        seq: Sequence,
    ) -> Result<Option<WireOpId>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        client
            .query_opt(
                "SELECT op_id FROM entries WHERE account_id = $1 AND stream_id = $2 AND seq = $3",
                &[
                    &account.as_bytes().as_slice(),
                    &stream.as_bytes().as_slice(),
                    &to_db(seq),
                ],
            )
            .await
            .map_err(backend)?
            .map(|row| fixed(row.get(0)).map(WireOpId::from_bytes))
            .transpose()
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
        let kind = kind_from(row.get(0))?;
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

    async fn put_key_bundle(
        &self,
        bundle: &KeyBundle,
        quota: Quota,
    ) -> Result<KeyBundle, StorageError> {
        let account = bundle.account_id.as_bytes().as_slice();
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        // The account's row lock orders puts by its devices across instances.
        let stored_bytes: i64 = transaction
            .query_opt(
                "SELECT stored_bytes FROM accounts WHERE account_id = $1 FOR UPDATE",
                &[&account],
            )
            .await
            .map_err(backend)?
            .ok_or(StorageError::NotFound)?
            .get(0);
        let stored = key_bundle_from(&transaction, &bundle.account_id).await?;
        let added_bytes = match plan_bundle_put(stored.as_ref(), bundle)? {
            BundlePut::Keep => {
                return stored.ok_or_else(|| backend("kept a key bundle that is not stored"));
            }
            BundlePut::Store { added_bytes } => added_bytes,
        };
        let stored_bytes = charge_bytes(count_from_db(stored_bytes), added_bytes, quota)?;
        transaction
            .execute(
                "UPDATE accounts SET stored_bytes = $2 WHERE account_id = $1",
                &[&account, &time_to_db(stored_bytes)],
            )
            .await
            .map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO key_bundles
                    (account_id, person_id, bundle_keys, device_id, device_key, certificate, sig)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)
                 ON CONFLICT (account_id) DO UPDATE SET
                    person_id = excluded.person_id,
                    bundle_keys = excluded.bundle_keys,
                    device_id = excluded.device_id,
                    device_key = excluded.device_key,
                    certificate = excluded.certificate,
                    sig = excluded.sig,
                    updated_at = now()",
                &[
                    &account,
                    &bundle.person_id.as_bytes().as_slice(),
                    &bundle.keys.encode(),
                    &bundle.device.device_id.as_bytes().as_slice(),
                    &bundle.device.device_key.as_bytes().as_slice(),
                    &bundle.device.certificate.as_bytes().as_slice(),
                    &bundle.sig.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(backend)?;
        transaction.commit().await.map_err(backend)?;
        Ok(bundle.clone())
    }

    async fn key_bundle(&self, account: &SyncAccountId) -> Result<Option<KeyBundle>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        key_bundle_from(&client, account).await
    }

    async fn register_device_record(
        &self,
        account: &SyncAccountId,
        device: &Device,
        max_devices: u32,
    ) -> Result<Registered, StorageError> {
        let account_bytes = account.as_bytes().as_slice();
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        // The account's row lock serializes its registrations, for the device
        // cap; the advisory lock serializes registrations of one key across
        // accounts. Both are taken in this order, so they cannot deadlock.
        let exists = transaction
            .query_opt(
                "SELECT 1 FROM accounts WHERE account_id = $1 FOR UPDATE",
                &[&account_bytes],
            )
            .await
            .map_err(backend)?
            .is_some();
        if !exists {
            return Err(StorageError::NotFound);
        }
        let key = device.device_key.as_bytes();
        let key_lock = i32::from_be_bytes([key[0], key[1], key[2], key[3]]);
        transaction
            .execute(
                "SELECT pg_advisory_xact_lock($1, $2)",
                &[&DEVICE_KEY_LOCK, &key_lock],
            )
            .await
            .map_err(backend)?;
        if certify_listed_device(&transaction, account, device).await? {
            transaction.commit().await.map_err(backend)?;
            return Ok(Registered::Existing);
        }
        if let Some(existing) = device_from(&transaction, account, &device.device_id).await? {
            return if existing == *device {
                Ok(Registered::Existing)
            } else {
                Err(StorageError::IdentityConflict)
            };
        }
        let row = transaction
            .query_one(
                "SELECT
                    EXISTS (SELECT 1 FROM devices WHERE device_key = $2 AND account_id <> $1),
                    (SELECT COUNT(*) FROM devices WHERE account_id = $1)",
                &[&account_bytes, &key.as_slice()],
            )
            .await
            .map_err(backend)?;
        let (elsewhere, count): (bool, i64) = (row.get(0), row.get(1));
        if elsewhere {
            return Err(StorageError::IdentityConflict);
        }
        if count_from_db(count) >= u64::from(max_devices) {
            return Err(StorageError::QuotaExceeded);
        }
        // A device that a device list enrolled with another key.
        if !insert_device(&transaction, account, device).await? {
            return Err(StorageError::IdentityConflict);
        }
        transaction.commit().await.map_err(backend)?;
        Ok(Registered::Created)
    }

    async fn are_co_members(
        &self,
        account: &SyncAccountId,
        other: &SyncAccountId,
    ) -> Result<bool, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        Ok(client
            .query_one(
                "SELECT EXISTS (
                    SELECT 1 FROM roster_members a JOIN roster_members b
                        ON b.owner_id = a.owner_id AND b.stream_id = a.stream_id
                    WHERE a.account_id = $1 AND a.removed_idx IS NULL AND b.account_id = $2
                 )",
                &[&account.as_bytes().as_slice(), &other.as_bytes().as_slice()],
            )
            .await
            .map_err(backend)?
            .get(0))
    }

    async fn owner_has_listed(
        &self,
        owner: &SyncAccountId,
        account: &SyncAccountId,
    ) -> Result<bool, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        Ok(client
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM roster_members
                    WHERE account_id = $1 AND owner_id = $2)",
                &[&account.as_bytes().as_slice(), &owner.as_bytes().as_slice()],
            )
            .await
            .map_err(backend)?
            .get(0))
    }

    async fn roster(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
    ) -> Result<Option<RosterChain>, StorageError> {
        let mut client = self.pool.get().await.map_err(backend)?;
        // One snapshot, so the head and the accounts agree.
        let transaction = client
            .build_transaction()
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await
            .map_err(backend)?;
        let roster = roster_from(&transaction, owner, stream).await?;
        transaction.commit().await.map_err(backend)?;
        Ok(roster)
    }

    async fn roster_page(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        after: Sequence,
        limit: u32,
    ) -> Result<Option<RosterPage>, StorageError> {
        let (owner_bytes, stream_bytes) =
            (owner.as_bytes().as_slice(), stream.as_bytes().as_slice());
        let client = self.pool.get().await.map_err(backend)?;
        let Some(row) = client
            .query_opt(
                "SELECT head FROM rosters WHERE owner_id = $1 AND stream_id = $2",
                &[&owner_bytes, &stream_bytes],
            )
            .await
            .map_err(backend)?
        else {
            return Ok(None);
        };
        let head: i64 = row.get(0);
        // Entries up to the head read above were committed with it, so the
        // page and the head agree even while another append commits.
        let entries = client
            .query(
                "SELECT v, idx, prev, device, record, sig FROM roster_entries
                 WHERE owner_id = $1 AND stream_id = $2 AND idx > $3 AND idx <= $4
                 ORDER BY idx LIMIT $5",
                &[
                    &owner_bytes,
                    &stream_bytes,
                    &to_db(after),
                    &head,
                    &i64::from(limit),
                ],
            )
            .await
            .map_err(backend)?
            .iter()
            .map(|row| roster_entry_from(row, *owner, *stream))
            .collect::<Result<_, _>>()?;
        Ok(Some(RosterPage {
            head: from_db(head)?,
            entries,
        }))
    }

    async fn roster_entry(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        index: Sequence,
    ) -> Result<Option<RosterEntry>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        roster_entry_at(&client, owner, stream, index).await
    }

    async fn roster_lists(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        account: &SyncAccountId,
    ) -> Result<bool, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        Ok(client
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM roster_members
                    WHERE owner_id = $1 AND stream_id = $2 AND account_id = $3)",
                &[
                    &owner.as_bytes().as_slice(),
                    &stream.as_bytes().as_slice(),
                    &account.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(backend)?
            .get(0))
    }

    async fn is_current_member(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        account: &SyncAccountId,
    ) -> Result<bool, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        Ok(client
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM roster_members
                    WHERE owner_id = $1 AND stream_id = $2 AND account_id = $3
                        AND removed_idx IS NULL)",
                &[
                    &owner.as_bytes().as_slice(),
                    &stream.as_bytes().as_slice(),
                    &account.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(backend)?
            .get(0))
    }

    async fn append_roster(
        &self,
        entry: &RosterEntry,
        check: RemovalCheck,
        limits: RosterQuota,
    ) -> Result<RosterEntry, StorageError> {
        let change = roster_change(entry.owner, entry)?;
        let head_hash = entry.chain_hash().map_err(backend)?;
        let (owner, stream) = (&entry.owner, &entry.stream);
        let (owner_bytes, stream_bytes) =
            (owner.as_bytes().as_slice(), stream.as_bytes().as_slice());
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        // The owner's row lock orders every roster append of the owner across
        // instances: for the head of each roster, the cap on rosters and the
        // stored bytes. Each statement below then reads what the previous
        // holder committed.
        let stored_bytes: i64 = transaction
            .query_opt(
                "SELECT stored_bytes FROM accounts WHERE account_id = $1 FOR UPDATE",
                &[&owner_bytes],
            )
            .await
            .map_err(backend)?
            .ok_or(StorageError::NotFound)?
            .get(0);
        if let Some(stored) = roster_entry_at(&transaction, owner, stream, entry.index).await? {
            return if stored == *entry {
                Ok(stored)
            } else {
                Err(StorageError::HeadChanged)
            };
        }
        let head: i64 = transaction
            .query_opt(
                "SELECT head FROM rosters WHERE owner_id = $1 AND stream_id = $2",
                &[&owner_bytes, &stream_bytes],
            )
            .await
            .map_err(backend)?
            .map_or(0, |row| row.get(0));
        if from_db(head)?.next() != Some(entry.index) {
            return Err(StorageError::HeadChanged);
        }
        if head == 0 {
            let rosters: i64 = transaction
                .query_one(
                    "SELECT COUNT(*) FROM rosters WHERE owner_id = $1",
                    &[&owner_bytes],
                )
                .await
                .map_err(backend)?
                .get(0);
            if count_from_db(rosters) >= u64::from(limits.max_rosters) {
                return Err(StorageError::QuotaExceeded);
            }
        }
        // The owner's row lock orders a cut with the owner's manifest puts
        // and with every append to the stream that adds an entry.
        match &change {
            RosterChange::Cut(cut) => check_cut(&transaction, owner, stream, cut, check).await?,
            RosterChange::DeviceCut(cut) => {
                check_device_cut(&transaction, owner, stream, cut, check).await?;
            }
            RosterChange::Added(_) | RosterChange::Removed(_) => {}
        }
        // The invitation and key updates that the owner left a removed
        // account for the project, deleted below; the owner's row lock orders
        // them with the owner's posts.
        let withdrawn = match change {
            RosterChange::Removed(removal) => {
                let removed: [&(dyn tokio_postgres::types::ToSql + Sync); 3] = [
                    &owner_bytes,
                    &stream_bytes,
                    &removal.account_id.as_bytes().as_slice(),
                ];
                let invitation = invitation_where(
                    &transaction,
                    "sender_id = $1 AND stream_id = $2 AND recipient_id = $3",
                    &removed,
                )
                .await?;
                let updates = key_updates_where(
                    &transaction,
                    "sender_id = $1 AND stream_id = $2 AND recipient_id = $3",
                    &removed,
                )
                .await?;
                invitation.as_ref().map_or(0, invitation_bytes)
                    + updates.iter().map(key_update_bytes).sum::<u64>()
            }
            _ => 0,
        };
        let stored_bytes = recharge_bytes(
            count_from_db(stored_bytes),
            withdrawn,
            roster_entry_bytes(entry),
            limits.quota,
        )?;
        transaction
            .execute(
                "UPDATE accounts SET stored_bytes = $2 WHERE account_id = $1",
                &[&owner_bytes, &time_to_db(stored_bytes)],
            )
            .await
            .map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO rosters (owner_id, stream_id, head, head_hash, epoch)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (owner_id, stream_id) DO UPDATE SET
                    head = excluded.head,
                    head_hash = excluded.head_hash,
                    epoch = GREATEST(rosters.epoch, excluded.epoch)",
                &[
                    &owner_bytes,
                    &stream_bytes,
                    &to_db(entry.index),
                    &head_hash.as_bytes().as_slice(),
                    &i64::from(roster_epoch(&change)),
                ],
            )
            .await
            .map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO roster_entries
                    (owner_id, stream_id, idx, v, prev, device, record, sig)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                &[
                    &owner_bytes,
                    &stream_bytes,
                    &to_db(entry.index),
                    &i64::from(entry.v),
                    &entry.prev.as_bytes().as_slice(),
                    &entry.device.as_bytes().as_slice(),
                    &entry.record.as_bytes(),
                    &entry.sig.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(backend)?;
        match change {
            RosterChange::Added(added) => {
                // An account added again after a removal keeps its row.
                transaction
                    .execute(
                        "INSERT INTO roster_members
                            (owner_id, stream_id, account_id, account_key, person_id, epoch, idx)
                         VALUES ($1, $2, $3, $4, $5, $6, $7)
                         ON CONFLICT (owner_id, stream_id, account_id) DO UPDATE SET
                            removed_idx = NULL",
                        &[
                            &owner_bytes,
                            &stream_bytes,
                            &added.account_id.as_bytes().as_slice(),
                            &added.account_key.as_bytes().as_slice(),
                            &added.person_id.as_bytes().as_slice(),
                            &i64::from(added.epoch),
                            &to_db(added.index),
                        ],
                    )
                    .await
                    .map_err(backend)?;
            }
            RosterChange::Removed(removal) => {
                let removed = removal.account_id.as_bytes().as_slice();
                transaction
                    .execute(
                        "UPDATE roster_members SET removed_idx = $4
                         WHERE owner_id = $1 AND stream_id = $2 AND account_id = $3",
                        &[&owner_bytes, &stream_bytes, &removed, &to_db(removal.index)],
                    )
                    .await
                    .map_err(backend)?;
                for table in ["invitations", "key_updates"] {
                    transaction
                        .execute(
                            &format!(
                                "DELETE FROM {table}
                                 WHERE sender_id = $1 AND stream_id = $2 AND recipient_id = $3"
                            ),
                            &[&owner_bytes, &stream_bytes, &removed],
                        )
                        .await
                        .map_err(backend)?;
                }
            }
            RosterChange::Cut(_) | RosterChange::DeviceCut(_) => {}
        }
        transaction.commit().await.map_err(backend)?;
        Ok(entry.clone())
    }

    async fn post_invitation(
        &self,
        invitation: &Invitation,
        limits: MailboxQuota,
    ) -> Result<Invitation, StorageError> {
        let sender = invitation.from.as_bytes().as_slice();
        let recipient = invitation.to.as_bytes().as_slice();
        let stream = invitation.stream.as_bytes().as_slice();
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        // The sender's row lock orders its posts, and deletions of its
        // invitations, across instances: for the count and the stored bytes.
        // Two senders racing for one ID in a mailbox meet at its unique index.
        // NO KEY UPDATE, so that two accounts posting to each other do not
        // deadlock on the key-share lock that the insert takes on the
        // recipient's row.
        let stored_bytes: i64 = transaction
            .query_opt(
                "SELECT stored_bytes FROM accounts WHERE account_id = $1 FOR NO KEY UPDATE",
                &[&sender],
            )
            .await
            .map_err(backend)?
            .ok_or(StorageError::NotFound)?
            .get(0);
        // After the sender's row lock, which a removal takes too.
        if is_removed(
            &transaction,
            &invitation.from,
            &invitation.stream,
            &invitation.to,
        )
        .await?
        {
            return Err(StorageError::NotFound);
        }
        let stored = invitation_where(
            &transaction,
            "sender_id = $1 AND stream_id = $2 AND recipient_id = $3",
            &[&sender, &stream, &recipient],
        )
        .await?;
        if let Some(stored) = &stored
            && stored.id == invitation.id
        {
            return Ok(stored.clone());
        }
        let held = invitation_where(
            &transaction,
            "recipient_id = $1 AND invitation_id = $2",
            &[&recipient, &invitation.id.as_bytes().as_slice()],
        )
        .await?;
        if held.is_some() {
            return Err(StorageError::IdentityConflict);
        }
        if stored.is_none() {
            let sent: i64 = transaction
                .query_one(
                    "SELECT COUNT(*) FROM invitations WHERE sender_id = $1",
                    &[&sender],
                )
                .await
                .map_err(backend)?
                .get(0);
            if count_from_db(sent) >= u64::from(limits.max_invitations) {
                return Err(StorageError::QuotaExceeded);
            }
        }
        let stored_bytes = recharge_bytes(
            count_from_db(stored_bytes),
            stored.as_ref().map_or(0, invitation_bytes),
            invitation_bytes(invitation),
            limits.quota,
        )?;
        transaction
            .execute(
                "UPDATE accounts SET stored_bytes = $2 WHERE account_id = $1",
                &[&sender, &time_to_db(stored_bytes)],
            )
            .await
            .map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO invitations
                    (sender_id, stream_id, recipient_id, invitation_id, v, alg, device,
                     kem_ct, ciphertext, sig)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                 ON CONFLICT (sender_id, stream_id, recipient_id) DO UPDATE SET
                    invitation_id = excluded.invitation_id,
                    v = excluded.v,
                    alg = excluded.alg,
                    device = excluded.device,
                    kem_ct = excluded.kem_ct,
                    ciphertext = excluded.ciphertext,
                    sig = excluded.sig,
                    created_at = now()",
                &[
                    &sender,
                    &stream,
                    &recipient,
                    &invitation.id.as_bytes().as_slice(),
                    &i64::from(invitation.v),
                    &i64::from(invitation.alg.get()),
                    &invitation.device.as_bytes().as_slice(),
                    &invitation.kem_ct.as_bytes(),
                    &invitation.ciphertext.as_bytes(),
                    &invitation.sig.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(|error| match error.code() {
                Some(&SqlState::FOREIGN_KEY_VIOLATION) => StorageError::NotFound,
                Some(&SqlState::UNIQUE_VIOLATION) => StorageError::IdentityConflict,
                _ => backend(error),
            })?;
        transaction.commit().await.map_err(backend)?;
        Ok(invitation.clone())
    }

    async fn mailbox(
        &self,
        account: &SyncAccountId,
        after: Option<&InvitationId>,
        limit: u32,
    ) -> Result<Vec<Invitation>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        let after: Option<&[u8]> = after.map(|id| id.as_bytes().as_slice());
        client
            .query(
                &format!(
                    "SELECT {INVITATION_COLUMNS} FROM invitations
                     WHERE recipient_id = $1 AND ($2::BYTEA IS NULL OR invitation_id > $2)
                     ORDER BY invitation_id LIMIT $3"
                ),
                &[&account.as_bytes().as_slice(), &after, &i64::from(limit)],
            )
            .await
            .map_err(backend)?
            .iter()
            .map(invitation_from)
            .collect()
    }

    async fn roster_devices(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        device: &DeviceId,
    ) -> Result<Vec<(SyncAccountId, DeviceKey)>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        client
            .query(
                &format!(
                    "SELECT d.account_id, d.device_key
                     FROM roster_members m JOIN devices d
                        ON d.account_id = m.account_id AND d.device_id = $3
                     WHERE m.owner_id = $1 AND m.stream_id = $2 AND {SIGNS}
                     ORDER BY m.idx"
                ),
                &[
                    &owner.as_bytes().as_slice(),
                    &stream.as_bytes().as_slice(),
                    &device.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(backend)?
            .iter()
            .map(|row| {
                Ok((
                    SyncAccountId::from_bytes(fixed(row.get(0))?),
                    DeviceKey::from_bytes(fixed(row.get(1))?),
                ))
            })
            .collect()
    }

    async fn delete_invitation(
        &self,
        account: &SyncAccountId,
        id: &InvitationId,
    ) -> Result<(), StorageError> {
        let (recipient, id) = (account.as_bytes().as_slice(), id.as_bytes().as_slice());
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        let Some(stored) = invitation_where(
            &transaction,
            "recipient_id = $1 AND invitation_id = $2",
            &[&recipient, &id],
        )
        .await?
        else {
            return Ok(());
        };
        // The sender's row first, as a post takes it, so the two cannot
        // deadlock. The row is deleted only if the sender still holds it.
        let sender = stored.from.as_bytes().as_slice();
        transaction
            .execute(
                "SELECT 1 FROM accounts WHERE account_id = $1 FOR NO KEY UPDATE",
                &[&sender],
            )
            .await
            .map_err(backend)?;
        let deleted = transaction
            .query_opt(
                &format!(
                    "DELETE FROM invitations
                     WHERE recipient_id = $1 AND invitation_id = $2 AND sender_id = $3
                     RETURNING {INVITATION_COLUMNS}"
                ),
                &[&recipient, &id, &sender],
            )
            .await
            .map_err(backend)?
            .map(|row| invitation_from(&row))
            .transpose()?;
        if let Some(deleted) = deleted {
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = GREATEST(stored_bytes - $2, 0)
                     WHERE account_id = $1",
                    &[&sender, &time_to_db(invitation_bytes(&deleted))],
                )
                .await
                .map_err(backend)?;
        }
        transaction.commit().await.map_err(backend)
    }

    async fn put_cut_manifest(
        &self,
        manifest: &CutManifest,
        hash: ManifestHash,
        quota: Quota,
    ) -> Result<(), StorageError> {
        let (owner, stream) = (&manifest.owner, &manifest.stream);
        let (owner_bytes, stream_bytes) =
            (owner.as_bytes().as_slice(), stream.as_bytes().as_slice());
        let epoch = i64::from(manifest.epoch);
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        // The owner's row lock, as a roster append takes it, orders puts with
        // the cut that makes a manifest immutable.
        let stored_bytes: i64 = transaction
            .query_opt(
                "SELECT stored_bytes FROM accounts WHERE account_id = $1 FOR UPDATE",
                &[&owner_bytes],
            )
            .await
            .map_err(backend)?
            .ok_or(StorageError::NotFound)?
            .get(0);
        let roster = roster_from(&transaction, owner, stream)
            .await?
            .ok_or(StorageError::NotFound)?;
        let count = manifest.digests.len() as u64;
        let stored: Option<(Vec<u8>, i64)> = transaction
            .query_opt(
                "SELECT manifest_hash, octet_length(digests)::BIGINT / 32 FROM cut_manifests
                 WHERE owner_id = $1 AND stream_id = $2 AND epoch = $3",
                &[&owner_bytes, &stream_bytes, &epoch],
            )
            .await
            .map_err(backend)?
            .map(|row| (row.get(0), row.get(1)));
        match roster.cut(manifest.epoch) {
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
        let stored_bytes = recharge_bytes(
            count_from_db(stored_bytes),
            stored.map_or(0, |(_, count)| manifest_bytes(count_from_db(count))),
            manifest_bytes(count),
            quota,
        )?;
        transaction
            .execute(
                "UPDATE accounts SET stored_bytes = $2 WHERE account_id = $1",
                &[&owner_bytes, &time_to_db(stored_bytes)],
            )
            .await
            .map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO cut_manifests (owner_id, stream_id, epoch, manifest_hash, digests)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (owner_id, stream_id, epoch) DO UPDATE SET
                    manifest_hash = excluded.manifest_hash,
                    digests = excluded.digests,
                    created_at = now()",
                &[
                    &owner_bytes,
                    &stream_bytes,
                    &epoch,
                    &hash.as_bytes().as_slice(),
                    &digests_to_db(&manifest.digests),
                ],
            )
            .await
            .map_err(backend)?;
        transaction.commit().await.map_err(backend)
    }

    async fn cut_page(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        epoch: u32,
        after: u64,
        limit: u32,
    ) -> Result<Option<(u64, Vec<EnvelopeDigest>)>, StorageError> {
        // Past the end, substring returns nothing.
        let start = time_to_db(after.saturating_mul(32).saturating_add(1));
        let client = self.pool.get().await.map_err(backend)?;
        client
            .query_opt(
                "SELECT octet_length(digests)::BIGINT / 32,
                    substring(digests FROM LEAST($4::BIGINT, 2147483647)::INT FOR ($5::BIGINT)::INT)
                 FROM cut_manifests WHERE owner_id = $1 AND stream_id = $2 AND epoch = $3",
                &[
                    &owner.as_bytes().as_slice(),
                    &stream.as_bytes().as_slice(),
                    &i64::from(epoch),
                    &start,
                    &(i64::from(limit) * 32),
                ],
            )
            .await
            .map_err(backend)?
            .map(|row| {
                let digests: Vec<u8> = row.get(1);
                Ok((count_from_db(row.get(0)), digests_from_db(&digests)?))
            })
            .transpose()
    }

    async fn cut_digests(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        epoch: u32,
    ) -> Result<Option<Vec<EnvelopeDigest>>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        manifest_from(&client, owner, stream, epoch)
            .await?
            .map(|(_, digests)| digests_from_db(&digests))
            .transpose()
    }

    async fn put_device_manifest(
        &self,
        manifest: &DeviceManifest,
        hash: ManifestHash,
        quota: Quota,
    ) -> Result<(), StorageError> {
        let (account, device) = (&manifest.account, &manifest.device);
        let account_bytes = account.as_bytes().as_slice();
        let device_bytes = device.as_bytes().as_slice();
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        // The account's row lock, as a list append takes it, orders puts
        // with the removal that makes the manifest immutable.
        let stored_bytes: i64 = transaction
            .query_opt(
                "SELECT stored_bytes FROM accounts WHERE account_id = $1 FOR UPDATE",
                &[&account_bytes],
            )
            .await
            .map_err(backend)?
            .ok_or(StorageError::NotFound)?
            .get(0);
        let removal = device_list_from(&transaction, account)
            .await?
            .and_then(|list| list.device(*device).and_then(|listed| listed.removed))
            .map(|removal| (removal.count, removal.manifest_hash));
        let stored = stored_count(
            &transaction,
            "device_manifests",
            "account_id = $1 AND device_id = $2",
            &[&account_bytes, &device_bytes],
        )
        .await?;
        let count = manifest.digests.len() as u64;
        let ManifestPut::Store { released } =
            plan_manifest_put(removal, stored.as_ref(), count, &hash)?
        else {
            return Ok(());
        };
        let stored_bytes = recharge_bytes(
            count_from_db(stored_bytes),
            released,
            manifest_bytes(count),
            quota,
        )?;
        transaction
            .execute(
                "UPDATE accounts SET stored_bytes = $2 WHERE account_id = $1",
                &[&account_bytes, &time_to_db(stored_bytes)],
            )
            .await
            .map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO device_manifests (account_id, device_id, manifest_hash, digests)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT (account_id, device_id) DO UPDATE SET
                    manifest_hash = excluded.manifest_hash,
                    digests = excluded.digests,
                    created_at = now()",
                &[
                    &account_bytes,
                    &device_bytes,
                    &hash.as_bytes().as_slice(),
                    &digests_to_db(&manifest.digests),
                ],
            )
            .await
            .map_err(backend)?;
        transaction.commit().await.map_err(backend)
    }

    async fn device_manifest_page(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
        after: u64,
        limit: u32,
    ) -> Result<Option<(u64, Vec<EnvelopeDigest>)>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        digest_page(
            &client,
            "device_manifests",
            "account_id = $3 AND device_id = $4",
            &[
                &account.as_bytes().as_slice(),
                &device.as_bytes().as_slice(),
            ],
            after,
            limit,
        )
        .await
    }

    async fn device_manifest_digests(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> Result<Option<Vec<EnvelopeDigest>>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        device_manifest_from(&client, account, device)
            .await?
            .map(|(_, digests)| digests_from_db(&digests))
            .transpose()
    }

    async fn put_device_cut_manifest(
        &self,
        manifest: &DeviceCutManifest,
        hash: ManifestHash,
        quota: Quota,
    ) -> Result<(), StorageError> {
        let (owner, stream) = (&manifest.owner, &manifest.stream);
        let key: [&[u8]; 4] = [
            owner.as_bytes(),
            stream.as_bytes(),
            manifest.account.as_bytes(),
            manifest.device.as_bytes(),
        ];
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        // The owner's row lock, as a roster append takes it, orders puts with
        // the device cut that makes the manifest immutable.
        let stored_bytes: i64 = transaction
            .query_opt(
                "SELECT stored_bytes FROM accounts WHERE account_id = $1 FOR UPDATE",
                &[&key[0]],
            )
            .await
            .map_err(backend)?
            .ok_or(StorageError::NotFound)?
            .get(0);
        let roster = roster_from(&transaction, owner, stream)
            .await?
            .ok_or(StorageError::NotFound)?;
        let cut = roster
            .device_cut(&manifest.account, manifest.device)
            .map(|cut| (cut.count, cut.manifest_hash));
        let stored = stored_count(
            &transaction,
            "device_cut_manifests",
            DEVICE_CUT_WHERE,
            &[&key[0], &key[1], &key[2], &key[3]],
        )
        .await?;
        let count = manifest.digests.len() as u64;
        let ManifestPut::Store { released } =
            plan_manifest_put(cut, stored.as_ref(), count, &hash)?
        else {
            return Ok(());
        };
        let stored_bytes = recharge_bytes(
            count_from_db(stored_bytes),
            released,
            manifest_bytes(count),
            quota,
        )?;
        transaction
            .execute(
                "UPDATE accounts SET stored_bytes = $2 WHERE account_id = $1",
                &[&key[0], &time_to_db(stored_bytes)],
            )
            .await
            .map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO device_cut_manifests
                    (owner_id, stream_id, account_id, device_id, manifest_hash, digests)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (owner_id, stream_id, account_id, device_id) DO UPDATE SET
                    manifest_hash = excluded.manifest_hash,
                    digests = excluded.digests,
                    created_at = now()",
                &[
                    &key[0],
                    &key[1],
                    &key[2],
                    &key[3],
                    &hash.as_bytes().as_slice(),
                    &digests_to_db(&manifest.digests),
                ],
            )
            .await
            .map_err(backend)?;
        transaction.commit().await.map_err(backend)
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
        let client = self.pool.get().await.map_err(backend)?;
        digest_page(
            &client,
            "device_cut_manifests",
            "owner_id = $3 AND stream_id = $4 AND account_id = $5 AND device_id = $6",
            &[
                &owner.as_bytes().as_slice(),
                &stream.as_bytes().as_slice(),
                &account.as_bytes().as_slice(),
                &device.as_bytes().as_slice(),
            ],
            after,
            limit,
        )
        .await
    }

    async fn device_cut_digests(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> Result<Option<Vec<EnvelopeDigest>>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        device_cut_manifest_from(&client, owner, stream, account, device)
            .await?
            .map(|(_, digests)| digests_from_db(&digests))
            .transpose()
    }

    async fn post_key_update(
        &self,
        update: &KeyUpdate,
        limits: KeyUpdateQuota,
    ) -> Result<KeyUpdate, StorageError> {
        let sender = update.from.as_bytes().as_slice();
        let recipient = update.to.as_bytes().as_slice();
        let stream = update.stream.as_bytes().as_slice();
        let epoch = i64::from(update.epoch);
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        // As for an invitation: the sender's row lock orders its posts,
        // deletions of its key updates and its removals, across instances.
        let stored_bytes: i64 = transaction
            .query_opt(
                "SELECT stored_bytes FROM accounts WHERE account_id = $1 FOR NO KEY UPDATE",
                &[&sender],
            )
            .await
            .map_err(backend)?
            .ok_or(StorageError::NotFound)?
            .get(0);
        if is_removed(&transaction, &update.from, &update.stream, &update.to).await? {
            return Err(StorageError::NotFound);
        }
        let stored = key_updates_where(
            &transaction,
            "sender_id = $1 AND stream_id = $2 AND recipient_id = $3 AND epoch = $4",
            &[&sender, &stream, &recipient, &epoch],
        )
        .await?
        .pop();
        if let Some(stored) = &stored
            && stored.id == update.id
        {
            return Ok(stored.clone());
        }
        let held = key_updates_where(
            &transaction,
            "recipient_id = $1 AND update_id = $2",
            &[&recipient, &update.id.as_bytes().as_slice()],
        )
        .await?;
        if !held.is_empty() {
            return Err(StorageError::IdentityConflict);
        }
        if stored.is_none() {
            let sent: i64 = transaction
                .query_one(
                    "SELECT COUNT(*) FROM key_updates WHERE sender_id = $1",
                    &[&sender],
                )
                .await
                .map_err(backend)?
                .get(0);
            if count_from_db(sent) >= u64::from(limits.max_key_updates) {
                return Err(StorageError::QuotaExceeded);
            }
        }
        let stored_bytes = recharge_bytes(
            count_from_db(stored_bytes),
            stored.as_ref().map_or(0, key_update_bytes),
            key_update_bytes(update),
            limits.quota,
        )?;
        transaction
            .execute(
                "UPDATE accounts SET stored_bytes = $2 WHERE account_id = $1",
                &[&sender, &time_to_db(stored_bytes)],
            )
            .await
            .map_err(backend)?;
        transaction
            .execute(
                "INSERT INTO key_updates
                    (sender_id, stream_id, recipient_id, epoch, update_id, v, alg, kem_key,
                     device, kem_ct, ciphertext, sig)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
                 ON CONFLICT (sender_id, stream_id, recipient_id, epoch) DO UPDATE SET
                    update_id = excluded.update_id,
                    v = excluded.v,
                    alg = excluded.alg,
                    kem_key = excluded.kem_key,
                    device = excluded.device,
                    kem_ct = excluded.kem_ct,
                    ciphertext = excluded.ciphertext,
                    sig = excluded.sig,
                    created_at = now()",
                &[
                    &sender,
                    &stream,
                    &recipient,
                    &epoch,
                    &update.id.as_bytes().as_slice(),
                    &i64::from(update.v),
                    &i64::from(update.alg.get()),
                    &update.kem_key.as_bytes().as_slice(),
                    &update.device.as_bytes().as_slice(),
                    &update.kem_ct.as_bytes(),
                    &update.ciphertext.as_bytes(),
                    &update.sig.as_bytes().as_slice(),
                ],
            )
            .await
            .map_err(|error| match error.code() {
                Some(&SqlState::FOREIGN_KEY_VIOLATION) => StorageError::NotFound,
                Some(&SqlState::UNIQUE_VIOLATION) => StorageError::IdentityConflict,
                _ => backend(error),
            })?;
        transaction.commit().await.map_err(backend)?;
        Ok(update.clone())
    }

    async fn key_updates(
        &self,
        account: &SyncAccountId,
        after: Option<&KeyUpdateId>,
        limit: u32,
    ) -> Result<Vec<KeyUpdate>, StorageError> {
        let client = self.pool.get().await.map_err(backend)?;
        let after: Option<&[u8]> = after.map(|id| id.as_bytes().as_slice());
        key_updates_where(
            &client,
            "recipient_id = $1 AND ($2::BYTEA IS NULL OR update_id > $2)
             ORDER BY update_id LIMIT $3",
            &[&account.as_bytes().as_slice(), &after, &i64::from(limit)],
        )
        .await
    }

    async fn delete_key_update(
        &self,
        account: &SyncAccountId,
        id: &KeyUpdateId,
    ) -> Result<(), StorageError> {
        let (recipient, id) = (account.as_bytes().as_slice(), id.as_bytes().as_slice());
        let mut client = self.pool.get().await.map_err(backend)?;
        let transaction = client.transaction().await.map_err(backend)?;
        let Some(stored) = key_updates_where(
            &transaction,
            "recipient_id = $1 AND update_id = $2",
            &[&recipient, &id],
        )
        .await?
        .pop() else {
            return Ok(());
        };
        // The sender's row first, as a post takes it, so the two cannot
        // deadlock. The row is deleted only if the sender still holds it.
        let sender = stored.from.as_bytes().as_slice();
        transaction
            .execute(
                "SELECT 1 FROM accounts WHERE account_id = $1 FOR NO KEY UPDATE",
                &[&sender],
            )
            .await
            .map_err(backend)?;
        let deleted = transaction
            .query_opt(
                &format!(
                    "DELETE FROM key_updates
                     WHERE recipient_id = $1 AND update_id = $2 AND sender_id = $3
                     RETURNING {KEY_UPDATE_COLUMNS}"
                ),
                &[&recipient, &id, &sender],
            )
            .await
            .map_err(backend)?
            .map(|row| key_update_from(&row))
            .transpose()?;
        if let Some(deleted) = deleted {
            transaction
                .execute(
                    "UPDATE accounts SET stored_bytes = GREATEST(stored_bytes - $2, 0)
                     WHERE account_id = $1",
                    &[&sender, &time_to_db(key_update_bytes(&deleted))],
                )
                .await
                .map_err(backend)?;
        }
        transaction.commit().await.map_err(backend)
    }
}

/// The columns that [`key_update_from`] reads, in order.
const KEY_UPDATE_COLUMNS: &str = "v, alg, epoch, sender_id, recipient_id, stream_id, update_id, \
    kem_key, device, kem_ct, ciphertext, sig";

fn key_update_from(row: &Row) -> Result<KeyUpdate, StorageError> {
    stored_key_update(
        row.get(0),
        row.get(1),
        row.get(2),
        [
            row.get(3),
            row.get(4),
            row.get(5),
            row.get(6),
            row.get(7),
            row.get(8),
            row.get(9),
            row.get(10),
            row.get(11),
        ],
    )
}

/// The key updates that `condition` selects, and orders.
async fn key_updates_where(
    client: &impl deadpool_postgres::GenericClient,
    condition: &str,
    parameters: &[&(dyn tokio_postgres::types::ToSql + Sync)],
) -> Result<Vec<KeyUpdate>, StorageError> {
    client
        .query(
            &format!("SELECT {KEY_UPDATE_COLUMNS} FROM key_updates WHERE {condition}"),
            parameters,
        )
        .await
        .map_err(backend)?
        .iter()
        .map(key_update_from)
        .collect()
}

/// Whether `sender`'s roster for `stream` lists `recipient` as removed.
async fn is_removed(
    client: &impl deadpool_postgres::GenericClient,
    sender: &SyncAccountId,
    stream: &StreamId,
    recipient: &SyncAccountId,
) -> Result<bool, StorageError> {
    Ok(client
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM roster_members
                WHERE owner_id = $1 AND stream_id = $2 AND account_id = $3
                    AND removed_idx IS NOT NULL)",
            &[
                &sender.as_bytes().as_slice(),
                &stream.as_bytes().as_slice(),
                &recipient.as_bytes().as_slice(),
            ],
        )
        .await
        .map_err(backend)?
        .get(0))
}

/// The stored manifest of `epoch`: its hash and its digests.
async fn manifest_from(
    client: &impl deadpool_postgres::GenericClient,
    owner: &SyncAccountId,
    stream: &StreamId,
    epoch: u32,
) -> Result<Option<StoredManifest>, StorageError> {
    Ok(client
        .query_opt(
            "SELECT manifest_hash, digests FROM cut_manifests
             WHERE owner_id = $1 AND stream_id = $2 AND epoch = $3",
            &[
                &owner.as_bytes().as_slice(),
                &stream.as_bytes().as_slice(),
                &i64::from(epoch),
            ],
        )
        .await
        .map_err(backend)?
        .map(|row| (row.get(0), row.get(1))))
}

/// The envelopes of a closed epoch read at once by [`check_cut`].
const CUT_CHECK_PAGE: i64 = 1000;

/// Refuses `cut` unless the stored manifest of its epoch has its count and
/// hash and, unless the cut is returned, lists every envelope of that epoch
/// that the stream holds.
async fn check_cut(
    client: &impl deadpool_postgres::GenericClient,
    owner: &SyncAccountId,
    stream: &StreamId,
    cut: &RosterCut,
    check: RemovalCheck,
) -> Result<(), StorageError> {
    let digests = manifest_for_cut(manifest_from(client, owner, stream, cut.epoch).await?, cut)?;
    if check == RemovalCheck::Returned {
        return Ok(());
    }
    // In pages, so that a large epoch is not held in memory at once.
    let mut after = 0_i64;
    loop {
        let rows = client
            .query(
                "SELECT seq, op_id, v, key_epoch, device, ciphertext, sig FROM entries
                 WHERE account_id = $1 AND stream_id = $2 AND key_epoch = $3 AND seq > $4
                 ORDER BY seq LIMIT $5",
                &[
                    &owner.as_bytes().as_slice(),
                    &stream.as_bytes().as_slice(),
                    &i64::from(cut.epoch),
                    &after,
                    &CUT_CHECK_PAGE,
                ],
            )
            .await
            .map_err(backend)?;
        for row in &rows {
            let entry = entry_from(row, *stream)?;
            check_listed(&digests, *owner, &entry.envelope)?;
            after = to_db(entry.seq);
        }
        if (rows.len() as i64) < CUT_CHECK_PAGE {
            return Ok(());
        }
    }
}

/// The columns that [`invitation_from`] reads, in order.
const INVITATION_COLUMNS: &str = "v, alg, sender_id, recipient_id, stream_id, invitation_id, \
    device, kem_ct, ciphertext, sig";

fn invitation_from(row: &Row) -> Result<Invitation, StorageError> {
    stored_invitation(
        row.get(0),
        row.get(1),
        [
            row.get(2),
            row.get(3),
            row.get(4),
            row.get(5),
            row.get(6),
            row.get(7),
            row.get(8),
            row.get(9),
        ],
    )
}

/// The one invitation that `condition` selects, if any.
async fn invitation_where(
    client: &impl deadpool_postgres::GenericClient,
    condition: &str,
    parameters: &[&(dyn tokio_postgres::types::ToSql + Sync)],
) -> Result<Option<Invitation>, StorageError> {
    client
        .query_opt(
            &format!("SELECT {INVITATION_COLUMNS} FROM invitations WHERE {condition}"),
            parameters,
        )
        .await
        .map_err(backend)?
        .map(|row| invitation_from(&row))
        .transpose()
}

async fn store_usage(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
    usage: Usage,
) -> Result<(), StorageError> {
    client
        .execute(
            "UPDATE accounts SET stored_bytes = $2, window_start = $3, window_ops = $4
             WHERE account_id = $1",
            &[
                &account.as_bytes().as_slice(),
                &time_to_db(usage.bytes),
                &time_to_db(usage.window_start),
                &time_to_db(usage.window_ops),
            ],
        )
        .await
        .map_err(backend)?;
    Ok(())
}

async fn roster_from(
    client: &impl deadpool_postgres::GenericClient,
    owner: &SyncAccountId,
    stream: &StreamId,
) -> Result<Option<RosterChain>, StorageError> {
    let (owner_bytes, stream_bytes) = (owner.as_bytes().as_slice(), stream.as_bytes().as_slice());
    let Some(row) = client
        .query_opt(
            "SELECT head, head_hash FROM rosters WHERE owner_id = $1 AND stream_id = $2",
            &[&owner_bytes, &stream_bytes],
        )
        .await
        .map_err(backend)?
    else {
        return Ok(None);
    };
    let head: i64 = row.get(0);
    let entries = client
        .query(
            "SELECT v, idx, prev, device, record, sig FROM roster_entries
             WHERE owner_id = $1 AND stream_id = $2 AND idx <= $3 ORDER BY idx",
            &[&owner_bytes, &stream_bytes, &head],
        )
        .await
        .map_err(backend)?
        .iter()
        .map(|row| roster_entry_from(row, *owner, *stream))
        .collect::<Result<Vec<_>, _>>()?;
    resumed_roster(*owner, *stream, head, row.get(1), &entries).map(Some)
}

async fn roster_entry_at(
    client: &impl deadpool_postgres::GenericClient,
    owner: &SyncAccountId,
    stream: &StreamId,
    index: Sequence,
) -> Result<Option<RosterEntry>, StorageError> {
    client
        .query_opt(
            "SELECT v, idx, prev, device, record, sig FROM roster_entries
             WHERE owner_id = $1 AND stream_id = $2 AND idx = $3",
            &[
                &owner.as_bytes().as_slice(),
                &stream.as_bytes().as_slice(),
                &to_db(index),
            ],
        )
        .await
        .map_err(backend)?
        .map(|row| roster_entry_from(&row, *owner, *stream))
        .transpose()
}

fn roster_entry_from(
    row: &Row,
    owner: SyncAccountId,
    stream: StreamId,
) -> Result<RosterEntry, StorageError> {
    stored_roster_entry(
        owner,
        stream,
        row.get(0),
        row.get(1),
        [row.get(2), row.get(3), row.get(4), row.get(5)],
    )
}

/// Uses up a challenge, so it authorizes this transaction and no other.
async fn consume(
    client: &impl deadpool_postgres::GenericClient,
    authorization: &ChallengeUse,
) -> Result<(), StorageError> {
    let consumed = client
        .execute(
            "DELETE FROM challenges WHERE challenge = $1 AND expires_at > $2",
            &[
                &authorization.challenge.as_bytes().as_slice(),
                &time_to_db(authorization.now),
            ],
        )
        .await
        .map_err(backend)?;
    if consumed == 0 {
        return Err(StorageError::InvalidChallenge);
    }
    Ok(())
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
        .map_or(Ok(None), |row| {
            certified_device(*device, row.get(0), row.get(1))
        })
}

async fn device_key_from(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
    device: &DeviceId,
) -> Result<Option<DeviceKey>, StorageError> {
    client
        .query_opt(
            "SELECT device_key FROM devices WHERE account_id = $1 AND device_id = $2",
            &[
                &account.as_bytes().as_slice(),
                &device.as_bytes().as_slice(),
            ],
        )
        .await
        .map_err(backend)?
        .map(|row| Ok(DeviceKey::from_bytes(fixed(row.get(0))?)))
        .transpose()
}

/// Gives a device that a device list enrolled, with no certificate, the
/// certificate of `device` if its key is the same. Returns whether it did.
async fn certify_listed_device(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
    device: &Device,
) -> Result<bool, StorageError> {
    let certified = client
        .execute(
            "UPDATE devices SET certificate = $4
             WHERE account_id = $1 AND device_id = $2 AND device_key = $3
                AND octet_length(certificate) = 0",
            &[
                &account.as_bytes().as_slice(),
                &device.device_id.as_bytes().as_slice(),
                &device.device_key.as_bytes().as_slice(),
                &device.certificate.as_bytes().as_slice(),
            ],
        )
        .await
        .map_err(backend)?;
    Ok(certified == 1)
}

async fn device_list_from(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
) -> Result<Option<DeviceListChain>, StorageError> {
    let account_bytes = account.as_bytes().as_slice();
    let Some(row) = client
        .query_opt(
            "SELECT a.account_key, l.head, l.head_hash
             FROM device_lists l JOIN accounts a ON a.account_id = l.account_id
             WHERE l.account_id = $1",
            &[&account_bytes],
        )
        .await
        .map_err(backend)?
    else {
        return Ok(None);
    };
    let (account_key, head, head_hash): (Vec<u8>, i64, Vec<u8>) =
        (row.get(0), row.get(1), row.get(2));
    let entries = client
        .query(
            "SELECT v, idx, prev, record, sig FROM device_list_entries
             WHERE account_id = $1 AND idx <= $2 ORDER BY idx",
            &[&account_bytes, &head],
        )
        .await
        .map_err(backend)?
        .iter()
        .map(|row| device_list_entry_from(row, *account))
        .collect::<Result<Vec<_>, _>>()?;
    resumed_device_list(
        AccountKey::from_bytes(fixed(account_key)?),
        head,
        head_hash,
        &entries,
    )
    .map(Some)
}

async fn device_list_entry_at(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
    index: Sequence,
) -> Result<Option<DeviceListEntry>, StorageError> {
    client
        .query_opt(
            "SELECT v, idx, prev, record, sig FROM device_list_entries
             WHERE account_id = $1 AND idx = $2",
            &[&account.as_bytes().as_slice(), &to_db(index)],
        )
        .await
        .map_err(backend)?
        .map(|row| device_list_entry_from(&row, *account))
        .transpose()
}

fn device_list_entry_from(
    row: &Row,
    account: SyncAccountId,
) -> Result<DeviceListEntry, StorageError> {
    stored_device_list_entry(
        account,
        row.get(0),
        row.get(1),
        [row.get(2), row.get(3), row.get(4)],
    )
}

/// Enrolls the device that a device list entry adds, if the relay does not
/// know it, with the key the entry gives and no certificate. The caller
/// holds the account's row lock.
async fn enroll_listed_device(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
    device: &DeviceId,
    key: &DeviceKey,
) -> Result<(), StorageError> {
    if let Some(known) = device_key_from(client, account, device).await? {
        return if known == *key {
            Ok(())
        } else {
            Err(StorageError::IdentityConflict)
        };
    }
    // As for a registration from a record, after the account's row lock.
    let key_bytes = key.as_bytes();
    let key_lock = i32::from_be_bytes([key_bytes[0], key_bytes[1], key_bytes[2], key_bytes[3]]);
    client
        .execute(
            "SELECT pg_advisory_xact_lock($1, $2)",
            &[&DEVICE_KEY_LOCK, &key_lock],
        )
        .await
        .map_err(backend)?;
    let elsewhere: bool = client
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM devices WHERE device_key = $2 AND account_id <> $1)",
            &[&account.as_bytes().as_slice(), &key_bytes.as_slice()],
        )
        .await
        .map_err(backend)?
        .get(0);
    if elsewhere {
        return Err(StorageError::IdentityConflict);
    }
    let added = client
        .execute(
            "INSERT INTO devices (account_id, device_id, device_key, certificate)
             VALUES ($1, $2, $3, $4) ON CONFLICT (account_id, device_id) DO NOTHING",
            &[
                &account.as_bytes().as_slice(),
                &device.as_bytes().as_slice(),
                &key_bytes.as_slice(),
                &NO_CERTIFICATE,
            ],
        )
        .await
        .map_err(backend)?;
    // A join of the same device ID may have committed since the lookup.
    if added == 0 && device_key_from(client, account, device).await? != Some(*key) {
        return Err(StorageError::IdentityConflict);
    }
    Ok(())
}

/// Whether the device row `d` signs for its account: one that the account's
/// device list has added, whatever its state; for an account with no list,
/// one with a certificate (docs/sync-wire-protocol.md, "Push checks").
const SIGNS: &str =
    "CASE WHEN EXISTS (SELECT 1 FROM device_lists l WHERE l.account_id = d.account_id)
    THEN EXISTS (SELECT 1 FROM device_list_devices x
        WHERE x.account_id = d.account_id AND x.device_id = d.device_id)
    ELSE octet_length(d.certificate) > 0 END";

const DEVICE_CUT_WHERE: &str =
    "owner_id = $1 AND stream_id = $2 AND account_id = $3 AND device_id = $4";

/// The head of `account`'s device list, or 0 if it has none.
async fn device_list_head(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
) -> Result<i64, StorageError> {
    Ok(client
        .query_opt(
            "SELECT head FROM device_lists WHERE account_id = $1",
            &[&account.as_bytes().as_slice()],
        )
        .await
        .map_err(backend)?
        .map_or(0, |row| row.get(0)))
}

/// The hash and the number of digests of the manifest in `table` that
/// `condition` selects.
async fn stored_count(
    client: &impl deadpool_postgres::GenericClient,
    table: &str,
    condition: &str,
    parameters: &[&(dyn tokio_postgres::types::ToSql + Sync)],
) -> Result<Option<(Vec<u8>, i64)>, StorageError> {
    Ok(client
        .query_opt(
            &format!(
                "SELECT manifest_hash, octet_length(digests)::BIGINT / 32 FROM {table}
                 WHERE {condition}"
            ),
            parameters,
        )
        .await
        .map_err(backend)?
        .map(|row| (row.get(0), row.get(1))))
}

/// The number of digests of the manifest in `table` that `condition`
/// selects with `key`, numbered from `$3`, and up to `limit` of them after
/// the first `after`.
async fn digest_page(
    client: &impl deadpool_postgres::GenericClient,
    table: &str,
    condition: &str,
    key: &[&(dyn tokio_postgres::types::ToSql + Sync)],
    after: u64,
    limit: u32,
) -> Result<Option<(u64, Vec<EnvelopeDigest>)>, StorageError> {
    // Past the end, substring returns nothing.
    let start = time_to_db(after.saturating_mul(32).saturating_add(1));
    let length = i64::from(limit) * 32;
    let mut parameters: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = vec![&start, &length];
    parameters.extend_from_slice(key);
    client
        .query_opt(
            &format!(
                "SELECT octet_length(digests)::BIGINT / 32,
                    substring(digests FROM LEAST($1::BIGINT, 2147483647)::INT FOR ($2::BIGINT)::INT)
                 FROM {table} WHERE {condition}"
            ),
            &parameters,
        )
        .await
        .map_err(backend)?
        .map(|row| {
            let digests: Vec<u8> = row.get(1);
            Ok((count_from_db(row.get(0)), digests_from_db(&digests)?))
        })
        .transpose()
}

async fn device_manifest_from(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
    device: &DeviceId,
) -> Result<Option<StoredManifest>, StorageError> {
    Ok(client
        .query_opt(
            "SELECT manifest_hash, digests FROM device_manifests
             WHERE account_id = $1 AND device_id = $2",
            &[
                &account.as_bytes().as_slice(),
                &device.as_bytes().as_slice(),
            ],
        )
        .await
        .map_err(backend)?
        .map(|row| (row.get(0), row.get(1))))
}

async fn device_cut_manifest_from(
    client: &impl deadpool_postgres::GenericClient,
    owner: &SyncAccountId,
    stream: &StreamId,
    account: &SyncAccountId,
    device: &DeviceId,
) -> Result<Option<StoredManifest>, StorageError> {
    Ok(client
        .query_opt(
            &format!(
                "SELECT manifest_hash, digests FROM device_cut_manifests WHERE {DEVICE_CUT_WHERE}"
            ),
            &[
                &owner.as_bytes().as_slice(),
                &stream.as_bytes().as_slice(),
                &account.as_bytes().as_slice(),
                &device.as_bytes().as_slice(),
            ],
        )
        .await
        .map_err(backend)?
        .map(|row| (row.get(0), row.get(1))))
}

/// Refuses a device's removal unless its stored device manifest has the
/// removal's count and hash and, unless the removal is returned, lists every
/// envelope whose `device` is that device in every stream the account owns.
async fn check_device_manifest(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
    device: &DeviceId,
    count: u64,
    hash: &ManifestHash,
    check: RemovalCheck,
) -> Result<(), StorageError> {
    let digests = manifest_matching(
        device_manifest_from(client, account, device).await?,
        count,
        hash,
    )?;
    if check == RemovalCheck::Returned {
        return Ok(());
    }
    let rows = client
        .query(
            "SELECT seq, op_id, v, key_epoch, device, ciphertext, sig, stream_id FROM entries
             WHERE account_id = $1 AND device = $2",
            &[
                &account.as_bytes().as_slice(),
                &device.as_bytes().as_slice(),
            ],
        )
        .await
        .map_err(backend)?;
    for row in &rows {
        let entry = entry_from(row, StreamId::from_bytes(fixed(row.get(7))?))?;
        check_listed(&digests, *account, &entry.envelope)?;
    }
    Ok(())
}

/// Refuses a device cut unless its stored device cut manifest has the cut's
/// count and hash and, unless the device cut is returned, lists every
/// envelope in the stream that the cut's device signed, with the key that
/// its account gives it.
async fn check_device_cut(
    client: &impl deadpool_postgres::GenericClient,
    owner: &SyncAccountId,
    stream: &StreamId,
    cut: &RosterDeviceCut,
    check: RemovalCheck,
) -> Result<(), StorageError> {
    let (account, device) = (cut.account_id, cut.device_id);
    let digests = manifest_matching(
        device_cut_manifest_from(client, owner, stream, &account, &device).await?,
        cut.count,
        &cut.manifest_hash,
    )?;
    if check == RemovalCheck::Returned {
        return Ok(());
    }
    let key: Option<Vec<u8>> = client
        .query_opt(
            &format!(
                "SELECT d.device_key FROM devices d
                 WHERE d.account_id = $1 AND d.device_id = $2 AND {SIGNS}"
            ),
            &[
                &account.as_bytes().as_slice(),
                &device.as_bytes().as_slice(),
            ],
        )
        .await
        .map_err(backend)?
        .map(|row| row.get(0));
    // With no key, no envelope is the device's signature.
    let Some(key) = key else {
        return Ok(());
    };
    let key = DeviceKey::from_bytes(fixed(key)?);
    let rows = client
        .query(
            "SELECT seq, op_id, v, key_epoch, device, ciphertext, sig FROM entries
             WHERE account_id = $1 AND stream_id = $2 AND device = $3",
            &[
                &owner.as_bytes().as_slice(),
                &stream.as_bytes().as_slice(),
                &device.as_bytes().as_slice(),
            ],
        )
        .await
        .map_err(backend)?;
    for row in &rows {
        let envelope = entry_from(row, *stream)?.envelope;
        if signed_by(*owner, &envelope, &key) {
            check_listed(&digests, *owner, &envelope)?;
        }
    }
    Ok(())
}

async fn key_bundle_from(
    client: &impl deadpool_postgres::GenericClient,
    account: &SyncAccountId,
) -> Result<Option<KeyBundle>, StorageError> {
    client
        .query_opt(
            "SELECT a.account_key, b.person_id, b.bundle_keys, b.device_id, b.device_key,
                    b.certificate, b.sig
             FROM key_bundles b JOIN accounts a ON a.account_id = b.account_id
             WHERE b.account_id = $1",
            &[&account.as_bytes().as_slice()],
        )
        .await
        .map_err(backend)?
        .map(|row| stored_bundle(*account, (0..7).map(|index| row.get(index)).collect()))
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

/// Two accounts cannot share a keyring stream; the IDs are derived, so a
/// clash means conflicting registrations.
fn conflict_or_backend(error: tokio_postgres::Error) -> StorageError {
    if error.code() == Some(&SqlState::UNIQUE_VIOLATION) {
        StorageError::IdentityConflict
    } else {
        backend(error)
    }
}
