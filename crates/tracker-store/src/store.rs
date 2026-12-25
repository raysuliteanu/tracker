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
        PEOPLE_REMOVED_SCHEMA, PEOPLE_SCHEMA, RECURRENCE_SCHEMA, TASK_CREATOR_SCHEMA, VIEW_SCHEMA,
    },
};

// Version 27 refolds to keep each task's creator: the actor of its first
// task.create.
// Version 26 keeps the envelope of each op applied in an own stream that is
// not shared, and reads those streams once again to find them.
// Version 25 records the signing device and digest of each envelope, and
// reads once the streams that an earlier version pulled.
// Version 24 adds removing a device: device lists, their proposals and
// manifests, device cuts on rosters and their manifests, device change
// intents, the report of this device's removal, and device names.
// Version 23 refolds for member.remove, and shows removed people.
// Version 22 adds removing a member: removals, cuts and their manifests,
// members added again, removal intents, saved key updates, and ops that a
// cut rejected after they were applied.
// Version 21 adds the state of sharing: rosters, shared projects, kept
// envelopes, signers, key bundles, other accounts' devices, invitations,
// project aliases, and the people view.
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
const SCHEMA_VERSION: u32 = 27;

/// The DDL that brings a store to each version, in order. A store below a
/// version runs its steps. Versions with no step only refold. Never edit a
/// released step; add a version.
const MIGRATIONS: &[(u32, &str)] = &[
    (2, LOG_SCHEMA),
    (3, VIEW_SCHEMA),
    (4, FTS_SCHEMA),
    (5, DEPENDENCY_SCHEMA),
    (6, RECURRENCE_SCHEMA),
    (7, OCCURRENCE_SCHEMA),
    (11, NAMES_SCHEMA),
    (12, ENTITY_SCHEMA),
    (13, crate::sync::SYNC_SCHEMA),
    (14, crate::sync::KEYRING_SCHEMA),
    (15, crate::sync::OUTBOX_SCHEMA),
    (16, crate::sync::REJECTED_SCHEMA),
    (17, crate::sync::INBOX_SCHEMA),
    (18, crate::sync::QUARANTINE_SCHEMA),
    (19, crate::sync::STATUS_SCHEMA),
    (21, PEOPLE_SCHEMA),
    (21, crate::sharing::SHARING_SCHEMA),
    (22, crate::sharing::REMOVAL_SCHEMA),
    (23, PEOPLE_REMOVED_SCHEMA),
    (24, crate::devices::DEVICE_REMOVAL_SCHEMA),
    (25, crate::envelope_digests::ENVELOPE_DIGEST_SCHEMA),
    (26, crate::envelope_digests::OWN_ENVELOPE_SCHEMA),
    (27, TASK_CREATOR_SCHEMA),
];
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

    /// The schema version this build opens without migrating.
    pub const SCHEMA_VERSION: u32 = SCHEMA_VERSION;

    /// The schema version of the store at `path`, read without creating,
    /// migrating or writing it; `None` if there is no store there.
    pub fn schema_version_at(path: impl AsRef<Path>) -> Result<Option<u32>, Error> {
        let path = path.as_ref();
        if !path.exists() {
            return Ok(None);
        }
        let connection = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(BUSY_TIMEOUT)?;
        Ok(Some(connection.pragma_query_value(
            None,
            "user_version",
            |row| row.get(0),
        )?))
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
    for (target, schema) in MIGRATIONS {
        if version < *target {
            transaction.execute_batch(schema)?;
        }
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
    use std::collections::BTreeSet;

    use rusqlite::{Connection, params};
    use tracker_core::{
        AccountId, ActorId, DeviceId, Hlc, MemberInvite, MemberSet, Op, OpId, OpKind,
        ProjectCreate, ProjectId, SyncAccountId, TaskCreate, TaskId, TaskStatus, encode_body, fold,
    };

    use super::{MIGRATIONS, SCHEMA_VERSION};
    use crate::{Error, Store, StorePaths};

    fn op(index: u8, kind: OpKind, body: Vec<u8>) -> Op {
        let device = DeviceId::from_bytes([1; 16]);
        Op {
            id: OpId::from_bytes([index; 16]),
            device,
            actor: ActorId::from_bytes([3; 16]),
            hlc: Hlc::new(u64::from(index), 0, device),
            project: ProjectId::from_bytes([7; 16]),
            kind,
            kind_ver: 1,
            body,
        }
    }

    /// A project with a task, an invited person who accepted, and a person
    /// who was only invited.
    fn history() -> Vec<Op> {
        let person = AccountId::from_bytes([30; 16]);
        let mut ops = vec![
            op(
                1,
                OpKind::ProjectCreate,
                encode_body(&ProjectCreate {
                    name: "YouTube channel".to_owned(),
                    owner: AccountId::from_bytes([3; 16]),
                    key: Some("YT".to_owned()),
                })
                .expect("project should encode"),
            ),
            op(
                2,
                OpKind::TaskCreate,
                encode_body(&TaskCreate {
                    number: Some(1),
                    task: TaskId::from_bytes([20; 16]),
                    title: "Cut the trailer".to_owned(),
                    notes: None,
                    status: TaskStatus::Pending,
                    due: None,
                    priority: None,
                    labels: BTreeSet::from(["video".to_owned()]),
                    assignee: Some(person),
                    created: 2,
                    started: None,
                    completed: None,
                    explicit_position: None,
                    recurrence: None,
                })
                .expect("task should encode"),
            ),
            op(
                3,
                OpKind::MemberInvite,
                encode_body(&MemberInvite {
                    person,
                    account: SyncAccountId::from_bytes([31; 32]),
                })
                .expect("invite should encode"),
            ),
            op(
                4,
                OpKind::MemberSet,
                encode_body(&MemberSet {
                    person,
                    name: Some("Dana".to_owned()),
                    left: None,
                })
                .expect("member.set should encode"),
            ),
            op(
                5,
                OpKind::MemberInvite,
                encode_body(&MemberInvite {
                    person: AccountId::from_bytes([32; 16]),
                    account: SyncAccountId::from_bytes([33; 32]),
                })
                .expect("invite should encode"),
            ),
        ];
        // Another person created the task, so a refold must keep its creator.
        ops[1].actor = ActorId::from_bytes([30; 16]);
        ops
    }

    /// Builds a store as `version` left it, with data in every table that
    /// version had, through the same steps that `migrate` runs.
    fn store_at(path: &std::path::Path, version: u32, ops: &[Op]) {
        let connection = Connection::open(path).expect("open");
        for (target, schema) in MIGRATIONS {
            if *target <= version {
                connection.execute_batch(schema).expect("schema step");
            }
        }
        if version >= 2 {
            for op in ops {
                connection
                    .execute(
                        "INSERT INTO ops (id, device, actor, wall_ms, counter, project, kind,
                                          kind_ver, body, received_at, origin)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 9, 'local')",
                        params![
                            op.id.to_string(),
                            op.device.to_string(),
                            op.actor.to_string(),
                            i64::try_from(op.hlc.wall_ms()).expect("wall_ms"),
                            op.hlc.counter(),
                            op.project.to_string(),
                            op.kind.as_str(),
                            op.kind_ver,
                            op.body,
                        ],
                    )
                    .expect("op");
            }
            connection
                .execute(
                    "INSERT INTO outbox (op_id, created_at) VALUES (?1, 9)",
                    [ops[4].id.to_string()],
                )
                .expect("outbox");
        }
        let at_least = |step: u32, sql: &str| {
            if version >= step {
                connection.execute_batch(sql).expect(sql);
            }
        };
        at_least(
            13,
            "INSERT INTO sync_enrollment (singleton, relay, account_id, account_key,
                keyring_stream, device_key, certificate, secret_backend, state)
             VALUES (1, 'https://relay.example', zeroblob(32), zeroblob(32), zeroblob(32),
                zeroblob(32), zeroblob(64), 'file', 'enrolled');
             INSERT INTO sync_streams (stream, kind, cursor, cursor_op)
             VALUES (zeroblob(32), 'keyring', 1, zeroblob(32)),
                    (x'5151515151515151515151515151515151515151515151515151515151515151',
                     'project', 4, zeroblob(32));",
        );
        at_least(
            14,
            "INSERT INTO sync_keyring (record_id, seq, envelope) VALUES (zeroblob(32), 1, '{}');",
        );
        at_least(15, "UPDATE outbox SET envelope = '{\"sealed\":5}';");
        at_least(
            16,
            "INSERT INTO sync_rejected (stream, seq, envelope, reason, received_at)
             VALUES (zeroblob(32), 2, '{}', 'not applicable', 9);",
        );
        at_least(
            17,
            "UPDATE sync_enrollment SET inbox = '07070707-0707-0707-0707-070707070707';",
        );
        at_least(
            18,
            "INSERT INTO sync_quarantine (stream, seq, op_id, wall_ms, op)
             VALUES (zeroblob(32), 3, 'future', 1, x'00');
             INSERT INTO accepted_future (op_id) VALUES ('accepted');",
        );
        at_least(
            19,
            "INSERT INTO sync_status (singleton, last_success) VALUES (1, 9);",
        );
        at_least(
            21,
            "INSERT INTO sync_roster_entries (owner, stream, idx, epoch, entry)
             VALUES (zeroblob(32), x'3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c',
                     1, 1, '{\"index\":1}');
             INSERT INTO sync_roster_members
                (owner, stream, account, account_key, person, from_epoch, idx)
             VALUES (zeroblob(32), x'3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c',
                     zeroblob(32), zeroblob(32), '03030303-0303-0303-0303-030303030303', 1, 1);
             INSERT INTO sync_kept_envelopes (op_id, stream, envelope)
             VALUES ('05050505-0505-0505-0505-050505050505', zeroblob(32), '{\"key_epoch\":1}');",
        );
        at_least(
            22,
            "INSERT INTO sync_roster_entries (owner, stream, idx, epoch, entry)
             VALUES (zeroblob(32), x'3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c',
                     2, 1, '{\"index\":2}');
             INSERT INTO sync_roster_cuts (owner, stream, idx, epoch, count, manifest_hash)
             VALUES (zeroblob(32), x'3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c',
                     2, 1, 0, zeroblob(32));",
        );
        // A read that version 25 began, before the stream was pulled on.
        at_least(
            25,
            "INSERT INTO sync_envelope_digest_reads (stream, until, seq, seq_op)
             VALUES (x'5151515151515151515151515151515151515151515151515151515151515151',
                     2, 1, zeroblob(32));",
        );
        connection
            .pragma_update(None, "user_version", version)
            .expect("version");
    }

    fn count(store: &Store, table: &str) -> i64 {
        store
            .connection()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("count")
    }

    #[test]
    fn every_earlier_version_migrates_with_its_data() {
        let ops = history();
        let expected = fold(&ops).expect("history should fold");
        assert_eq!(expected.people.len(), 2, "the history has two people");
        assert_eq!(
            expected.creator(TaskId::from_bytes([20; 16])),
            Some(AccountId::from_bytes([30; 16]))
        );
        for version in 0..SCHEMA_VERSION {
            let temp = tempfile::tempdir().expect("temp directory");
            let path = temp.path().join("tracker.sqlite3");
            store_at(&path, version, &ops);

            let store = Store::open(&path)
                .unwrap_or_else(|error| panic!("version {version} should migrate: {error}"));

            let migrated: u32 = store
                .connection()
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .expect("version");
            assert_eq!(migrated, SCHEMA_VERSION);
            for table in [
                "sync_roster_added_again",
                "sync_roster_removals",
                "sync_cut_digests",
                "sync_removal_reports",
                "sync_outgoing_removals",
                "sync_outgoing_key_updates",
                "sync_cut_rejected",
                "sync_device_lists",
                "sync_device_list_entries",
                "sync_device_list_proposals",
                "sync_device_manifest_digests",
                "sync_device_removal_reports",
                "sync_device_change_intents",
                "sync_device_names",
                "sync_roster_device_cuts",
                "sync_device_cut_digests",
                "sync_envelope_digests",
                "sync_own_envelopes",
            ] {
                assert_eq!(count(&store, table), 0, "{table} starts empty");
            }
            for (table, rows) in [
                (
                    "sync_roster_entries",
                    i64::from(version >= 21) + i64::from(version >= 22),
                ),
                ("sync_roster_members", i64::from(version >= 21)),
                ("sync_kept_envelopes", i64::from(version >= 21)),
                ("sync_roster_cuts", i64::from(version >= 22)),
            ] {
                assert_eq!(
                    count(&store, table),
                    rows,
                    "{table} after version {version}"
                );
            }
            if version >= 21 {
                let entries = store
                    .roster_entries(SyncAccountId::from_bytes([0; 32]), &[60; 32])
                    .expect("entries");
                assert_eq!(
                    entries.len(),
                    1 + usize::from(version >= 22),
                    "version {version} keeps its roster"
                );
                assert_eq!(
                    store
                        .kept_envelopes_at_epoch(&[0; 32], 1)
                        .expect("kept")
                        .len(),
                    1
                );
            }
            for table in [
                "sync_shared_projects",
                "sync_roster_proposals",
                "sync_signers",
                "sync_key_bundles",
                "sync_key_bundle_keys",
                "sync_devices",
                "sync_outgoing_invitations",
                "sync_incoming_invitations",
                "project_aliases",
            ] {
                assert_eq!(count(&store, table), 0, "{table} starts empty");
            }
            if version < 2 {
                assert!(store.all_ops().expect("ops").is_empty());
                continue;
            }
            assert_eq!(store.all_ops().expect("ops"), ops, "version {version}");
            assert_eq!(
                store.load_view().expect("view"),
                expected,
                "version {version} refolds, people included"
            );
            assert_eq!(count(&store, "outbox"), 1, "version {version}");
            let expected_rows = [
                (13, "sync_enrollment"),
                (14, "sync_keyring"),
                (16, "sync_rejected"),
                (18, "sync_quarantine"),
                (18, "accepted_future"),
                (19, "sync_status"),
            ];
            for (since, table) in expected_rows {
                assert_eq!(
                    count(&store, table),
                    i64::from(version >= since),
                    "{table} after version {version}"
                );
            }
            assert_eq!(count(&store, "sync_streams"), 2 * i64::from(version >= 13));
            // The streams that version 13 pulled are read once again; from
            // version 25, only the project stream.
            let reads = store.digest_reads().expect("reads");
            let expected_reads: &[[u8; 32]] = match version {
                0..13 => &[],
                13..25 => &[[0; 32], [0x51; 32]],
                _ => &[[0x51; 32]],
            };
            assert_eq!(
                reads.iter().map(|read| read.stream).collect::<Vec<_>>(),
                expected_reads,
                "version {version}"
            );
            if version >= 26 {
                // No later version reads again: the read version 25 began
                // goes on where it was.
                assert!(
                    reads.iter().all(|read| read.seq == 1 && read.until == 2),
                    "version {version} keeps its read: {reads:?}"
                );
            } else {
                assert!(
                    reads.iter().all(|read| read.seq == 0
                        && read.op.is_none()
                        && read.until == if read.stream == [0; 32] { 1 } else { 4 }),
                    "version {version} reads each stream from the start to its cursor: {reads:?}"
                );
            }
            if version >= 15 {
                assert_eq!(
                    store.outbox().expect("outbox")[0].envelope.as_deref(),
                    Some("{\"sealed\":5}")
                );
            }
            if version >= 17 {
                assert_eq!(
                    store.account_inbox().expect("inbox"),
                    Some(ProjectId::from_bytes([7; 16]))
                );
            }
        }
    }

    #[test]
    fn a_store_newer_than_this_version_is_refused_and_left_alone() {
        let temp = tempfile::tempdir().expect("temp directory");
        let path = temp.path().join("tracker.sqlite3");
        drop(Store::open(&path).expect("store should open"));
        let connection = Connection::open(&path).expect("open");
        connection
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .expect("version");
        drop(connection);

        match Store::open(&path) {
            Err(Error::UnsupportedSchemaVersion { found, supported }) => {
                assert_eq!((found, supported), (SCHEMA_VERSION + 1, SCHEMA_VERSION));
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        let connection = Connection::open(&path).expect("open");
        let version: u32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("version");
        assert_eq!(version, SCHEMA_VERSION + 1);
    }

    #[test]
    fn schema_version_at_reads_without_creating_or_migrating() {
        let temp = tempfile::tempdir().expect("temp directory");
        let path = temp.path().join("tracker.sqlite3");
        assert_eq!(Store::schema_version_at(&path).expect("read"), None);
        assert!(!path.exists(), "nothing is created");

        drop(Store::open(&path).expect("store should open"));
        Connection::open(&path)
            .expect("open")
            .pragma_update(None, "user_version", SCHEMA_VERSION - 1)
            .expect("version");
        assert_eq!(
            Store::schema_version_at(&path).expect("read"),
            Some(SCHEMA_VERSION - 1)
        );
        assert_eq!(
            Store::schema_version_at(&path).expect("read"),
            Some(SCHEMA_VERSION - 1),
            "not migrated"
        );
    }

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
        assert_eq!(version, SCHEMA_VERSION);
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
