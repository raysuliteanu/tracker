//! Removing another device of the account with the recovery phrase, and
//! retiring this device (docs/sync-encryption.md, "The removal command"
//! steps 1 to 3 and "Retiring a device"). Changing the keys (Stage 2) is not
//! here.
//!
//! Each change records its intent before anything is sent, and saves its
//! signed entry as the list's proposal before sending it. A later sync, which
//! has no phrase, finishes what it can. A retirement it always finishes,
//! since this device's own key signs it, and it sends the device's unsent
//! changes first. A removal it finishes only by sending the saved `02` again,
//! with the manifest built again, which the relay takes only while the list's
//! head and the removed device's envelopes are what they were when the entry
//! was signed; otherwise the removal waits until the person runs it again
//! with the phrase. Nothing takes effect before the `02`, so a removal that
//! stopped earlier is started again from step 1.

use tracker_crypto::{AccountSecrets, RecoveryPhrase, SecureRandom};
use tracker_proto::{
    DeviceId, DeviceListChain, DeviceListEntry, DeviceListPush, DeviceListRecord,
    DeviceListSignature, DeviceManifest, DeviceState, EnvelopeDigest, ErrorCode, Info, Sequence,
    StreamId, VERSION, device_manifest_hash, from_json,
};
use tracker_store::{DeviceChange, DeviceChangeIntent, DeviceListRecord as Stored};

use super::{
    SyncEngine,
    device_list::{Ed25519, sign_entry},
};
use crate::{SyncError, Transport};

/// How many times a removal is built again after the relay answers that the
/// list or a stream changed, and a retirement signed again after the list
/// changed.
const ATTEMPTS: usize = 8;

/// What `remove_device` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceRemoval {
    /// The list now holds the removal, and this device stores its manifest.
    Removed {
        device: tracker_core::DeviceId,
        /// The envelopes its manifest lists.
        count: u64,
    },
    /// The list already removed the device, as when this or another device
    /// finished the removal earlier. Nothing changed: with Stage 1 alone
    /// there is no key to change.
    AlreadyRemoved {
        device: tracker_core::DeviceId,
        /// The removal's time, in seconds since 1970, from the list.
        time: u64,
    },
    /// The relay could not be reached after the intent was recorded. If
    /// `signed`, the signed removal is saved and the next sync sends it,
    /// unless the list or the device's envelopes change first; otherwise the
    /// removal waits until it is run again with the phrase.
    Waiting {
        device: tracker_core::DeviceId,
        signed: bool,
    },
}

/// What `retire_device` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retirement {
    /// The list holds the retirement. Sync is off and the store is kept.
    Retired {
        /// The retirement's time, in seconds since 1970.
        time: u64,
        /// Changes left in the outbox that the relay would not take, as
        /// those over its size limit. They are no longer sent.
        unsent: usize,
    },
    /// The relay could not be reached after the intent was recorded. The
    /// next sync sends what is unsent and finishes the retirement.
    Waiting,
}

/// What a sync did with this device's unfinished removals of other devices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceChanges {
    /// Removals that this sync finished, or found finished.
    pub removed: Vec<tracker_core::DeviceId>,
    /// Removals that wait until they are run again with the phrase.
    pub waiting: Vec<tracker_core::DeviceId>,
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Removes another device of the account (steps 1 to 3 of "The removal
    /// command"): syncs the list, the keyring, the rosters and every stream
    /// the account owns, creating the list if the account has none; builds
    /// and uploads the device manifest; and appends the `02`, signed with the
    /// account key from `phrase`. If the relay answers that the list or a
    /// stream changed, it pulls and builds again. `now` is local time in
    /// Unix milliseconds.
    ///
    /// Refused before the intent is recorded: another account's phrase, this
    /// device itself, a relay without device lists, a device the account
    /// does not have, and a manifest over the relay's limit. A retired device
    /// can be removed.
    pub fn remove_device(
        &mut self,
        device: tracker_core::DeviceId,
        phrase: &RecoveryPhrase,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<DeviceRemoval, SyncError> {
        let account = AccountSecrets::from_phrase(phrase);
        if account.account_public() != self.enrollment.account_key {
            return Err(SyncError::IdentityMismatch);
        }
        let target = DeviceId::from_bytes(*device.as_bytes());
        if target == self.device_id {
            return Err(SyncError::RemoveSelf);
        }
        let limit = self.device_manifest_limit()?;
        self.sync_owned_streams(random, now)?;
        let creates_list = self.device_list.is_none();
        if creates_list {
            // Checked before the list is created, so that a mistyped device
            // creates nothing.
            let certified = self
                .certified_devices()?
                .iter()
                .any(|(listed, _)| *listed == target);
            if !certified {
                return Err(SyncError::UnknownDevice { device });
            }
        } else {
            match self.own_list()?.state(target) {
                None => return Err(SyncError::UnknownDevice { device }),
                Some(DeviceState::Removed) => return self.already_removed(target),
                Some(DeviceState::Live | DeviceState::Retired) => {}
            }
        }
        let count = self.device_digests(target)?.len() as u64;
        if count > limit {
            return Err(SyncError::DeviceManifestTooLarge { count, limit });
        }
        if creates_list {
            self.join_device_list(&account, now / 1000)?;
            // The relay may have left the device out of the new list.
            if self.own_list()?.state(target).is_none() {
                return Err(SyncError::UnknownDevice { device });
            }
        }
        self.store
            .record_device_change_intent(&DeviceChangeIntent {
                device,
                change: DeviceChange::Remove,
            })?;
        match self.append_removal(target, &account, limit, random, now) {
            Err(SyncError::Offline(_) | SyncError::Connection(_)) => Ok(DeviceRemoval::Waiting {
                device,
                signed: self.saved_removal(target)?.is_some(),
            }),
            Err(
                error @ (SyncError::DeviceManifestTooLarge { .. }
                | SyncError::DeviceRemovalRaced { .. }),
            ) => {
                // Nothing took effect, and nothing is left to send.
                self.store.forget_device_change_intent(device)?;
                Err(error)
            }
            result => result,
        }
    }

    /// Retires this device ("Retiring a device"): syncs, which sends what it
    /// had not sent, then appends the `03`, signed with its own key. No phrase
    /// is needed. Afterwards sync is off and the store is kept. `now` is
    /// local time in Unix milliseconds.
    ///
    /// Refused before the intent is recorded: a relay without device lists,
    /// and an account with no device list, which needs the phrase once to
    /// create.
    pub fn retire_device(
        &mut self,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<Retirement, SyncError> {
        let info: Info = self.relay.get("/v1/info", None)?;
        if !info.device_list {
            return Err(SyncError::RelayWithoutDeviceList);
        }
        self.sync_device_list()?;
        if self.device_list.is_none() {
            return Err(SyncError::NoDeviceList);
        }
        self.store
            .record_device_change_intent(&DeviceChangeIntent {
                device: core_device(self.device_id),
                change: DeviceChange::Retire,
            })?;
        let mut unsent = 0;
        let result = (|| {
            self.sync_keyring(random)?;
            #[cfg(feature = "sharing")]
            self.sync_sharing(random, now)?;
            self.push(random)?;
            self.pull(now)?;
            unsent = self.store.outbox()?.len();
            self.append_retirement(now / 1000)
        })();
        match result {
            Err(SyncError::DeviceRetired { time }) => Ok(Retirement::Retired { time, unsent }),
            Err(SyncError::Offline(_) | SyncError::Connection(_)) => Ok(Retirement::Waiting),
            Err(error) => Err(error),
            Ok(()) => Err(SyncError::InvalidResponse(
                "the relay took the retirement, and its device list does not hold it".to_owned(),
            )),
        }
    }

    /// Finishes, without the phrase, the changes this device recorded the
    /// intent of: each removal whose `02` the list holds, or whose saved `02`
    /// the relay still takes, and then a retirement, which returns
    /// `DeviceRetired` once the list holds it. A sync calls it last, after
    /// its push.
    pub fn finish_device_changes(&mut self, now: u64) -> Result<DeviceChanges, SyncError> {
        let mut report = DeviceChanges::default();
        let mut retire = false;
        for intent in self.store.device_change_intents()? {
            match intent.change {
                DeviceChange::Retire => retire = true,
                DeviceChange::Remove => {
                    if self.send_saved_removal(DeviceId::from_bytes(*intent.device.as_bytes()))? {
                        report.removed.push(intent.device);
                    } else {
                        report.waiting.push(intent.device);
                    }
                }
            }
        }
        if retire {
            self.append_retirement(now / 1000)?;
        }
        Ok(report)
    }

    /// The relay's limit on a device manifest, if it keeps device lists.
    fn device_manifest_limit(&self) -> Result<u64, SyncError> {
        let info: Info = self.relay.get("/v1/info", None)?;
        if !info.device_list {
            return Err(SyncError::RelayWithoutDeviceList);
        }
        info.max_cut_digests.ok_or_else(|| {
            SyncError::InvalidResponse(
                "the relay keeps device lists and sends no limit on a device manifest".to_owned(),
            )
        })
    }

    /// Step 1: the list, the keyring, the rosters, then every stream the
    /// account owns, to its head, with the one-time read of older envelopes
    /// finished, so that the manifest can be built from what this device
    /// recorded. A stream of the account that stopped stops the removal.
    fn sync_owned_streams(
        &mut self,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<(), SyncError> {
        self.sync_device_list()?;
        self.sync_keyring(random)?;
        #[cfg(feature = "sharing")]
        self.sync_sharing(random, now)?;
        self.push(random)?;
        let pulled = self.pull(now)?;
        let owned = self.owned_streams();
        let faults = pulled
            .faults
            .into_iter()
            .chain(self.read_older_envelopes(usize::MAX)?);
        for (stream, fault) in faults {
            if owned.contains(&stream) {
                return Err(fault);
            }
        }
        Ok(())
    }

    /// The keyring stream and the stream of every project the account owns,
    /// shared or not.
    fn owned_streams(&self) -> Vec<StreamId> {
        let mut streams = vec![self.keyring_stream];
        streams.extend(self.keyring.projects().filter_map(|project| {
            self.keyring
                .latest(project)
                .map(|(stream, _, _)| StreamId::from_bytes(stream))
        }));
        streams
    }

    /// The device manifest of `device` from what this device recorded: the
    /// digest of every envelope whose `device` it is in the streams the
    /// account owns, in ascending order. The relay matches by device ID
    /// alone, so an envelope of a co-member's device with the same ID counts
    /// too.
    fn device_digests(&self, device: DeviceId) -> Result<Vec<EnvelopeDigest>, SyncError> {
        let streams = self.owned_streams();
        if !self.envelope_signers_complete(&streams)? {
            return Err(SyncError::InvalidResponse(
                "the one-time read of a stream of the account is not finished, so the device manifest cannot be built".to_owned(),
            ));
        }
        let streams: Vec<[u8; 32]> = streams.iter().map(|stream| *stream.as_bytes()).collect();
        Ok(self
            .store
            .signed_digests_in(&streams, core_device(device))?
            .into_iter()
            .map(EnvelopeDigest::from_bytes)
            .collect())
    }

    fn own_list(&self) -> Result<DeviceListChain, SyncError> {
        self.device_list.clone().ok_or_else(|| {
            SyncError::InvalidResponse(
                "the relay keeps device lists and serves none for this account".to_owned(),
            )
        })
    }

    /// Steps 2 and 3, built again from step 1 each time the relay answers
    /// that the list or a stream changed.
    fn append_removal(
        &mut self,
        target: DeviceId,
        account: &AccountSecrets,
        limit: u64,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<DeviceRemoval, SyncError> {
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                self.sync_owned_streams(random, now)?;
                if self.own_list()?.state(target) == Some(DeviceState::Removed) {
                    return self.already_removed(target);
                }
            }
            let digests = self.device_digests(target)?;
            let count = digests.len() as u64;
            if count > limit {
                return Err(SyncError::DeviceManifestTooLarge { count, limit });
            }
            match self.put_device_manifest(target, &digests) {
                Ok(()) => {}
                Err(error) if changed(&error) => continue,
                Err(error) => return Err(error),
            }
            let chain = self.own_list()?;
            let record = DeviceListRecord::Remove {
                device_id: target,
                time: now / 1000,
                count,
                manifest_hash: device_manifest_hash(self.account_id, target, &digests),
            };
            let entry = sign_entry(&chain, account, next_index(&chain)?, &record);
            self.propose(&entry)?;
            match self.send_entry(&chain, &entry) {
                Ok(()) => {
                    self.finish_removal(target, &digests)?;
                    return Ok(DeviceRemoval::Removed {
                        device: core_device(target),
                        count,
                    });
                }
                Err(error) if changed(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Err(SyncError::DeviceRemovalRaced {
            device: core_device(target),
        })
    }

    /// Sends a removal's saved `02` again, with its manifest built again.
    /// Returns whether the list holds the removal now.
    fn send_saved_removal(&mut self, target: DeviceId) -> Result<bool, SyncError> {
        let Some(chain) = self.device_list.clone() else {
            return Ok(false);
        };
        if chain.state(target) == Some(DeviceState::Removed) {
            self.store
                .forget_device_change_intent(core_device(target))?;
            return Ok(true);
        }
        let Some((entry, count, manifest_hash)) = self.saved_removal(target)? else {
            return Ok(false);
        };
        if entry.index != next_index(&chain)? || entry.prev != chain.head_hash() {
            return Ok(false);
        }
        let streams = self.owned_streams();
        if !self.envelope_signers_complete(&streams)? {
            return Ok(false);
        }
        let digests = self.device_digests(target)?;
        if digests.len() as u64 != count
            || device_manifest_hash(self.account_id, target, &digests) != manifest_hash
        {
            return Ok(false);
        }
        let sent = self
            .put_device_manifest(target, &digests)
            .and_then(|()| self.send_entry(&chain, &entry));
        match sent {
            Ok(()) => {
                self.finish_removal(target, &digests)?;
                Ok(true)
            }
            Err(error) if changed(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The saved proposal, if it is a removal of `target`, with its count
    /// and manifest hash.
    fn saved_removal(
        &self,
        target: DeviceId,
    ) -> Result<Option<(DeviceListEntry, u64, tracker_proto::ManifestHash)>, SyncError> {
        let Some((_, json)) = self.store.device_list_proposal(core_account(self))? else {
            return Ok(None);
        };
        let Ok(entry) = from_json::<DeviceListEntry>(json.as_bytes()) else {
            return Ok(None);
        };
        Ok(match entry.record() {
            Ok(DeviceListRecord::Remove {
                device_id,
                count,
                manifest_hash,
                ..
            }) if device_id == target => Some((entry, count, manifest_hash)),
            _ => None,
        })
    }

    /// After the relay took the `02`: verifies the list with it, which
    /// fetches the manifest, and stores the manifest as built if the relay
    /// served none, so that this device judges as the others do.
    fn finish_removal(
        &mut self,
        target: DeviceId,
        digests: &[EnvelopeDigest],
    ) -> Result<(), SyncError> {
        self.pull_device_list()?;
        let chain = self.own_list()?;
        if chain.state(target) != Some(DeviceState::Removed) {
            return Err(SyncError::RelayFault(
                "the relay took the removal, and its device list does not hold it".to_owned(),
            ));
        }
        let device = core_device(target);
        if self
            .store
            .device_manifest(core_account(self), device)?
            .is_none()
        {
            chain
                .verify_manifest(target, digests)
                .map_err(|error| SyncError::InvalidResponse(error.to_string()))?;
            let digests: Vec<[u8; 32]> = digests.iter().map(|digest| *digest.as_bytes()).collect();
            self.store
                .store_device_manifest(core_account(self), device, &digests)?;
            self.judge_keyring_again()?;
        }
        self.store.forget_device_change_intent(device)?;
        Ok(())
    }

    fn already_removed(&mut self, target: DeviceId) -> Result<DeviceRemoval, SyncError> {
        let device = core_device(target);
        self.store.forget_device_change_intent(device)?;
        let time = self
            .store
            .device_list_entries(core_account(self))?
            .into_iter()
            .find_map(|entry| match entry.record {
                Stored::Remove {
                    device: removed,
                    time,
                    ..
                } if removed == device => Some(time),
                _ => None,
            })
            .unwrap_or_default();
        Ok(DeviceRemoval::AlreadyRemoved { device, time })
    }

    fn put_device_manifest(
        &self,
        device: DeviceId,
        digests: &[EnvelopeDigest],
    ) -> Result<(), SyncError> {
        let manifest = DeviceManifest {
            v: VERSION,
            account: self.account_id,
            device,
            digests: digests.to_vec(),
        };
        let path = format!("/v1/device-list/manifests/{device}");
        let _: serde_json::Value =
            self.authorized(|token| self.relay.put(&path, &manifest, Some(token)))?;
        Ok(())
    }

    /// Appends this device's `03` with its own key, reading the list again
    /// after a lost race, and returns `DeviceRetired` once the list holds it.
    /// A saved `03` that still follows the list is sent again unchanged.
    fn append_retirement(&mut self, time: u64) -> Result<(), SyncError> {
        let own = core_device(self.device_id);
        for _ in 0..ATTEMPTS {
            match self.sync_device_list() {
                Ok(()) => {}
                Err(
                    error @ (SyncError::DeviceRetired { .. } | SyncError::DeviceRemoved { .. }),
                ) => {
                    self.store.forget_device_change_intent(own)?;
                    return Err(error);
                }
                Err(error) => return Err(error),
            }
            let chain = self.own_list()?;
            let index = next_index(&chain)?;
            let saved = self
                .store
                .device_list_proposal(core_account(self))?
                .and_then(|(at, json)| {
                    from_json::<DeviceListEntry>(json.as_bytes())
                        .ok()
                        .filter(|entry| at == index.get() && entry.prev == chain.head_hash())
                })
                .filter(|entry| {
                    matches!(entry.record(), Ok(DeviceListRecord::Retire { device_id, .. }) if device_id == self.device_id)
                });
            let entry = match saved {
                Some(entry) => entry,
                None => self.sign_own_entry(
                    &chain,
                    index,
                    &DeviceListRecord::Retire {
                        device_id: self.device_id,
                        time,
                    },
                ),
            };
            self.propose(&entry)?;
            match self.send_entry(&chain, &entry) {
                Ok(()) => {}
                Err(SyncError::Rejected {
                    code: ErrorCode::HeadChanged,
                    ..
                }) => {}
                Err(error) => return Err(error),
            }
        }
        Err(SyncError::Busy)
    }

    /// Signs an entry that follows `chain` with this device's own key.
    fn sign_own_entry(
        &self,
        chain: &DeviceListChain,
        index: Sequence,
        record: &DeviceListRecord,
    ) -> DeviceListEntry {
        let mut entry = DeviceListEntry {
            v: VERSION,
            account: chain.account(),
            index,
            prev: chain.head_hash(),
            record: record.encode(),
            sig: DeviceListSignature::from_bytes([0; 64]),
        };
        // Version 1 always has a frame.
        if let Ok(frame) = entry.signature_frame() {
            entry.sig = DeviceListSignature::from_bytes(self.secrets.device.sign(&frame));
        }
        entry
    }

    /// Saves `entry` before it is sent, so that a later sync can send it.
    fn propose(&self, entry: &DeviceListEntry) -> Result<(), SyncError> {
        let json = serde_json::to_string(entry)
            .map_err(|error| SyncError::InvalidResponse(error.to_string()))?;
        self.store
            .propose_device_list_entry(core_account(self), entry.index.get(), &json)?;
        Ok(())
    }

    /// Appends `entry` after `chain`'s head with the compare-and-append
    /// condition. It is verified and stored by the next read of the list.
    fn send_entry(
        &self,
        chain: &DeviceListChain,
        entry: &DeviceListEntry,
    ) -> Result<(), SyncError> {
        // A wrong entry is this device's fault, not the relay's.
        chain.verify_next(entry, &Ed25519).map_err(|error| {
            SyncError::InvalidResponse(format!("a signed device list entry is invalid: {error}"))
        })?;
        // Never `returned`: the relay's 409 is what makes this device build
        // the manifest again when the removed device pushed meanwhile.
        let push = DeviceListPush {
            entry: entry.clone(),
            if_head: chain.head(),
            returned: false,
        };
        let stored: DeviceListEntry =
            self.authorized(|token| self.relay.post("/v1/device-list", &push, Some(token)))?;
        if stored != *entry {
            return Err(SyncError::RelayFault(
                "the relay stored another device list entry than the one sent".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Whether the relay answered that the list or a stream changed, or that the
/// list already holds a removal with another manifest: read and build again.
fn changed(error: &SyncError) -> bool {
    matches!(
        error,
        SyncError::Rejected {
            code: ErrorCode::HeadChanged | ErrorCode::IdentityConflict,
            ..
        }
    )
}

fn next_index(chain: &DeviceListChain) -> Result<Sequence, SyncError> {
    chain
        .head()
        .next()
        .ok_or_else(|| SyncError::InvalidResponse("the device list is full".to_owned()))
}

fn core_account<T: ?Sized>(engine: &SyncEngine<'_, T>) -> tracker_core::SyncAccountId {
    tracker_core::SyncAccountId::from_bytes(*engine.account_id.as_bytes())
}

fn core_device(device: DeviceId) -> tracker_core::DeviceId {
    tracker_core::DeviceId::from_bytes(*device.as_bytes())
}
