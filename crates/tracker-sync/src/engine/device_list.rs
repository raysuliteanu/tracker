//! The account's own device list (docs/sync-encryption.md, "Removing a
//! device", Stage 1): pulling and verifying it at each sync, creating it and
//! adding this device with the account key, the device manifests of removed
//! devices, which devices sign in the account's own streams, and what this
//! device does when the list says it was removed or retired. The removal and
//! retirement commands, device cuts in shared projects and repair are not
//! here.

use tracker_crypto::{AccountSecrets, verify_signature};
use tracker_proto::{
    AccountKey, DeviceId, DeviceKey, DeviceList, DeviceListChain, DeviceListChange,
    DeviceListEntry, DeviceListKey, DeviceListPull, DeviceListPush, DeviceListRecord,
    DeviceListSignature, DeviceListSigners, DeviceState, DigestPage, Envelope, EnvelopeDigest,
    ErrorCode, Info, KeyCheck, ManifestHash, Sequence, SyncAccountId, device_certificate_frame,
    from_json,
};
use tracker_store::{DeviceListEntryRecord, DeviceListRecord as Stored, OwnDeviceState, Store};

use super::{PAGE, SyncEngine};
use crate::{SyncError, Transport};

/// Digests asked for per page of a device manifest.
const MANIFEST_PAGE: u32 = 4096;

/// How many times this device reads the list again after losing a race to
/// append its entries.
const LIST_ATTEMPTS: usize = 8;

/// Why the account's own devices reject an envelope that is authentic.
pub(super) const NOT_IN_MANIFEST: &str =
    "its signing device was removed from the account, and the device's manifest does not list it";

/// Checks device list signatures with strict Ed25519.
pub(super) struct Ed25519;

impl DeviceListSigners for Ed25519 {
    fn verifies(&self, key: &DeviceListKey, message: &[u8], sig: &DeviceListSignature) -> bool {
        verify_signature(key.as_bytes(), message, sig.as_bytes()).is_ok()
    }
}

/// What the account's own devices do with an envelope that a device of the
/// account signed, in the keyring or an own project that is not shared
/// ("What the account's own devices accept").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OwnVerdict {
    /// The account has no list, or the device is live or retired, or the
    /// removed device's manifest lists the envelope.
    Accept,
    /// Authentic and not applicable: the removed device's verified manifest
    /// lacks it.
    NotApplicable,
    /// The device was removed and this device has no verified manifest for
    /// it.
    Wait,
}

/// The verdict on an envelope of the account's own stream, from the verified
/// list and the stored manifests. A device the list does not hold is a relay
/// fault; the caller refreshes the list once before asking.
pub(super) fn own_verdict(
    store: &Store,
    chain: Option<&DeviceListChain>,
    account: SyncAccountId,
    envelope: &Envelope,
) -> Result<OwnVerdict, SyncError> {
    let Some(chain) = chain else {
        return Ok(OwnVerdict::Accept);
    };
    let Some(listed) = chain.device(envelope.device) else {
        return Err(not_listed_fault());
    };
    if listed.removed.is_none() {
        return Ok(OwnVerdict::Accept);
    }
    let digest = envelope
        .digest(account)
        .map_err(|error| SyncError::RelayFault(error.to_string()))?;
    Ok(
        match store.device_manifest_lists(
            core_account(account),
            core_device(envelope.device),
            digest.as_bytes(),
        )? {
            Some(true) => OwnVerdict::Accept,
            Some(false) => OwnVerdict::NotApplicable,
            None => OwnVerdict::Wait,
        },
    )
}

/// Whether a removed device's verified manifest lacks an envelope that this
/// device stored: what judging the keyring again leaves out. Only a verified
/// manifest changes an earlier verdict, so any other envelope stays.
pub(super) fn rejected_by_manifest(
    store: &Store,
    chain: Option<&DeviceListChain>,
    account: SyncAccountId,
    envelope: &Envelope,
) -> Result<bool, SyncError> {
    let removed = chain
        .and_then(|chain| chain.device(envelope.device))
        .is_some_and(|listed| listed.removed.is_some());
    if !removed {
        return Ok(false);
    }
    Ok(own_verdict(store, chain, account, envelope)? == OwnVerdict::NotApplicable)
}

fn not_listed_fault() -> SyncError {
    SyncError::RelayFault("an envelope's signing device is not on the account's device list".into())
}

/// The account's verified list as the store keeps it, or `None` if it has
/// verified no entry.
pub(super) fn stored_device_list(
    store: &Store,
    account_key: AccountKey,
) -> Result<Option<DeviceListChain>, SyncError> {
    let account = account_key.sync_account_id();
    let entries = store.device_list_entries(core_account(account))?;
    let Some(last) = entries.last() else {
        return Ok(None);
    };
    let corrupt = || SyncError::InvalidResponse("a stored device list is not valid".to_owned());
    let head: DeviceListEntry = from_json(last.entry.as_bytes()).map_err(|_| corrupt())?;
    let head_hash = head.chain_hash().map_err(|_| corrupt())?;
    let changes = entries
        .iter()
        .map(|entry| {
            Ok(DeviceListChange {
                index: Sequence::new(entry.index).ok_or_else(corrupt)?,
                record: to_proto(entry.record),
            })
        })
        .collect::<Result<Vec<_>, SyncError>>()?;
    let head = Sequence::new(last.index).ok_or_else(corrupt)?;
    DeviceListChain::resume(account_key, head, head_hash, changes)
        .map(Some)
        .ok_or_else(corrupt)
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Pulls and verifies the account's device list, fetches the manifests of
    /// removed devices, and stops if the list says that this device was
    /// removed or retired, does not hold it, or names a keyring generation
    /// that this version cannot read. For an account with no list, nothing
    /// changes. A sync calls it first.
    pub fn sync_device_list(&mut self) -> Result<(), SyncError> {
        self.pull_device_list()?;
        self.check_own_device()
    }

    /// What a sync returns for an error: a refusal as a removed or unlisted
    /// device is never acted on alone. The list is read and verified, and
    /// what it says about this device is returned; if it holds this device
    /// as live, the relay is at fault.
    pub(crate) fn after_refusal(&mut self, error: SyncError) -> SyncError {
        if !matches!(
            error,
            SyncError::Rejected {
                code: ErrorCode::DeviceRemoved | ErrorCode::DeviceNotListed,
                ..
            }
        ) {
            return error;
        }
        match self.sync_device_list() {
            Err(error) => error,
            Ok(()) => SyncError::RelayFault(
                "the relay refused this device, which the account's device list holds as live"
                    .to_owned(),
            ),
        }
    }

    /// Adds this device to the account's device list with the account key,
    /// which only a device holding the recovery phrase has, as the last step
    /// of creating or joining an account: entry 1 if the account has no list
    /// yet, with an `01` for every device the relay lists whose certificate
    /// verifies, in ascending order of device ID; else this device's own
    /// `01`. A lost race reads the list again and signs again. A relay that
    /// does not keep device lists changes nothing. `time` is this device's
    /// clock in seconds since 1970, shown to the person.
    ///
    /// The removal command calls it to create the list of an account that
    /// has none.
    pub fn join_device_list(
        &mut self,
        account: &AccountSecrets,
        time: u64,
    ) -> Result<(), SyncError> {
        if account.account_public() != self.enrollment.account_key {
            return Err(SyncError::IdentityMismatch);
        }
        for _ in 0..LIST_ATTEMPTS {
            if !self.pull_device_list()? {
                return Ok(());
            }
            let chain = self
                .device_list
                .clone()
                .unwrap_or_else(|| DeviceListChain::new(self.account_key()));
            if chain.device(self.device_id).is_some() {
                return self.check_own_device();
            }
            let adds = if chain.head() == Sequence::ZERO {
                self.certified_devices()?
            } else {
                vec![(
                    self.device_id,
                    DeviceKey::from_bytes(self.enrollment.device_key),
                )]
            };
            match self.append_adds(chain, account, &adds, time) {
                Ok(()) => {}
                // Another device appended first: read the list again.
                Err(SyncError::Rejected {
                    code: ErrorCode::HeadChanged,
                    ..
                }) => {}
                Err(error) => return Err(error),
            }
        }
        Err(SyncError::Busy)
    }

    /// The account key of this device's account, pinned at enrollment.
    fn account_key(&self) -> AccountKey {
        AccountKey::from_bytes(self.enrollment.account_key)
    }

    /// Pulls the list after the verified head, verifies each entry, stores
    /// the verified ones and fetches missing manifests. Returns whether the
    /// account has a list or the relay keeps them. A failure is a relay
    /// fault, and an unknown record type or a keyring generation stops sync
    /// with the report that an upgrade is needed.
    pub(super) fn pull_device_list(&mut self) -> Result<bool, SyncError> {
        let verified = self
            .device_list
            .as_ref()
            .map_or(0, |chain| chain.head().get());
        if verified == 0 {
            let info: Info = self.relay.get("/v1/info", None)?;
            if !info.device_list {
                return Ok(false);
            }
        }
        let mut chain = self
            .device_list
            .clone()
            .unwrap_or_else(|| DeviceListChain::new(self.account_key()));
        let below = || {
            SyncError::RelayFault(
                "the relay's device list is behind the entries this device verified, as after a restore from an older backup; run tracker sync repair".to_owned(),
            )
        };
        let mut stop = None;
        loop {
            let head = chain.head();
            let path = format!("/v1/device-list?after={head}&limit={PAGE}");
            let pull: DeviceListPull = match self
                .authorized(|token| self.relay.get(&path, Some(token)))
            {
                Ok(pull) => pull,
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) if verified == 0 => break,
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) => {
                    return Err(SyncError::RelayFault(
                            "the relay reports the account's device list missing, which this device has verified, as after a restore from an older backup; run tracker sync repair"
                                .to_owned(),
                        ));
                }
                Err(SyncError::Rejected {
                    code: ErrorCode::InvalidCursor,
                    ..
                }) => return Err(below()),
                Err(error) => return Err(error),
            };
            if pull.head.get() < verified || pull.head < head {
                return Err(below());
            }
            if pull.entries.is_empty() {
                if pull.head > head {
                    return Err(SyncError::RelayFault(
                        "the device list page is empty before the head".to_owned(),
                    ));
                }
                break;
            }
            let mut records = Vec::with_capacity(pull.entries.len());
            for entry in &pull.entries {
                match chain.append(entry, &Ed25519) {
                    Ok(change) => {
                        // A Stage 1 client verifies a generation and reads on,
                        // then stops: it cannot read the next generation.
                        if matches!(change.record, DeviceListRecord::Generation { .. }) {
                            stop.get_or_insert_with(|| {
                                SyncError::UpgradeNeeded(
                                    "the account's device list names a new keyring generation"
                                        .to_owned(),
                                )
                            });
                        }
                        records.push(stored_entry(entry, change)?);
                    }
                    Err(error) if error.is_unknown_type() => {
                        stop = Some(SyncError::UpgradeNeeded(format!(
                            "device list entry {} has a record type that this version does not know",
                            entry.index
                        )));
                        break;
                    }
                    Err(error) => {
                        stop = Some(SyncError::RelayFault(format!(
                            "device list entry {} is not valid: {error}",
                            entry.index
                        )));
                        break;
                    }
                }
            }
            self.commit_device_list(&chain, &records)?;
            if records.len() < pull.entries.len() || chain.head() >= pull.head {
                break;
            }
        }
        if let Some(error) = stop {
            return Err(error);
        }
        self.fetch_device_manifests()?;
        Ok(true)
    }

    fn commit_device_list(
        &mut self,
        chain: &DeviceListChain,
        records: &[DeviceListEntryRecord],
    ) -> Result<(), SyncError> {
        if records.is_empty() {
            return Ok(());
        }
        match self.store.commit_device_list_entries(
            core_account(self.account_id),
            &self.enrollment.account_key,
            records,
        ) {
            Err(tracker_store::Error::DeviceListConflict(index)) => {
                return Err(SyncError::RelayFault(format!(
                    "device list entry {index} differs from the one this device verified"
                )));
            }
            result => result?,
        }
        self.device_list = Some(chain.clone());
        Ok(())
    }

    /// Fetches and verifies the manifest of every removed device that has
    /// none stored, other than this device, which the relay serves none. A
    /// manifest the relay does not serve stays missing, and the removed
    /// device's envelopes wait. Once one is stored, the keyring is judged
    /// again; the own streams are judged again each time, before the
    /// keyring's proposals look at the view. The relay serves manifests only
    /// to a live device, so a device that is joining reads them once its own
    /// entry is stored, and one that left the list reads none.
    fn fetch_device_manifests(&mut self) -> Result<(), SyncError> {
        self.fetch_missing_manifests()?;
        self.judge_own_streams_again()
    }

    /// Rejects the ops applied earlier in the own streams that are not
    /// shared whose envelopes the verified manifests of removed devices
    /// lack, and counts them for the pull report. Ops in a stream that this
    /// device has not yet read once again wait.
    pub(super) fn judge_own_streams_again(&mut self) -> Result<(), SyncError> {
        if self.device_list.is_none() {
            return Ok(());
        }
        self.cut_rejected += self
            .store
            .reject_unlisted_own_ops(core_account(self.account_id), NOT_IN_MANIFEST)?;
        Ok(())
    }

    fn fetch_missing_manifests(&mut self) -> Result<(), SyncError> {
        let Some(chain) = self.device_list.clone() else {
            return Ok(());
        };
        if chain.state(self.device_id) != Some(DeviceState::Live) {
            return Ok(());
        }
        let mut stored = false;
        for listed in chain.devices() {
            if listed.removed.is_none() || listed.device_id == self.device_id {
                continue;
            }
            let account = core_account(self.account_id);
            let device = core_device(listed.device_id);
            if self.store.device_manifest(account, device)?.is_some() {
                continue;
            }
            let Some(digests) = self.fetch_device_manifest(listed.device_id)? else {
                continue;
            };
            chain
                .verify_manifest(listed.device_id, &digests)
                .map_err(|error| {
                    SyncError::RelayFault(format!(
                        "the device manifest of removed device {}: {error}",
                        listed.device_id
                    ))
                })?;
            let digests: Vec<[u8; 32]> = digests.iter().map(|digest| *digest.as_bytes()).collect();
            // The owner's own devices apply the manifest to the account's
            // shared projects too, judged before it is stored so that an
            // interrupted judgement runs again with the next fetch.
            #[cfg(feature = "sharing")]
            self.judge_own_shared_again(listed.device_id, &digests)?;
            self.store
                .store_device_manifest(account, device, &digests)?;
            stored = true;
        }
        if stored {
            self.judge_keyring_again()?;
        }
        Ok(())
    }

    /// The device manifest of `device` as the relay pages it, or `None` if it
    /// serves none. Its form is checked here; its count and hash by the
    /// caller.
    fn fetch_device_manifest(
        &self,
        device: DeviceId,
    ) -> Result<Option<Vec<EnvelopeDigest>>, SyncError> {
        let mut digests: Vec<EnvelopeDigest> = Vec::new();
        let mut count = None;
        let page_fault = || {
            SyncError::RelayFault(format!(
                "the relay's pages of the device manifest of {device} do not fit together"
            ))
        };
        loop {
            let path = format!(
                "/v1/device-list/manifests/{device}?after={}&limit={MANIFEST_PAGE}",
                digests.len()
            );
            let page: DigestPage = match self.authorized(|token| self.relay.get(&path, Some(token)))
            {
                Ok(page) => page,
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) if digests.is_empty() => return Ok(None),
                Err(error) => return Err(error),
            };
            if count.is_some_and(|count| count != page.count) {
                return Err(page_fault());
            }
            count = Some(page.count);
            digests.extend(page.digests);
            if digests.len() as u64 > page.count {
                return Err(page_fault());
            }
            match page.next_after {
                None => return Ok(Some(digests)),
                Some(next) if next == digests.len() as u64 && next < page.count => {}
                Some(_) => return Err(page_fault()),
            }
        }
    }

    /// Stops sync if the verified list says this device was removed or
    /// retired, which also turns sync off and keeps the store, or does not
    /// hold it; then if the list names a keyring generation. A removal is
    /// marked reported by the front end that shows it, not here: the daemon
    /// may be the one that finds it.
    fn check_own_device(&mut self) -> Result<(), SyncError> {
        match self.store.own_device_state()? {
            None | Some(OwnDeviceState::Live) => {}
            Some(OwnDeviceState::Removed { time, .. }) => {
                self.store
                    .set_enrollment_state(tracker_store::EnrollmentState::Disabled)?;
                return Err(SyncError::DeviceRemoved { time });
            }
            Some(OwnDeviceState::Retired { time, .. }) => {
                self.store
                    .set_enrollment_state(tracker_store::EnrollmentState::Disabled)?;
                return Err(SyncError::DeviceRetired { time });
            }
            Some(OwnDeviceState::NotListed) => return Err(SyncError::DeviceNotListed),
        }
        if self
            .device_list
            .as_ref()
            .is_some_and(|chain| chain.generation() > 0)
        {
            return Err(SyncError::UpgradeNeeded(
                "the account's device list names a new keyring generation".to_owned(),
            ));
        }
        Ok(())
    }

    /// Before a page of the account's own stream is judged: if its signers
    /// include a device the list does not hold, or a removed device with no
    /// verified manifest, the list is read again once.
    pub(super) fn refresh_device_list_for(
        &mut self,
        envelopes: impl IntoIterator<Item = DeviceId>,
    ) -> Result<(), SyncError> {
        let Some(chain) = &self.device_list else {
            return Ok(());
        };
        let account = core_account(self.account_id);
        let mut stale = false;
        for device in envelopes {
            stale = match chain.device(device) {
                None => true,
                Some(listed) if listed.removed.is_some() => self
                    .store
                    .device_manifest(account, core_device(device))?
                    .is_none(),
                Some(_) => false,
            };
            if stale {
                break;
            }
        }
        if stale {
            self.pull_device_list()?;
        }
        Ok(())
    }

    /// The verdict on an envelope of the account's own stream.
    pub(super) fn own_verdict(&self, envelope: &Envelope) -> Result<OwnVerdict, SyncError> {
        own_verdict(
            self.store,
            self.device_list.as_ref(),
            self.account_id,
            envelope,
        )
    }

    /// The key of a device on the verified list, whatever its state now; a
    /// device the list does not hold signs nothing. `None` if the account
    /// has no list, so that certificates count as before.
    pub(super) fn listed_key(&self, device: DeviceId) -> Option<Result<DeviceKey, SyncError>> {
        let chain = self.device_list.as_ref()?;
        Some(
            chain
                .device(device)
                .map(|listed| listed.device_key)
                .ok_or_else(not_listed_fault),
        )
    }

    /// The devices the relay lists whose certificate verifies under the
    /// account key, in ascending order of device ID. One that does not
    /// verify is left out.
    pub(super) fn certified_devices(&self) -> Result<Vec<(DeviceId, DeviceKey)>, SyncError> {
        let mut devices = Vec::new();
        let mut after: Option<DeviceId> = None;
        loop {
            let path = match after {
                Some(after) => format!("/v1/devices?after={after}"),
                None => "/v1/devices".to_owned(),
            };
            let page: DeviceList = self.authorized(|token| self.relay.get(&path, Some(token)))?;
            for device in &page.devices {
                let frame =
                    device_certificate_frame(self.account_id, device.device_id, device.device_key);
                if verify_signature(
                    &self.enrollment.account_key,
                    &frame,
                    device.certificate.as_bytes(),
                )
                .is_ok()
                {
                    devices.push((device.device_id, device.device_key));
                }
            }
            match page.next_after {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        devices.sort_by_key(|(device, _)| *device.as_bytes());
        devices.dedup_by_key(|(device, _)| *device.as_bytes());
        Ok(devices)
    }

    /// Appends an `01` for each of `adds` that `chain` does not hold, each
    /// with the compare-and-append condition. This device's own entry is
    /// saved before it is sent, so that a retry sends the same bytes.
    fn append_adds(
        &mut self,
        mut chain: DeviceListChain,
        account: &AccountSecrets,
        adds: &[(DeviceId, DeviceKey)],
        time: u64,
    ) -> Result<(), SyncError> {
        let core = core_account(self.account_id);
        for (device, device_key) in adds {
            let held = chain
                .devices()
                .iter()
                .any(|listed| listed.device_id == *device || listed.device_key == *device_key);
            if held {
                continue;
            }
            let index = chain
                .head()
                .next()
                .ok_or_else(|| SyncError::InvalidResponse("the device list is full".to_owned()))?;
            let own = *device == self.device_id;
            let proposed = match self.store.device_list_proposal(core)? {
                Some((at, json)) if own && at == index.get() => {
                    from_json::<DeviceListEntry>(json.as_bytes())
                        .ok()
                        .filter(|entry| entry.prev == chain.head_hash())
                }
                _ => None,
            };
            let entry = match proposed {
                Some(entry) => entry,
                None => sign_entry(
                    &chain,
                    account,
                    index,
                    &DeviceListRecord::Add {
                        device_id: *device,
                        device_key: *device_key,
                        time,
                    },
                ),
            };
            if own {
                let json = serde_json::to_string(&entry)
                    .map_err(|error| SyncError::InvalidResponse(error.to_string()))?;
                self.store
                    .propose_device_list_entry(core, index.get(), &json)?;
            }
            let push = DeviceListPush {
                entry: entry.clone(),
                if_head: chain.head(),
                returned: false,
            };
            let stored: DeviceListEntry =
                self.authorized(|token| self.relay.post("/v1/device-list", &push, Some(token)))?;
            if stored != entry {
                return Err(SyncError::RelayFault(
                    "the relay stored another device list entry than the one sent".to_owned(),
                ));
            }
            chain.append(&entry, &Ed25519).map_err(|error| {
                SyncError::InvalidResponse(format!(
                    "a signed device list entry is invalid: {error}"
                ))
            })?;
        }
        Ok(())
    }
}

/// Signs an entry that follows `chain` with the account key.
pub(super) fn sign_entry(
    chain: &DeviceListChain,
    account: &AccountSecrets,
    index: Sequence,
    record: &DeviceListRecord,
) -> DeviceListEntry {
    let mut entry = DeviceListEntry {
        v: tracker_proto::VERSION,
        account: chain.account(),
        index,
        prev: chain.head_hash(),
        record: record.encode(),
        sig: DeviceListSignature::from_bytes([0; 64]),
    };
    // Version 1 always has a frame.
    if let Ok(frame) = entry.signature_frame() {
        entry.sig = DeviceListSignature::from_bytes(account.sign_device_certificate(&frame));
    }
    entry
}

pub(super) fn stored_entry(
    entry: &DeviceListEntry,
    change: DeviceListChange,
) -> Result<DeviceListEntryRecord, SyncError> {
    Ok(DeviceListEntryRecord {
        index: change.index.get(),
        record: to_stored(change.record),
        entry: serde_json::to_string(entry)
            .map_err(|error| SyncError::InvalidResponse(error.to_string()))?,
    })
}

fn to_stored(record: DeviceListRecord) -> Stored {
    match record {
        DeviceListRecord::Add {
            device_id,
            device_key,
            time,
        } => Stored::Add {
            device: core_device(device_id),
            device_key: *device_key.as_bytes(),
            time,
        },
        DeviceListRecord::Remove {
            device_id,
            time,
            count,
            manifest_hash,
        } => Stored::Remove {
            device: core_device(device_id),
            time,
            count,
            manifest_hash: *manifest_hash.as_bytes(),
        },
        DeviceListRecord::Retire { device_id, time } => Stored::Retire {
            device: core_device(device_id),
            time,
        },
        DeviceListRecord::Generation {
            generation,
            key_check,
            time,
        } => Stored::Generation {
            generation,
            key_check: *key_check.as_bytes(),
            time,
        },
    }
}

fn to_proto(record: Stored) -> DeviceListRecord {
    match record {
        Stored::Add {
            device,
            device_key,
            time,
        } => DeviceListRecord::Add {
            device_id: DeviceId::from_bytes(*device.as_bytes()),
            device_key: DeviceKey::from_bytes(device_key),
            time,
        },
        Stored::Remove {
            device,
            time,
            count,
            manifest_hash,
        } => DeviceListRecord::Remove {
            device_id: DeviceId::from_bytes(*device.as_bytes()),
            time,
            count,
            manifest_hash: ManifestHash::from_bytes(manifest_hash),
        },
        Stored::Retire { device, time } => DeviceListRecord::Retire {
            device_id: DeviceId::from_bytes(*device.as_bytes()),
            time,
        },
        Stored::Generation {
            generation,
            key_check,
            time,
        } => DeviceListRecord::Generation {
            generation,
            key_check: KeyCheck::from_bytes(key_check),
            time,
        },
    }
}

fn core_account(account: SyncAccountId) -> tracker_core::SyncAccountId {
    tracker_core::SyncAccountId::from_bytes(*account.as_bytes())
}

fn core_device(device: DeviceId) -> tracker_core::DeviceId {
    tracker_core::DeviceId::from_bytes(*device.as_bytes())
}
