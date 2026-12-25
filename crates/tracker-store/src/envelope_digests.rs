//! The signing device and digest of each envelope that this device commits
//! from a pull or pushes, in every stream it reads (encryption
//! specification, "The device manifest"), so that a device manifest or a
//! device cut is built without reading every stream again. A stream that an
//! earlier version pulled is read once from sequence 0 for the envelopes it
//! committed then; a read in progress is kept here so that it resumes.
//!
//! In the account's own streams that are not shared, the envelope that each
//! applied op came in is kept as well, so that a device removal can judge
//! the op again ("What the account's own devices accept").

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, params};
use tracker_core::{DeviceId, OpId, SyncAccountId};

use crate::{Error, Store, log::to_i64, sync::fixed};

/// The device that signed one envelope, the header's `device`, and the
/// envelope's `envelope_digest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvelopeSigner {
    pub device: DeviceId,
    pub digest: [u8; 32],
}

/// The envelope that an applied op came in, in an own stream that is not
/// shared: its signing device, its `envelope_digest` and its JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnEnvelope {
    pub op: OpId,
    pub device: DeviceId,
    pub digest: [u8; 32],
    pub envelope: String,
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
    /// sequence `seq` with wire op ID `op`, in one transaction, with the
    /// envelopes of the applied ops that it found. The read is finished, and
    /// forgotten, once it reaches the sequence it reads to.
    pub fn record_digest_read_page(
        &self,
        stream: &[u8; 32],
        signers: &[EnvelopeSigner],
        own: &[OwnEnvelope],
        seq: u64,
        op: &[u8; 32],
    ) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        insert_signers(&transaction, stream, signers)?;
        for envelope in own {
            insert_own_envelope(&transaction, stream, envelope)?;
        }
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

    /// The ID of every op in the log, so that the one-time read can find
    /// which op an envelope carries from its wire op ID.
    pub fn op_ids(&self) -> Result<Vec<OpId>, Error> {
        let mut statement = self.connection().prepare("SELECT id FROM ops")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(OpId::from(uuid::Uuid::parse_str(&row?)?)))
            .collect()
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

    /// Rejects applied ops of the own streams that are not shared, and
    /// rebuilds the view without them, in one transaction, as a cut rejects
    /// ops: each becomes a rejected record with `reason`, and its op leaves
    /// the log that is read and folded and the outbox. An op is rejected
    /// once every envelope it came in was signed by a device that
    /// `account`'s list removed and whose verified manifest lacks it. A
    /// stream whose one-time read is not finished waits, as does an envelope
    /// whose removed device has no verified manifest. Returns how many were
    /// rejected.
    pub fn reject_unlisted_own_ops(
        &mut self,
        account: SyncAccountId,
        reason: &str,
    ) -> Result<usize, Error> {
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let unlisted: Vec<(String, Vec<u8>, String)> = {
            let mut statement = transaction.prepare(
                "WITH unlisted AS (
                     SELECT o.op_id, o.digest FROM sync_own_envelopes o
                     JOIN sync_device_list_entries e
                       ON e.account = ?1 AND e.device = o.device
                      AND e.record_type = 2 AND e.has_manifest = 1
                     WHERE NOT EXISTS (
                         SELECT 1 FROM sync_device_manifest_digests d
                         WHERE d.account = e.account AND d.idx = e.idx AND d.digest = o.digest)
                 )
                 SELECT o.op_id, o.stream, o.envelope FROM sync_own_envelopes o
                 JOIN unlisted u ON u.op_id = o.op_id AND u.digest = o.digest
                 WHERE o.op_id NOT IN (SELECT op_id FROM sync_cut_rejected)
                   AND o.stream NOT IN (SELECT stream FROM sync_shared_projects)
                   AND o.stream NOT IN (SELECT stream FROM sync_envelope_digest_reads)
                   AND NOT EXISTS (
                       SELECT 1 FROM sync_own_envelopes p
                       WHERE p.op_id = o.op_id
                         AND NOT EXISTS (SELECT 1 FROM unlisted v
                                         WHERE v.op_id = p.op_id AND v.digest = p.digest))
                 ORDER BY o.op_id, o.digest",
            )?;
            let rows = statement.query_map([account.as_bytes()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            rows.collect::<Result<_, _>>()?
        };
        let mut rejected = 0;
        for (op, stream, envelope) in unlisted {
            // An op that came in two unlisted envelopes is rejected once.
            let moved = transaction.execute(
                "INSERT OR IGNORE INTO sync_cut_rejected (op_id, stream, envelope, reason)
                 VALUES (?1, ?2, ?3, ?4)",
                params![op, stream, envelope, reason],
            )?;
            if moved == 0 {
                continue;
            }
            transaction.execute("DELETE FROM outbox WHERE op_id = ?1", [&op])?;
            rejected += 1;
        }
        if rejected > 0 {
            crate::view::reindex_and_refold_all(&transaction)?;
        }
        transaction.commit()?;
        Ok(rejected)
    }
}

/// Keeps the envelope that an applied op came in, unless `stream` is
/// shared. One already kept is left alone.
pub(crate) fn insert_own_envelope(
    connection: &rusqlite::Connection,
    stream: &[u8; 32],
    envelope: &OwnEnvelope,
) -> Result<(), Error> {
    connection.execute(
        "INSERT OR IGNORE INTO sync_own_envelopes (op_id, digest, stream, device, envelope)
         SELECT ?1, ?2, ?3, ?4, ?5
         WHERE NOT EXISTS (SELECT 1 FROM sync_shared_projects WHERE stream = ?3)",
        params![
            envelope.op.to_string(),
            envelope.digest,
            stream,
            envelope.device.as_bytes(),
            envelope.envelope
        ],
    )?;
    Ok(())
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

/// An op keeps one row per distinct envelope it came in. A store upgraded
/// from an earlier version reads again, from sequence 0 up to its cursor
/// now, each own project stream that is not shared, to find the envelopes of
/// the ops it had applied; a read that version 25 began starts again.
pub(super) const OWN_ENVELOPE_SCHEMA: &str = r#"
CREATE TABLE sync_own_envelopes (
    op_id TEXT NOT NULL CHECK (length(op_id) = 36),
    digest BLOB NOT NULL CHECK (length(digest) = 32),
    stream BLOB NOT NULL CHECK (length(stream) = 32),
    device BLOB NOT NULL CHECK (length(device) = 16),
    envelope TEXT NOT NULL,
    PRIMARY KEY (op_id, digest)
) WITHOUT ROWID;
CREATE INDEX sync_own_envelopes_device ON sync_own_envelopes (device);
INSERT OR REPLACE INTO sync_envelope_digest_reads (stream, until)
    SELECT stream, cursor FROM sync_streams
    WHERE kind = 'project' AND cursor > 0 AND length(stream) = 32
      AND stream NOT IN (SELECT stream FROM sync_shared_projects);
"#;
