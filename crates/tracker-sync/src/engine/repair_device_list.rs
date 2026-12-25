//! `tracker sync repair` with device lists (docs/sync-wire-protocol.md,
//! "Repair with device lists"): the account's own list goes back before the
//! keyring, in order and unchanged, with the compare-and-append condition,
//! each removal's verified manifest put first; then any verified manifest
//! the relay lacks. With sharing, the lists of the people this account
//! shares with go back up to their first removal, whose manifest only their
//! own devices hold.
//!
//! A relay entry that differs from a verified one stops the repair, as when a
//! device joined the restored relay before an existing device repaired.

use tracker_proto::{
    DeviceId, DeviceListEntry, DeviceListPull, DeviceListPush, DeviceListRecord, DeviceManifest,
    DeviceState, DigestPage, EnvelopeDigest, ErrorCode, Info, Sequence, SyncAccountId, VERSION,
    from_json,
};

use super::{PAGE, SyncEngine};
use crate::{DeviceListRepairStop, SyncError, Transport};

/// How many times the relay's list is read again after a lost race.
const ATTEMPTS: usize = 8;

/// What repair returned of the account's own device list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceListRepair {
    /// Indexes of the entries returned to the relay, unchanged, in order.
    pub entries_restored: Vec<u64>,
    /// Removed devices whose verified manifest was put back on the relay.
    pub manifests_restored: Vec<tracker_core::DeviceId>,
}

/// What repair returned of the device list of another account on a roster.
#[cfg(feature = "sharing")]
#[derive(Debug)]
pub struct AccountListRepair {
    pub account: tracker_core::SyncAccountId,
    /// Indexes of the entries returned to the relay, unchanged, in order.
    pub entries_restored: Vec<u64>,
    pub outcome: AccountListOutcome,
}

#[cfg(feature = "sharing")]
#[derive(Debug)]
pub enum AccountListOutcome {
    /// The relay holds every entry this device verified.
    Complete,
    /// The relay lacks the removal in entry `index`, whose manifest only the
    /// account's own devices hold: the rest waits for that account's own
    /// repair. Verdicts keep using the entries this device verified.
    WaitsForAccount { index: u64 },
    /// The relay does not let this device return entry `index`: it has lost
    /// the account, or the roster that lets this device read its devices.
    /// It waits for that account's or the owner's repair.
    Refused { index: u64 },
    /// The relay holds another entry than one this device verified: the
    /// reading of that list stops, as at a sync.
    Stopped(SyncError),
}

/// How returning the missing entries ended.
enum Returned {
    All,
    /// The relay answered that its head changed at `index`; `removal` if
    /// the entry is a `02`, which the relay also answers so when the manifest
    /// it holds is not the one the entry names.
    HeadChanged {
        index: u64,
        removal: bool,
    },
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Returns to the relay the entries of the account's verified list that
    /// it lacks, then reads the list as a sync does. For an account with no
    /// list, only the read: repair is as before device lists.
    pub(super) fn repair_device_list(&mut self) -> Result<DeviceListRepair, SyncError> {
        let mut report = DeviceListRepair::default();
        let stored = self.verified_list_entries(self.account_id)?;
        if stored.is_empty() {
            self.sync_device_list()?;
            return Ok(report);
        }
        let info: Info = self.relay.get("/v1/info", None)?;
        if !info.device_list {
            return Err(SyncError::DeviceListNotKept);
        }
        let mut refused_removal = None;
        let mut attempts = 0;
        loop {
            attempts += 1;
            if attempts > ATTEMPTS {
                return Err(SyncError::Busy);
            }
            let relayed = self.relay_device_list("/v1/device-list")?;
            let missing = match missing_entries(&relayed, &stored) {
                Ok(missing) => missing,
                Err(index) => return Err(stop(DeviceListRepairStop::Conflict { index })),
            };
            let Some(next) = missing.first() else {
                break;
            };
            // The verified manifest was put just before, and the removal is
            // returned, so an honest relay takes it unless its head moved.
            if refused_removal == Some(next.index.get())
                && matches!(record(next)?, DeviceListRecord::Remove { .. })
            {
                return Err(stop(DeviceListRepairStop::Refused {
                    index: next.index.get(),
                }));
            }
            // Put first, while this device may: once an entry returns a list
            // that does not hold it, it may not until its own entry is back.
            let mut deferred = Vec::new();
            for entry in missing {
                if let DeviceListRecord::Remove { device_id, .. } = record(entry)?
                    && !self.put_verified_manifest(entry.index.get(), device_id, &mut report)?
                {
                    deferred.push(device_id);
                }
            }
            match self.return_own_entries(missing, &deferred, &mut report)? {
                Returned::All => break,
                Returned::HeadChanged { index, removal } => {
                    refused_removal = removal.then_some(index);
                }
            }
        }
        self.sync_device_list()?;
        self.restore_device_manifests(&mut report)?;
        Ok(report)
    }

    /// Appends `missing` to the account's own list in order. The manifest
    /// of each removal in `deferred` is put again just before it.
    fn return_own_entries(
        &mut self,
        missing: &[DeviceListEntry],
        deferred: &[DeviceId],
        report: &mut DeviceListRepair,
    ) -> Result<Returned, SyncError> {
        for entry in missing {
            let index = entry.index.get();
            let removal = match record(entry)? {
                DeviceListRecord::Remove { device_id, .. } => Some(device_id),
                _ => None,
            };
            if let Some(device) = removal.filter(|device| deferred.contains(device))
                && !self.put_verified_manifest(index, device, report)?
            {
                return Err(stop(DeviceListRepairStop::NotListed {
                    index,
                    device: core_device(device),
                }));
            }
            match self.post_list_entry("/v1/device-list", entry)? {
                Posted::Stored => report.entries_restored.push(index),
                Posted::HeadChanged => {
                    return Ok(Returned::HeadChanged {
                        index,
                        removal: removal.is_some(),
                    });
                }
                Posted::NotFound | Posted::Conflict => {
                    return Err(stop(DeviceListRepairStop::Refused { index }));
                }
            }
        }
        Ok(Returned::All)
    }

    /// Puts the manifest this device verified for the removal of `device`
    /// in entry `index`. `false` if the relay's list does not hold this
    /// device, which may then put none.
    fn put_verified_manifest(
        &self,
        index: u64,
        device: DeviceId,
        report: &mut DeviceListRepair,
    ) -> Result<bool, SyncError> {
        let core = core_device(device);
        let Some(digests) = self
            .store
            .device_manifest(core_account(self.account_id), core)?
        else {
            return Err(stop(DeviceListRepairStop::NoManifest {
                index,
                device: core,
            }));
        };
        let manifest = DeviceManifest {
            v: VERSION,
            account: self.account_id,
            device,
            digests: digests
                .into_iter()
                .map(EnvelopeDigest::from_bytes)
                .collect(),
        };
        let path = format!("/v1/device-list/manifests/{device}");
        match self.authorized(|token| {
            self.relay
                .put::<_, serde_json::Value>(&path, &manifest, Some(token))
        }) {
            Ok(_) => {
                if !report.manifests_restored.contains(&core) {
                    report.manifests_restored.push(core);
                }
                Ok(true)
            }
            Err(SyncError::Rejected {
                code: ErrorCode::DeviceNotListed,
                ..
            }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Puts back the verified manifest of every removed device on the list
    /// that the relay no longer serves, as when it lost the manifest and
    /// kept the removal.
    fn restore_device_manifests(&mut self, report: &mut DeviceListRepair) -> Result<(), SyncError> {
        let Some(chain) = self.device_list.clone() else {
            return Ok(());
        };
        if chain.state(self.device_id) != Some(DeviceState::Live) {
            return Ok(());
        }
        for listed in chain.devices() {
            let Some(removed) = listed.removed else {
                continue;
            };
            let core = core_device(listed.device_id);
            if report.manifests_restored.contains(&core)
                || self
                    .store
                    .device_manifest(core_account(self.account_id), core)?
                    .is_none()
            {
                continue;
            }
            let path = format!(
                "/v1/device-list/manifests/{}?after=0&limit=1",
                listed.device_id
            );
            match self.authorized(|token| self.relay.get::<DigestPage>(&path, Some(token))) {
                Ok(_) => {}
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) => {
                    self.put_verified_manifest(removed.index.get(), listed.device_id, report)?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// The entries of `account`'s list that this device verified, as the
    /// store keeps them, byte for byte.
    pub(super) fn verified_list_entries(
        &self,
        account: SyncAccountId,
    ) -> Result<Vec<DeviceListEntry>, SyncError> {
        self.store
            .device_list_entries(core_account(account))?
            .into_iter()
            .map(|stored| {
                from_json::<DeviceListEntry>(stored.entry.as_bytes()).map_err(|_| {
                    SyncError::InvalidResponse("a stored device list entry is not valid".to_owned())
                })
            })
            .collect()
    }

    /// The list that the relay holds at `path`, as it is, from entry 1:
    /// empty if the relay answers that there is none, or none this device
    /// may read.
    pub(super) fn relay_device_list(&self, path: &str) -> Result<Vec<DeviceListEntry>, SyncError> {
        let mut entries: Vec<DeviceListEntry> = Vec::new();
        loop {
            let page = format!("{path}?after={}&limit={PAGE}", entries.len());
            let pull: DeviceListPull =
                match self.authorized(|token| self.relay.get(&page, Some(token))) {
                    Ok(pull) => pull,
                    Err(SyncError::Rejected {
                        code: ErrorCode::NotFound,
                        ..
                    }) => return Ok(entries),
                    Err(error) => return Err(error),
                };
            if pull.entries.is_empty() {
                return Ok(entries);
            }
            for entry in pull.entries {
                if entry.index.get() != entries.len() as u64 + 1 {
                    return Err(SyncError::RelayFault(
                        "the relay's device list page skips entries".to_owned(),
                    ));
                }
                entries.push(entry);
            }
            if entries.len() as u64 >= pull.head.get() {
                return Ok(entries);
            }
        }
    }

    /// Appends `entry` at `path` with the compare-and-append condition. A
    /// removal goes back `returned`, so that envelopes the removed device
    /// pushed to a restored relay, which the manifest lacks, do not block it.
    pub(super) fn post_list_entry(
        &self,
        path: &str,
        entry: &DeviceListEntry,
    ) -> Result<Posted, SyncError> {
        let if_head = Sequence::new(entry.index.get() - 1).ok_or_else(|| {
            SyncError::InvalidResponse("a stored device list index is not valid".to_owned())
        })?;
        let push = DeviceListPush {
            entry: entry.clone(),
            if_head,
            returned: matches!(record(entry)?, DeviceListRecord::Remove { .. }),
        };
        match self.authorized(|token| {
            self.relay
                .post::<_, DeviceListEntry>(path, &push, Some(token))
        }) {
            Ok(held) if held == *entry => Ok(Posted::Stored),
            Ok(_) => Err(SyncError::RelayFault(
                "the relay answered a device list entry with another one".to_owned(),
            )),
            Err(SyncError::Rejected {
                code: ErrorCode::HeadChanged,
                ..
            }) => Ok(Posted::HeadChanged),
            Err(SyncError::Rejected {
                code: ErrorCode::NotFound,
                ..
            }) => Ok(Posted::NotFound),
            Err(SyncError::Rejected {
                code: ErrorCode::IdentityConflict,
                ..
            }) => Ok(Posted::Conflict),
            Err(error) => Err(error),
        }
    }
}

#[cfg(feature = "sharing")]
impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Returns to the relay the entries this device verified of `account`'s
    /// list that the relay lacks, up to the first removal: the relay takes
    /// a `02` only with a manifest that the account's own devices hold.
    pub(super) fn return_account_list(
        &mut self,
        account: SyncAccountId,
    ) -> Result<AccountListRepair, SyncError> {
        let mut repair = AccountListRepair {
            account: core_account(account),
            entries_restored: Vec::new(),
            outcome: AccountListOutcome::Complete,
        };
        let stored = self.verified_list_entries(account)?;
        if stored.is_empty() {
            return Ok(repair);
        }
        let path = format!("/v1/accounts/{account}/device-list");
        let mut attempts = 0;
        'read: loop {
            attempts += 1;
            if attempts > ATTEMPTS {
                return Err(SyncError::Busy);
            }
            let relayed = self.relay_device_list(&path)?;
            let missing = match missing_entries(&relayed, &stored) {
                Ok(missing) => missing,
                Err(index) => {
                    repair.outcome = AccountListOutcome::Stopped(SyncError::RelayFault(format!(
                        "the device list of account {account}: the relay holds another entry {index} than the one this device verified"
                    )));
                    break;
                }
            };
            for entry in missing {
                let index = entry.index.get();
                if matches!(record(entry)?, DeviceListRecord::Remove { .. }) {
                    repair.outcome = AccountListOutcome::WaitsForAccount { index };
                    break 'read;
                }
                match self.post_list_entry(&path, entry)? {
                    Posted::Stored => repair.entries_restored.push(index),
                    Posted::HeadChanged => continue 'read,
                    Posted::NotFound => {
                        repair.outcome = AccountListOutcome::Refused { index };
                        break 'read;
                    }
                    Posted::Conflict => {
                        repair.outcome = AccountListOutcome::Stopped(SyncError::RelayFault(
                            format!(
                                "the device list of account {account}: the relay refuses entry {index}, which this device verified"
                            ),
                        ));
                        break 'read;
                    }
                }
            }
            break;
        }
        if !repair.entries_restored.is_empty() {
            self.forget_account_list(account);
        }
        Ok(repair)
    }
}

/// What the relay answered to an entry sent back.
pub(super) enum Posted {
    Stored,
    HeadChanged,
    NotFound,
    Conflict,
}

/// The verified entries that the relay lacks, or the index of the first
/// relay entry that differs from a verified one.
fn missing_entries<'s>(
    relayed: &[DeviceListEntry],
    stored: &'s [DeviceListEntry],
) -> Result<&'s [DeviceListEntry], u64> {
    if let Some(position) = relayed
        .iter()
        .zip(stored)
        .position(|(relayed, stored)| relayed != stored)
    {
        return Err(position as u64 + 1);
    }
    Ok(stored.get(relayed.len()..).unwrap_or_default())
}

fn record(entry: &DeviceListEntry) -> Result<DeviceListRecord, SyncError> {
    entry.record().map_err(|_| {
        SyncError::InvalidResponse("a stored device list entry is not valid".to_owned())
    })
}

fn stop(reason: DeviceListRepairStop) -> SyncError {
    SyncError::DeviceListRepair(reason)
}

fn core_account(account: SyncAccountId) -> tracker_core::SyncAccountId {
    tracker_core::SyncAccountId::from_bytes(*account.as_bytes())
}

fn core_device(device: DeviceId) -> tracker_core::DeviceId {
    tracker_core::DeviceId::from_bytes(*device.as_bytes())
}
