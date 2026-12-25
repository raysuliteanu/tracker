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
    pub(crate) const fn as_str(self) -> &'static str {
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

    /// Marks the enrollment complete and queues every op in the log for
    /// upload, in one transaction, so no history is left behind. Ops the
    /// relay already holds are acknowledged without a copy.
    pub fn complete_enrollment(&self) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        let changed = transaction.execute("UPDATE sync_enrollment SET state = 'enrolled'", [])?;
        if changed == 0 {
            return Err(Error::NotEnrolled);
        }
        transaction.execute(
            "INSERT OR IGNORE INTO outbox (op_id, created_at) SELECT id, received_at FROM ops",
            [],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Records the account's Inbox once the keyring confirms it.
    pub fn set_account_inbox(&self, inbox: tracker_core::ProjectId) -> Result<(), Error> {
        let changed = self
            .connection()
            .execute("UPDATE sync_enrollment SET inbox = ?1", [inbox.to_string()])?;
        if changed == 0 {
            return Err(Error::NotEnrolled);
        }
        Ok(())
    }

    /// The account's Inbox while sync is enabled and the keyring has confirmed
    /// it. The Inbox is then found by this ID, never by name.
    pub fn account_inbox(&self) -> Result<Option<tracker_core::ProjectId>, Error> {
        account_inbox_from(self.connection())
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

/// A keyring record as the relay holds it: the exact sealed envelope, which
/// keeps its content key wrapped. A proposal has no sequence until a pull
/// confirms it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyringEntry {
    pub record_id: [u8; 32],
    pub seq: Option<u64>,
    /// The envelope's JSON.
    pub envelope: String,
}

impl Store {
    /// Confirmed records in sequence order, then proposals.
    pub fn keyring_entries(&self) -> Result<Vec<KeyringEntry>, Error> {
        let mut statement = self.connection().prepare(
            "SELECT record_id, seq, envelope FROM sync_keyring
             ORDER BY seq IS NULL, seq, record_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.map(|row| {
            let (record_id, seq, envelope) = row?;
            Ok(KeyringEntry {
                record_id: fixed(record_id)?,
                seq: seq
                    .map(|seq| u64::try_from(seq).map_err(|_| Error::ValueOutOfRange("seq")))
                    .transpose()?,
                envelope,
            })
        })
        .collect()
    }

    /// Saves a record before it is sent, so a retry sends the same bytes.
    pub fn propose_keyring_entry(&self, record_id: &[u8; 32], envelope: &str) -> Result<(), Error> {
        self.connection().execute(
            "INSERT INTO sync_keyring (record_id, seq, envelope) VALUES (?1, NULL, ?2)",
            params![record_id, envelope],
        )?;
        Ok(())
    }

    /// Forgets a proposal that another device's record made unnecessary.
    pub fn drop_keyring_proposal(&self, record_id: &[u8; 32]) -> Result<(), Error> {
        self.connection().execute(
            "DELETE FROM sync_keyring WHERE record_id = ?1 AND seq IS NULL",
            [record_id],
        )?;
        Ok(())
    }

    /// Stores verified records and the keyring cursor in one transaction. A
    /// record that confirms a proposal replaces it.
    pub fn commit_keyring_page(
        &self,
        entries: &[KeyringEntry],
        cursor: &StreamCursor,
    ) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        for entry in entries {
            let seq = entry
                .seq
                .map(|seq| crate::log::to_i64(seq, "seq"))
                .transpose()?;
            transaction.execute(
                "INSERT INTO sync_keyring (record_id, seq, envelope) VALUES (?1, ?2, ?3)
                 ON CONFLICT (record_id) DO UPDATE SET seq = excluded.seq, envelope = excluded.envelope",
                params![entry.record_id, seq, entry.envelope],
            )?;
        }
        set_stream_cursor_to(&transaction, cursor)?;
        transaction.commit()?;
        Ok(())
    }

    /// Replaces the confirmed keyring with the relay's whole keyring, as after
    /// a repair, in one transaction. Pending proposals are kept.
    pub fn replace_keyring(
        &self,
        entries: &[KeyringEntry],
        cursor: &StreamCursor,
    ) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        transaction.execute("DELETE FROM sync_keyring WHERE seq IS NOT NULL", [])?;
        for entry in entries {
            let seq = entry
                .seq
                .map(|seq| crate::log::to_i64(seq, "seq"))
                .transpose()?;
            transaction.execute(
                "INSERT INTO sync_keyring (record_id, seq, envelope) VALUES (?1, ?2, ?3)
                 ON CONFLICT (record_id) DO UPDATE SET seq = excluded.seq, envelope = excluded.envelope",
                params![entry.record_id, seq, entry.envelope],
            )?;
        }
        set_stream_cursor_to(&transaction, cursor)?;
        transaction.commit()?;
        Ok(())
    }

    /// Forgets a stream's cursor, so the next pull starts from the beginning.
    pub fn reset_stream_cursor(&self, stream: &[u8; 32]) -> Result<(), Error> {
        self.connection().execute(
            "DELETE FROM sync_streams WHERE stream = ?1",
            [stream.as_slice()],
        )?;
        Ok(())
    }

    /// Queues every op in the log for upload again, as a repair does. The
    /// relay answers ops it already holds with the stored entry.
    pub fn requeue_log(&self) -> Result<(), Error> {
        self.connection().execute(
            "INSERT OR IGNORE INTO outbox (op_id, created_at) SELECT id, received_at FROM ops
             WHERE id NOT IN (SELECT op_id FROM sync_cut_rejected)",
            [],
        )?;
        Ok(())
    }

    /// As `requeue_log`, for the ops of projects that are not shared. A
    /// shared project's ops go back to the relay as their kept envelopes, or
    /// through `requeue_ops`, since no device seals another person's op. An
    /// op that a removal rejected stays out, as in `requeue_log`.
    pub fn requeue_unshared_log(&self) -> Result<(), Error> {
        self.connection().execute(
            "INSERT OR IGNORE INTO outbox (op_id, created_at)
             SELECT id, received_at FROM ops
             WHERE project NOT IN (SELECT project FROM sync_shared_projects)
               AND id NOT IN (SELECT op_id FROM sync_cut_rejected)",
            [],
        )?;
        Ok(())
    }

    /// Queues these logged ops for upload again.
    pub fn requeue_ops(&self, ops: &[tracker_core::OpId]) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        for op in ops {
            transaction.execute(
                "INSERT OR IGNORE INTO outbox (op_id, created_at)
                 SELECT id, received_at FROM ops
                 WHERE id = ?1 AND id NOT IN (SELECT op_id FROM sync_cut_rejected)",
                [op.to_string()],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Takes ops out of the outbox without uploading them or keeping their
    /// envelope, as for another account's ops that an earlier repair queued.
    pub fn drop_from_outbox(&self, ops: &[tracker_core::OpId]) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        for op in ops {
            transaction.execute("DELETE FROM outbox WHERE op_id = ?1", [op.to_string()])?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Points the enrollment at another relay, once a repair there succeeded.
    pub fn set_enrollment_relay(&self, relay: &str) -> Result<(), Error> {
        let changed = self
            .connection()
            .execute("UPDATE sync_enrollment SET relay = ?1", [relay])?;
        if changed == 0 {
            return Err(Error::NotEnrolled);
        }
        Ok(())
    }
}

/// A local op waiting to be uploaded, with the envelope it was sealed in once
/// it has been, so a retry sends exactly the same bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEntry {
    pub op: tracker_core::Op,
    pub envelope: Option<String>,
}

impl Store {
    /// Ops still to upload, in log order. Ops in conflict are left out.
    pub fn outbox(&self) -> Result<Vec<OutboxEntry>, Error> {
        let mut envelopes = self
            .connection()
            .prepare("SELECT op_id, envelope FROM outbox WHERE conflict = 0")?;
        let envelopes: std::collections::HashMap<String, Option<String>> = envelopes
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut ops = self.connection().prepare(
            "SELECT ops.id, ops.device, ops.actor, ops.wall_ms, ops.counter, ops.project, ops.kind,
                    ops.kind_ver, ops.body, ops.received_at, ops.origin
             FROM outbox JOIN ops ON ops.id = outbox.op_id
             WHERE outbox.conflict = 0
             ORDER BY ops.wall_ms, ops.counter, ops.device, ops.id",
        )?;
        crate::log::read_ops(&mut ops, [])?
            .into_iter()
            .map(|stored| {
                let envelope = envelopes.get(&stored.op.id.to_string()).cloned().flatten();
                Ok(OutboxEntry {
                    op: stored.op,
                    envelope,
                })
            })
            .collect()
    }

    /// Records the envelope an op was sealed in, before it is sent.
    pub fn set_outbox_envelope(&self, op: tracker_core::OpId, envelope: &str) -> Result<(), Error> {
        self.connection().execute(
            "UPDATE outbox SET envelope = ?2 WHERE op_id = ?1",
            params![op.to_string(), envelope],
        )?;
        Ok(())
    }

    /// Removes ops that the relay has stored. In a shared project the sealed
    /// envelope is kept, with this device as its signer, since it is the
    /// proof of who wrote the op.
    pub fn acknowledge(&self, ops: &[tracker_core::OpId]) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        let signer = crate::sharing::own_signer(&transaction)?;
        for op in ops {
            crate::sharing::keep_pushed(&transaction, *op, signer.as_ref())?;
            transaction.execute("DELETE FROM outbox WHERE op_id = ?1", [op.to_string()])?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Removes ops that the relay held already, under an envelope it stored
    /// before, as when a device that joins again queues its whole log. In a
    /// shared project that envelope is kept, not the one sealed here, which
    /// the relay never stored and so proves nothing; who signed it stays as
    /// the pull recorded it.
    pub fn acknowledge_held(&self, held: &[(tracker_core::OpId, String)]) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        for (op, envelope) in held {
            crate::sharing::keep_held(&transaction, *op, envelope)?;
            transaction.execute("DELETE FROM outbox WHERE op_id = ?1", [op.to_string()])?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Stops retrying an op that will never be sent: the relay holds its ID
    /// with other contents, or the authorship rules of a shared project
    /// refuse it. It stays in the log; the outbox no longer lists or counts
    /// it.
    pub fn mark_outbox_conflict(&self, op: tracker_core::OpId) -> Result<(), Error> {
        self.connection().execute(
            "UPDATE outbox SET conflict = 1 WHERE op_id = ?1",
            [op.to_string()],
        )?;
        Ok(())
    }
}

/// One pulled entry: an op to apply, or the reason it cannot be applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pulled {
    Op(tracker_core::Op),
    /// An authentic op too far ahead of local time, held until released.
    Future(tracker_core::Op),
    Rejected(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PulledRecord {
    pub seq: u64,
    /// The envelope's JSON, kept for a rejected record so that a later
    /// version can evaluate it again.
    pub envelope: String,
    pub content: Pulled,
    /// The account and device that signed the envelope. Stored with the op,
    /// so a shared project can show who uploaded it. Required for an op of a
    /// shared stream; elsewhere `None` stores nothing.
    pub signer: Option<crate::Signer>,
    /// The envelope's `envelope_digest`. In a stream that is not shared, an
    /// applied op keeps it with its envelope and signer, so that a device
    /// removal can judge the op again; `None` keeps nothing.
    pub digest: Option<[u8; 32]>,
}

/// What one pulled page did to the store.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PulledPage {
    pub appended: usize,
    pub quarantined: usize,
    pub rejected: usize,
    /// Received ops that differ from a local or held op with the same ID, or
    /// that another account signed than the kept op's signer.
    pub conflicts: Vec<tracker_core::OpId>,
}

/// The outcome of recent syncs, for `tracker sync status` and the warning
/// that commands print while sync fails.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncStatus {
    /// Unix milliseconds.
    pub last_success: Option<u64>,
    pub last_error: Option<String>,
    /// What the last sync, which otherwise succeeded, waits for, as a shared
    /// project that waits for its owner's device after a removal.
    pub waiting: Option<String>,
}

// A wait is kept in `last_error` behind this prefix, so that recording it
// needs no new column, accepting that a build from before it shows a wait as
// failing; readers here get it only as `waiting`.
const WAITING_PREFIX: &str = "waiting: ";

/// A record the store kept but did not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedRecord {
    pub stream: [u8; 32],
    pub seq: u64,
    pub reason: String,
}

impl Store {
    /// Applies one pulled page and moves the stream's cursor, in one
    /// transaction. New ops are appended and folded into the view. An op
    /// already in the log or held is skipped if it is identical; a different
    /// one is kept as rejected, and the local op is no longer uploaded.
    /// Rejected records are kept with their reason. Each op's signer is
    /// stored, and in a shared project its envelope too, replacing any kept
    /// before on the same stream and by the same account: the relay's copy is
    /// the one that others hold. Another account's envelope for a kept op is
    /// a conflict. An op of a shared stream without a signer is refused,
    /// before anything is written: the signer is what the authorship rules
    /// decided, and the kept envelope and the activity log need it.
    pub fn apply_pulled(
        &mut self,
        records: &[PulledRecord],
        received_at: u64,
        cursor: &StreamCursor,
    ) -> Result<PulledPage, Error> {
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut changed = std::collections::BTreeSet::new();
        let mut page = PulledPage::default();
        let shared = crate::sharing::is_shared_stream(&transaction, &cursor.stream)?;
        if shared
            && records.iter().any(|record| {
                record.signer.is_none() && !matches!(record.content, Pulled::Rejected(_))
            })
        {
            return Err(Error::UnsignedSharedOp);
        }
        apply_records(
            &transaction,
            records,
            received_at,
            &cursor.stream,
            shared,
            &mut page,
            &mut changed,
        )?;
        crate::view::refold_affected(&transaction, changed)?;
        set_stream_cursor_to(&transaction, cursor)?;
        transaction.commit()?;
        Ok(page)
    }
}

/// What `apply_pulled` does with each record of a page of `stream`, in the
/// caller's transaction; the caller refolds `changed`.
pub(crate) fn apply_records(
    transaction: &Connection,
    records: &[PulledRecord],
    received_at: u64,
    stream: &[u8; 32],
    shared: bool,
    page: &mut PulledPage,
    changed: &mut std::collections::BTreeSet<tracker_core::Entity>,
) -> Result<(), Error> {
    {
        let mut existing = transaction.prepare(
            "SELECT id, device, actor, wall_ms, counter, project, kind, kind_ver, body,
                        received_at, origin
                 FROM ops WHERE id = ?1",
        )?;
        let mut reject = transaction.prepare(
            "INSERT OR IGNORE INTO sync_rejected (stream, seq, envelope, reason, received_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        let mut held = transaction.prepare("SELECT op FROM sync_quarantine WHERE op_id = ?1")?;
        for record in records {
            let reason = match &record.content {
                Pulled::Rejected(reason) => reason.clone(),
                Pulled::Op(op) | Pulled::Future(op) => {
                    // Compare before keeping anything: a different op
                    // under a held ID must not touch its signer or
                    // kept envelope.
                    let logged = crate::log::read_ops(&mut existing, [op.id.to_string()])?
                        .into_iter()
                        .next()
                        .map(|stored| stored.op);
                    let differs = match &logged {
                        Some(stored) => stored != op,
                        None => held
                            .query_map([op.id.to_string()], |row| row.get::<_, Vec<u8>>(0))?
                            .map(|cbor| Ok(tracker_core::Op::from_cbor(&cbor?)? != *op))
                            .collect::<Result<Vec<bool>, Error>>()?
                            .contains(&true),
                    };
                    let conflict = if differs {
                        Some("it differs from the local op with its ID")
                    } else if crate::sharing::keep_pulled(
                        transaction,
                        op.id,
                        record,
                        shared,
                        stream,
                    )? == crate::sharing::Kept::OtherAccount
                    {
                        Some("another account signed the op kept with its ID")
                    } else {
                        None
                    };
                    if let Some(reason) = conflict {
                        transaction.execute(
                            "UPDATE outbox SET conflict = 1 WHERE op_id = ?1",
                            [op.id.to_string()],
                        )?;
                        page.conflicts.push(op.id);
                        reason.to_owned()
                    } else {
                        if let (false, Some(digest), Some(signer)) =
                            (shared, record.digest, record.signer)
                        {
                            crate::envelope_digests::insert_own_envelope(
                                transaction,
                                stream,
                                &crate::OwnEnvelope {
                                    op: op.id,
                                    device: signer.device,
                                    digest,
                                    envelope: record.envelope.clone(),
                                },
                            )?;
                        }
                        if matches!(record.content, Pulled::Future(_)) {
                            page.quarantined += transaction.execute(
                                "INSERT OR IGNORE INTO sync_quarantine
                                        (stream, seq, op_id, wall_ms, op)
                                     VALUES (?1, ?2, ?3, ?4, ?5)",
                                params![
                                    stream,
                                    crate::log::to_i64(record.seq, "seq")?,
                                    op.id.to_string(),
                                    crate::log::to_i64(op.hlc.wall_ms(), "wall_ms")?,
                                    op.to_cbor()?,
                                ],
                            )?;
                        } else if logged.is_none() {
                            crate::log::append_op_to(
                                transaction,
                                op,
                                crate::Origin::Remote,
                                received_at,
                            )?;
                            changed.extend(tracker_core::affected_entities(op));
                            page.appended += 1;
                        }
                        continue;
                    }
                }
            };
            reject.execute(params![
                stream,
                crate::log::to_i64(record.seq, "seq")?,
                record.envelope,
                reason,
                crate::log::to_i64(received_at, "received_at")?,
            ])?;
            page.rejected += 1;
        }
    }
    Ok(())
}

impl Store {
    /// Ops held because their clock was too far ahead, oldest first.
    pub fn quarantined(&self) -> Result<Vec<tracker_core::Op>, Error> {
        quarantined_from(self.connection(), None)
    }

    /// Applies held ops that are no longer more than `limit` ms ahead of
    /// `now`, as for any pulled op. Returns how many were released.
    pub fn release_quarantine(&mut self, now: u64, limit: u64) -> Result<usize, Error> {
        self.apply_quarantined(Some(now.saturating_add(limit)), false)
    }

    /// Applies every held op on this device only. The clock ignores accepted
    /// ops while they are still in the future, so one bad clock cannot spread.
    pub fn accept_quarantined(&mut self) -> Result<usize, Error> {
        self.apply_quarantined(None, true)
    }

    fn apply_quarantined(&mut self, until: Option<u64>, accepted: bool) -> Result<usize, Error> {
        let received_at = crate::identity::now_ms();
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let ops = quarantined_from(&transaction, until)?;
        let mut changed = std::collections::BTreeSet::new();
        for op in &ops {
            let known: bool = transaction.query_row(
                "SELECT EXISTS (SELECT 1 FROM ops WHERE id = ?1)",
                [op.id.to_string()],
                |row| row.get(0),
            )?;
            if !known {
                crate::log::append_op_to(&transaction, op, crate::Origin::Remote, received_at)?;
                changed.extend(tracker_core::affected_entities(op));
                if accepted {
                    transaction.execute(
                        "INSERT OR IGNORE INTO accepted_future (op_id) VALUES (?1)",
                        [op.id.to_string()],
                    )?;
                }
            }
            transaction.execute(
                "DELETE FROM sync_quarantine WHERE op_id = ?1",
                [op.id.to_string()],
            )?;
        }
        crate::view::refold_affected(&transaction, changed)?;
        transaction.commit()?;
        Ok(ops.len())
    }

    pub fn sync_status(&self) -> Result<SyncStatus, Error> {
        let row: Option<(Option<i64>, Option<String>)> = self
            .connection()
            .query_row(
                "SELECT last_success, last_error FROM sync_status",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (success, recorded) = row.unwrap_or_default();
        let (last_error, waiting) = match recorded {
            Some(text) => match text.strip_prefix(WAITING_PREFIX) {
                Some(waiting) => (None, Some(waiting.to_owned())),
                None => (Some(text), None),
            },
            None => (None, None),
        };
        Ok(SyncStatus {
            last_success: success
                .map(|ms| u64::try_from(ms).map_err(|_| Error::ValueOutOfRange("last_success")))
                .transpose()?,
            last_error,
            waiting,
        })
    }

    /// Records a sync at `now` that succeeded except for what waits, which
    /// `sync_status` returns as `waiting` until the next sync records again.
    pub fn record_sync_wait(&self, now: u64, waiting: &str) -> Result<(), Error> {
        self.record_sync_success(now)?;
        self.record_sync_failure(&format!("{WAITING_PREFIX}{waiting}"))
    }

    /// Records a successful sync at `now`, clearing the last error.
    pub fn record_sync_success(&self, now: u64) -> Result<(), Error> {
        self.connection().execute(
            "INSERT INTO sync_status (singleton, last_success, last_error) VALUES (1, ?1, NULL)
             ON CONFLICT (singleton) DO UPDATE SET last_success = ?1, last_error = NULL",
            [crate::log::to_i64(now, "last_success")?],
        )?;
        Ok(())
    }

    /// Records why a sync failed, keeping the last success.
    pub fn record_sync_failure(&self, error: &str) -> Result<(), Error> {
        self.connection().execute(
            "INSERT INTO sync_status (singleton, last_error) VALUES (1, ?1)
             ON CONFLICT (singleton) DO UPDATE SET last_error = ?1",
            [error],
        )?;
        Ok(())
    }

    /// How many stored ops this version keeps but cannot fold, because a newer
    /// version wrote them.
    pub fn unsupported_op_count(&self) -> Result<u64, Error> {
        let mut statement = self
            .connection()
            .prepare("SELECT kind, kind_ver, COUNT(*) FROM ops GROUP BY kind, kind_ver")?;
        let groups = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        let mut count = 0;
        for group in groups {
            let (kind, version, n) = group?;
            let supported = u16::try_from(version)
                .is_ok_and(|version| tracker_core::is_supported(&kind.into(), version));
            if !supported {
                count += u64::try_from(n).map_err(|_| Error::ValueOutOfRange("count"))?;
            }
        }
        Ok(count)
    }

    /// Counts of local ops waiting to upload, held ops and rejected records.
    pub fn sync_counts(&self) -> Result<(u64, u64, u64), Error> {
        let count = |sql: &str| -> Result<u64, Error> {
            let n: i64 = self.connection().query_row(sql, [], |row| row.get(0))?;
            u64::try_from(n).map_err(|_| Error::ValueOutOfRange("count"))
        };
        Ok((
            count("SELECT COUNT(*) FROM outbox WHERE conflict = 0")?,
            count("SELECT COUNT(*) FROM sync_quarantine")?,
            count(
                "SELECT (SELECT COUNT(*) FROM sync_rejected)
                      + (SELECT COUNT(*) FROM sync_cut_rejected)",
            )?,
        ))
    }

    pub fn rejected_records(&self) -> Result<Vec<RejectedRecord>, Error> {
        let mut statement = self
            .connection()
            .prepare("SELECT stream, seq, reason FROM sync_rejected ORDER BY stream, seq")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.map(|row| {
            let (stream, seq, reason) = row?;
            Ok(RejectedRecord {
                stream: fixed(stream)?,
                seq: u64::try_from(seq).map_err(|_| Error::ValueOutOfRange("seq"))?,
                reason,
            })
        })
        .collect()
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

pub(crate) fn enrollment_from(connection: &Connection) -> Result<Option<Enrollment>, Error> {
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

pub(crate) fn fixed<const N: usize>(bytes: Vec<u8>) -> Result<[u8; N], Error> {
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

pub(super) const KEYRING_SCHEMA: &str = r#"
CREATE TABLE sync_keyring (
    record_id BLOB PRIMARY KEY,
    seq INTEGER UNIQUE,
    envelope TEXT NOT NULL
);
"#;

pub(super) const OUTBOX_SCHEMA: &str = r#"
ALTER TABLE outbox ADD COLUMN envelope TEXT;
ALTER TABLE outbox ADD COLUMN conflict INTEGER NOT NULL DEFAULT 0;
"#;

pub(super) const REJECTED_SCHEMA: &str = r#"
CREATE TABLE sync_rejected (
    stream BLOB NOT NULL,
    seq INTEGER NOT NULL,
    envelope TEXT NOT NULL,
    reason TEXT NOT NULL,
    received_at INTEGER NOT NULL,
    PRIMARY KEY (stream, seq)
);
"#;

pub(crate) fn account_inbox_from(
    connection: &Connection,
) -> Result<Option<tracker_core::ProjectId>, Error> {
    let inbox: Option<Option<String>> = connection
        .query_row(
            "SELECT inbox FROM sync_enrollment WHERE state = 'enrolled'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    inbox
        .flatten()
        .map(|id| Ok(tracker_core::ProjectId::from(uuid::Uuid::parse_str(&id)?)))
        .transpose()
}

pub(super) const INBOX_SCHEMA: &str = "ALTER TABLE sync_enrollment ADD COLUMN inbox TEXT;";

fn quarantined_from(
    connection: &Connection,
    until: Option<u64>,
) -> Result<Vec<tracker_core::Op>, Error> {
    let until = crate::log::to_i64(until.unwrap_or(i64::MAX as u64), "wall_ms")?;
    let mut statement = connection.prepare(
        "SELECT op FROM sync_quarantine WHERE wall_ms <= ?1 ORDER BY wall_ms, stream, seq",
    )?;
    let rows = statement.query_map([until], |row| row.get::<_, Vec<u8>>(0))?;
    rows.map(|row| Ok(tracker_core::Op::from_cbor(&row?)?))
        .collect()
}

pub(super) const QUARANTINE_SCHEMA: &str = r#"
CREATE TABLE sync_quarantine (
    stream BLOB NOT NULL,
    seq INTEGER NOT NULL,
    op_id TEXT NOT NULL,
    wall_ms INTEGER NOT NULL,
    op BLOB NOT NULL,
    PRIMARY KEY (stream, seq)
);
CREATE TABLE accepted_future (
    op_id TEXT PRIMARY KEY
);
"#;

pub(super) const STATUS_SCHEMA: &str = r#"
CREATE TABLE sync_status (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    last_success INTEGER,
    last_error TEXT
);
"#;
