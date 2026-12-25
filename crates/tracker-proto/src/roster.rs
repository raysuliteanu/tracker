//! A shared project's roster: owner-signed entries, chained by hash. See
//! "Roster" in `docs/sync-encryption.md`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{
    AccountKey, DeviceId, ManifestHash, PersonId, RosterHash, RosterRecordBytes, RosterSignature,
    Sequence, StreamId, SyncAccountId, UnsupportedVersion, VERSION, message::json_objects,
};

impl RosterHash {
    /// The `prev` of the entry at index 1.
    pub const ZERO: Self = Self::from_bytes([0; 32]);
}

/// One signed roster entry. Its `record` stays undecoded until
/// [`RosterEntry::record`], so that an unknown type can be reported as one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct RosterEntry {
    pub v: u32,
    /// The account that owns the project.
    pub owner: SyncAccountId,
    /// The project stream.
    pub stream: StreamId,
    /// The entry's position, from 1.
    pub index: Sequence,
    pub prev: RosterHash,
    /// The owner's device that signs the entry.
    pub device: DeviceId,
    pub record: RosterRecordBytes,
    pub sig: RosterSignature,
}

fn check_roster_entry(entry: &RosterEntry) -> Result<(), &'static str> {
    if entry.index == Sequence::ZERO {
        return Err("a roster entry's index must be positive");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct RosterPush {
    pub entry: RosterEntry,
    /// The roster head that the entry follows.
    pub if_head: Sequence,
    /// Set by repair on a cut (`04`) or device cut (`05`) it verified, so
    /// that envelopes pushed to a restored relay after the cut do not block
    /// it. Omitted when false, as older peers send it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub returned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct RosterPull {
    pub head: Sequence,
    pub entries: Vec<RosterEntry>,
}

json_objects! {
    RosterEntry(check_roster_entry),
    RosterPush,
    RosterPull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidRosterRecord {
    /// A client stops the project and reports that an upgrade is needed; the
    /// relay answers `unsupported_version`. Never skip it.
    #[error("roster record type {0:#04x} is not known to this version")]
    UnknownType(u8),
    #[error("roster record has the wrong length for its type")]
    Length,
    #[error("the owner record is exactly at index 1, and only there")]
    Position,
    #[error("a roster record's account key does not hash to its account")]
    AccountKey,
    /// Any record's epoch, a removal's new epoch included.
    #[error("a roster record's epoch must be at least 1")]
    Epoch,
}

/// A decoded roster record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterRecord {
    /// Type `01`: the owner, at index 1.
    Owner {
        account_key: AccountKey,
        person_id: PersonId,
        epoch: u32,
    },
    /// Type `02`: a member added from `epoch`.
    Member {
        account_id: SyncAccountId,
        account_key: AccountKey,
        person_id: PersonId,
        epoch: u32,
    },
    /// Type `03`: a member removed; `new_epoch` becomes the roster epoch.
    Remove {
        account_id: SyncAccountId,
        new_epoch: u32,
    },
    /// Type `04`: the cut of a closed epoch, which lists its envelopes.
    Cut {
        epoch: u32,
        count: u64,
        manifest_hash: ManifestHash,
    },
    /// Type `05`: the device cut, which lists the envelopes that one removed
    /// device of `account_id` signed in the project.
    DeviceCut {
        account_id: SyncAccountId,
        device_id: DeviceId,
        count: u64,
        manifest_hash: ManifestHash,
    },
}

const OWNER: u8 = 1;
const MEMBER: u8 = 2;
const REMOVE: u8 = 3;
const CUT: u8 = 4;
const DEVICE_CUT: u8 = 5;

impl RosterRecord {
    pub fn encode(&self) -> RosterRecordBytes {
        let bytes = match self {
            Self::Owner {
                account_key,
                person_id,
                epoch,
            } => [
                &[OWNER][..],
                account_key.as_bytes(),
                person_id.as_bytes(),
                &epoch.to_be_bytes(),
            ]
            .concat(),
            Self::Member {
                account_id,
                account_key,
                person_id,
                epoch,
            } => [
                &[MEMBER][..],
                account_id.as_bytes(),
                account_key.as_bytes(),
                person_id.as_bytes(),
                &epoch.to_be_bytes(),
            ]
            .concat(),
            Self::Remove {
                account_id,
                new_epoch,
            } => [
                &[REMOVE][..],
                account_id.as_bytes(),
                &new_epoch.to_be_bytes(),
            ]
            .concat(),
            Self::Cut {
                epoch,
                count,
                manifest_hash,
            } => [
                &[CUT][..],
                &epoch.to_be_bytes(),
                &count.to_be_bytes(),
                manifest_hash.as_bytes(),
            ]
            .concat(),
            Self::DeviceCut {
                account_id,
                device_id,
                count,
                manifest_hash,
            } => [
                &[DEVICE_CUT][..],
                account_id.as_bytes(),
                device_id.as_bytes(),
                &count.to_be_bytes(),
                manifest_hash.as_bytes(),
            ]
            .concat(),
        };
        // A known record has 37 to 89 bytes, within the bounds.
        RosterRecordBytes(bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Self, InvalidRosterRecord> {
        let (&record_type, body) = bytes.split_first().ok_or(InvalidRosterRecord::Length)?;
        match record_type {
            OWNER => {
                let (account_key, person_id, epoch) =
                    split_body::<32, 16, 4>(body).ok_or(InvalidRosterRecord::Length)?;
                Ok(Self::Owner {
                    account_key: AccountKey::from_bytes(account_key),
                    person_id: PersonId::from_bytes(person_id),
                    epoch: u32::from_be_bytes(epoch),
                })
            }
            MEMBER => {
                let (&account_id, body) = body
                    .split_first_chunk::<32>()
                    .ok_or(InvalidRosterRecord::Length)?;
                let (account_key, person_id, epoch) =
                    split_body::<32, 16, 4>(body).ok_or(InvalidRosterRecord::Length)?;
                Ok(Self::Member {
                    account_id: SyncAccountId::from_bytes(account_id),
                    account_key: AccountKey::from_bytes(account_key),
                    person_id: PersonId::from_bytes(person_id),
                    epoch: u32::from_be_bytes(epoch),
                })
            }
            REMOVE => {
                let (&account_id, new_epoch) = body
                    .split_first_chunk::<32>()
                    .ok_or(InvalidRosterRecord::Length)?;
                let new_epoch = new_epoch
                    .try_into()
                    .map_err(|_| InvalidRosterRecord::Length)?;
                Ok(Self::Remove {
                    account_id: SyncAccountId::from_bytes(account_id),
                    new_epoch: u32::from_be_bytes(new_epoch),
                })
            }
            CUT => {
                let (epoch, count, manifest_hash) =
                    split_body::<4, 8, 32>(body).ok_or(InvalidRosterRecord::Length)?;
                Ok(Self::Cut {
                    epoch: u32::from_be_bytes(epoch),
                    count: u64::from_be_bytes(count),
                    manifest_hash: ManifestHash::from_bytes(manifest_hash),
                })
            }
            DEVICE_CUT => {
                let (&account_id, body) = body
                    .split_first_chunk::<32>()
                    .ok_or(InvalidRosterRecord::Length)?;
                let (device_id, count, manifest_hash) =
                    split_body::<16, 8, 32>(body).ok_or(InvalidRosterRecord::Length)?;
                Ok(Self::DeviceCut {
                    account_id: SyncAccountId::from_bytes(account_id),
                    device_id: DeviceId::from_bytes(device_id),
                    count: u64::from_be_bytes(count),
                    manifest_hash: ManifestHash::from_bytes(manifest_hash),
                })
            }
            other => Err(InvalidRosterRecord::UnknownType(other)),
        }
    }
}

/// Splits `body` into exactly three fixed-length fields.
fn split_body<const A: usize, const B: usize, const C: usize>(
    body: &[u8],
) -> Option<([u8; A], [u8; B], [u8; C])> {
    let (&a, body) = body.split_first_chunk::<A>()?;
    let (&b, body) = body.split_first_chunk::<B>()?;
    let c = body.try_into().ok()?;
    Some((a, b, c))
}

impl RosterEntry {
    /// The bytes that `device` signs: the `entry` of the specification.
    pub fn signature_frame(&self) -> Result<Vec<u8>, UnsupportedVersion> {
        if self.v != VERSION {
            return Err(UnsupportedVersion(self.v));
        }
        let record = self.record.as_bytes();
        // A record is at most 256 bytes, so its length fits.
        let record_length = record.len() as u16;
        Ok([
            b"tracker/v1/roster-entry".as_slice(),
            self.owner.as_bytes(),
            self.stream.as_bytes(),
            &self.index.get().to_be_bytes(),
            self.prev.as_bytes(),
            self.device.as_bytes(),
            &record_length.to_be_bytes(),
            record,
        ]
        .concat())
    }

    /// `SHA256(entry || sig)`: the `prev` of the next entry.
    pub fn chain_hash(&self) -> Result<RosterHash, UnsupportedVersion> {
        let digest = Sha256::new()
            .chain_update(self.signature_frame()?)
            .chain_update(self.sig.as_bytes())
            .finalize();
        Ok(RosterHash::from_bytes(digest.into()))
    }

    /// Decodes the record and checks the conditions that this entry alone
    /// decides: its length for its type, that the owner record is exactly at
    /// index 1, that each account key hashes to its account, and that the epoch,
    /// for a record that has one, is at least 1. The conditions that need the earlier entries (the next
    /// index, `prev`, the membership and epoch rules) and the signature are
    /// the caller's; see [`RosterChain`](crate::RosterChain).
    pub fn record(&self) -> Result<RosterRecord, InvalidRosterRecord> {
        let record = RosterRecord::decode(self.record.as_bytes())?;
        let at_first = self.index.get() == 1;
        let (keyed, epoch) = match &record {
            RosterRecord::Owner {
                account_key, epoch, ..
            } => (Some((self.owner, account_key)), Some(epoch)),
            RosterRecord::Member {
                account_id,
                account_key,
                epoch,
                ..
            } => (Some((*account_id, account_key)), Some(epoch)),
            RosterRecord::Remove { new_epoch, .. } => (None, Some(new_epoch)),
            RosterRecord::Cut { epoch, .. } => (None, Some(epoch)),
            RosterRecord::DeviceCut { .. } => (None, None),
        };
        if at_first != matches!(record, RosterRecord::Owner { .. }) {
            return Err(InvalidRosterRecord::Position);
        }
        if keyed.is_some_and(|(account, account_key)| account_key.sync_account_id() != account) {
            return Err(InvalidRosterRecord::AccountKey);
        }
        if epoch == Some(&0) {
            return Err(InvalidRosterRecord::Epoch);
        }
        Ok(record)
    }
}
