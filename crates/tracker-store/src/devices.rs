//! What a device keeps for removing a device (encryption specification,
//! "Removing a device"): verified device lists of its own account and of the
//! accounts it shares with, a proposed entry apart from them, device
//! manifests, device cut manifests, the intent to remove or retire a device,
//! and device names from the keyring.
//!
//! As for rosters, entries are kept as the caller's JSON, byte for byte, since
//! repair sends them again unchanged. The caller verifies them; the store
//! checks only what its tables can.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};
use tracker_core::{DeviceId, SyncAccountId};

use crate::{Enrollment, EnrollmentState, Error, Store, sync::fixed};

/// A record of a device list entry, as the caller decoded and verified it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceListRecord {
    /// Type `01`: adds a device. Entry 1 is one.
    Add {
        device: DeviceId,
        device_key: [u8; 32],
        time: u64,
    },
    /// Type `02`: removes a device, whose device manifest has `count` digests
    /// and hashes to `manifest_hash`.
    Remove {
        device: DeviceId,
        time: u64,
        count: u64,
        manifest_hash: [u8; 32],
    },
    /// Type `03`: the device retires itself.
    Retire { device: DeviceId, time: u64 },
    /// Type `04`: a new keyring generation (Stage 2), kept so that the chain
    /// resumes.
    Generation {
        generation: u32,
        key_check: [u8; 32],
        time: u64,
    },
}

impl DeviceListRecord {
    const fn record_type(&self) -> u8 {
        match self {
            Self::Add { .. } => 1,
            Self::Remove { .. } => 2,
            Self::Retire { .. } => 3,
            Self::Generation { .. } => 4,
        }
    }

    const fn device(&self) -> Option<DeviceId> {
        match self {
            Self::Add { device, .. }
            | Self::Remove { device, .. }
            | Self::Retire { device, .. } => Some(*device),
            Self::Generation { .. } => None,
        }
    }

    const fn time(&self) -> u64 {
        match self {
            Self::Add { time, .. }
            | Self::Remove { time, .. }
            | Self::Retire { time, .. }
            | Self::Generation { time, .. } => *time,
        }
    }
}

/// A verified device list entry: its index, its record, and the entry as
/// received (the `DeviceListEntry` JSON, with its signature).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceListEntryRecord {
    pub index: u64,
    pub record: DeviceListRecord,
    pub entry: String,
}

/// This device on its account's verified device list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnDeviceState {
    Live,
    /// It retired: sync is off and the store is kept.
    Retired {
        index: u64,
        time: u64,
    },
    /// Another device removed it: it stops syncing and keeps its store.
    /// `time` is the removal's, for the warning, which is given once.
    Removed {
        index: u64,
        time: u64,
        reported: bool,
    },
    /// The list does not hold it, as after a join stopped before its `01`.
    NotListed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceChange {
    /// Another device of the account, with the recovery phrase.
    Remove,
    /// This device itself.
    Retire,
}

impl DeviceChange {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Remove => "remove",
            Self::Retire => "retire",
        }
    }

    fn parse(text: &str) -> Result<Self, Error> {
        match text {
            "remove" => Ok(Self::Remove),
            "retire" => Ok(Self::Retire),
            _ => Err(Error::InvalidViewValue("device change")),
        }
    }
}

/// The intent to remove or retire a device, recorded before its list entry is
/// sent. The next sync finishes it once the verified list holds the entry, or
/// sends the proposed entry again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceChangeIntent {
    pub device: DeviceId,
    pub change: DeviceChange,
}

impl Store {
    /// Appends verified entries of `account`'s device list, in one
    /// transaction. `account_key` is the key they verified under: the pinned
    /// one for this account, and the roster's for another; a list stored
    /// under another key is refused. Each entry must have the next index. An
    /// entry already stored is skipped if identical and refused if not. A
    /// pending proposal at or below the new head is dropped: it was confirmed
    /// or lost the race.
    pub fn commit_device_list_entries(
        &self,
        account: SyncAccountId,
        account_key: &[u8; 32],
        entries: &[DeviceListEntryRecord],
    ) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        match device_list_key_from(&transaction, account)? {
            Some(stored) if stored != *account_key => return Err(Error::DeviceListKey),
            Some(_) => {}
            None => {
                transaction.execute(
                    "INSERT INTO sync_device_lists (account, account_key) VALUES (?1, ?2)",
                    params![account.as_bytes(), account_key],
                )?;
            }
        }
        let mut head = device_list_head_from(&transaction, account)?;
        for entry in entries {
            if entry.index <= head {
                let stored = device_list_entries_from(&transaction, account, Some(entry.index))?;
                if stored.first() != Some(entry) {
                    return Err(Error::DeviceListConflict(entry.index));
                }
                continue;
            }
            if entry.index != head + 1 {
                return Err(Error::DeviceListGap {
                    expected: head + 1,
                    found: entry.index,
                });
            }
            if !fits_device_list(&transaction, account, entry)? {
                return Err(Error::DeviceListRecord(entry.index));
            }
            let (device_key, count, manifest_hash, generation, key_check) = match entry.record {
                DeviceListRecord::Add { device_key, .. } => {
                    (Some(device_key), None, None, None, None)
                }
                DeviceListRecord::Remove {
                    count,
                    manifest_hash,
                    ..
                } => (
                    None,
                    Some(crate::log::to_i64(count, "manifest count")?),
                    Some(manifest_hash),
                    None,
                    None,
                ),
                DeviceListRecord::Retire { .. } => (None, None, None, None, None),
                DeviceListRecord::Generation {
                    generation,
                    key_check,
                    ..
                } => (None, None, None, Some(generation), Some(key_check)),
            };
            transaction.execute(
                "INSERT INTO sync_device_list_entries
                    (account, idx, record_type, device, device_key, time, count, manifest_hash,
                     generation, key_check, entry)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    account.as_bytes(),
                    crate::log::to_i64(entry.index, "device list index")?,
                    entry.record.record_type(),
                    entry.record.device().map(|device| *device.as_bytes()),
                    device_key,
                    entry.record.time().to_be_bytes(),
                    count,
                    manifest_hash,
                    generation,
                    key_check,
                    entry.entry,
                ],
            )?;
            head = entry.index;
        }
        transaction.execute(
            "DELETE FROM sync_device_list_proposals WHERE account = ?1 AND idx <= ?2",
            params![
                account.as_bytes(),
                crate::log::to_i64(head, "device list index")?
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// The verified entries in index order: with the head entry's chain hash,
    /// what resumes the list's chain.
    pub fn device_list_entries(
        &self,
        account: SyncAccountId,
    ) -> Result<Vec<DeviceListEntryRecord>, Error> {
        device_list_entries_from(self.connection(), account, None)
    }

    /// The index of the last verified entry; 0 if none. The caller refuses a
    /// relay head below it.
    pub fn device_list_head(&self, account: SyncAccountId) -> Result<u64, Error> {
        device_list_head_from(self.connection(), account)
    }

    /// The account key that the stored entries verified under, if any were
    /// stored.
    pub fn device_list_account_key(
        &self,
        account: SyncAccountId,
    ) -> Result<Option<[u8; 32]>, Error> {
        device_list_key_from(self.connection(), account)
    }

    /// Saves the entry this device is about to append to `account`'s list,
    /// before it is sent, so a retry sends the same bytes. One per list.
    pub fn propose_device_list_entry(
        &self,
        account: SyncAccountId,
        index: u64,
        entry: &str,
    ) -> Result<(), Error> {
        self.connection().execute(
            "INSERT INTO sync_device_list_proposals (account, idx, entry) VALUES (?1, ?2, ?3)
             ON CONFLICT (account) DO UPDATE SET idx = excluded.idx, entry = excluded.entry",
            params![
                account.as_bytes(),
                crate::log::to_i64(index, "device list index")?,
                entry
            ],
        )?;
        Ok(())
    }

    /// The pending proposal's index and entry. It is not a verified entry.
    pub fn device_list_proposal(
        &self,
        account: SyncAccountId,
    ) -> Result<Option<(u64, String)>, Error> {
        self.connection()
            .query_row(
                "SELECT idx, entry FROM sync_device_list_proposals WHERE account = ?1",
                [account.as_bytes()],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?
            .map(|(index, entry)| Ok((to_u64(index, "device list index")?, entry)))
            .transpose()
    }

    /// Stores the verified device manifest of `account`'s removed `device`:
    /// its digests in ascending order with no repeats, as many as the list's
    /// removal counts. The caller checked its hash against the removal.
    /// Storing the same manifest again is harmless; another one is refused.
    pub fn store_device_manifest(
        &self,
        account: SyncAccountId,
        device: DeviceId,
        digests: &[[u8; 32]],
    ) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        let removal: Option<(i64, i64, bool)> = transaction
            .query_row(
                "SELECT idx, count, has_manifest FROM sync_device_list_entries
                 WHERE account = ?1 AND device = ?2 AND record_type = 2",
                params![account.as_bytes(), device.as_bytes()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((index, count, stored)) = removal else {
            return Err(Error::NoDeviceRemoval);
        };
        if !fits_manifest(digests, count)? {
            return Err(Error::DeviceManifest);
        }
        if stored {
            if device_manifest_from(&transaction, account, device)?.as_deref() != Some(digests) {
                return Err(Error::DeviceManifest);
            }
            return Ok(());
        }
        {
            let mut insert = transaction.prepare(
                "INSERT INTO sync_device_manifest_digests (account, idx, digest)
                 VALUES (?1, ?2, ?3)",
            )?;
            for digest in digests {
                insert.execute(params![account.as_bytes(), index, digest])?;
            }
        }
        transaction.execute(
            "UPDATE sync_device_list_entries SET has_manifest = 1 WHERE account = ?1 AND idx = ?2",
            params![account.as_bytes(), index],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// The verified device manifest of `account`'s `device`, in ascending
    /// order; `None` until one is stored.
    pub fn device_manifest(
        &self,
        account: SyncAccountId,
        device: DeviceId,
    ) -> Result<Option<Vec<[u8; 32]>>, Error> {
        device_manifest_from(self.connection(), account, device)
    }

    /// Whether the verified device manifest of `account`'s `device` lists
    /// `digest`; `None` if no verified manifest is stored, so the envelope
    /// waits.
    pub fn device_manifest_lists(
        &self,
        account: SyncAccountId,
        device: DeviceId,
        digest: &[u8; 32],
    ) -> Result<Option<bool>, Error> {
        Ok(self
            .connection()
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM sync_device_manifest_digests d
                                WHERE d.account = e.account AND d.idx = e.idx AND d.digest = ?3)
                 FROM sync_device_list_entries e
                 WHERE e.account = ?1 AND e.device = ?2 AND e.record_type = 2
                   AND e.has_manifest = 1",
                params![account.as_bytes(), device.as_bytes(), digest],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Stores the verified manifest of the roster's device cut for
    /// `account`'s `device`, as `store_device_manifest` does for a device
    /// manifest.
    pub fn store_device_cut_manifest(
        &self,
        owner: SyncAccountId,
        stream: &[u8; 32],
        account: SyncAccountId,
        device: DeviceId,
        digests: &[[u8; 32]],
    ) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        let cut: Option<(i64, bool)> = transaction
            .query_row(
                "SELECT count, has_manifest FROM sync_roster_device_cuts
                 WHERE owner = ?1 AND stream = ?2 AND account = ?3 AND device = ?4",
                params![
                    owner.as_bytes(),
                    stream,
                    account.as_bytes(),
                    device.as_bytes()
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((count, stored)) = cut else {
            return Err(Error::NoDeviceCut);
        };
        if !fits_manifest(digests, count)? {
            return Err(Error::DeviceCutManifest);
        }
        if stored {
            if device_cut_manifest_from(&transaction, owner, stream, account, device)?.as_deref()
                != Some(digests)
            {
                return Err(Error::DeviceCutManifest);
            }
            return Ok(());
        }
        {
            let mut insert = transaction.prepare(
                "INSERT INTO sync_device_cut_digests (owner, stream, account, device, digest)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for digest in digests {
                insert.execute(params![
                    owner.as_bytes(),
                    stream,
                    account.as_bytes(),
                    device.as_bytes(),
                    digest
                ])?;
            }
        }
        transaction.execute(
            "UPDATE sync_roster_device_cuts SET has_manifest = 1
             WHERE owner = ?1 AND stream = ?2 AND account = ?3 AND device = ?4",
            params![
                owner.as_bytes(),
                stream,
                account.as_bytes(),
                device.as_bytes()
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// The verified manifest of the device cut, in ascending order; `None`
    /// until one is stored, as while the roster holds no such cut.
    pub fn device_cut_manifest(
        &self,
        owner: SyncAccountId,
        stream: &[u8; 32],
        account: SyncAccountId,
        device: DeviceId,
    ) -> Result<Option<Vec<[u8; 32]>>, Error> {
        device_cut_manifest_from(self.connection(), owner, stream, account, device)
    }

    /// Whether the verified manifest of the device cut lists `digest`; `None`
    /// if the roster holds no such cut or its manifest is not stored.
    pub fn device_cut_manifest_lists(
        &self,
        owner: SyncAccountId,
        stream: &[u8; 32],
        account: SyncAccountId,
        device: DeviceId,
        digest: &[u8; 32],
    ) -> Result<Option<bool>, Error> {
        Ok(self
            .connection()
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM sync_device_cut_digests d
                                WHERE d.owner = c.owner AND d.stream = c.stream
                                  AND d.account = c.account AND d.device = c.device
                                  AND d.digest = ?5)
                 FROM sync_roster_device_cuts c
                 WHERE c.owner = ?1 AND c.stream = ?2 AND c.account = ?3 AND c.device = ?4
                   AND c.has_manifest = 1",
                params![
                    owner.as_bytes(),
                    stream,
                    account.as_bytes(),
                    device.as_bytes(),
                    digest
                ],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Records the intent to remove or retire a device, before its entry is
    /// sent. Recording it again is harmless. A device retires only itself and
    /// does not remove itself, and one device has one intent.
    pub fn record_device_change_intent(&self, intent: &DeviceChangeIntent) -> Result<(), Error> {
        let own =
            crate::identity::local_identity_from(self.connection())?.map(|(_, device)| device);
        if (own == Some(intent.device)) != (intent.change == DeviceChange::Retire) {
            return Err(Error::DeviceChange);
        }
        let transaction = self.connection().unchecked_transaction()?;
        let stored: Option<String> = transaction
            .query_row(
                "SELECT change FROM sync_device_change_intents WHERE device = ?1",
                [intent.device.as_bytes()],
                |row| row.get(0),
            )
            .optional()?;
        match stored {
            Some(stored) if DeviceChange::parse(&stored)? == intent.change => {}
            Some(_) => return Err(Error::DeviceChange),
            None => {
                transaction.execute(
                    "INSERT INTO sync_device_change_intents (device, change) VALUES (?1, ?2)",
                    params![intent.device.as_bytes(), intent.change.as_str()],
                )?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// The intents not yet finished, by device ID.
    pub fn device_change_intents(&self) -> Result<Vec<DeviceChangeIntent>, Error> {
        let mut statement = self
            .connection()
            .prepare("SELECT device, change FROM sync_device_change_intents ORDER BY device")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (device, change) = row?;
            Ok(DeviceChangeIntent {
                device: DeviceId::from_bytes(fixed(device)?),
                change: DeviceChange::parse(&change)?,
            })
        })
        .collect()
    }

    /// Forgets an intent, once the verified list holds its entry or the
    /// person starts again.
    pub fn forget_device_change_intent(&self, device: DeviceId) -> Result<(), Error> {
        self.connection().execute(
            "DELETE FROM sync_device_change_intents WHERE device = ?1",
            [device.as_bytes()],
        )?;
        Ok(())
    }

    /// Rewrites the device names from the verified keyring, the latest type
    /// `09` for each device deciding, in one transaction.
    pub fn replace_device_names(&self, names: &BTreeMap<DeviceId, String>) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        transaction.execute("DELETE FROM sync_device_names", [])?;
        {
            let mut insert = transaction
                .prepare("INSERT INTO sync_device_names (device, name) VALUES (?1, ?2)")?;
            for (device, name) in names {
                insert.execute(params![device.as_bytes(), name])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// The name of each device of the account that has one. A front end
    /// escapes a name when it prints it.
    pub fn device_names(&self) -> Result<BTreeMap<DeviceId, String>, Error> {
        let mut statement = self
            .connection()
            .prepare("SELECT device, name FROM sync_device_names")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (device, name) = row?;
            Ok((DeviceId::from_bytes(fixed(device)?), name))
        })
        .collect()
    }

    /// This device's state on its account's verified device list. `None`
    /// while the store is not enrolled or the list has no verified entry, so
    /// the rules from before device lists hold.
    pub fn own_device_state(&self) -> Result<Option<OwnDeviceState>, Error> {
        let Some(signer) = crate::sharing::own_signer(self.connection())? else {
            return Ok(None);
        };
        let account = signer.account;
        if device_list_head_from(self.connection(), account)? == 0 {
            return Ok(None);
        }
        let mut statement = self.connection().prepare(
            "SELECT e.record_type, e.idx, e.time,
                    EXISTS (SELECT 1 FROM sync_device_removal_reports r
                            WHERE r.account = e.account AND r.idx = e.idx)
             FROM sync_device_list_entries e
             WHERE e.account = ?1 AND e.device = ?2
             ORDER BY e.idx",
        )?;
        let rows = statement.query_map(
            params![account.as_bytes(), signer.device.as_bytes()],
            |row| {
                Ok((
                    row.get::<_, u8>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            },
        )?;
        let mut state = OwnDeviceState::NotListed;
        for row in rows {
            let (record_type, index, time, reported) = row?;
            let index = to_u64(index, "device list index")?;
            let time = u64::from_be_bytes(fixed(time)?);
            state = match record_type {
                1 => OwnDeviceState::Live,
                2 => OwnDeviceState::Removed {
                    index,
                    time,
                    reported,
                },
                3 => OwnDeviceState::Retired { index, time },
                _ => return Err(Error::InvalidViewValue("device list entry")),
            };
        }
        Ok(Some(state))
    }

    /// Gives this store a new device ID and records `enrollment`, the
    /// registration of the new device, as `begin_enrollment` does, in one
    /// transaction. Only a store whose verified device list removed or
    /// retired its device, with sync off, takes a new identity: the list
    /// never adds a device ID or key again ("The removed device").
    ///
    /// What the former device had not sent stays in the log and in the
    /// outbox, marked as never to be sent, as an op in conflict; the account
    /// lost it. What it signed and saved to send again (keyring, roster and
    /// device list proposals, sealed envelopes of other ops) is dropped, and
    /// so is its own intent, since nothing signed with its key is sent from
    /// now on. The new device signs again what it still needs.
    pub fn begin_enrollment_as_new_device(
        &self,
        device: DeviceId,
        enrollment: &Enrollment,
    ) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        let existing = crate::sync::enrollment_from(&transaction)?.ok_or(Error::NotEnrolled)?;
        let same_account = existing.relay == enrollment.relay
            && existing.account_id == enrollment.account_id
            && existing.account_key == enrollment.account_key
            && existing.keyring_stream == enrollment.keyring_stream
            && existing.secret_backend == enrollment.secret_backend;
        if !same_account
            || existing.state != EnrollmentState::Disabled
            || enrollment.state != EnrollmentState::Registering
        {
            return Err(Error::EnrollmentConflict);
        }
        if !matches!(
            self.own_device_state()?,
            Some(OwnDeviceState::Removed { .. } | OwnDeviceState::Retired { .. })
        ) {
            return Err(Error::DeviceStillListed);
        }
        let (_, former) =
            crate::identity::local_identity_from(&transaction)?.ok_or(Error::NotEnrolled)?;
        transaction.execute(
            "UPDATE outbox SET conflict = 1 WHERE op_id IN (SELECT id FROM ops WHERE device = ?1)",
            [former.to_string()],
        )?;
        transaction.execute("UPDATE outbox SET envelope = NULL WHERE conflict = 0", [])?;
        transaction.execute("DELETE FROM sync_keyring WHERE seq IS NULL", [])?;
        transaction.execute("DELETE FROM sync_roster_proposals", [])?;
        transaction.execute("DELETE FROM sync_device_list_proposals", [])?;
        transaction.execute(
            "DELETE FROM sync_device_change_intents WHERE device = ?1",
            [former.as_bytes()],
        )?;
        transaction.execute("UPDATE device SET id = ?1", [device.to_string()])?;
        transaction.execute(
            "UPDATE sync_enrollment SET device_key = ?1, certificate = ?2, state = ?3",
            params![
                enrollment.device_key,
                enrollment.certificate,
                enrollment.state.as_str()
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Records that this device's removal was reported, so it is reported
    /// once.
    pub fn mark_own_removal_reported(&self) -> Result<(), Error> {
        let Some(signer) = crate::sharing::own_signer(self.connection())? else {
            return Err(Error::NotEnrolled);
        };
        self.connection().execute(
            "INSERT INTO sync_device_removal_reports (account, idx)
             SELECT account, idx FROM sync_device_list_entries
             WHERE account = ?1 AND device = ?2 AND record_type = 2
             ON CONFLICT DO NOTHING",
            params![signer.account.as_bytes(), signer.device.as_bytes()],
        )?;
        Ok(())
    }
}

/// Whether the entry's record meets its conditions against the stored list:
/// what the tables can tell, so that a stored list always resumes.
fn fits_device_list(
    connection: &Connection,
    account: SyncAccountId,
    entry: &DeviceListEntryRecord,
) -> Result<bool, Error> {
    let has = |record_type: u8, device: DeviceId| -> Result<bool, Error> {
        Ok(connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM sync_device_list_entries
                            WHERE account = ?1 AND record_type = ?2 AND device = ?3)",
            params![account.as_bytes(), record_type, device.as_bytes()],
            |row| row.get(0),
        )?)
    };
    Ok(match entry.record {
        DeviceListRecord::Add {
            device, device_key, ..
        } => {
            let key_listed: bool = connection.query_row(
                "SELECT EXISTS (SELECT 1 FROM sync_device_list_entries
                                WHERE account = ?1 AND device_key = ?2)",
                params![account.as_bytes(), device_key],
                |row| row.get(0),
            )?;
            !has(1, device)? && !key_listed
        }
        _ if entry.index == 1 => false,
        DeviceListRecord::Remove { device, .. } => has(1, device)? && !has(2, device)?,
        DeviceListRecord::Retire { device, .. } => {
            has(1, device)? && !has(2, device)? && !has(3, device)?
        }
        DeviceListRecord::Generation { generation, .. } => {
            let last: Option<u32> = connection.query_row(
                "SELECT MAX(generation) FROM sync_device_list_entries WHERE account = ?1",
                [account.as_bytes()],
                |row| row.get(0),
            )?;
            last.unwrap_or(0).checked_add(1) == Some(generation)
        }
    })
}

/// Whether `digests` are ascending with no repeats, and `count` of them.
fn fits_manifest(digests: &[[u8; 32]], count: i64) -> Result<bool, Error> {
    let ordered = digests.windows(2).all(|pair| pair[0] < pair[1]);
    Ok(ordered && u64::try_from(digests.len()).ok() == Some(to_u64(count, "manifest count")?))
}

fn device_list_key_from(
    connection: &Connection,
    account: SyncAccountId,
) -> Result<Option<[u8; 32]>, Error> {
    connection
        .query_row(
            "SELECT account_key FROM sync_device_lists WHERE account = ?1",
            [account.as_bytes()],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()?
        .map(fixed)
        .transpose()
}

fn device_list_head_from(connection: &Connection, account: SyncAccountId) -> Result<u64, Error> {
    let head: Option<i64> = connection.query_row(
        "SELECT MAX(idx) FROM sync_device_list_entries WHERE account = ?1",
        [account.as_bytes()],
        |row| row.get(0),
    )?;
    head.map_or(Ok(0), |head| to_u64(head, "device list index"))
}

fn device_list_entries_from(
    connection: &Connection,
    account: SyncAccountId,
    index: Option<u64>,
) -> Result<Vec<DeviceListEntryRecord>, Error> {
    let index = index
        .map(|index| crate::log::to_i64(index, "device list index"))
        .transpose()?;
    let mut statement = connection.prepare(
        "SELECT idx, record_type, device, device_key, time, count, manifest_hash, generation,
                key_check, entry
         FROM sync_device_list_entries
         WHERE account = ?1 AND (?2 IS NULL OR idx = ?2)
         ORDER BY idx",
    )?;
    let rows = statement.query_map(params![account.as_bytes(), index], |row| {
        Ok((
            (
                row.get::<_, i64>(0)?,
                row.get::<_, u8>(1)?,
                row.get::<_, Option<Vec<u8>>>(2)?,
                row.get::<_, Option<Vec<u8>>>(3)?,
                row.get::<_, Vec<u8>>(4)?,
            ),
            (
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<Vec<u8>>>(6)?,
                row.get::<_, Option<u32>>(7)?,
                row.get::<_, Option<Vec<u8>>>(8)?,
            ),
            row.get::<_, String>(9)?,
        ))
    })?;
    let device = |bytes: Option<Vec<u8>>| -> Result<DeviceId, Error> {
        let bytes = bytes.ok_or(Error::InvalidViewValue("device list entry"))?;
        Ok(DeviceId::from_bytes(fixed(bytes)?))
    };
    let field = |bytes: Option<Vec<u8>>| -> Result<[u8; 32], Error> {
        fixed(bytes.ok_or(Error::InvalidViewValue("device list entry"))?)
    };
    rows.map(|row| {
        let (
            (index, record_type, device_id, device_key, time),
            (count, manifest_hash, generation, key_check),
            entry,
        ) = row?;
        let time = u64::from_be_bytes(fixed(time)?);
        let record = match record_type {
            1 => DeviceListRecord::Add {
                device: device(device_id)?,
                device_key: field(device_key)?,
                time,
            },
            2 => DeviceListRecord::Remove {
                device: device(device_id)?,
                time,
                count: to_u64(
                    count.ok_or(Error::InvalidViewValue("device list entry"))?,
                    "manifest count",
                )?,
                manifest_hash: field(manifest_hash)?,
            },
            3 => DeviceListRecord::Retire {
                device: device(device_id)?,
                time,
            },
            4 => DeviceListRecord::Generation {
                generation: generation.ok_or(Error::InvalidViewValue("device list entry"))?,
                key_check: field(key_check)?,
                time,
            },
            _ => return Err(Error::InvalidViewValue("device list entry")),
        };
        Ok(DeviceListEntryRecord {
            index: to_u64(index, "device list index")?,
            record,
            entry,
        })
    })
    .collect()
}

fn device_manifest_from(
    connection: &Connection,
    account: SyncAccountId,
    device: DeviceId,
) -> Result<Option<Vec<[u8; 32]>>, Error> {
    let index: Option<i64> = connection
        .query_row(
            "SELECT idx FROM sync_device_list_entries
             WHERE account = ?1 AND device = ?2 AND record_type = 2 AND has_manifest = 1",
            params![account.as_bytes(), device.as_bytes()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(index) = index else {
        return Ok(None);
    };
    let mut statement = connection.prepare(
        "SELECT digest FROM sync_device_manifest_digests
         WHERE account = ?1 AND idx = ?2 ORDER BY digest",
    )?;
    let rows = statement.query_map(params![account.as_bytes(), index], |row| {
        row.get::<_, Vec<u8>>(0)
    })?;
    rows.map(|row| fixed(row?))
        .collect::<Result<_, _>>()
        .map(Some)
}

fn device_cut_manifest_from(
    connection: &Connection,
    owner: SyncAccountId,
    stream: &[u8; 32],
    account: SyncAccountId,
    device: DeviceId,
) -> Result<Option<Vec<[u8; 32]>>, Error> {
    let stored: Option<bool> = connection
        .query_row(
            "SELECT has_manifest FROM sync_roster_device_cuts
             WHERE owner = ?1 AND stream = ?2 AND account = ?3 AND device = ?4",
            params![
                owner.as_bytes(),
                stream,
                account.as_bytes(),
                device.as_bytes()
            ],
            |row| row.get(0),
        )
        .optional()?;
    if stored != Some(true) {
        return Ok(None);
    }
    let mut statement = connection.prepare(
        "SELECT digest FROM sync_device_cut_digests
         WHERE owner = ?1 AND stream = ?2 AND account = ?3 AND device = ?4 ORDER BY digest",
    )?;
    let rows = statement.query_map(
        params![
            owner.as_bytes(),
            stream,
            account.as_bytes(),
            device.as_bytes()
        ],
        |row| row.get::<_, Vec<u8>>(0),
    )?;
    rows.map(|row| fixed(row?))
        .collect::<Result<_, _>>()
        .map(Some)
}

fn to_u64(value: i64, field: &'static str) -> Result<u64, Error> {
    u64::try_from(value).map_err(|_| Error::ValueOutOfRange(field))
}

/// Removing a device. One table holds every device list entry, with the
/// columns of its type; the account key is kept per list so that a list is
/// never resumed under another key. A record's `time` is any `u64` its signer
/// chose, beyond SQLite's integers, so it is kept as 8 big-endian bytes.
/// Manifests are stored only once verified, and one with no digests may be.
/// A device cut is a roster entry with its row in `sync_roster_device_cuts`,
/// and the roster epoch, which it does not change, in the entry's row.
pub(super) const DEVICE_REMOVAL_SCHEMA: &str = r#"
CREATE TABLE sync_device_lists (
    account BLOB PRIMARY KEY CHECK (length(account) = 32),
    account_key BLOB NOT NULL CHECK (length(account_key) = 32)
) WITHOUT ROWID;
CREATE TABLE sync_device_list_entries (
    account BLOB NOT NULL REFERENCES sync_device_lists (account),
    idx INTEGER NOT NULL CHECK (idx >= 1),
    record_type INTEGER NOT NULL CHECK (record_type BETWEEN 1 AND 4),
    device BLOB CHECK (length(device) = 16),
    device_key BLOB CHECK (length(device_key) = 32),
    time BLOB NOT NULL CHECK (length(time) = 8),
    count INTEGER CHECK (count >= 0),
    manifest_hash BLOB CHECK (length(manifest_hash) = 32),
    generation INTEGER CHECK (generation BETWEEN 1 AND 4294967295),
    key_check BLOB CHECK (length(key_check) = 32),
    has_manifest INTEGER NOT NULL DEFAULT 0 CHECK (has_manifest IN (0, 1)),
    entry TEXT NOT NULL,
    PRIMARY KEY (account, idx),
    CHECK (idx > 1 OR record_type = 1),
    CHECK ((device IS NULL) = (record_type = 4)),
    CHECK ((device_key IS NOT NULL) = (record_type = 1)),
    CHECK ((count IS NOT NULL) = (record_type = 2)),
    CHECK ((manifest_hash IS NOT NULL) = (record_type = 2)),
    CHECK ((generation IS NOT NULL) = (record_type = 4)),
    CHECK ((key_check IS NOT NULL) = (record_type = 4)),
    CHECK (record_type = 2 OR has_manifest = 0)
) WITHOUT ROWID;
CREATE UNIQUE INDEX sync_device_list_added
    ON sync_device_list_entries (account, device) WHERE record_type = 1;
CREATE UNIQUE INDEX sync_device_list_keys
    ON sync_device_list_entries (account, device_key) WHERE record_type = 1;
CREATE UNIQUE INDEX sync_device_list_removed
    ON sync_device_list_entries (account, device) WHERE record_type = 2;
CREATE UNIQUE INDEX sync_device_list_retired
    ON sync_device_list_entries (account, device) WHERE record_type = 3;
CREATE UNIQUE INDEX sync_device_list_generations
    ON sync_device_list_entries (account, generation) WHERE record_type = 4;
CREATE TABLE sync_device_list_proposals (
    account BLOB PRIMARY KEY CHECK (length(account) = 32),
    idx INTEGER NOT NULL CHECK (idx >= 1),
    entry TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE sync_device_manifest_digests (
    account BLOB NOT NULL,
    idx INTEGER NOT NULL,
    digest BLOB NOT NULL CHECK (length(digest) = 32),
    PRIMARY KEY (account, idx, digest),
    FOREIGN KEY (account, idx) REFERENCES sync_device_list_entries (account, idx)
) WITHOUT ROWID;
CREATE TABLE sync_device_removal_reports (
    account BLOB NOT NULL,
    idx INTEGER NOT NULL,
    PRIMARY KEY (account, idx),
    FOREIGN KEY (account, idx) REFERENCES sync_device_list_entries (account, idx)
) WITHOUT ROWID;
CREATE TABLE sync_device_change_intents (
    device BLOB PRIMARY KEY CHECK (length(device) = 16),
    change TEXT NOT NULL CHECK (change IN ('remove', 'retire'))
) WITHOUT ROWID;
CREATE TABLE sync_device_names (
    device BLOB PRIMARY KEY CHECK (length(device) = 16),
    name TEXT NOT NULL CHECK (length(CAST(name AS BLOB)) BETWEEN 1 AND 64)
) WITHOUT ROWID;
CREATE TABLE sync_roster_device_cuts (
    owner BLOB NOT NULL,
    stream BLOB NOT NULL,
    idx INTEGER NOT NULL CHECK (idx > 1),
    account BLOB NOT NULL CHECK (length(account) = 32),
    device BLOB NOT NULL CHECK (length(device) = 16),
    count INTEGER NOT NULL CHECK (count >= 0),
    manifest_hash BLOB NOT NULL CHECK (length(manifest_hash) = 32),
    has_manifest INTEGER NOT NULL DEFAULT 0 CHECK (has_manifest IN (0, 1)),
    PRIMARY KEY (owner, stream, idx),
    UNIQUE (owner, stream, account, device),
    FOREIGN KEY (owner, stream, idx) REFERENCES sync_roster_entries (owner, stream, idx),
    FOREIGN KEY (owner, stream, account)
        REFERENCES sync_roster_members (owner, stream, account)
) WITHOUT ROWID;
CREATE TABLE sync_device_cut_digests (
    owner BLOB NOT NULL,
    stream BLOB NOT NULL,
    account BLOB NOT NULL,
    device BLOB NOT NULL,
    digest BLOB NOT NULL CHECK (length(digest) = 32),
    PRIMARY KEY (owner, stream, account, device, digest),
    FOREIGN KEY (owner, stream, account, device)
        REFERENCES sync_roster_device_cuts (owner, stream, account, device)
) WITHOUT ROWID;
"#;
