//! An account's device list: public entries signed by the account key or by a
//! device, chained by hash. See "The device list" in `docs/sync-encryption.md`
//! and "Objects for device removal" in `docs/sync-wire-protocol.md`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{
    DeviceId, DeviceKey, DeviceListHash, DeviceListRecordBytes, DeviceListSignature, KeyCheck,
    ManifestHash, Sequence, SyncAccountId, UnsupportedVersion, VERSION, message::json_objects,
};

impl DeviceListHash {
    /// The `prev` of the entry at index 1.
    pub const ZERO: Self = Self::from_bytes([0; 32]);
}

/// One signed device list entry. Its `record` stays undecoded until
/// [`DeviceListEntry::record`], so that an unknown type can be reported as
/// one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct DeviceListEntry {
    pub v: u32,
    /// The account whose list this is.
    pub account: SyncAccountId,
    /// The entry's position, from 1.
    pub index: Sequence,
    pub prev: DeviceListHash,
    pub record: DeviceListRecordBytes,
    /// By the key that the record's type names; see
    /// [`DeviceListRecord::signer`].
    pub sig: DeviceListSignature,
}

fn check_device_list_entry(entry: &DeviceListEntry) -> Result<(), &'static str> {
    if entry.index == Sequence::ZERO {
        return Err("a device list entry's index must be positive");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct DeviceListPush {
    pub entry: DeviceListEntry,
    /// The list head that the entry follows.
    pub if_head: Sequence,
    /// Set by repair on a removal (`02`) it verified, so that envelopes the
    /// removed device pushed to a restored relay do not block it. Omitted
    /// when false, as older peers send it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub returned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct DeviceListPull {
    pub head: Sequence,
    pub entries: Vec<DeviceListEntry>,
}

json_objects! {
    DeviceListEntry(check_device_list_entry),
    DeviceListPush,
    DeviceListPull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidDeviceListRecord {
    /// A client stops reading the list and reports that an upgrade is needed;
    /// the relay answers `unsupported_version`. Never skip it.
    #[error("device list record type {0:#04x} is not known to this version")]
    UnknownType(u8),
    #[error("device list record has the wrong length for its type")]
    Length,
    #[error("entry 1 of a device list must add a device")]
    Position,
}

/// A decoded device list record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceListRecord {
    /// Type `01`, signed by the account key: adds a device.
    Add {
        device_id: DeviceId,
        device_key: DeviceKey,
        /// The signer's clock, in seconds since 1970. No rule depends on it.
        time: u64,
    },
    /// Type `02`, signed by the account key: removes a device, whose device
    /// manifest has `count` digests and hashes to `manifest_hash`.
    Remove {
        device_id: DeviceId,
        time: u64,
        count: u64,
        manifest_hash: ManifestHash,
    },
    /// Type `03`, signed by the device itself: the device retires.
    Retire { device_id: DeviceId, time: u64 },
    /// Type `04`, signed by the account key: a new keyring generation. Changing
    /// the keys is not built; a reader verifies this record and reads on, but
    /// on its own account's list it then stops and reports that an upgrade is
    /// needed, since it cannot read the next generation.
    Generation {
        generation: u32,
        key_check: KeyCheck,
        time: u64,
    },
}

/// Whose key signs a device list entry: what its record's type names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceListSigner {
    /// The account key.
    Account,
    /// The key that the list's `01` record gave this device.
    Device(DeviceId),
}

const ADD: u8 = 1;
const REMOVE: u8 = 2;
const RETIRE: u8 = 3;
const GENERATION: u8 = 4;

impl DeviceListRecord {
    /// Whose key must sign the entry that holds this record.
    pub fn signer(&self) -> DeviceListSigner {
        match self {
            Self::Retire { device_id, .. } => DeviceListSigner::Device(*device_id),
            Self::Add { .. } | Self::Remove { .. } | Self::Generation { .. } => {
                DeviceListSigner::Account
            }
        }
    }

    pub fn encode(&self) -> DeviceListRecordBytes {
        let bytes = match self {
            Self::Add {
                device_id,
                device_key,
                time,
            } => [
                &[ADD][..],
                device_id.as_bytes(),
                device_key.as_bytes(),
                &time.to_be_bytes(),
            ]
            .concat(),
            Self::Remove {
                device_id,
                time,
                count,
                manifest_hash,
            } => [
                &[REMOVE][..],
                device_id.as_bytes(),
                &time.to_be_bytes(),
                &count.to_be_bytes(),
                manifest_hash.as_bytes(),
            ]
            .concat(),
            Self::Retire { device_id, time } => {
                [&[RETIRE][..], device_id.as_bytes(), &time.to_be_bytes()].concat()
            }
            Self::Generation {
                generation,
                key_check,
                time,
            } => [
                &[GENERATION][..],
                &generation.to_be_bytes(),
                key_check.as_bytes(),
                &time.to_be_bytes(),
            ]
            .concat(),
        };
        // A known record has 25 to 65 bytes, within the bounds.
        DeviceListRecordBytes(bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Self, InvalidDeviceListRecord> {
        let (&record_type, body) = bytes.split_first().ok_or(InvalidDeviceListRecord::Length)?;
        let mut body = Fields(body);
        let record = match record_type {
            ADD => Self::Add {
                device_id: DeviceId::from_bytes(body.take()?),
                device_key: DeviceKey::from_bytes(body.take()?),
                time: u64::from_be_bytes(body.take()?),
            },
            REMOVE => Self::Remove {
                device_id: DeviceId::from_bytes(body.take()?),
                time: u64::from_be_bytes(body.take()?),
                count: u64::from_be_bytes(body.take()?),
                manifest_hash: ManifestHash::from_bytes(body.take()?),
            },
            RETIRE => Self::Retire {
                device_id: DeviceId::from_bytes(body.take()?),
                time: u64::from_be_bytes(body.take()?),
            },
            GENERATION => Self::Generation {
                generation: u32::from_be_bytes(body.take()?),
                key_check: KeyCheck::from_bytes(body.take()?),
                time: u64::from_be_bytes(body.take()?),
            },
            other => return Err(InvalidDeviceListRecord::UnknownType(other)),
        };
        if !body.0.is_empty() {
            return Err(InvalidDeviceListRecord::Length);
        }
        Ok(record)
    }
}

/// A record body read field by field.
struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], InvalidDeviceListRecord> {
        let (&field, rest) = self
            .0
            .split_first_chunk::<N>()
            .ok_or(InvalidDeviceListRecord::Length)?;
        self.0 = rest;
        Ok(field)
    }
}

impl DeviceListEntry {
    /// The bytes that the record's signer signs: the `entry` of the
    /// specification.
    pub fn signature_frame(&self) -> Result<Vec<u8>, UnsupportedVersion> {
        if self.v != VERSION {
            return Err(UnsupportedVersion(self.v));
        }
        let record = self.record.as_bytes();
        // A record is at most 256 bytes, so its length fits.
        let record_length = record.len() as u16;
        Ok([
            b"tracker/v1/device-list-entry".as_slice(),
            self.account.as_bytes(),
            &self.index.get().to_be_bytes(),
            self.prev.as_bytes(),
            &record_length.to_be_bytes(),
            record,
        ]
        .concat())
    }

    /// `SHA256(entry || sig)`: the `prev` of the next entry.
    pub fn chain_hash(&self) -> Result<DeviceListHash, UnsupportedVersion> {
        let digest = Sha256::new()
            .chain_update(self.signature_frame()?)
            .chain_update(self.sig.as_bytes())
            .finalize();
        Ok(DeviceListHash::from_bytes(digest.into()))
    }

    /// Decodes the record and checks what this entry alone decides: its length
    /// for its type, and that entry 1 adds a device. The conditions that need
    /// the earlier entries (the next index, `prev`, which devices the list
    /// holds, the generation) and the signature are the caller's; see
    /// [`DeviceListChain`](crate::DeviceListChain).
    pub fn record(&self) -> Result<DeviceListRecord, InvalidDeviceListRecord> {
        let record = DeviceListRecord::decode(self.record.as_bytes())?;
        if self.index.get() == 1 && !matches!(record, DeviceListRecord::Add { .. }) {
            return Err(InvalidDeviceListRecord::Position);
        }
        Ok(record)
    }
}
