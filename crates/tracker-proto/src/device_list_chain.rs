//! A device list verified as a chain: the rules that need the earlier entries,
//! so that the relay and every client accept exactly the same lists, and the
//! state of each device that it derives. See "The device list" in
//! `docs/sync-encryption.md` and "Device list checks" in
//! `docs/sync-wire-protocol.md`.
//!
//! Signatures are checked through the caller's [`DeviceListSigners`], so this
//! crate needs no signature library.

use thiserror::Error;

use crate::{
    AccountKey, DeviceId, DeviceKey, DeviceListEntry, DeviceListHash, DeviceListRecord,
    DeviceListSignature, DeviceListSigner, EnvelopeDigest, InvalidDeviceListRecord,
    InvalidManifest, ManifestHash, Sequence, SyncAccountId, VERSION, cut::check_order,
    device_manifest_hash,
};

/// Why an entry cannot follow a device list. Each rule has its own error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidDeviceListEntry {
    #[error("device list entry version {0} is not supported")]
    Version(u32),
    #[error("the entry names another account than the list's")]
    OtherAccount,
    #[error("the entry's index is not the one after the head")]
    Index,
    #[error("the entry's prev is not the hash of the head entry")]
    Prev,
    /// What the entry's record alone decides, including an unknown type and a
    /// first entry that does not add a device.
    #[error(transparent)]
    Record(#[from] InvalidDeviceListRecord),
    #[error("the entry's signature does not verify under the key its type names")]
    Signature,
    #[error("the entry names a device that the list has not added")]
    NotListed,
    #[error("the entry adds a device ID that the list has already added")]
    DeviceListed,
    #[error("the entry adds a device key that the list has already added")]
    KeyListed,
    #[error("the entry names a device that the list has already removed")]
    AlreadyRemoved,
    #[error("the entry retires a device that has already retired")]
    AlreadyRetired,
    #[error("the entry's generation is not the last one + 1")]
    Generation,
}

impl InvalidDeviceListEntry {
    /// Whether the entry is of a record type that this version does not know:
    /// a client reports that an upgrade is needed, and the relay answers
    /// `unsupported_version`. It is never skipped.
    pub fn is_unknown_type(&self) -> bool {
        matches!(self, Self::Record(InvalidDeviceListRecord::UnknownType(_)))
    }
}

/// A key that signs device list entries: both are Ed25519 public keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceListKey {
    Account(AccountKey),
    Device(DeviceKey),
}

impl DeviceListKey {
    pub fn as_bytes(&self) -> &[u8; 32] {
        match self {
            Self::Account(key) => key.as_bytes(),
            Self::Device(key) => key.as_bytes(),
        }
    }
}

/// How the caller checks signatures.
pub trait DeviceListSigners {
    /// Whether `sig` is a valid strict Ed25519 signature of `message` by `key`.
    fn verifies(&self, key: &DeviceListKey, message: &[u8], sig: &DeviceListSignature) -> bool;
}

/// A device's state on the list. One that the list has not added has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceState {
    /// From its `01` until a `02` or `03` names it.
    Live,
    /// A `03` names it and no `02` does.
    Retired,
    /// A `02` names it, after a `03` or not.
    Removed,
}

/// A device's removal, from a type `02` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceRemoval {
    /// The number of digests in its device manifest.
    pub count: u64,
    pub manifest_hash: ManifestHash,
    /// The entry that removed it.
    pub index: Sequence,
}

/// A device that the list has added, with what later entries said of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListedDevice {
    pub device_id: DeviceId,
    pub device_key: DeviceKey,
    /// The entry that added it.
    pub added: Sequence,
    /// The entry in which it retired.
    pub retired: Option<Sequence>,
    pub removed: Option<DeviceRemoval>,
}

impl ListedDevice {
    pub fn state(&self) -> DeviceState {
        match (self.removed, self.retired) {
            (Some(_), _) => DeviceState::Removed,
            (None, Some(_)) => DeviceState::Retired,
            (None, None) => DeviceState::Live,
        }
    }
}

/// What one verified entry changed: its record, at its index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceListChange {
    pub index: Sequence,
    pub record: DeviceListRecord,
}

/// A device list's verified entries, summarized: everything the next entry is
/// checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceListChain {
    account: SyncAccountId,
    account_key: AccountKey,
    head: Sequence,
    head_hash: DeviceListHash,
    /// In the order the list added them.
    devices: Vec<ListedDevice>,
    /// The last keyring generation that a `04` named, or 0.
    generation: u32,
}

impl DeviceListChain {
    /// The list of the account that `account_key` names, before its first
    /// entry. The key is the pinned one for the account's own list, and the
    /// one that the roster gives for another account's.
    pub fn new(account_key: AccountKey) -> Self {
        Self {
            account: account_key.sync_account_id(),
            account_key,
            head: Sequence::ZERO,
            head_hash: DeviceListHash::ZERO,
            devices: Vec::new(),
            generation: 0,
        }
    }

    /// A list from the state that an earlier verification stored: its head,
    /// the head entry's chain hash, and the change of every entry in index
    /// order. `None` if they cannot describe a verified list: one change for
    /// each entry, each meeting its record's conditions, and the first adds a
    /// device. Signatures are not checked again.
    pub fn resume(
        account_key: AccountKey,
        head: Sequence,
        head_hash: DeviceListHash,
        changes: Vec<DeviceListChange>,
    ) -> Option<Self> {
        let empty_at_zero = (head == Sequence::ZERO) == (head_hash == DeviceListHash::ZERO);
        if changes.len() as u64 != head.get() || !empty_at_zero {
            return None;
        }
        let mut chain = Self::new(account_key);
        for (at, change) in changes.into_iter().enumerate() {
            let adds = matches!(change.record, DeviceListRecord::Add { .. });
            if change.index.get() != at as u64 + 1 || (at == 0 && !adds) {
                return None;
            }
            chain.check_record(&change.record).ok()?;
            chain.record(change);
        }
        chain.head = head;
        chain.head_hash = head_hash;
        Some(chain)
    }

    /// Verifies `entries` from index 1, in order. On failure, returns the
    /// position in `entries` of the first entry that does not follow.
    pub fn verify(
        account_key: AccountKey,
        entries: &[DeviceListEntry],
        signers: &impl DeviceListSigners,
    ) -> Result<Self, (usize, InvalidDeviceListEntry)> {
        let mut chain = Self::new(account_key);
        for (at, entry) in entries.iter().enumerate() {
            chain.append(entry, signers).map_err(|error| (at, error))?;
        }
        Ok(chain)
    }

    pub fn account(&self) -> SyncAccountId {
        self.account
    }

    pub fn account_key(&self) -> AccountKey {
        self.account_key
    }

    /// The index of the last verified entry, or 0 before the first.
    pub fn head(&self) -> Sequence {
        self.head
    }

    /// The `prev` that the next entry must carry.
    pub fn head_hash(&self) -> DeviceListHash {
        self.head_hash
    }

    /// The devices that the list has added, in that order, whatever their
    /// state now.
    pub fn devices(&self) -> &[ListedDevice] {
        &self.devices
    }

    /// The device, if the list has added it.
    pub fn device(&self, device: DeviceId) -> Option<&ListedDevice> {
        self.devices
            .iter()
            .find(|listed| listed.device_id == device)
    }

    /// The device's state, or `None` if the list has not added it.
    pub fn state(&self, device: DeviceId) -> Option<DeviceState> {
        self.device(device).map(ListedDevice::state)
    }

    /// The last keyring generation that the list named, or 0 if none.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Checks a fetched device manifest against the list's removal of
    /// `device`: its length, order, absence of repeats and hash.
    pub fn verify_manifest(
        &self,
        device: DeviceId,
        digests: &[EnvelopeDigest],
    ) -> Result<(), InvalidManifest> {
        let removal = self
            .device(device)
            .and_then(|listed| listed.removed)
            .ok_or(InvalidManifest::NoRemoval)?;
        if digests.len() as u64 != removal.count {
            return Err(InvalidManifest::Count);
        }
        check_order(digests)?;
        if device_manifest_hash(self.account, device, digests) != removal.manifest_hash {
            return Err(InvalidManifest::Hash);
        }
        Ok(())
    }

    /// Checks that `entry` can follow the head, and returns what it changes.
    /// Nothing changes; [`DeviceListChain::append`] also records it.
    ///
    /// The signer depends on the record's type, so the record is decoded
    /// before the signature is checked: an unknown type is reported whoever
    /// signed it. Either way the reader stops.
    pub fn verify_next(
        &self,
        entry: &DeviceListEntry,
        signers: &impl DeviceListSigners,
    ) -> Result<DeviceListChange, InvalidDeviceListEntry> {
        if entry.v != VERSION {
            return Err(InvalidDeviceListEntry::Version(entry.v));
        }
        if entry.account != self.account {
            return Err(InvalidDeviceListEntry::OtherAccount);
        }
        if self.head.next() != Some(entry.index) {
            return Err(InvalidDeviceListEntry::Index);
        }
        if entry.prev != self.head_hash {
            return Err(InvalidDeviceListEntry::Prev);
        }
        let record = entry.record()?;
        let key = match record.signer() {
            DeviceListSigner::Account => DeviceListKey::Account(self.account_key),
            DeviceListSigner::Device(device) => DeviceListKey::Device(
                self.device(device)
                    .ok_or(InvalidDeviceListEntry::NotListed)?
                    .device_key,
            ),
        };
        let frame = entry
            .signature_frame()
            .map_err(|_| InvalidDeviceListEntry::Version(entry.v))?;
        if !signers.verifies(&key, &frame, &entry.sig) {
            return Err(InvalidDeviceListEntry::Signature);
        }
        self.check_record(&record)?;
        Ok(DeviceListChange {
            index: entry.index,
            record,
        })
    }

    /// Verifies `entry` as [`DeviceListChain::verify_next`] does and makes it
    /// the head.
    pub fn append(
        &mut self,
        entry: &DeviceListEntry,
        signers: &impl DeviceListSigners,
    ) -> Result<DeviceListChange, InvalidDeviceListEntry> {
        let change = self.verify_next(entry, signers)?;
        self.head_hash = entry
            .chain_hash()
            .map_err(|_| InvalidDeviceListEntry::Version(entry.v))?;
        self.head = entry.index;
        self.record(change);
        Ok(change)
    }

    /// The conditions of the record's type against the earlier entries.
    fn check_record(&self, record: &DeviceListRecord) -> Result<(), InvalidDeviceListEntry> {
        match record {
            DeviceListRecord::Add {
                device_id,
                device_key,
                ..
            } => {
                if self.device(*device_id).is_some() {
                    return Err(InvalidDeviceListEntry::DeviceListed);
                }
                if self
                    .devices
                    .iter()
                    .any(|listed| listed.device_key == *device_key)
                {
                    return Err(InvalidDeviceListEntry::KeyListed);
                }
            }
            DeviceListRecord::Remove { device_id, .. } => {
                let listed = self
                    .device(*device_id)
                    .ok_or(InvalidDeviceListEntry::NotListed)?;
                if listed.removed.is_some() {
                    return Err(InvalidDeviceListEntry::AlreadyRemoved);
                }
            }
            DeviceListRecord::Retire { device_id, .. } => {
                let listed = self
                    .device(*device_id)
                    .ok_or(InvalidDeviceListEntry::NotListed)?;
                if listed.removed.is_some() {
                    return Err(InvalidDeviceListEntry::AlreadyRemoved);
                }
                if listed.retired.is_some() {
                    return Err(InvalidDeviceListEntry::AlreadyRetired);
                }
            }
            DeviceListRecord::Generation { generation, .. } => {
                if self.generation.checked_add(1) != Some(*generation) {
                    return Err(InvalidDeviceListEntry::Generation);
                }
            }
        }
        Ok(())
    }

    fn record(&mut self, change: DeviceListChange) {
        let index = change.index;
        match change.record {
            DeviceListRecord::Add {
                device_id,
                device_key,
                ..
            } => self.devices.push(ListedDevice {
                device_id,
                device_key,
                added: index,
                retired: None,
                removed: None,
            }),
            DeviceListRecord::Remove {
                device_id,
                count,
                manifest_hash,
                ..
            } => {
                if let Some(listed) = self.device_mut(device_id) {
                    listed.removed = Some(DeviceRemoval {
                        count,
                        manifest_hash,
                        index,
                    });
                }
            }
            DeviceListRecord::Retire { device_id, .. } => {
                if let Some(listed) = self.device_mut(device_id) {
                    listed.retired = Some(index);
                }
            }
            DeviceListRecord::Generation { generation, .. } => self.generation = generation,
        }
    }

    fn device_mut(&mut self, device: DeviceId) -> Option<&mut ListedDevice> {
        self.devices
            .iter_mut()
            .find(|listed| listed.device_id == device)
    }
}
