//! Rosters (docs/sync-encryption.md, "Roster"; docs/sync-wire-protocol.md,
//! "Roster"): pulling and verifying every roster this account owns or is
//! listed on, storing the verified entries with their signers, and appending
//! an owner's entry with the compare-and-append condition.

use std::collections::HashMap;

use thiserror::Error;
use tracker_core::ProjectId;
use tracker_crypto::verify_signature;
use tracker_proto::{
    AccountKey, Certificate, Device, DeviceId, DeviceKey, ErrorCode, InvalidRosterEntry,
    RosterAccount, RosterChain, RosterEntry, RosterHash, RosterPull, RosterPush, RosterRecord,
    RosterSignature, RosterSigners, Sequence, StreamId, SyncAccountId, VERSION,
    device_certificate_frame, from_json,
};
use tracker_store::{DeviceRecord, RosterEntryRecord};

use super::{KEYRING_ATTEMPTS, PAGE, SyncEngine};
use crate::{SharingError, SyncError, Transport};

/// What the relay did wrong with a roster. The project's roster stops there;
/// the entries verified before stay stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RosterFault {
    /// The relay reports no roster, but this device verified entries of it.
    #[error(
        "the relay has lost a roster whose {verified} entries this device verified; run tracker sync repair"
    )]
    Missing { verified: u64 },
    /// The relay's roster ends below the head this device verified.
    #[error(
        "the relay's roster ends below entry {verified}, which this device verified; run tracker sync repair"
    )]
    Behind { verified: u64 },
    /// An entry fails verification: the relay is at fault.
    #[error("roster entry {index} is not authentic: {error}")]
    Invalid {
        index: u64,
        error: InvalidRosterEntry,
    },
    /// An entry has a record type that this version does not know. It is
    /// never skipped, since a later version uses one to remove a member.
    #[error(
        "roster entry {index} has a record type that this version does not know; an upgrade is needed"
    )]
    UpgradeNeeded { index: u64 },
    /// A page skips entries, or is empty before the head.
    #[error("the relay's roster page skips entries")]
    Page,
    /// Entry 1 names another owner key than the one this device holds for
    /// the project.
    #[error("the roster names another owner key than the project's")]
    OwnerKey,
}

/// A roster this account reads: one of its own projects with a type `07`
/// record, or a project shared with it by a type `04` record.
#[derive(Debug, Clone, Copy)]
pub(super) struct RosterTarget {
    pub project: [u8; 16],
    pub owner: SyncAccountId,
    pub stream: StreamId,
    /// The pinned key on the owner's devices; the key of the `04` record
    /// elsewhere.
    pub owner_key: AccountKey,
}

impl RosterTarget {
    fn path(&self) -> String {
        format!("/v1/accounts/{}/streams/{}/roster", self.owner, self.stream)
    }

    fn core_owner(&self) -> tracker_core::SyncAccountId {
        tracker_core::SyncAccountId::from_bytes(*self.owner.as_bytes())
    }

    pub fn project_id(&self) -> ProjectId {
        ProjectId::from_bytes(self.project)
    }
}

/// The owner's devices that sign a roster's entries, as stored or fetched.
/// Each is accepted only if its certificate verifies under the owner key that
/// the chain holds.
struct CertifiedDevices(HashMap<DeviceId, (DeviceKey, Certificate)>);

impl RosterSigners for CertifiedDevices {
    fn certified_key(
        &self,
        owner: SyncAccountId,
        owner_key: &AccountKey,
        device: DeviceId,
    ) -> Option<DeviceKey> {
        let (key, certificate) = self.0.get(&device)?;
        verify_signature(
            owner_key.as_bytes(),
            &device_certificate_frame(owner, device, *key),
            certificate.as_bytes(),
        )
        .ok()?;
        Some(*key)
    }

    fn verifies(&self, key: &DeviceKey, message: &[u8], sig: &RosterSignature) -> bool {
        verify_signature(key.as_bytes(), message, sig.as_bytes()).is_ok()
    }
}

/// Why a roster could not be read or appended to.
pub(super) enum RosterError {
    Fault(RosterFault),
    Sync(SyncError),
}

impl From<SyncError> for RosterError {
    fn from(error: SyncError) -> Self {
        Self::Sync(error)
    }
}

impl From<tracker_store::Error> for RosterError {
    fn from(error: tracker_store::Error) -> Self {
        Self::Sync(SyncError::Store(error))
    }
}

impl From<RosterError> for SharingError {
    fn from(error: RosterError) -> Self {
        match error {
            RosterError::Fault(fault) => Self::Roster(fault),
            RosterError::Sync(error) => Self::Sync(error),
        }
    }
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// The rosters this account reads, from the confirmed keyring.
    pub(super) fn roster_targets(&self) -> Vec<RosterTarget> {
        let own_key = AccountKey::from_bytes(self.enrollment.account_key);
        let own = self.keyring.rosters().filter_map(|project| {
            let (stream, _, _) = self.keyring.latest(project)?;
            Some(RosterTarget {
                project: *project,
                owner: self.account_id,
                stream: StreamId::from_bytes(stream),
                owner_key: own_key,
            })
        });
        let joined = self.keyring.joined().map(|(project, joined)| RosterTarget {
            project: *project,
            owner: SyncAccountId::from_bytes(joined.owner),
            stream: StreamId::from_bytes(joined.stream),
            owner_key: AccountKey::from_bytes(joined.owner_key),
        });
        own.chain(joined).collect()
    }

    /// The roster of one of this account's own projects.
    pub(super) fn own_roster_target(&self, project: &[u8; 16]) -> Option<RosterTarget> {
        let (stream, _, _) = self.keyring.latest(project)?;
        Some(RosterTarget {
            project: *project,
            owner: self.account_id,
            stream: StreamId::from_bytes(stream),
            owner_key: AccountKey::from_bytes(self.enrollment.account_key),
        })
    }

    /// The roster as this device verified and stored it.
    pub(super) fn stored_chain(&self, target: &RosterTarget) -> Result<RosterChain, SyncError> {
        let entries = self
            .store
            .roster_entries(target.core_owner(), target.stream.as_bytes())?;
        let Some(last) = entries.last() else {
            return Ok(RosterChain::new(target.owner, target.stream));
        };
        let corrupt = || SyncError::InvalidResponse("a stored roster is not valid".to_owned());
        let accounts = entries
            .iter()
            .map(|entry| {
                let index = Sequence::new(entry.index).ok_or_else(corrupt)?;
                Ok(match entry.record {
                    tracker_store::RosterRecord::Owner {
                        account_key,
                        person,
                        epoch,
                    } => RosterAccount {
                        account_id: target.owner,
                        account_key: AccountKey::from_bytes(account_key),
                        person_id: tracker_proto::PersonId::from_bytes(*person.as_bytes()),
                        epoch,
                        index,
                    },
                    tracker_store::RosterRecord::Add {
                        account,
                        account_key,
                        person,
                        epoch,
                    } => RosterAccount {
                        account_id: SyncAccountId::from_bytes(*account.as_bytes()),
                        account_key: AccountKey::from_bytes(account_key),
                        person_id: tracker_proto::PersonId::from_bytes(*person.as_bytes()),
                        epoch,
                        index,
                    },
                })
            })
            .collect::<Result<Vec<_>, SyncError>>()?;
        let head_entry: RosterEntry = from_json(last.entry.as_bytes()).map_err(|_| corrupt())?;
        let head_hash = head_entry.chain_hash().map_err(|_| corrupt())?;
        RosterChain::resume(
            target.owner,
            target.stream,
            Sequence::new(last.index).ok_or_else(corrupt)?,
            head_hash,
            accounts,
        )
        .ok_or_else(corrupt)
    }

    /// Pulls the entries after the verified head, verifies each against the
    /// chain and stores the verified ones with their signers' devices.
    /// A relay that reports the roster missing after this device verified
    /// entries of it, or a head below the verified one, is at fault, as is
    /// an entry that fails verification. Nothing is restored here: that is
    /// `tracker sync repair`'s, from the stored signed entries.
    pub(super) fn sync_roster(
        &mut self,
        target: &RosterTarget,
    ) -> Result<RosterChain, RosterError> {
        let mut chain = self.stored_chain(target)?;
        let verified = chain.head().get();
        loop {
            let head = chain.head();
            let path = format!("{}?after={head}&limit={PAGE}", target.path());
            let pull: RosterPull = match self.authorized(|token| self.relay.get(&path, Some(token)))
            {
                Ok(pull) => pull,
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) if verified == 0 => return Ok(chain),
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) => return Err(RosterError::Fault(RosterFault::Missing { verified })),
                Err(SyncError::Rejected {
                    code: ErrorCode::InvalidCursor,
                    ..
                }) => return Err(RosterError::Fault(RosterFault::Behind { verified })),
                Err(error) => return Err(error.into()),
            };
            if pull.head < head {
                return Err(RosterError::Fault(RosterFault::Behind { verified }));
            }
            if pull.entries.is_empty() {
                if pull.head > head {
                    return Err(RosterError::Fault(RosterFault::Page));
                }
                return Ok(chain);
            }
            let signers = self.roster_signers(target.owner, &pull.entries)?;
            let mut records = Vec::with_capacity(pull.entries.len());
            let mut fault = None;
            for entry in &pull.entries {
                match chain.append(entry, &signers) {
                    Ok(account) => {
                        if account.index.get() == 1 && account.account_key != target.owner_key {
                            fault = Some(RosterFault::OwnerKey);
                            break;
                        }
                        records.push((entry, account));
                    }
                    Err(error) => {
                        fault = Some(if error.is_unknown_type() {
                            RosterFault::UpgradeNeeded {
                                index: entry.index.get(),
                            }
                        } else {
                            RosterFault::Invalid {
                                index: entry.index.get(),
                                error,
                            }
                        });
                        break;
                    }
                }
            }
            if fault == Some(RosterFault::OwnerKey) {
                records.clear();
            }
            self.commit_roster(target, &signers, &records)?;
            if let Some(fault) = fault {
                return Err(RosterError::Fault(fault));
            }
            if chain.head() >= pull.head {
                return Ok(chain);
            }
        }
    }

    /// The devices that sign `entries`, from the store or else the relay.
    /// None is trusted here: the chain checks each certificate under the
    /// owner key it holds, and an unknown device fails as a wrong signer.
    fn roster_signers(
        &self,
        owner: SyncAccountId,
        entries: &[RosterEntry],
    ) -> Result<CertifiedDevices, SyncError> {
        let mut devices = HashMap::new();
        for entry in entries {
            if devices.contains_key(&entry.device) {
                continue;
            }
            if let Some(stored) = self.store.device_record(
                tracker_core::SyncAccountId::from_bytes(*owner.as_bytes()),
                tracker_core::DeviceId::from_bytes(*entry.device.as_bytes()),
            )? {
                devices.insert(
                    entry.device,
                    (
                        DeviceKey::from_bytes(stored.device_key),
                        Certificate::from_bytes(stored.certificate),
                    ),
                );
                continue;
            }
            let path = format!("/v1/accounts/{owner}/devices/{}", entry.device);
            match self.authorized(|token| self.relay.get::<Device>(&path, Some(token))) {
                Ok(device) if device.device_id == entry.device => {
                    devices.insert(entry.device, (device.device_key, device.certificate));
                }
                Ok(_)
                | Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(CertifiedDevices(devices))
    }

    /// Stores verified entries, each with its signer's device record.
    fn commit_roster(
        &self,
        target: &RosterTarget,
        signers: &CertifiedDevices,
        verified: &[(&RosterEntry, RosterAccount)],
    ) -> Result<(), RosterError> {
        if verified.is_empty() {
            return Ok(());
        }
        let owner = target.core_owner();
        let mut records = Vec::with_capacity(verified.len());
        for (entry, account) in verified {
            if let Some((key, certificate)) = signers.0.get(&entry.device) {
                match self.store.store_device(&DeviceRecord {
                    account: owner,
                    device: tracker_core::DeviceId::from_bytes(*entry.device.as_bytes()),
                    device_key: *key.as_bytes(),
                    certificate: *certificate.as_bytes(),
                }) {
                    Err(tracker_store::Error::DeviceConflict) => {
                        return Err(RosterError::Sync(SyncError::RelayFault(
                            "the relay returned another key for a roster signer that this device stored"
                                .to_owned(),
                        )));
                    }
                    result => result?,
                }
            }
            let person = tracker_core::AccountId::from_bytes(*account.person_id.as_bytes());
            let record = if account.index.get() == 1 {
                tracker_store::RosterRecord::Owner {
                    account_key: *account.account_key.as_bytes(),
                    person,
                    epoch: account.epoch,
                }
            } else {
                tracker_store::RosterRecord::Add {
                    account: tracker_core::SyncAccountId::from_bytes(
                        *account.account_id.as_bytes(),
                    ),
                    account_key: *account.account_key.as_bytes(),
                    person,
                    epoch: account.epoch,
                }
            };
            records.push(RosterEntryRecord {
                index: account.index.get(),
                record,
                entry: serde_json::to_string(entry)
                    .map_err(|error| SyncError::InvalidResponse(error.to_string()))?,
            });
        }
        self.store
            .commit_roster_entries(owner, target.stream.as_bytes(), &records)?;
        Ok(())
    }

    /// Appends the record that `next` asks for to one of this account's own
    /// rosters, until `next` asks for none. The entry is persisted as the
    /// roster's proposal before it is sent, so a retry sends the same bytes;
    /// on a lost race the roster is refreshed and `next` is asked again.
    /// Returns the verified roster.
    pub(super) fn append_roster(
        &mut self,
        target: &RosterTarget,
        next: impl Fn(&RosterChain) -> Result<Option<RosterRecord>, SharingError>,
    ) -> Result<RosterChain, SharingError> {
        let owner = target.core_owner();
        for _ in 0..KEYRING_ATTEMPTS {
            let chain = self.sync_roster(target)?;
            let Some(record) = next(&chain)? else {
                return Ok(chain);
            };
            let index = chain
                .head()
                .next()
                .ok_or_else(|| SyncError::RelayFault("the roster is full".to_owned()))?;
            let record = record.encode();
            let waiting = match self
                .store
                .roster_proposal(owner, target.stream.as_bytes())?
            {
                Some((proposed, json)) if proposed == index.get() => {
                    let entry: RosterEntry = from_json(json.as_bytes()).map_err(|error| {
                        SyncError::InvalidResponse(format!(
                            "a stored roster proposal is invalid: {error}"
                        ))
                    })?;
                    (entry.record == record && entry.prev == chain.head_hash()).then_some(entry)
                }
                _ => None,
            };
            let entry = match waiting {
                Some(entry) => entry,
                None => {
                    let entry = self.sign_roster_entry(target, index, chain.head_hash(), record)?;
                    let json = serde_json::to_string(&entry)
                        .map_err(|error| SyncError::InvalidResponse(error.to_string()))?;
                    self.store.propose_roster_entry(
                        owner,
                        target.stream.as_bytes(),
                        index.get(),
                        &json,
                    )?;
                    entry
                }
            };
            let push = RosterPush {
                entry: entry.clone(),
                if_head: chain.head(),
            };
            let path = target.path();
            match self
                .authorized(|token| self.relay.post::<_, RosterEntry>(&path, &push, Some(token)))
            {
                Ok(stored) if stored == entry => {}
                Ok(_) => {
                    return Err(SyncError::RelayFault(
                        "the relay answered a roster entry with another one".to_owned(),
                    )
                    .into());
                }
                // Another device appended first: refresh and ask again.
                Err(SyncError::Rejected {
                    code: ErrorCode::HeadChanged,
                    ..
                }) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(SyncError::Busy.into())
    }

    fn sign_roster_entry(
        &self,
        target: &RosterTarget,
        index: Sequence,
        prev: RosterHash,
        record: tracker_proto::RosterRecordBytes,
    ) -> Result<RosterEntry, SyncError> {
        let mut entry = RosterEntry {
            v: VERSION,
            owner: target.owner,
            stream: target.stream,
            index,
            prev,
            device: self.device_id,
            record,
            sig: RosterSignature::from_bytes([0; 64]),
        };
        let frame = entry
            .signature_frame()
            .map_err(|error| SyncError::InvalidResponse(error.to_string()))?;
        entry.sig = RosterSignature::from_bytes(self.secrets.device.sign(&frame));
        Ok(entry)
    }
}
