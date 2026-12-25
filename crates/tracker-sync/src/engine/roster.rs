//! Rosters (docs/sync-encryption.md, "Roster"; docs/sync-wire-protocol.md,
//! "Roster"): pulling and verifying every roster this account owns or is
//! listed on, storing the verified entries with their signers, and appending
//! an owner's entry with the compare-and-append condition.

use std::collections::HashMap;

use thiserror::Error;
use tracker_core::ProjectId;
use tracker_crypto::verify_signature;
use tracker_proto::{
    AccountKey, Certificate, Device, DeviceId, DeviceKey, ErrorCode, InvalidManifest,
    InvalidRosterEntry, ManifestHash, RosterAccount, RosterChain, RosterChange, RosterCut,
    RosterEntry, RosterHash, RosterPull, RosterPush, RosterRecord, RosterRemoval, RosterSignature,
    RosterSigners, Sequence, StreamId, SyncAccountId, VERSION, device_certificate_frame, from_json,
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
    /// The manifest of a verified cut fails its checks: the relay is at
    /// fault, as for an entry that fails.
    #[error("the manifest of the cut of key epoch {epoch} is not authentic: {error}")]
    Manifest { epoch: u32, error: InvalidManifest },
    /// The pages of a cut's manifest do not fit together: another epoch or
    /// count, or a wrong position.
    #[error(
        "the relay's pages of the manifest of the cut of key epoch {epoch} do not fit together"
    )]
    ManifestPage { epoch: u32 },
}

/// Who may have signed an envelope of a shared stream (rule 1).
pub(super) enum Signers {
    /// An own project with no verified roster entry yet: one of this
    /// account's devices, verified as for a project that is not shared.
    Own,
    /// The roster accounts whose device with the envelope's device ID
    /// verifies it, at least one, in roster order, and the roster read.
    Roster {
        accounts: Vec<RosterAccount>,
        chain: Box<RosterChain>,
    },
}

/// A roster fault, as the error that stops a project's stream.
pub(super) fn roster_fault(fault: RosterFault) -> SyncError {
    SyncError::RelayFault(format!("the project's roster: {fault}"))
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
    /// The roster of an invitation not yet accepted. Its project and owner
    /// key are not known until the invitation is opened and the roster
    /// read, so they are left empty: read it with `pull_roster` and no owner
    /// key, and without storing it.
    pub fn invitation(owner: SyncAccountId, stream: StreamId) -> Self {
        Self {
            project: [0; 16],
            owner,
            stream,
            owner_key: AccountKey::from_bytes([0; 32]),
        }
    }

    pub(super) fn path(&self) -> String {
        format!("/v1/accounts/{}/streams/{}/roster", self.owner, self.stream)
    }

    pub(super) fn core_owner(&self) -> tracker_core::SyncAccountId {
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
    /// The roster of a shared project, own (type `07`) or joined (type
    /// `04`), whether or not this account left it.
    pub(super) fn roster_target(&self, project: &[u8; 16]) -> Option<RosterTarget> {
        if self.keyring.has_roster(project) {
            return self.own_roster_target(project);
        }
        let (_, joined) = self
            .keyring
            .joined()
            .find(|(joined, _)| *joined == project)?;
        Some(RosterTarget {
            project: *project,
            owner: SyncAccountId::from_bytes(joined.owner),
            stream: StreamId::from_bytes(joined.stream),
            owner_key: AccountKey::from_bytes(joined.owner_key),
        })
    }

    /// The rosters that sync: every one this account reads, except those
    /// of projects it left.
    pub(super) fn synced_roster_targets(&self) -> Vec<RosterTarget> {
        self.roster_targets()
            .into_iter()
            .filter(|target| !self.keyring.has_left(&target.project))
            .collect()
    }

    /// Finds who may have signed an envelope of a shared stream (rule 1 of
    /// "Authorship"): the roster accounts with a certified device of the
    /// envelope's device ID whose key verifies its signature. If none
    /// qualifies, the roster is refreshed once and the devices that were
    /// missing are asked for again; if still none does, the envelope is not
    /// authentic, which also covers an envelope whose roster entry this
    /// device has not verified yet: its stream waits. Several accounts are
    /// decided after decrypting, by the op's actor.
    /// A roster with no verified entry is an own project not shared yet,
    /// whose envelopes are this account's.
    pub(super) fn roster_signer(
        &mut self,
        target: &RosterTarget,
        envelope: &tracker_proto::Envelope,
        header: &tracker_proto::EnvelopeHeader,
    ) -> Result<Signers, SyncError> {
        let frame = header.signature_frame(&envelope.ciphertext);
        for refresh in [false, true] {
            let chain = if refresh {
                self.roster_devices
                    .borrow_mut()
                    .retain(|_, known| known.is_some());
                self.refresh_roster(target)?
            } else {
                self.stored_chain(target)?
            };
            if chain.head().get() == 0 {
                if target.owner != self.account_id {
                    continue;
                }
                self.verify_envelope(envelope, target.stream, false)?;
                return Ok(Signers::Own);
            }
            let mut accounts: Vec<RosterAccount> = Vec::new();
            for account in chain.accounts() {
                // An account added again is listed once per entry that added
                // it, and is one candidate.
                if accounts
                    .iter()
                    .any(|found| found.account_id == account.account_id)
                {
                    continue;
                }
                let Some(key) = self.roster_device_key(
                    account.account_id,
                    &account.account_key,
                    envelope.device,
                )?
                else {
                    continue;
                };
                if verify_signature(key.as_bytes(), &frame, envelope.sig.as_bytes()).is_ok() {
                    accounts.push(*account);
                }
            }
            if !accounts.is_empty() {
                return Ok(Signers::Roster {
                    accounts,
                    chain: Box::new(chain),
                });
            }
        }
        Err(SyncError::RelayFault(
            "an envelope's signer is not a certified device of any account on the roster"
                .to_owned(),
        ))
    }

    /// Pulls a roster again, as the authorship rules do before a verdict
    /// that a longer roster could change. A fault stops the stream.
    pub(super) fn refresh_roster(
        &mut self,
        target: &RosterTarget,
    ) -> Result<RosterChain, SyncError> {
        match self.sync_roster(target) {
            Ok(chain) => Ok(chain),
            Err(RosterError::Fault(fault)) => Err(roster_fault(fault)),
            Err(RosterError::Sync(error)) => Err(error),
        }
    }

    /// Whether a shared project's roster verifies, read once per engine
    /// unless a sync already read it. A roster fault stops the project's
    /// stream, push and pull, while other projects go on. A project this
    /// account was removed from passes unread: it is neither pulled nor
    /// pushed, and its repair has nothing to restore.
    pub(super) fn roster_gate(&mut self, project: &[u8; 16]) -> Result<(), SyncError> {
        let Some(target) = self.roster_target(project) else {
            return Ok(());
        };
        let fault = match self.roster_checks.get(project) {
            Some(checked) => *checked,
            None if self.is_removed(project)? => {
                self.roster_checks.insert(*project, None);
                None
            }
            None => match self.sync_roster(&target) {
                Ok(_) => None,
                Err(RosterError::Fault(fault)) => Some(fault),
                Err(RosterError::Sync(error)) => return Err(error),
            },
        };
        fault.map_or(Ok(()), |fault| Err(roster_fault(fault)))
    }

    /// The key of a device of a roster account, its certificate checked
    /// under the account key the roster holds. `None` if the relay holds no
    /// such device. Results are kept by account and device ID.
    pub(super) fn roster_device_key(
        &self,
        account: SyncAccountId,
        account_key: &AccountKey,
        device: DeviceId,
    ) -> Result<Option<DeviceKey>, SyncError> {
        if let Some(known) = self.roster_devices.borrow().get(&(account, device)) {
            return Ok(*known);
        }
        let core_account = tracker_core::SyncAccountId::from_bytes(*account.as_bytes());
        let core_device = tracker_core::DeviceId::from_bytes(*device.as_bytes());
        let certified = |key: &DeviceKey, certificate: &Certificate| {
            verify_signature(
                account_key.as_bytes(),
                &device_certificate_frame(account, device, *key),
                certificate.as_bytes(),
            )
            .is_ok()
        };
        let key = if account == self.account_id {
            match self.device_key(device) {
                Ok(key) => Some(key),
                Err(SyncError::RelayFault(_)) => None,
                Err(error) => return Err(error),
            }
        } else if let Some(stored) = self.store.device_record(core_account, core_device)? {
            let key = DeviceKey::from_bytes(stored.device_key);
            certified(&key, &Certificate::from_bytes(stored.certificate)).then_some(key)
        } else {
            let path = format!("/v1/accounts/{account}/devices/{device}");
            match self.authorized(|token| self.relay.get::<Device>(&path, Some(token))) {
                Ok(listed) if listed.device_id == device => {
                    if !certified(&listed.device_key, &listed.certificate) {
                        return Err(SyncError::RelayFault(
                            "a device certificate of a roster account is invalid".to_owned(),
                        ));
                    }
                    match self.store.store_device(&DeviceRecord {
                        account: core_account,
                        device: core_device,
                        device_key: *listed.device_key.as_bytes(),
                        certificate: *listed.certificate.as_bytes(),
                    }) {
                        Err(tracker_store::Error::DeviceConflict) => {
                            return Err(SyncError::RelayFault(
                                "the relay returned another key for a device that this device stored"
                                    .to_owned(),
                            ));
                        }
                        result => result?,
                    }
                    Some(listed.device_key)
                }
                Ok(_) => {
                    return Err(SyncError::RelayFault(
                        "the relay returned another device".to_owned(),
                    ));
                }
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) => None,
                Err(error) => return Err(error),
            }
        };
        self.roster_devices
            .borrow_mut()
            .insert((account, device), key);
        Ok(key)
    }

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
        resume_stored(target.owner, target.stream, &entries)
    }

    /// Pulls the entries after the verified head, verifies each against the
    /// chain and stores the verified ones with their signers' devices.
    /// A relay that reports the roster missing after this device verified
    /// entries of it, or a head below the verified one, is at fault, as is
    /// an entry that fails verification. Nothing is restored here: that is
    /// `tracker sync repair`'s, from the stored signed entries.
    /// The result is kept for `roster_gate`.
    pub(super) fn sync_roster(
        &mut self,
        target: &RosterTarget,
    ) -> Result<RosterChain, RosterError> {
        let result = self.pull_roster(target, Some(&target.owner_key), true);
        match &result {
            Ok(_) => {
                self.roster_checks.insert(target.project, None);
            }
            Err(RosterError::Fault(fault)) => {
                self.roster_checks.insert(target.project, Some(*fault));
            }
            Err(RosterError::Sync(_)) => {}
        }
        result
    }

    /// As `sync_roster`. Entry 1 must name `owner_key` if one is given; with
    /// `commit` false nothing is stored, as for an invitation not yet
    /// accepted, and `target.project` is not read. A stored roster then
    /// fetches the manifest of each cut it holds none for.
    pub(super) fn pull_roster(
        &mut self,
        target: &RosterTarget,
        owner_key: Option<&AccountKey>,
        commit: bool,
    ) -> Result<RosterChain, RosterError> {
        let chain = self.pull_roster_entries(target, owner_key, commit)?;
        if commit {
            self.fetch_manifests(target, &chain)?;
        }
        Ok(chain)
    }

    fn pull_roster_entries(
        &mut self,
        target: &RosterTarget,
        owner_key: Option<&AccountKey>,
        commit: bool,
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
                    Ok(RosterChange::Added(account))
                        if account.index.get() == 1
                            && owner_key.is_some_and(|key| account.account_key != *key) =>
                    {
                        fault = Some(RosterFault::OwnerKey);
                        break;
                    }
                    // Device cuts are not applied yet: stop as at a record
                    // type that this version does not know.
                    Ok(RosterChange::DeviceCut(_)) => {
                        fault = Some(RosterFault::UpgradeNeeded {
                            index: entry.index.get(),
                        });
                        break;
                    }
                    Ok(change) => records.push((entry, change)),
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
            if commit {
                self.commit_roster(target, &signers, &records)?;
            }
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
        verified: &[(&RosterEntry, RosterChange)],
    ) -> Result<(), RosterError> {
        if verified.is_empty() {
            return Ok(());
        }
        let owner = target.core_owner();
        let mut records = Vec::with_capacity(verified.len());
        for (entry, change) in verified {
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
            let record = match change {
                RosterChange::Added(account) if account.index.get() == 1 => {
                    tracker_store::RosterRecord::Owner {
                        account_key: *account.account_key.as_bytes(),
                        person: tracker_core::AccountId::from_bytes(*account.person_id.as_bytes()),
                        epoch: account.epoch,
                    }
                }
                RosterChange::Added(account) => tracker_store::RosterRecord::Add {
                    account: tracker_core::SyncAccountId::from_bytes(
                        *account.account_id.as_bytes(),
                    ),
                    account_key: *account.account_key.as_bytes(),
                    person: tracker_core::AccountId::from_bytes(*account.person_id.as_bytes()),
                    epoch: account.epoch,
                },
                RosterChange::Removed(removal) => tracker_store::RosterRecord::Remove {
                    account: tracker_core::SyncAccountId::from_bytes(
                        *removal.account_id.as_bytes(),
                    ),
                    new_epoch: removal.new_epoch,
                },
                RosterChange::Cut(cut) => tracker_store::RosterRecord::Cut {
                    epoch: cut.epoch,
                    count: cut.count,
                    manifest_hash: *cut.manifest_hash.as_bytes(),
                },
                // Never collected: `pull_roster_entries` stops before one.
                RosterChange::DeviceCut(cut) => {
                    return Err(RosterError::Fault(RosterFault::UpgradeNeeded {
                        index: cut.index.get(),
                    }));
                }
            };
            records.push(RosterEntryRecord {
                index: change.index().get(),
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
        for _ in 0..KEYRING_ATTEMPTS {
            let chain = self.sync_roster(target)?;
            let Some(record) = next(&chain)? else {
                return Ok(chain);
            };
            self.try_append_roster(target, &chain, record)?;
        }
        Err(SyncError::Busy.into())
    }

    /// One attempt to append `record` after the head of `chain`, reusing the
    /// proposal this device stored for that index if it is the same entry.
    /// `false` if another entry was appended first.
    pub(super) fn try_append_roster(
        &mut self,
        target: &RosterTarget,
        chain: &RosterChain,
        record: RosterRecord,
    ) -> Result<bool, SharingError> {
        let owner = target.core_owner();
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
        match self.authorized(|token| self.relay.post::<_, RosterEntry>(&path, &push, Some(token)))
        {
            Ok(stored) if stored == entry => Ok(true),
            Ok(_) => Err(SyncError::RelayFault(
                "the relay answered a roster entry with another one".to_owned(),
            )
            .into()),
            // Another device appended first: the caller refreshes and asks again.
            Err(SyncError::Rejected {
                code: ErrorCode::HeadChanged,
                ..
            }) => Ok(false),
            Err(error) => Err(error.into()),
        }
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

/// A roster from its stored entries, removals and cuts included.
fn resume_stored(
    owner: SyncAccountId,
    stream: StreamId,
    entries: &[RosterEntryRecord],
) -> Result<RosterChain, SyncError> {
    let Some(last) = entries.last() else {
        return Ok(RosterChain::new(owner, stream));
    };
    let corrupt = || SyncError::InvalidResponse("a stored roster is not valid".to_owned());
    let changes = entries
        .iter()
        .map(|entry| {
            let index = Sequence::new(entry.index).ok_or_else(corrupt)?;
            Ok(match entry.record {
                tracker_store::RosterRecord::Owner {
                    account_key,
                    person,
                    epoch,
                } => RosterChange::Added(RosterAccount {
                    account_id: owner,
                    account_key: AccountKey::from_bytes(account_key),
                    person_id: tracker_proto::PersonId::from_bytes(*person.as_bytes()),
                    epoch,
                    index,
                }),
                tracker_store::RosterRecord::Add {
                    account,
                    account_key,
                    person,
                    epoch,
                } => RosterChange::Added(RosterAccount {
                    account_id: SyncAccountId::from_bytes(*account.as_bytes()),
                    account_key: AccountKey::from_bytes(account_key),
                    person_id: tracker_proto::PersonId::from_bytes(*person.as_bytes()),
                    epoch,
                    index,
                }),
                tracker_store::RosterRecord::Remove { account, new_epoch } => {
                    RosterChange::Removed(RosterRemoval {
                        account_id: SyncAccountId::from_bytes(*account.as_bytes()),
                        new_epoch,
                        index,
                    })
                }
                tracker_store::RosterRecord::Cut {
                    epoch,
                    count,
                    manifest_hash,
                } => RosterChange::Cut(RosterCut {
                    epoch,
                    count,
                    manifest_hash: ManifestHash::from_bytes(manifest_hash),
                    index,
                }),
                tracker_store::RosterRecord::DeviceCut {
                    account,
                    device,
                    count,
                    manifest_hash,
                } => RosterChange::DeviceCut(tracker_proto::RosterDeviceCut {
                    account_id: SyncAccountId::from_bytes(*account.as_bytes()),
                    device_id: tracker_proto::DeviceId::from_bytes(*device.as_bytes()),
                    count,
                    manifest_hash: ManifestHash::from_bytes(manifest_hash),
                    index,
                }),
            })
        })
        .collect::<Result<Vec<_>, SyncError>>()?;
    let head_entry: RosterEntry = from_json(last.entry.as_bytes()).map_err(|_| corrupt())?;
    let head_hash = head_entry.chain_hash().map_err(|_| corrupt())?;
    RosterChain::resume_changes(
        owner,
        stream,
        Sequence::new(last.index).ok_or_else(corrupt)?,
        head_hash,
        changes,
    )
    .ok_or_else(corrupt)
}

#[cfg(test)]
mod tests {
    use tracker_proto::{MembershipRange, PersonId};

    use super::*;

    fn record(index: u64, record: tracker_store::RosterRecord) -> RosterEntryRecord {
        RosterEntryRecord {
            index,
            record,
            entry: String::new(),
        }
    }

    #[test]
    fn a_stored_roster_with_removals_and_cuts_resumes() {
        let owner_key = AccountKey::from_bytes([1; 32]);
        let owner = owner_key.sync_account_id();
        let member_key = AccountKey::from_bytes([2; 32]);
        let member =
            tracker_core::SyncAccountId::from_bytes(*member_key.sync_account_id().as_bytes());
        let stream = StreamId::from_bytes([3; 32]);
        let add = |epoch| tracker_store::RosterRecord::Add {
            account: member,
            account_key: *member_key.as_bytes(),
            person: tracker_core::AccountId::from_bytes([5; 16]),
            epoch,
        };
        let mut entries = vec![
            record(
                1,
                tracker_store::RosterRecord::Owner {
                    account_key: *owner_key.as_bytes(),
                    person: tracker_core::AccountId::from_bytes([4; 16]),
                    epoch: 1,
                },
            ),
            record(2, add(1)),
            record(
                3,
                tracker_store::RosterRecord::Remove {
                    account: member,
                    new_epoch: 2,
                },
            ),
            record(
                4,
                tracker_store::RosterRecord::Cut {
                    epoch: 1,
                    count: 3,
                    manifest_hash: [6; 32],
                },
            ),
            record(5, add(2)),
        ];
        let head = RosterEntry {
            v: VERSION,
            owner,
            stream,
            index: Sequence::new(5).expect("positive"),
            prev: RosterHash::from_bytes([7; 32]),
            device: DeviceId::from_bytes([8; 16]),
            record: RosterRecord::Member {
                account_id: member_key.sync_account_id(),
                account_key: member_key,
                person_id: PersonId::from_bytes([5; 16]),
                epoch: 2,
            }
            .encode(),
            sig: RosterSignature::from_bytes([9; 64]),
        };
        entries[4].entry = serde_json::to_string(&head).expect("JSON");

        let chain = resume_stored(owner, stream, &entries).expect("resumes");

        assert_eq!(chain.head().get(), 5);
        assert_eq!(chain.head_hash(), head.chain_hash().expect("version 1"));
        assert_eq!(chain.epoch(), 2);
        assert_eq!(chain.uncut_epoch(), None);
        assert_eq!(chain.cut(1).map(|cut| cut.count), Some(3));
        assert_eq!(
            chain.membership(&member_key.sync_account_id()),
            [
                MembershipRange {
                    first: 1,
                    last: Some(1)
                },
                MembershipRange {
                    first: 2,
                    last: None
                },
            ]
        );
        entries.remove(3);
        assert!(
            resume_stored(owner, stream, &entries).is_err(),
            "every entry has its change"
        );
    }
}
