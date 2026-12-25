//! The signing device and digest of each envelope that this device commits
//! from a pull or pushes, in every stream it reads (encryption
//! specification, "The device manifest"), so that a device manifest or a
//! device cut is built without reading every stream again. A stream that an
//! earlier version pulled is read once from sequence 0 for the envelopes it
//! committed then; a read in progress is kept here so that it resumes.

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, params};
use tracker_core::DeviceId;

use crate::{Error, Store, log::to_i64, sync::fixed};

/// The device that signed one envelope, the header's `device`, and the
/// envelope's `envelope_digest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvelopeSigner {
    pub device: DeviceId,
    pub digest: [u8; 32],
}

/// The one-time read of a stream that an earlier version pulled up to
/// sequence `until`, which has recorded the envelopes up to `seq`, whose
/// wire op ID is `op`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DigestRead {
    pub stream: [u8; 32],
    pub until: u64,
    pub seq: u64,
    pub op: Option<[u8; 32]>,
}

impl Store {
    /// Records envelopes of `stream`. One already recorded is left alone.
    pub fn record_envelope_signers(
        &self,
        stream: &[u8; 32],
        signers: &[EnvelopeSigner],
    ) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        insert_signers(&transaction, stream, signers)?;
        transaction.commit()?;
        Ok(())
    }

    /// The digests of the envelopes of `stream` that `device` signed, in
    /// ascending byte order with no repeats.
    pub fn signed_digests(
        &self,
        stream: &[u8; 32],
        device: DeviceId,
    ) -> Result<Vec<[u8; 32]>, Error> {
        let mut statement = self.connection().prepare(
            "SELECT digest FROM sync_envelope_digests
             WHERE stream = ?1 AND device = ?2 ORDER BY digest",
        )?;
        let rows = statement.query_map(params![stream, device.as_bytes()], |row| {
            row.get::<_, Vec<u8>>(0)
        })?;
        rows.map(|row| fixed(row?)).collect()
    }

    /// The digests of the envelopes of any of `streams` that `device`
    /// signed, in ascending byte order with no repeats.
    pub fn signed_digests_in(
        &self,
        streams: &[[u8; 32]],
        device: DeviceId,
    ) -> Result<Vec<[u8; 32]>, Error> {
        let mut digests = BTreeSet::new();
        for stream in streams {
            digests.extend(self.signed_digests(stream, device)?);
        }
        Ok(digests.into_iter().collect())
    }

    /// The one-time reads not yet finished, by stream.
    pub fn digest_reads(&self) -> Result<Vec<DigestRead>, Error> {
        let mut statement = self.connection().prepare(
            "SELECT stream, until, seq, seq_op FROM sync_envelope_digest_reads ORDER BY stream",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<Vec<u8>>>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (stream, until, seq, op) = row?;
            Ok(DigestRead {
                stream: fixed(stream)?,
                until: to_u64(until, "until")?,
                seq: to_u64(seq, "seq")?,
                op: op.map(fixed).transpose()?,
            })
        })
        .collect()
    }

    /// Records a page of the one-time read of `stream`, which ends at
    /// sequence `seq` with wire op ID `op`, in one transaction. The read is
    /// finished, and forgotten, once it reaches the sequence it reads to.
    pub fn record_digest_read_page(
        &self,
        stream: &[u8; 32],
        signers: &[EnvelopeSigner],
        seq: u64,
        op: &[u8; 32],
    ) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        insert_signers(&transaction, stream, signers)?;
        let seq = to_i64(seq, "seq")?;
        transaction.execute(
            "UPDATE sync_envelope_digest_reads SET seq = ?2, seq_op = ?3
             WHERE stream = ?1 AND seq < ?2",
            params![stream, seq, op],
        )?;
        transaction.execute(
            "DELETE FROM sync_envelope_digest_reads WHERE stream = ?1 AND seq >= until",
            [stream],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Whether every envelope of `streams` that this device committed or
    /// pushed is recorded: no one-time read of them is left. The record goes
    /// only as far as each stream was pulled.
    pub fn envelope_signers_complete(&self, streams: &[[u8; 32]]) -> Result<bool, Error> {
        for stream in streams {
            let pending = self
                .connection()
                .query_row(
                    "SELECT 1 FROM sync_envelope_digest_reads WHERE stream = ?1",
                    [stream],
                    |_| Ok(()),
                )
                .optional()?;
            if pending.is_some() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn insert_signers(
    connection: &rusqlite::Connection,
    stream: &[u8; 32],
    signers: &[EnvelopeSigner],
) -> Result<(), Error> {
    let mut insert = connection.prepare(
        "INSERT OR IGNORE INTO sync_envelope_digests (stream, device, digest)
         VALUES (?1, ?2, ?3)",
    )?;
    for signer in signers {
        insert.execute(params![stream, signer.device.as_bytes(), signer.digest])?;
    }
    Ok(())
}

fn to_u64(value: i64, field: &'static str) -> Result<u64, Error> {
    u64::try_from(value).map_err(|_| Error::ValueOutOfRange(field))
}

/// The key orders digests by stream and device, so a manifest is read in
/// ascending order from it. A store upgraded from an earlier version reads
/// again every stream it had pulled, up to its cursor then; what it pulls
/// later is recorded as it commits.
pub(super) const ENVELOPE_DIGEST_SCHEMA: &str = r#"
CREATE TABLE sync_envelope_digests (
    stream BLOB NOT NULL CHECK (length(stream) = 32),
    device BLOB NOT NULL CHECK (length(device) = 16),
    digest BLOB NOT NULL CHECK (length(digest) = 32),
    PRIMARY KEY (stream, device, digest)
) WITHOUT ROWID;
CREATE TABLE sync_envelope_digest_reads (
    stream BLOB PRIMARY KEY CHECK (length(stream) = 32),
    until INTEGER NOT NULL CHECK (until >= 1),
    seq INTEGER NOT NULL DEFAULT 0 CHECK (seq >= 0),
    seq_op BLOB CHECK (length(seq_op) = 32),
    CHECK ((seq = 0) = (seq_op IS NULL))
) WITHOUT ROWID;
INSERT INTO sync_envelope_digest_reads (stream, until)
    SELECT stream, cursor FROM sync_streams WHERE cursor > 0 AND length(stream) = 32;
"#;
