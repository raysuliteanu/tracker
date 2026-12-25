//! Device cuts in shared projects (docs/sync-encryption.md, "Device cuts in
//! shared projects"; docs/sync-wire-protocol.md, "Removing a device"; ADR
//! 0021): the device lists of the other accounts on a roster, rule 1 of
//! "Authorship" as that section rewrites it, the owner's device writing
//! record `05` for each removed device, every device verifying a `05`'s
//! manifest and judging again what it applied or rejected, and what a
//! member's devices report while a project waits for its owner's `05`. The
//! removal and retirement commands, and repair, are not here.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use tracker_core::ProjectId;
use tracker_crypto::verify_signature;
use tracker_proto::{
    AccountKey, DeviceCutManifest, DeviceId, DeviceKey, DeviceListChain, DeviceListPull,
    DigestPage, Envelope, EnvelopeDigest, ErrorCode, Info, RosterAccount, RosterChain,
    RosterDeviceCut, RosterRecord, StreamId, SyncAccountId, VERSION, device_cut_manifest_hash,
};
use tracker_store::{
    Pulled, PulledRecord, Reapplied, RejectedAs, Signer, StreamCursor, StreamKind,
};

use super::{
    KEYRING_ATTEMPTS, PAGE, Route, SKEW_LIMIT_MS, SyncEngine,
    device_list::{Ed25519, stored_device_list, stored_entry},
    now_ms, parse_envelope, place,
    roster::{RosterError, RosterFault, RosterTarget},
};
use crate::{SharingError, SyncError, Transport};

/// Digests asked for per page of a device cut manifest.
const MANIFEST_PAGE: u32 = 4096;

/// Why an envelope has no signer when no account with its device
/// qualifies.
pub(super) const NOT_IN_DEVICE_CUT: &str = "its signing device was removed, and the device cut or device manifest that decides for it does not list it";

/// What this engine read of the device list of a roster account other than
/// its own.
#[derive(Debug, Clone)]
enum AccountList {
    /// The relay holds no list for it: its certificates count, as before
    /// device lists.
    None,
    /// The entries verified so far, the last read included.
    Listed(DeviceListChain),
    /// No entry is verified and the relay is at fault with the list, so
    /// whether the account has one is not known: its verdicts wait.
    Unreadable(String),
}

/// A manifest verified and not stored yet, which judging again reads in
/// place of the store's.
enum Pending {
    DeviceCut {
        stream: StreamId,
        account: SyncAccountId,
        device: DeviceId,
        digests: HashSet<[u8; 32]>,
    },
    DeviceManifest {
        device: DeviceId,
        digests: HashSet<[u8; 32]>,
    },
}

/// What one engine keeps for device cuts.
#[derive(Default)]
pub(super) struct DeviceCuts {
    /// Other accounts' lists as this engine read them, each once unless a
    /// verdict needs it read again.
    lists: BTreeMap<SyncAccountId, AccountList>,
    /// Lists whose reading stopped, for the sharing report.
    faults: Vec<(SyncAccountId, SyncError)>,
    pending: Option<Pending>,
    /// Set while envelopes are judged again, which must not fetch and judge
    /// another manifest inside.
    judging: bool,
    /// Records rejected before that judging again applied, since the last
    /// pull report, which counts them.
    pub(super) reapplied: usize,
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Reads the device list of every account on the rosters of `targets`
    /// but this one, as each sync does, then judges again the envelopes of
    /// any device that two accounts of one roster list.
    pub(super) fn read_roster_lists(&mut self, targets: &[RosterTarget]) -> Result<(), SyncError> {
        let mut read = HashSet::new();
        for target in targets {
            if self.is_removed(&target.project)? {
                continue;
            }
            let chain = self.stored_chain(target)?;
            for account in chain.accounts() {
                if account.account_id == self.account_id || !read.insert(account.account_id) {
                    continue;
                }
                self.account_list(account, true)?;
            }
            for device in self.devices_on_two_lists(&chain) {
                self.judge_device_again(target, device)?;
            }
        }
        Ok(())
    }

    /// Drops what this engine read of `account`'s list, so that the next
    /// verdict reads it again, as after repair returned entries of it.
    pub(super) fn forget_account_list(&mut self, account: SyncAccountId) {
        self.device_cuts.lists.remove(&account);
    }

    /// The faults met while reading other accounts' lists since the last
    /// call, by account.
    pub(super) fn take_list_faults(&mut self) -> Vec<(tracker_core::SyncAccountId, SyncError)> {
        std::mem::take(&mut self.device_cuts.faults)
            .into_iter()
            .map(|(account, error)| (core_account(account), error))
            .collect()
    }

    /// Reads again the lists of the accounts on `chain`, this one's
    /// included, as rule 1 does before it finds an envelope not authentic.
    pub(super) fn refresh_account_lists(&mut self, chain: &RosterChain) -> Result<(), SyncError> {
        let mut read = HashSet::new();
        for account in chain.accounts() {
            if !read.insert(account.account_id) {
                continue;
            }
            if account.account_id != self.account_id {
                self.account_list(account, true)?;
            } else if !self.device_cuts.judging {
                self.pull_device_list()?;
            }
        }
        Ok(())
    }

    /// Rule 1's first part: the roster accounts that have a device with the
    /// envelope's device ID whose key verifies its signature. An account
    /// with a device list has a device when the list adds it, whatever its
    /// state now; one with no list has the devices it certifies. Each
    /// account is one candidate however often the roster added it.
    pub(super) fn signing_accounts(
        &mut self,
        chain: &RosterChain,
        envelope: &Envelope,
        frame: &[u8],
    ) -> Result<Vec<RosterAccount>, SyncError> {
        let mut accounts: Vec<RosterAccount> = Vec::new();
        let mut seen = HashSet::new();
        for account in chain.accounts() {
            if !seen.insert(account.account_id) {
                continue;
            }
            let key = if account.account_id == self.account_id {
                // The account's own list, or its certificates without one.
                self.roster_device_key(account.account_id, &account.account_key, envelope.device)?
            } else {
                match self.account_list(account, false)? {
                    AccountList::Listed(list) => {
                        list.device(envelope.device).map(|listed| listed.device_key)
                    }
                    AccountList::None => self.roster_device_key(
                        account.account_id,
                        &account.account_key,
                        envelope.device,
                    )?,
                    AccountList::Unreadable(reason) => {
                        return Err(SyncError::RelayFault(format!(
                            "the device list of account {} on the roster cannot be read: {reason}",
                            account.account_id
                        )));
                    }
                }
            };
            if key.is_some_and(|key| {
                verify_signature(key.as_bytes(), frame, envelope.sig.as_bytes()).is_ok()
            }) {
                accounts.push(*account);
            }
        }
        Ok(accounts)
    }

    /// Rule 1's second part: which of `accounts` qualify for the envelope.
    /// An account does not when the roster holds a `05` for it and the
    /// envelope's device and the cut's manifest lacks the envelope; on the
    /// owner's own devices, the owner's account does not either when the
    /// account's device manifest of a removed device lacks it. A manifest
    /// not verified yet makes the envelope wait: after one refresh, the
    /// stream stalls. Returns the roster read.
    pub(super) fn qualifying(
        &mut self,
        target: &RosterTarget,
        accounts: Vec<RosterAccount>,
        envelope: &Envelope,
    ) -> Result<(Vec<RosterAccount>, RosterChain), SyncError> {
        let digest = envelope
            .digest(target.owner)
            .map_err(|error| SyncError::RelayFault(error.to_string()))?;
        for refresh in [false, true] {
            let chain = if refresh {
                self.refresh_roster(target)?
            } else {
                self.stored_chain(target)?
            };
            let mut qualifying = Vec::new();
            let mut waits = None;
            for account in &accounts {
                match self.qualifies(
                    target,
                    &chain,
                    account.account_id,
                    envelope.device,
                    digest.as_bytes(),
                )? {
                    Some(true) => qualifying.push(*account),
                    Some(false) => {}
                    None => waits = Some(account.account_id),
                }
            }
            let Some(account) = waits else {
                return Ok((qualifying, chain));
            };
            if refresh {
                return Err(if chain.device_cut(&account, envelope.device).is_some() {
                    SyncError::DeviceCutUnreadable
                } else {
                    SyncError::DeviceRemovalUnreadable
                });
            }
            if account == self.account_id && !self.device_cuts.judging {
                self.pull_device_list()?;
            }
        }
        Err(SyncError::DeviceCutUnreadable)
    }

    /// Whether `account` qualifies for an envelope of `device` with
    /// `digest`; `None` while a manifest that decides is not verified.
    fn qualifies(
        &self,
        target: &RosterTarget,
        chain: &RosterChain,
        account: SyncAccountId,
        device: DeviceId,
        digest: &[u8; 32],
    ) -> Result<Option<bool>, SyncError> {
        if chain.device_cut(&account, device).is_some() {
            match self.device_cut_lists(target, account, device, digest)? {
                Some(true) => {}
                decided => return Ok(decided),
            }
        }
        let own_removed = account == self.account_id
            && target.owner == self.account_id
            && self
                .device_list
                .as_ref()
                .and_then(|list| list.device(device))
                .is_some_and(|listed| listed.removed.is_some());
        if own_removed {
            return self.own_manifest_lists(device, digest);
        }
        Ok(Some(true))
    }

    fn device_cut_lists(
        &self,
        target: &RosterTarget,
        account: SyncAccountId,
        device: DeviceId,
        digest: &[u8; 32],
    ) -> Result<Option<bool>, SyncError> {
        if let Some(Pending::DeviceCut {
            stream,
            account: pending,
            device: cut,
            digests,
        }) = &self.device_cuts.pending
            && *stream == target.stream
            && *pending == account
            && *cut == device
        {
            return Ok(Some(digests.contains(digest)));
        }
        Ok(self.store.device_cut_manifest_lists(
            target.core_owner(),
            target.stream.as_bytes(),
            core_account(account),
            core_device(device),
            digest,
        )?)
    }

    fn own_manifest_lists(
        &self,
        device: DeviceId,
        digest: &[u8; 32],
    ) -> Result<Option<bool>, SyncError> {
        if let Some(Pending::DeviceManifest {
            device: pending,
            digests,
        }) = &self.device_cuts.pending
            && *pending == device
        {
            return Ok(Some(digests.contains(digest)));
        }
        Ok(self.store.device_manifest_lists(
            core_account(self.account_id),
            core_device(device),
            digest,
        )?)
    }

    /// The list of a roster account other than this one, read from the
    /// relay the first time this engine needs it, or again with `refresh`.
    fn account_list(
        &mut self,
        account: &RosterAccount,
        refresh: bool,
    ) -> Result<AccountList, SyncError> {
        if !refresh && let Some(list) = self.device_cuts.lists.get(&account.account_id) {
            return Ok(list.clone());
        }
        let list = self.pull_account_list(account.account_id, account.account_key)?;
        self.device_cuts
            .lists
            .insert(account.account_id, list.clone());
        Ok(list)
    }

    /// Pulls another account's list after the entries this device verified,
    /// verifies each entry under `account_key`, the key the roster gives,
    /// and stores the verified ones. A failure stops the reading of that
    /// list, not sync: it is kept for the report, and the entries verified
    /// before it still count. A `04` is verified and read on.
    fn pull_account_list(
        &mut self,
        account: SyncAccountId,
        account_key: AccountKey,
    ) -> Result<AccountList, SyncError> {
        let stored = stored_device_list(self.store, account_key)?;
        let verified = stored.as_ref().map_or(0, |chain| chain.head().get());
        let mut chain = stored.unwrap_or_else(|| DeviceListChain::new(account_key));
        let fault = |reason: String| {
            SyncError::RelayFault(format!("the device list of account {account}: {reason}"))
        };
        let mut stop = None;
        loop {
            let head = chain.head();
            let path = format!("/v1/accounts/{account}/device-list?after={head}&limit={PAGE}");
            let pull: DeviceListPull = match self
                .authorized(|token| self.relay.get(&path, Some(token)))
            {
                Ok(pull) => pull,
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) if verified == 0 => return Ok(AccountList::None),
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) => {
                    stop = Some(fault(format!(
                        "the relay reports it missing, and this device has verified entries of it; {RETURNED_BY_REPAIR}"
                    )));
                    break;
                }
                Err(SyncError::Rejected {
                    code: ErrorCode::InvalidCursor,
                    ..
                }) => {
                    stop = Some(fault(behind()));
                    break;
                }
                Err(error) => return Err(error),
            };
            if pull.head.get() < verified || pull.head < head {
                stop = Some(fault(behind()));
                break;
            }
            if pull.entries.is_empty() {
                if pull.head > head {
                    stop = Some(fault("a page is empty before the head".to_owned()));
                }
                break;
            }
            let mut records = Vec::with_capacity(pull.entries.len());
            for entry in &pull.entries {
                match chain.append(entry, &Ed25519) {
                    Ok(change) => records.push(stored_entry(entry, change)?),
                    Err(error) if error.is_unknown_type() => {
                        stop = Some(SyncError::UpgradeNeeded(format!(
                            "entry {} of the device list of account {account} has a record type that this version does not know",
                            entry.index
                        )));
                        break;
                    }
                    Err(error) => {
                        stop = Some(fault(format!(
                            "entry {} is not valid: {error}",
                            entry.index
                        )));
                        break;
                    }
                }
            }
            if !records.is_empty() {
                match self.store.commit_device_list_entries(
                    core_account(account),
                    account_key.as_bytes(),
                    &records,
                ) {
                    Err(tracker_store::Error::DeviceListConflict(index)) => {
                        stop = Some(fault(format!(
                            "entry {index} differs from the one this device verified"
                        )));
                    }
                    result => result?,
                }
            }
            if stop.is_some() || records.len() < pull.entries.len() || chain.head() >= pull.head {
                break;
            }
        }
        // What the store holds is what was verified, whatever stopped.
        let stored = stored_device_list(self.store, account_key)?;
        match stop {
            Some(error) => {
                let reason = error.to_string();
                self.device_cuts
                    .faults
                    .retain(|(faulty, _)| *faulty != account);
                self.device_cuts.faults.push((account, error));
                Ok(stored.map_or(AccountList::Unreadable(reason), AccountList::Listed))
            }
            None => Ok(stored.map_or(AccountList::None, AccountList::Listed)),
        }
    }

    /// The device IDs that two or more accounts of `chain` list, by their
    /// device lists as this engine read them.
    fn devices_on_two_lists(&self, chain: &RosterChain) -> Vec<DeviceId> {
        let mut counts: BTreeMap<[u8; 16], (DeviceId, usize)> = BTreeMap::new();
        let mut seen = HashSet::new();
        for account in chain.accounts() {
            if !seen.insert(account.account_id) {
                continue;
            }
            let list = if account.account_id == self.account_id {
                self.device_list.as_ref()
            } else {
                match self.device_cuts.lists.get(&account.account_id) {
                    Some(AccountList::Listed(list)) => Some(list),
                    _ => None,
                }
            };
            for listed in list.map(DeviceListChain::devices).unwrap_or_default() {
                counts
                    .entry(*listed.device_id.as_bytes())
                    .or_insert((listed.device_id, 0))
                    .1 += 1;
            }
        }
        counts
            .into_values()
            .filter(|(_, count)| *count > 1)
            .map(|(device, _)| device)
            .collect()
    }

    /// Fetches and verifies the manifest of every device cut of the roster
    /// that has none stored, and judges again, before storing it, the
    /// envelopes of that device that this device holds. A manifest the
    /// relay does not serve stays missing, and that device's envelopes wait.
    pub(super) fn fetch_device_cut_manifests(
        &mut self,
        target: &RosterTarget,
        chain: &RosterChain,
    ) -> Result<(), RosterError> {
        if self.device_cuts.judging {
            return Ok(());
        }
        let owner = target.core_owner();
        for cut in chain.device_cuts() {
            let account = core_account(cut.account_id);
            let device = core_device(cut.device_id);
            if self
                .store
                .device_cut_manifest(owner, target.stream.as_bytes(), account, device)?
                .is_some()
            {
                continue;
            }
            let Some(digests) = self.fetch_device_cut_manifest(target, cut)? else {
                continue;
            };
            chain
                .verify_device_cut_manifest(&cut.account_id, cut.device_id, &digests)
                .map_err(|error| {
                    RosterError::Fault(RosterFault::DeviceCutManifest {
                        index: cut.index.get(),
                        error,
                    })
                })?;
            let digests: Vec<[u8; 32]> = digests.iter().map(|digest| *digest.as_bytes()).collect();
            // Judged before the manifest is stored, as for a cut, so that an
            // interrupted judgement runs again with the next fetch.
            self.device_cuts.pending = Some(Pending::DeviceCut {
                stream: target.stream,
                account: cut.account_id,
                device: cut.device_id,
                digests: digests.iter().copied().collect(),
            });
            let judged = self.judge_device_again(target, cut.device_id);
            self.device_cuts.pending = None;
            judged?;
            self.store.store_device_cut_manifest(
                owner,
                target.stream.as_bytes(),
                account,
                device,
                &digests,
            )?;
        }
        Ok(())
    }

    /// The manifest of a device cut as the relay pages it, or `None` if it
    /// serves none. Its form is checked here; its count and hash by the
    /// caller.
    fn fetch_device_cut_manifest(
        &self,
        target: &RosterTarget,
        cut: &RosterDeviceCut,
    ) -> Result<Option<Vec<EnvelopeDigest>>, RosterError> {
        let mut digests: Vec<EnvelopeDigest> = Vec::new();
        let mut count = None;
        let page_fault = || {
            RosterError::Fault(RosterFault::DeviceCutManifestPage {
                index: cut.index.get(),
            })
        };
        loop {
            let path = format!(
                "/v1/accounts/{}/streams/{}/device-cuts/{}/{}?after={}&limit={MANIFEST_PAGE}",
                target.owner,
                target.stream,
                cut.account_id,
                cut.device_id,
                digests.len()
            );
            let page: DigestPage = match self.authorized(|token| self.relay.get(&path, Some(token)))
            {
                Ok(page) => page,
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) if digests.is_empty() => return Ok(None),
                Err(error) => return Err(error.into()),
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

    /// On the owner's devices: judges again, before the manifest of the
    /// account's removed `device` is stored, its envelopes in the account's
    /// shared projects ("What the account's own devices accept").
    pub(super) fn judge_own_shared_again(
        &mut self,
        device: DeviceId,
        digests: &[[u8; 32]],
    ) -> Result<(), SyncError> {
        if self.device_cuts.judging {
            return Ok(());
        }
        let targets: Vec<RosterTarget> = self
            .synced_roster_targets()
            .into_iter()
            .filter(|target| target.owner == self.account_id)
            .collect();
        if targets.is_empty() {
            return Ok(());
        }
        self.device_cuts.pending = Some(Pending::DeviceManifest {
            device,
            digests: digests.iter().copied().collect(),
        });
        let mut judged = Ok(());
        for target in &targets {
            judged = self.judge_device_again(target, device);
            if judged.is_err() {
                break;
            }
        }
        self.device_cuts.pending = None;
        judged
    }

    /// Judges again every envelope of `device` that this device holds for
    /// the target's stream, applied or rejected ("Judging again"). One whose
    /// verdict changes is rejected as after a cut, or applied, and the view
    /// is rebuilt. One whose verdict waits is left as it is.
    pub(super) fn judge_device_again(
        &mut self,
        target: &RosterTarget,
        device: DeviceId,
    ) -> Result<(), SyncError> {
        if device == self.device_id || self.is_removed(&target.project)? {
            return Ok(());
        }
        let Some(route) = self.route(&target.project) else {
            return Ok(());
        };
        let judging = std::mem::replace(&mut self.device_cuts.judging, true);
        let result = self.judge_held(target, &route, device);
        self.device_cuts.judging = judging;
        result
    }

    fn judge_held(
        &mut self,
        target: &RosterTarget,
        route: &Route,
        device: DeviceId,
    ) -> Result<(), SyncError> {
        let stream = *target.stream.as_bytes();
        let now = now_ms();
        let mut rejected = Vec::new();
        for (op, json) in self.store.kept_envelopes(&stream)? {
            let envelope = parse_envelope(&json)?;
            if envelope.device != device {
                continue;
            }
            if let Some((Err(reason), _)) = self.judged(target, route, &envelope)? {
                rejected.push((op, reason));
            }
        }
        let mut applied = Vec::new();
        let held = self
            .store
            .rejected_envelopes(&stream)?
            .into_iter()
            .map(|(seq, json)| (RejectedAs::Record, seq, None, json))
            .chain(
                self.store
                    .cut_rejected_envelopes(&stream)?
                    .into_iter()
                    .map(|(op, json)| (RejectedAs::Cut, 0, Some(op), json)),
            )
            .collect::<Vec<_>>();
        for (from, seq, op_id, json) in held {
            // A record kept as rejected may not even be an envelope.
            let Ok(envelope) = parse_envelope(&json) else {
                continue;
            };
            if envelope.device != device {
                continue;
            }
            let Some((Ok(op), Some(signer))) = self.judged(target, route, &envelope)? else {
                continue;
            };
            if op_id.is_some_and(|op_id| op_id != op.id) {
                continue;
            }
            applied.push(reapplied(from, seq, json, op, signer, now));
        }
        if rejected.is_empty() && applied.is_empty() {
            return Ok(());
        }
        let outcome = self
            .store
            .rejudge_shared(&stream, &rejected, &applied, now)?;
        self.cut_rejected += outcome.rejected;
        self.device_cuts.reapplied += outcome.applied;
        Ok(())
    }

    /// The verdict on an envelope judged again; `None` while it waits.
    #[allow(clippy::type_complexity)]
    fn judged(
        &mut self,
        target: &RosterTarget,
        route: &Route,
        envelope: &Envelope,
    ) -> Result<Option<(Result<tracker_core::Op, String>, Option<Signer>)>, SyncError> {
        match self.decode_shared(target.project, route, target, envelope) {
            Ok(decoded) => Ok(Some(decoded)),
            Err(
                SyncError::RemovalInProgress
                | SyncError::DeviceCutUnreadable
                | SyncError::DeviceRemovalUnreadable
                | SyncError::Keyring(_),
            ) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// At each sync, on a device of the project's owner: writes a device cut
    /// for each removed device of the owner and of every current member
    /// that the roster holds none for. Returns how many it wrote; a project
    /// that could not go on is reported and the others go on.
    pub(super) fn write_device_cuts(
        &mut self,
        faulted: &[ProjectId],
        unfinished: &mut Vec<(ProjectId, SharingError)>,
    ) -> Result<usize, SyncError> {
        let mut written = 0;
        for target in self.synced_roster_targets() {
            if target.owner != self.account_id || faulted.contains(&target.project_id()) {
                continue;
            }
            match self.write_project_device_cuts(&target) {
                Ok(count) => written += count,
                Err(SharingError::Sync(error)) if !error.stops_one_stream() => return Err(error),
                Err(error) => unfinished.push((target.project_id(), error)),
            }
        }
        Ok(written)
    }

    /// The device cuts of one own project, as `write_device_cuts` says.
    /// None is written while a closed epoch has no cut, which comes first.
    pub(super) fn write_project_device_cuts(
        &mut self,
        target: &RosterTarget,
    ) -> Result<usize, SharingError> {
        let chain = self.stored_chain(target)?;
        if chain.head().get() == 0 || chain.uncut_epoch().is_some() {
            return Ok(0);
        }
        let mut removed: Vec<(SyncAccountId, DeviceId, DeviceKey)> = Vec::new();
        let mut seen = HashSet::new();
        for account in chain.accounts() {
            if !seen.insert(account.account_id) {
                continue;
            }
            let list = if account.account_id == self.account_id {
                self.device_list.clone()
            } else if chain.is_current_member(&account.account_id) {
                match self.account_list(account, false)? {
                    AccountList::Listed(list) => Some(list),
                    AccountList::None | AccountList::Unreadable(_) => None,
                }
            } else {
                None
            };
            for listed in list
                .as_ref()
                .map(DeviceListChain::devices)
                .unwrap_or_default()
            {
                if listed.removed.is_some()
                    && chain
                        .device_cut(&account.account_id, listed.device_id)
                        .is_none()
                {
                    removed.push((account.account_id, listed.device_id, listed.device_key));
                }
            }
        }
        if removed.is_empty() {
            return Ok(0);
        }
        let info: Info = self.relay.get("/v1/info", None)?;
        let limit = info.max_cut_digests.unwrap_or(u64::MAX);
        let mut written = 0;
        for (account, device, key) in removed {
            if self.append_device_cut(target, account, device, key, limit)? {
                written += 1;
            }
        }
        Ok(written)
    }

    /// Builds the manifest of `account`'s removed `device` in the target's
    /// stream, puts it, and appends the `05`, persisted as the roster's
    /// proposal before it is sent. If the relay answers that the head
    /// changed, which it also does when the stream holds an envelope the
    /// manifest lacks, the roster and the stream are read and the manifest
    /// built again, up to `KEYRING_ATTEMPTS` times. `false` if another
    /// device of the owner wrote it first, or if it cannot be built yet.
    fn append_device_cut(
        &mut self,
        target: &RosterTarget,
        account: SyncAccountId,
        device: DeviceId,
        key: DeviceKey,
        limit: u64,
    ) -> Result<bool, SharingError> {
        for _ in 0..KEYRING_ATTEMPTS {
            let chain = self.sync_roster(target)?;
            if chain.device_cut(&account, device).is_some() || chain.uncut_epoch().is_some() {
                return Ok(false);
            }
            let Some(digests) = self.device_cut_digests(target, account, device, key)? else {
                return Ok(false);
            };
            let count = digests.len() as u64;
            if count > limit {
                return Err(SharingError::DeviceCutTooLarge { count, limit });
            }
            let manifest = DeviceCutManifest {
                v: VERSION,
                owner: target.owner,
                stream: target.stream,
                account,
                device,
                digests,
            };
            let path = format!(
                "/v1/accounts/{}/streams/{}/device-cuts/{account}/{device}",
                target.owner, target.stream
            );
            let _: serde_json::Value =
                self.authorized(|token| self.relay.put(&path, &manifest, Some(token)))?;
            let record = RosterRecord::DeviceCut {
                account_id: account,
                device_id: device,
                count,
                manifest_hash: device_cut_manifest_hash(
                    target.owner,
                    target.stream,
                    account,
                    device,
                    &manifest.digests,
                ),
            };
            if self.try_append_roster(target, &chain, record)? {
                // Stores the `05`, and its manifest as every device fetches it.
                self.sync_roster(target)?;
                return Ok(true);
            }
        }
        Err(SharingError::DeviceCutRaced)
    }

    /// The digests of every envelope of `device` in the target's stream,
    /// read from sequence 0, and among the envelopes this device keeps for
    /// it, whose signature verifies under `key`, the key that the account's
    /// list gives the device. For a device of this account, only those its
    /// verified device manifest lists; `None` while it has none.
    fn device_cut_digests(
        &mut self,
        target: &RosterTarget,
        account: SyncAccountId,
        device: DeviceId,
        key: DeviceKey,
    ) -> Result<Option<Vec<EnvelopeDigest>>, SyncError> {
        let restrict: Option<HashSet<[u8; 32]>> = if account == self.account_id {
            match self
                .store
                .device_manifest(core_account(self.account_id), core_device(device))?
            {
                Some(manifest) => Some(manifest.into_iter().collect()),
                None => return Ok(None),
            }
        } else {
            None
        };
        let mut digests = BTreeSet::new();
        let route = Route {
            owner: target.owner,
            stream: target.stream,
            joined: target.owner != self.account_id,
        };
        let mut cursor = StreamCursor {
            stream: *target.stream.as_bytes(),
            kind: StreamKind::Project,
            seq: 0,
            op: None,
        };
        while let Some(pull) = self.fetch_route_page(&route, &cursor)? {
            for entry in &pull.entries {
                if let Some(digest) = signed_digest(&entry.envelope, target, device, &key)? {
                    digests.insert(digest);
                }
            }
            match pull.entries.last() {
                Some(last) if last.seq != pull.head => {
                    cursor.seq = last.seq.get();
                    cursor.op = Some(*last.envelope.op_id.as_bytes());
                }
                _ => break,
            }
        }
        let stream = target.stream.as_bytes();
        let kept = self
            .store
            .kept_envelopes(stream)?
            .into_iter()
            .map(|(_, json)| json)
            .chain(
                self.store
                    .rejected_envelopes(stream)?
                    .into_iter()
                    .map(|(_, json)| json),
            )
            .chain(
                self.store
                    .cut_rejected_envelopes(stream)?
                    .into_iter()
                    .map(|(_, json)| json),
            );
        for json in kept {
            let Ok(envelope) = parse_envelope(&json) else {
                continue;
            };
            if let Some(digest) = signed_digest(&envelope, target, device, &key)? {
                digests.insert(digest);
            }
        }
        Ok(Some(
            digests
                .into_iter()
                .filter(|digest| {
                    restrict
                        .as_ref()
                        .is_none_or(|listed| listed.contains(digest.as_bytes()))
                })
                .collect(),
        ))
    }

    /// Joined projects whose roster holds no `05` yet for a device that
    /// this account's list removed: they wait for their owner's device.
    pub(super) fn waiting_for_device_cuts(&self) -> Result<Vec<ProjectId>, SyncError> {
        let Some(list) = &self.device_list else {
            return Ok(Vec::new());
        };
        let removed: Vec<DeviceId> = list
            .devices()
            .iter()
            .filter(|listed| listed.removed.is_some())
            .map(|listed| listed.device_id)
            .collect();
        if removed.is_empty() {
            return Ok(Vec::new());
        }
        let mut waiting = Vec::new();
        for target in self.synced_roster_targets() {
            if target.owner == self.account_id || self.is_removed(&target.project)? {
                continue;
            }
            let chain = self.stored_chain(&target)?;
            if chain.account(&self.account_id).is_some()
                && removed
                    .iter()
                    .any(|device| chain.device_cut(&self.account_id, *device).is_none())
            {
                waiting.push(target.project_id());
            }
        }
        Ok(waiting)
    }
}

/// The digest of an envelope of the target's stream if `device` signed it
/// with `key`.
fn signed_digest(
    envelope: &Envelope,
    target: &RosterTarget,
    device: DeviceId,
    key: &DeviceKey,
) -> Result<Option<EnvelopeDigest>, SyncError> {
    if envelope.device != device {
        return Ok(None);
    }
    let Ok(header) = place(envelope, target.owner, target.stream, false) else {
        return Ok(None);
    };
    if verify_signature(
        key.as_bytes(),
        &header.signature_frame(&envelope.ciphertext),
        envelope.sig.as_bytes(),
    )
    .is_err()
    {
        return Ok(None);
    }
    envelope
        .digest(target.owner)
        .map(Some)
        .map_err(|error| SyncError::RelayFault(error.to_string()))
}

/// What `tracker sync repair` does for another account's list that the
/// relay has lost entries of.
const RETURNED_BY_REPAIR: &str = "tracker sync repair returns the entries up to a removal, which waits for that person's own repair, and until then verdicts use the entries verified here";

fn behind() -> String {
    format!("the relay's list is behind the entries this device verified; {RETURNED_BY_REPAIR}")
}

fn reapplied(
    from: RejectedAs,
    seq: u64,
    envelope: String,
    op: tracker_core::Op,
    signer: Signer,
    now: u64,
) -> Reapplied {
    let content = if op.hlc.wall_ms() > now.saturating_add(SKEW_LIMIT_MS) {
        Pulled::Future(op)
    } else {
        Pulled::Op(op)
    };
    Reapplied {
        from,
        record: PulledRecord {
            seq,
            envelope,
            content,
            signer: Some(signer),
            digest: None,
        },
    }
}

fn core_account(account: SyncAccountId) -> tracker_core::SyncAccountId {
    tracker_core::SyncAccountId::from_bytes(*account.as_bytes())
}

fn core_device(device: DeviceId) -> tracker_core::DeviceId {
    tracker_core::DeviceId::from_bytes(*device.as_bytes())
}
