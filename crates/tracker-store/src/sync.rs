//! What the store keeps for sync. Keys and secrets are never stored here; see
//! `tracker-sync`. Identifiers are raw bytes, because this crate does not
//! depend on the protocol or crypto crates.

use rusqlite::{Connection, OptionalExtension, params};

use crate::{Error, Store};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnrollmentState {
    /// Recorded before any request, so an interrupted enrollment resumes
    /// with the same device key instead of creating another.
    Registering,
    Enrolled,
    /// Sync was turned off. Local data, keys and the outbox are kept.
    Disabled,
}

impl EnrollmentState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Registering => "registering",
            Self::Enrolled => "enrolled",
            Self::Disabled => "disabled",
        }
    }

    fn parse(text: &str) -> Result<Self, Error> {
        match text {
            "registering" => Ok(Self::Registering),
            "enrolled" => Ok(Self::Enrolled),
            "disabled" => Ok(Self::Disabled),
            _ => Err(Error::InvalidViewValue("enrollment state")),
        }
    }
}

/// This store's sync account and device, and how to reach the relay. The
/// device signs with the store's own `DeviceId`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrollment {
    /// The relay's HTTPS origin.
    pub relay: String,
    pub account_id: [u8; 32],
    /// The account's public key, pinned at enrollment.
    pub account_key: [u8; 32],
    pub keyring_stream: [u8; 32],
    pub device_key: [u8; 32],
    pub certificate: [u8; 64],
    /// Where the device's secrets are, recorded so it never changes silently.
    pub secret_backend: String,
    pub state: EnrollmentState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Keyring,
    Project,
}

/// How far this store has pulled a stream: the last committed sequence and its
/// op ID, which the relay must still hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamCursor {
    pub stream: [u8; 32],
    pub kind: StreamKind,
    pub seq: u64,
    pub op: Option<[u8; 32]>,
}

impl Store {
    pub fn enrollment(&self) -> Result<Option<Enrollment>, Error> {
        enrollment_from(self.connection())
    }

    /// Records an enrollment before it is sent. Recording the same one again
    /// resumes it; a different one is refused.
    pub fn begin_enrollment(&self, enrollment: &Enrollment) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        if let Some(existing) = enrollment_from(&transaction)? {
            return if existing == *enrollment {
                Ok(())
            } else {
                Err(Error::EnrollmentConflict)
            };
        }
        transaction.execute(
            "INSERT INTO sync_enrollment (
                singleton, relay, account_id, account_key, keyring_stream, device_key,
                certificate, secret_backend, state
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                enrollment.relay,
                enrollment.account_id,
                enrollment.account_key,
                enrollment.keyring_stream,
                enrollment.device_key,
                enrollment.certificate,
                enrollment.secret_backend,
                enrollment.state.as_str(),
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn set_enrollment_state(&self, state: EnrollmentState) -> Result<(), Error> {
        let changed = self
            .connection()
            .execute("UPDATE sync_enrollment SET state = ?1", [state.as_str()])?;
        if changed == 0 {
            return Err(Error::NotEnrolled);
        }
        Ok(())
    }

    pub fn stream_cursor(&self, stream: &[u8; 32]) -> Result<Option<StreamCursor>, Error> {
        self.connection()
            .query_row(
                "SELECT stream, kind, cursor, cursor_op FROM sync_streams WHERE stream = ?1",
                [stream],
                cursor_columns,
            )
            .optional()?
            .map(cursor_from)
            .transpose()
    }

    pub fn stream_cursors(&self) -> Result<Vec<StreamCursor>, Error> {
        let mut statement = self
            .connection()
            .prepare("SELECT stream, kind, cursor, cursor_op FROM sync_streams ORDER BY stream")?;
        let rows = statement.query_map([], cursor_columns)?;
        rows.map(|row| cursor_from(row?)).collect()
    }

    pub fn set_stream_cursor(&self, cursor: &StreamCursor) -> Result<(), Error> {
        set_stream_cursor_to(self.connection(), cursor)
    }
}

pub(crate) fn set_stream_cursor_to(
    connection: &Connection,
    cursor: &StreamCursor,
) -> Result<(), Error> {
    let kind = match cursor.kind {
        StreamKind::Keyring => "keyring",
        StreamKind::Project => "project",
    };
    connection.execute(
        "INSERT INTO sync_streams (stream, kind, cursor, cursor_op) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (stream) DO UPDATE SET cursor = excluded.cursor, cursor_op = excluded.cursor_op",
        params![
            cursor.stream,
            kind,
            crate::log::to_i64(cursor.seq, "cursor")?,
            cursor.op,
        ],
    )?;
    Ok(())
}

type CursorColumns = (Vec<u8>, String, i64, Option<Vec<u8>>);

fn cursor_columns(row: &rusqlite::Row<'_>) -> rusqlite::Result<CursorColumns> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

fn cursor_from((stream, kind, seq, op): CursorColumns) -> Result<StreamCursor, Error> {
    Ok(StreamCursor {
        stream: fixed(stream)?,
        kind: match kind.as_str() {
            "keyring" => StreamKind::Keyring,
            "project" => StreamKind::Project,
            _ => return Err(Error::InvalidViewValue("stream kind")),
        },
        seq: u64::try_from(seq).map_err(|_| Error::ValueOutOfRange("cursor"))?,
        op: op.map(fixed).transpose()?,
    })
}

fn enrollment_from(connection: &Connection) -> Result<Option<Enrollment>, Error> {
    connection
        .query_row(
            "SELECT relay, account_id, account_key, keyring_stream, device_key, certificate,
                    secret_backend, state
             FROM sync_enrollment",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                    row.get::<_, Vec<u8>>(4)?,
                    row.get::<_, Vec<u8>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            },
        )
        .optional()?
        .map(
            |(
                relay,
                account_id,
                account_key,
                keyring_stream,
                device_key,
                certificate,
                backend,
                state,
            )| {
                Ok(Enrollment {
                    relay,
                    account_id: fixed(account_id)?,
                    account_key: fixed(account_key)?,
                    keyring_stream: fixed(keyring_stream)?,
                    device_key: fixed(device_key)?,
                    certificate: fixed(certificate)?,
                    secret_backend: backend,
                    state: EnrollmentState::parse(&state)?,
                })
            },
        )
        .transpose()
}

fn fixed<const N: usize>(bytes: Vec<u8>) -> Result<[u8; N], Error> {
    bytes
        .try_into()
        .map_err(|_| Error::InvalidViewValue("sync identifier length"))
}

/// Replaces the unused M0 placeholder `sync_state`.
pub(super) const SYNC_SCHEMA: &str = r#"
DROP TABLE sync_state;
CREATE TABLE sync_enrollment (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    relay TEXT NOT NULL,
    account_id BLOB NOT NULL,
    account_key BLOB NOT NULL,
    keyring_stream BLOB NOT NULL,
    device_key BLOB NOT NULL,
    certificate BLOB NOT NULL,
    secret_backend TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('registering', 'enrolled', 'disabled')),
    last_success INTEGER,
    last_error TEXT
);
CREATE TABLE sync_streams (
    stream BLOB PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('keyring', 'project')),
    cursor INTEGER NOT NULL CHECK (cursor >= 0),
    cursor_op BLOB,
    CHECK ((cursor = 0) = (cursor_op IS NULL))
);
"#;
