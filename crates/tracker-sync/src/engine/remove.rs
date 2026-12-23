//! The owner's removal of a member (docs/sync-encryption.md, "Removing";
//! docs/sync-wire-protocol.md, "Removing a member"; ADR 0019).
//!
//! Each step is persisted before what it sends, as for an invitation: the
//! intent, the keyring's type `08` that withholds the new epoch's key from
//! the account and the new content key (keyring proposals), each key update,
//! the removal record and the cut (roster proposals), and the `member.remove`
//! op with the unassigning `task.set`s, in the transaction that forgets the
//! intent. The intent is local to one device. The `08` says whom to remove
//! to every device of the owner before the removal record exists, and from
//! then on the roster and the log do: a removal record whose cut is missing,
//! then a removed person whom the log does not show as removed.
//!
//! The first `08` for an epoch binds its key to one removal: the key may
//! reach every other member before the removal record, so a removal of
//! anyone else at that epoch is refused until the first is finished.

use std::collections::BTreeSet;

use tracker_core::{AccountId, ProjectId, TaskPatch, TaskStatus, remove_member, set_task_fields};
use tracker_crypto::{
    KemAlgorithm, KemPublicKey, KeyEpoch, KeyUpdateContent, KeyUpdateHeader, KeyringRecord,
    ProjectKey, SecureRandom, SharingRecord, random_bytes,
};
use tracker_proto::{
    Ciphertext, CutManifest, EnvelopeDigest, ErrorCode, Info, KemAlg, KemCiphertext, KemKeyHash,
    KeyUpdate, KeyUpdateId, KeyUpdateSignature, RosterChain, RosterRecord, ShareCode, VERSION,
    WireOpId, from_json, manifest_hash,
};
use tracker_store::{
    KeyringEntry, OutgoingKeyUpdate, OutgoingRemoval, RemovalStep, StreamCursor, StreamKind,
};

use super::{
    KEYRING_ATTEMPTS, PullReport, SyncEngine, invite::op_meta, open_keyring_entry,
    roster::RosterTarget,
};
use crate::{SharingError, SyncError, Transport};

/// What `remove_member` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalOutcome {
    pub project: ProjectId,
    pub account: tracker_core::SyncAccountId,
    pub person: AccountId,
    /// The epoch the removal opens, sealed with a key the removed person
    /// never receives.
    pub new_epoch: u32,
    /// The current members that were sent the new key.
    pub key_updates: usize,
    /// The removed person's pending, active and waiting tasks that are now
    /// unassigned.
    pub unassigned: usize,
    /// `None` once the removal is complete; otherwise the last step this
    /// device recorded, as when the relay could not be reached. The next
    /// sync continues it: before `RemovalAppended` only on this device, from
    /// then on on any device of the owner.
    pub waiting: Option<RemovalStep>,
}

/// How far `continue_removal` got with one project.
#[derive(Debug, Default)]
struct Progress {
    key_updates: usize,
    /// The intent's step after it, `None` if there is no intent.
    step: Option<RemovalStep>,
}

/// What `post_saved_key_updates` did with one project's saved key updates,
/// by recipient.
#[derive(Debug, Default)]
pub(super) struct PostedKeyUpdates {
    pub(super) posted: Vec<tracker_core::SyncAccountId>,
    /// The relay answered as no member: since the verified roster lists
    /// them, it lost their account or roster entry, and the key update is
    /// kept for their return.
    pub(super) refused: Vec<tracker_core::SyncAccountId>,
    /// Not posted, after the relay refused one for its limits.
    pub(super) remaining: Vec<tracker_core::SyncAccountId>,
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Removes the account from one of this account's own shared projects:
    /// a new key epoch whose key reaches every other current member as a
    /// key update, the removal record, the cut of the closed epoch, then the
    /// `member.remove` op and the unassigning of the person's open tasks.
    ///
    /// Refused before anything is written: a relay that does not enforce
    /// removal, a project that is not this account's or not shared, the
    /// owner, an account that is not a current member, a removal from the
    /// project that this device has not finished, a removal of another
    /// account that the keyring shows begun, and a closed epoch with more
    /// changes than the relay's manifest limit. Withdrawing an
    /// invitation that was not accepted is the same removal. An account the
    /// roster shows removed, as when step 1 finished a removal of it that
    /// another device began, is `AlreadyRemoved`, its removal completed in
    /// the log.
    pub fn remove_member(
        &mut self,
        project: ProjectId,
        account: tracker_core::SyncAccountId,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<RemovalOutcome, SharingError> {
        let limit = self.removal_limit()?;
        self.sync_keyring(random)?;
        let raw = *project.as_bytes();
        if self.keyring.joined().any(|(joined, _)| *joined == raw) {
            return Err(SharingError::RemoveNotOwner);
        }
        if !self.store.load_summary()?.projects.contains_key(&project) {
            return Err(SharingError::ProjectNotFound);
        }
        let wire_account = tracker_proto::SyncAccountId::from_bytes(*account.as_bytes());
        if wire_account == self.account_id {
            return Err(SharingError::RemoveOwner);
        }
        let target = self
            .own_roster_target(&raw)
            .filter(|_| self.keyring.has_roster(&raw))
            .ok_or(SharingError::NotAMember)?;
        if self
            .store
            .outgoing_removals()?
            .iter()
            .any(|removal| removal.project == project)
        {
            return Err(SharingError::RemovalInProgress);
        }
        // Checked before step 1 too, which would finish that removal first.
        let chain = self.sync_roster(&target)?;
        self.refuse_begun_removal(&target, &chain, wire_account)?;
        // Step 1, which also finishes what an earlier removal left.
        let report = self.sync_sharing(random, now)?;
        if let Some((_, fault)) = report.faults.into_iter().find(|(at, _)| *at == project) {
            return Err(SharingError::Roster(fault));
        }
        self.push(random)?;
        let pulled = self.pull(now)?;
        if let Some((_, error)) = pulled
            .faults
            .into_iter()
            .find(|(stream, _)| *stream == target.stream)
        {
            return Err(error.into());
        }
        let chain = self.stored_chain(&target)?;
        if chain.uncut_epoch().is_some() {
            return Err(SharingError::RemovalInProgress);
        }
        self.refuse_begun_removal(&target, &chain, wire_account)?;
        let Some(listed) = chain
            .account(&wire_account)
            .filter(|_| chain.is_current_member(&wire_account))
            .copied()
        else {
            // Step 1 may have just finished a removal of this account that
            // another device began: that removal is the one asked for.
            let removed = chain
                .removals()
                .iter()
                .any(|removal| removal.account_id == wire_account);
            if !removed {
                return Err(SharingError::NotAMember);
            }
            // As a sync's step 6 would, so that the log shows it too.
            if self.complete_removal(&target, account, now)?.is_some() {
                self.push(random)?;
            }
            return Err(SharingError::AlreadyRemoved);
        };
        let count = self.stream_digests(&target, chain.epoch())?.len() as u64;
        if count > limit {
            return Err(SharingError::ManifestTooLarge { count, limit });
        }
        let removal = OutgoingRemoval {
            project,
            owner: target.core_owner(),
            stream: *target.stream.as_bytes(),
            account,
            person: AccountId::from_bytes(*listed.person_id.as_bytes()),
            new_epoch: chain.epoch() + 1,
            step: RemovalStep::Intended,
        };
        self.store.record_removal_intent(&removal)?;
        let progress = match self.continue_removal(&target, limit, random) {
            Ok(progress) => progress,
            // The relay could not be reached, or another device kept winning:
            // the removal waits at its step, which the next sync continues.
            Err(SharingError::Sync(
                SyncError::Offline(_) | SyncError::Connection(_) | SyncError::Busy,
            )) => Progress {
                key_updates: 0,
                step: self
                    .store
                    .outgoing_removals()?
                    .into_iter()
                    .find(|intent| intent.project == project)
                    .map(|intent| intent.step),
            },
            Err(error) => return Err(error),
        };
        let mut unassigned = 0;
        let mut waiting = progress.step;
        if waiting == Some(RemovalStep::CutAppended) {
            // The stream applies what members wrote before the removal, so
            // that their assignments are seen; later ones are not cleared.
            let pulled = self.pull(now)?;
            if !pulled
                .faults
                .iter()
                .any(|(stream, _)| *stream == target.stream)
            {
                unassigned = self
                    .complete_removal(&target, account, now)?
                    .unwrap_or_default();
                waiting = None;
            }
        }
        self.push(random)?;
        Ok(RemovalOutcome {
            project,
            account,
            person: removal.person,
            new_epoch: removal.new_epoch,
            key_updates: progress.key_updates,
            unassigned,
            waiting,
        })
    }

    /// Refuses a removal of `account`, before anything is written, if the
    /// keyring does not let it use the epoch after the roster's.
    fn refuse_begun_removal(
        &self,
        target: &RosterTarget,
        chain: &RosterChain,
        account: tracker_proto::SyncAccountId,
    ) -> Result<(), SharingError> {
        self.epoch_claim(target, chain, chain.epoch() + 1, account)
            .map(|_| ())
    }

    /// Whether the keyring lets a removal of `account` use `epoch`:
    /// `Some(keyed)` if its first type `08` for the epoch names the account,
    /// with whether the epoch's key followed it; `None` if it holds neither
    /// an `08` nor a key for the epoch. Refused if the first `08` names
    /// another account, or if a key for the epoch came before any `08`, since
    /// whom that key reached is unknown.
    fn epoch_claim(
        &self,
        target: &RosterTarget,
        chain: &RosterChain,
        epoch: u32,
        account: tracker_proto::SyncAccountId,
    ) -> Result<Option<bool>, SharingError> {
        let keyed = KeyEpoch::new(epoch)
            .is_some_and(|epoch| self.keyring.key(&target.project, epoch).is_some());
        let unbound = || {
            SharingError::from(SyncError::Keyring(
                "the key of the project's next epoch has no record of whom it is withheld from, so no one can be removed".to_owned(),
            ))
        };
        match self.keyring.begun_removal(&target.project, epoch) {
            Some(begun) if begun.account != *account.as_bytes() => {
                Err(self.removal_begun(target, chain, begun.account))
            }
            Some(begun) if begun.after_key => Err(unbound()),
            Some(_) => Ok(Some(keyed)),
            None if keyed => Err(unbound()),
            None => Ok(None),
        }
    }

    /// The refusal for a begun removal of `account`, with the person's name
    /// in the project if the roster lists the account and the log names it.
    fn removal_begun(
        &self,
        target: &RosterTarget,
        chain: &RosterChain,
        account: [u8; 32],
    ) -> SharingError {
        let name = chain
            .account(&tracker_proto::SyncAccountId::from_bytes(account))
            .and_then(|listed| {
                let person = AccountId::from_bytes(*listed.person_id.as_bytes());
                let view = self.store.load_summary().ok()?;
                view.people
                    .get(&(target.project_id(), person))?
                    .name
                    .clone()
            });
        SharingError::RemovalBegun {
            account: tracker_core::SyncAccountId::from_bytes(account),
            name,
        }
    }

    /// The relay's limit on a manifest's digests, if it enforces removal.
    fn removal_limit(&self) -> Result<u64, SharingError> {
        let info: Info = self.relay.get("/v1/info", None)?;
        if !info.sharing {
            return Err(SharingError::RelayWithoutSharing);
        }
        match info.max_cut_digests {
            Some(limit) if info.removal => Ok(limit),
            _ => Err(SharingError::RelayWithoutRemoval),
        }
    }

    /// Finishes, up to the cut, the removals of own projects that this
    /// device recorded the intent of, whose keyring holds a type `08` for the
    /// epoch after the roster's, or whose roster holds a removal record with
    /// no cut, and posts again the key updates of current members.
    /// Called by `sync_sharing` after the rosters are read. Returns how many
    /// projects it moved on; an error for one project is reported and the
    /// others go on.
    pub(super) fn continue_removals(
        &mut self,
        faulted: &[ProjectId],
        random: &mut impl SecureRandom,
        unfinished: &mut Vec<(Option<ProjectId>, SharingError)>,
    ) -> Result<usize, SyncError> {
        let intents = self.store.outgoing_removals()?;
        let mut moved = 0;
        for target in self.synced_roster_targets() {
            if target.owner != self.account_id || faulted.contains(&target.project_id()) {
                continue;
            }
            let chain = self.stored_chain(&target)?;
            let uncut = chain.uncut_epoch().is_some();
            let begun = self
                .keyring
                .begun_removal(&target.project, chain.epoch() + 1)
                .is_some();
            let intended = intents
                .iter()
                .any(|intent| intent.project == target.project_id());
            if !uncut && !begun && !intended {
                continue;
            }
            let result = self
                .removal_limit()
                .and_then(|limit| self.continue_removal(&target, limit, random));
            match result {
                Ok(_) => moved += 1,
                Err(SharingError::Sync(error)) => return Err(error),
                Err(error) => unfinished.push((Some(target.project_id()), error)),
            }
        }
        self.post_key_updates_again()?;
        Ok(moved)
    }

    /// Step 5 for one own project whose roster holds a removal record with
    /// no cut, as `tracker sync repair` meets it once the roster is restored.
    pub(super) fn finish_cut(
        &mut self,
        target: &RosterTarget,
        random: &mut impl SecureRandom,
    ) -> Result<(), SharingError> {
        let limit = self.removal_limit()?;
        self.continue_removal(target, limit, random).map(|_| ())
    }

    /// Steps 2 to 5 for one own project, from where the intent, the keyring
    /// and the roster show the removal is. Before the removal record, whom
    /// to remove is this device's intent, or else the account that the
    /// keyring's type `08` for the next epoch names, if it is still a
    /// current member. An intent that the `08` contradicts is superseded.
    fn continue_removal(
        &mut self,
        target: &RosterTarget,
        limit: u64,
        random: &mut impl SecureRandom,
    ) -> Result<Progress, SharingError> {
        let project = target.project_id();
        let intent = self
            .store
            .outgoing_removals()?
            .into_iter()
            .find(|intent| intent.project == project);
        let mut progress = Progress {
            key_updates: 0,
            step: intent.map(|intent| intent.step),
        };
        let chain = self.sync_roster(target)?;
        let next = chain.epoch() + 1;
        let pending = match intent {
            Some(intent) if intent.step < RemovalStep::RemovalAppended => Some((
                tracker_proto::SyncAccountId::from_bytes(*intent.account.as_bytes()),
                intent.new_epoch,
                true,
            )),
            Some(_) => None,
            None => self
                .keyring
                .begun_removal(&target.project, next)
                .map(|begun| tracker_proto::SyncAccountId::from_bytes(begun.account))
                .filter(|account| chain.is_current_member(account) && chain.uncut_epoch().is_none())
                .map(|account| (account, next, false)),
        };
        if let Some((account, new_epoch, intended)) = pending {
            let supersede = |engine: &mut Self| -> Result<Progress, SharingError> {
                if intended {
                    engine.store.forget_outgoing_removal(project)?;
                }
                Err(SharingError::RemovalSuperseded)
            };
            let appended = chain
                .removals()
                .iter()
                .any(|removal| removal.account_id == account && removal.new_epoch == new_epoch);
            if !appended {
                if next != new_epoch
                    || !chain.is_current_member(&account)
                    || chain.uncut_epoch().is_some()
                {
                    // Another device of the owner changed the roster first.
                    return supersede(self);
                }
                let epoch = KeyEpoch::new(new_epoch)
                    .ok_or_else(|| SyncError::Keyring("a removal names epoch 0".to_owned()))?;
                match self.claim_epoch(target, &chain, epoch, account, random) {
                    // Another device of the owner began removing someone else
                    // at this epoch first; the next sync continues that one.
                    Err(SharingError::RemovalBegun { .. }) => return supersede(self),
                    result => result?,
                }
                progress.key_updates =
                    self.send_key_updates(target, &chain, account, epoch, random)?;
                if intended {
                    self.store
                        .advance_removal(project, RemovalStep::KeyUpdatesPosted)?;
                }
                self.append_roster(target, |chain: &RosterChain| {
                    let done = chain.removals().iter().any(|removal| {
                        removal.account_id == account && removal.new_epoch == new_epoch
                    });
                    if done {
                        return Ok(None);
                    }
                    if chain.epoch() + 1 != new_epoch
                        || !chain.is_current_member(&account)
                        || chain.uncut_epoch().is_some()
                    {
                        return Err(SharingError::RemovalSuperseded);
                    }
                    Ok(Some(RosterRecord::Remove {
                        account_id: account,
                        new_epoch,
                    }))
                })?;
            }
            if intended {
                self.store
                    .advance_removal(project, RemovalStep::RemovalAppended)?;
                progress.step = Some(RemovalStep::RemovalAppended);
            }
        }
        if let Some(epoch) = self.stored_chain(target)?.uncut_epoch() {
            self.append_cut(target, epoch, limit)?;
        }
        if progress.step.is_some() {
            self.store
                .advance_removal(project, RemovalStep::CutAppended)?;
            progress.step = Some(RemovalStep::CutAppended);
        }
        Ok(progress)
    }

    /// Step 2: makes the owner's keyring hold, with the keyring's condition,
    /// a type `08` that withholds the key of `epoch` from `account`, then a
    /// content key for `epoch` after it. A key that waits as this device's
    /// proposal is used as it is: it was proposed after the `08`, and only
    /// confirmed keys are sealed to anyone. Refused with nothing appended if
    /// the first `08` for `epoch` names another account, whose removal must
    /// be finished first, or if a key for `epoch` came before any `08`: whom
    /// it reached is unknown.
    fn claim_epoch(
        &mut self,
        target: &RosterTarget,
        chain: &RosterChain,
        epoch: KeyEpoch,
        account: tracker_proto::SyncAccountId,
        random: &mut impl SecureRandom,
    ) -> Result<(), SharingError> {
        self.pull_keyring()?;
        for attempt in 0..=KEYRING_ATTEMPTS {
            self.drop_settled_proposals()?;
            match self.epoch_claim(target, chain, epoch.get(), account)? {
                Some(true) => return Ok(()),
                _ if attempt == KEYRING_ATTEMPTS => break,
                Some(false) => self.propose_epoch_key(target, epoch, random)?,
                None => self.propose_sharing_record(
                    &SharingRecord::RemovalBegun {
                        project_id: target.project,
                        new_epoch: epoch,
                        account_id: *account.as_bytes(),
                    },
                    random,
                )?,
            }
            let proposals: Vec<KeyringEntry> = self
                .store
                .keyring_entries()?
                .into_iter()
                .filter(|entry| entry.seq.is_none())
                .collect();
            self.append_proposals(&proposals)?;
        }
        Err(SyncError::Busy.into())
    }

    /// Proposes a random content key for `epoch`, unless one waits already.
    fn propose_epoch_key(
        &mut self,
        target: &RosterTarget,
        epoch: KeyEpoch,
        random: &mut impl SecureRandom,
    ) -> Result<(), SyncError> {
        for entry in self.store.keyring_entries()? {
            if entry.seq.is_none()
                && let KeyringRecord::ProjectKey {
                    project_id,
                    epoch: proposed,
                    ..
                } = open_keyring_entry(&self.secrets, self.account_id, &entry)?
                && project_id == target.project
                && proposed == epoch
            {
                return Ok(());
            }
        }
        let record = KeyringRecord::ProjectKey {
            project_id: target.project,
            stream: *target.stream.as_bytes(),
            epoch,
            key: ProjectKey::generate(random)?,
        };
        let record_id = WireOpId::from_bytes(random_bytes(random)?);
        let envelope = self.seal_keyring_record(&record, record_id, random)?;
        let json = serde_json::to_string(&envelope)
            .map_err(|error| SyncError::Keyring(error.to_string()))?;
        self.store
            .propose_keyring_entry(record_id.as_bytes(), &json)?;
        Ok(())
    }

    /// Step 3: seals the key of `epoch` to every account that stays a
    /// current member, reusing a key update this device saved, and posts
    /// each. Returns how many members it was posted to.
    fn send_key_updates(
        &mut self,
        target: &RosterTarget,
        chain: &RosterChain,
        removed: tracker_proto::SyncAccountId,
        epoch: KeyEpoch,
        random: &mut impl SecureRandom,
    ) -> Result<usize, SharingError> {
        let mut recipients: Vec<tracker_proto::RosterAccount> = Vec::new();
        for listed in chain.accounts() {
            let stays = listed.account_id != chain.owner()
                && listed.account_id != removed
                && chain.is_current_member(&listed.account_id)
                && !recipients
                    .iter()
                    .any(|known| known.account_id == listed.account_id);
            if stays {
                recipients.push(*listed);
            }
        }
        let mut posted = 0;
        for recipient in recipients {
            let core_recipient =
                tracker_core::SyncAccountId::from_bytes(*recipient.account_id.as_bytes());
            let json = self.saved_key_update(target, &recipient, epoch, random)?;
            if self.post_key_update(&json)? {
                posted += 1;
            } else if !self
                .stored_chain(target)?
                .is_current_member(&recipient.account_id)
            {
                // Only the verified roster ends a membership; a relay's 404
                // alone may mean it lost the account, and the update is kept
                // for its return.
                self.store.forget_key_updates(
                    target.stream.as_bytes(),
                    core_recipient,
                    u32::MAX,
                )?;
            }
        }
        Ok(posted)
    }

    /// The key update of `epoch` to the recipient that this device saved, or
    /// else one sealed now and saved before it is sent, so that every post
    /// sends the same bytes. Returns its JSON.
    fn saved_key_update(
        &mut self,
        target: &RosterTarget,
        recipient: &tracker_proto::RosterAccount,
        epoch: KeyEpoch,
        random: &mut impl SecureRandom,
    ) -> Result<String, SharingError> {
        let core_recipient =
            tracker_core::SyncAccountId::from_bytes(*recipient.account_id.as_bytes());
        let saved = self
            .store
            .outgoing_key_updates()?
            .into_iter()
            .find(|saved| {
                saved.stream == *target.stream.as_bytes()
                    && saved.recipient == core_recipient
                    && saved.epoch == epoch.get()
            });
        if let Some(saved) = saved {
            return Ok(saved.key_update);
        }
        let json = self.seal_key_update(target, recipient, epoch, random)?;
        self.store.record_key_update(&OutgoingKeyUpdate {
            stream: *target.stream.as_bytes(),
            recipient: core_recipient,
            epoch: epoch.get(),
            key_update: json.clone(),
        })?;
        Ok(json)
    }

    /// For `tracker sync repair` on an owner's device: saves a key update,
    /// sealed from the keyring's key, for every epoch that a current member
    /// may lack, so that `post_saved_key_updates` sends it. The relay may
    /// have lost the one the removal sent, and the device that saved it may
    /// be lost too. A member may lack each epoch after the first of its
    /// current membership, up to the roster's; not one at which this device
    /// verified an envelope of theirs, nor one whose type `08` names them.
    /// Returns the members whose key bundle the relay does not hold: they
    /// wait for their own repair.
    pub(super) fn seal_missing_key_updates(
        &mut self,
        target: &RosterTarget,
        random: &mut impl SecureRandom,
    ) -> Result<Vec<tracker_core::SyncAccountId>, SharingError> {
        let chain = self.stored_chain(target)?;
        let signed = self.store.signed_epochs(target.stream.as_bytes())?;
        let mut members: Vec<tracker_proto::RosterAccount> = Vec::new();
        for listed in chain.accounts() {
            if listed.account_id != chain.owner()
                && chain.is_current_member(&listed.account_id)
                && !members
                    .iter()
                    .any(|known| known.account_id == listed.account_id)
            {
                members.push(*listed);
            }
        }
        let mut waiting = Vec::new();
        for member in members {
            let core_member =
                tracker_core::SyncAccountId::from_bytes(*member.account_id.as_bytes());
            let Some(first) = chain
                .membership(&member.account_id)
                .last()
                .map(|range| range.first)
            else {
                continue;
            };
            let held = signed.get(&core_member).copied().unwrap_or(0);
            for epoch in (first.max(held) + 1)..=chain.epoch() {
                let Some(epoch) = KeyEpoch::new(epoch) else {
                    continue;
                };
                let withheld = self
                    .keyring
                    .begun_removal(&target.project, epoch.get())
                    .is_some_and(|begun| begun.account == *member.account_id.as_bytes());
                if withheld || self.keyring.key(&target.project, epoch).is_none() {
                    continue;
                }
                match self.saved_key_update(target, &member, epoch, random) {
                    Ok(_) => {}
                    Err(SharingError::NoKeyBundle) => {
                        waiting.push(core_member);
                        break;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(waiting)
    }

    /// Seals and signs the key of `epoch` to the recipient's key bundle,
    /// fetched and verified if this device has not stored it. Returns its
    /// JSON.
    fn seal_key_update(
        &mut self,
        target: &RosterTarget,
        recipient: &tracker_proto::RosterAccount,
        epoch: KeyEpoch,
        random: &mut impl SecureRandom,
    ) -> Result<String, SharingError> {
        let core_recipient =
            tracker_core::SyncAccountId::from_bytes(*recipient.account_id.as_bytes());
        let bundle = match self.store.key_bundle(core_recipient)? {
            Some(bundle) => bundle,
            None => {
                self.fetch_key_bundle(&ShareCode::from(recipient.account_id))?;
                self.store
                    .key_bundle(core_recipient)?
                    .ok_or(SharingError::NoKeyBundle)?
            }
        };
        if *bundle.person.as_bytes() != *recipient.person_id.as_bytes()
            || bundle.account_key != *recipient.account_key.as_bytes()
        {
            return Err(SyncError::RelayFault(
                "a member's key bundle names another person or key than the roster".to_owned(),
            )
            .into());
        }
        let (alg, public) = bundle
            .keys
            .iter()
            .rev()
            .find_map(|(alg, key)| Some((KemAlgorithm::from_tag(*alg).ok()?, key)))
            .ok_or(SharingError::InvalidBundle(
                super::BundleError::NoSupportedKey,
            ))?;
        let public = KemPublicKey::new(alg, public).map_err(SharingError::InvalidEncryptionKey)?;
        let key = self
            .keyring
            .key(&target.project, epoch)
            .ok_or_else(|| SyncError::Keyring("the new epoch's key is missing".to_owned()))?;
        let header = KeyUpdateHeader {
            sender_account: *self.account_id.as_bytes(),
            recipient_account: *recipient.account_id.as_bytes(),
            project_stream: *target.stream.as_bytes(),
            update_id: random_bytes(random).map_err(SyncError::from)?,
            alg: alg.tag(),
            kem_key: public.hash(),
            device: *self.device_id.as_bytes(),
            epoch,
        };
        let content = KeyUpdateContent {
            project_id: target.project,
            epoch,
            content_key: ProjectKey::from_bytes(*key.expose()),
        };
        let sealed = content.seal(&header, &public, random).map_err(|error| {
            SyncError::Keyring(format!("a key update cannot be sealed: {error}"))
        })?;
        let sig = sealed.sign(&self.secrets.device);
        let invalid = |what: &str| {
            SyncError::InvalidResponse(format!("a sealed key update's {what} is invalid"))
        };
        let wire = KeyUpdate {
            v: VERSION,
            id: KeyUpdateId::from_bytes(header.update_id),
            from: self.account_id,
            to: recipient.account_id,
            stream: target.stream,
            epoch: epoch.get(),
            alg: KemAlg::new(alg.tag()).ok_or_else(|| invalid("alg"))?,
            kem_key: KemKeyHash::from_bytes(header.kem_key),
            device: self.device_id,
            kem_ct: KemCiphertext::try_from(sealed.kem_ct().to_vec())
                .map_err(|_| invalid("kem_ct"))?,
            ciphertext: Ciphertext::try_from(sealed.ciphertext().to_vec())
                .map_err(|_| invalid("ciphertext"))?,
            sig: KeyUpdateSignature::from_bytes(sig),
        };
        Ok(serde_json::to_string(&wire)
            .map_err(|error| SyncError::InvalidResponse(error.to_string()))?)
    }

    /// Posts a saved key update, the same bytes every time. `false` if the
    /// relay answers that its recipient is not a current member.
    fn post_key_update(&self, json: &str) -> Result<bool, SyncError> {
        let update: KeyUpdate = from_json(json.as_bytes()).map_err(|error| {
            SyncError::InvalidResponse(format!("a saved key update is invalid: {error}"))
        })?;
        let path = format!("/v1/accounts/{}/key-updates", update.to);
        match self.authorized(|token| self.relay.post::<_, KeyUpdate>(&path, &update, Some(token)))
        {
            Ok(held) if held == update => Ok(true),
            Ok(_) => Err(SyncError::RelayFault(
                "the relay answered a key update with another one".to_owned(),
            )),
            Err(SyncError::Rejected {
                code: ErrorCode::NotFound,
                ..
            }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Posts again every saved key update whose recipient is still a current
    /// member and whose epoch the roster has reached, until that member's
    /// envelope at the epoch or a later one is verified. One for a removed
    /// recipient is forgotten.
    fn post_key_updates_again(&mut self) -> Result<(), SyncError> {
        if self.store.outgoing_key_updates()?.is_empty() {
            return Ok(());
        }
        for target in self.synced_roster_targets() {
            if target.owner == self.account_id {
                self.post_saved_key_updates(&target)?;
            }
        }
        Ok(())
    }

    /// As `post_key_updates_again`, for one own project. Once the relay
    /// refuses one for its limits, on the number a sender may leave or on
    /// posts in an hour, it stops: the rest stay saved for a later sync or
    /// repair.
    pub(super) fn post_saved_key_updates(
        &mut self,
        target: &RosterTarget,
    ) -> Result<PostedKeyUpdates, SyncError> {
        let chain = self.stored_chain(target)?;
        let mut result = PostedKeyUpdates::default();
        let mut limited = false;
        for update in self.store.outgoing_key_updates()? {
            if update.stream != *target.stream.as_bytes() {
                continue;
            }
            let recipient = tracker_proto::SyncAccountId::from_bytes(*update.recipient.as_bytes());
            if !chain.is_current_member(&recipient) {
                self.store.forget_key_updates(
                    target.stream.as_bytes(),
                    update.recipient,
                    u32::MAX,
                )?;
            } else if update.epoch <= chain.epoch() {
                if limited {
                    result.remaining.push(update.recipient);
                    continue;
                }
                match self.post_key_update(&update.key_update) {
                    Ok(true) => result.posted.push(update.recipient),
                    Ok(false) => result.refused.push(update.recipient),
                    Err(SyncError::Rejected {
                        code: ErrorCode::QuotaExceeded | ErrorCode::RateLimited,
                        ..
                    }) => {
                        limited = true;
                        result.remaining.push(update.recipient);
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(result)
    }

    /// Step 5: the cut of `epoch`. Builds the manifest from every envelope of
    /// the epoch that the stream holds, puts it, and appends record `04`. If
    /// the relay answers that the head changed, which it also does when the
    /// stream holds an envelope the manifest lacks, it reads the stream and
    /// builds the manifest again.
    fn append_cut(
        &mut self,
        target: &RosterTarget,
        epoch: u32,
        limit: u64,
    ) -> Result<(), SharingError> {
        for _ in 0..KEYRING_ATTEMPTS {
            let chain = self.sync_roster(target)?;
            if chain.cut(epoch).is_some() {
                return Ok(());
            }
            if chain.uncut_epoch() != Some(epoch) {
                return Err(SharingError::RemovalSuperseded);
            }
            let digests = self.stream_digests(target, epoch)?;
            let count = digests.len() as u64;
            if count > limit {
                return Err(SharingError::ManifestTooLarge { count, limit });
            }
            let manifest = CutManifest {
                v: VERSION,
                owner: target.owner,
                stream: target.stream,
                epoch,
                digests,
            };
            let path = format!(
                "/v1/accounts/{}/streams/{}/cuts/{epoch}",
                target.owner, target.stream
            );
            let _: serde_json::Value =
                self.authorized(|token| self.relay.put(&path, &manifest, Some(token)))?;
            let record = RosterRecord::Cut {
                epoch,
                count,
                manifest_hash: manifest_hash(target.owner, target.stream, epoch, &manifest.digests),
            };
            if self.try_append_roster(target, &chain, record)? {
                // Stores the cut, and its manifest as every device fetches it.
                self.sync_roster(target)?;
                return Ok(());
            }
        }
        Err(SyncError::Busy.into())
    }

    /// The digests of every envelope of `epoch` in the project stream, in
    /// ascending order with no repeats, read from sequence 0 whatever this
    /// device keeps. Nothing is applied.
    fn stream_digests(
        &self,
        target: &RosterTarget,
        epoch: u32,
    ) -> Result<Vec<EnvelopeDigest>, SyncError> {
        let route = super::Route {
            owner: target.owner,
            stream: target.stream,
            joined: false,
        };
        let mut digests = BTreeSet::new();
        let mut cursor = StreamCursor {
            stream: *target.stream.as_bytes(),
            kind: StreamKind::Project,
            seq: 0,
            op: None,
        };
        while let Some(pull) = self.fetch_route_page(&route, &cursor)? {
            for entry in &pull.entries {
                if entry.envelope.key_epoch == epoch {
                    digests.insert(
                        entry
                            .envelope
                            .digest(target.owner)
                            .map_err(|error| SyncError::RelayFault(error.to_string()))?,
                    );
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
        Ok(digests.into_iter().collect())
    }

    /// Step 6 for every own project whose stream this pull read without a
    /// fault: emits `member.remove` and unassigns the open tasks of each
    /// person whom the verified roster removed, after the cut, and whom the
    /// log does not show as removed. Returns how many removals it completed.
    pub fn complete_removals(
        &mut self,
        pulled: &PullReport,
        now: u64,
    ) -> Result<usize, SharingError> {
        let mut completed = 0;
        for target in self.synced_roster_targets() {
            if target.owner != self.account_id
                || pulled
                    .faults
                    .iter()
                    .any(|(stream, _)| *stream == target.stream)
            {
                continue;
            }
            let chain = self.stored_chain(&target)?;
            if chain.uncut_epoch().is_some() {
                continue;
            }
            let mut removed: Vec<tracker_core::SyncAccountId> = Vec::new();
            for removal in chain.removals() {
                let account =
                    tracker_core::SyncAccountId::from_bytes(*removal.account_id.as_bytes());
                if !chain.is_current_member(&removal.account_id) && !removed.contains(&account) {
                    removed.push(account);
                }
            }
            for account in removed {
                if self.complete_removal(&target, account, now)?.is_some() {
                    completed += 1;
                }
            }
        }
        Ok(completed)
    }

    /// Step 6 for one removed account, unless the log shows its person as
    /// removed already. In one transaction: `member.remove`, a `task.set`
    /// that clears the assignee of each of the person's pending, active and
    /// waiting tasks, and forgetting this device's intent. Returns how many
    /// tasks it unassigned, or `None` if there was nothing to do.
    fn complete_removal(
        &mut self,
        target: &RosterTarget,
        account: tracker_core::SyncAccountId,
        now: u64,
    ) -> Result<Option<usize>, SharingError> {
        let project = target.project_id();
        let chain = self.stored_chain(target)?;
        let wire_account = tracker_proto::SyncAccountId::from_bytes(*account.as_bytes());
        let Some(listed) = chain.account(&wire_account) else {
            return Ok(None);
        };
        let person = AccountId::from_bytes(*listed.person_id.as_bytes());
        let (own_person, _) = self.keyring.identity().ok_or(SharingError::NoIdentity)?;
        let intent = self
            .store
            .outgoing_removals()?
            .into_iter()
            .find(|intent| intent.project == project && intent.account == account);
        let mut write = self.store.begin_write()?;
        let shown = write
            .view()
            .people
            .get(&(project, person))
            .is_some_and(|said| said.removed);
        if shown {
            drop(write);
            // Another device of the owner completed it.
            if intent.is_some() {
                self.store.forget_outgoing_removal(project)?;
            }
            self.store
                .forget_key_updates(target.stream.as_bytes(), account, u32::MAX)?;
            return Ok(None);
        }
        let own_person = AccountId::from_bytes(own_person);
        let meta = op_meta(&write, own_person, now)?;
        let op = remove_member(write.view(), project, person, account, meta)
            .map_err(SharingError::Op)?;
        write.append(&op, now)?;
        let open: Vec<tracker_core::TaskId> = write
            .view()
            .tasks
            .values()
            .filter(|task| {
                task.project == project
                    && task.assignee == Some(person)
                    && matches!(
                        task.status,
                        TaskStatus::Pending | TaskStatus::Active | TaskStatus::Waiting
                    )
            })
            .map(|task| task.id)
            .collect();
        for task in &open {
            let meta = op_meta(&write, own_person, now)?;
            let patch = TaskPatch {
                assignee: Some(None),
                ..TaskPatch::default()
            };
            let op = set_task_fields(write.view(), *task, patch, meta).map_err(SharingError::Op)?;
            write.append(&op, now)?;
        }
        if intent.is_some() {
            write.complete_removal(project)?;
        }
        write.commit()?;
        self.store
            .forget_key_updates(target.stream.as_bytes(), account, u32::MAX)?;
        Ok(Some(open.len()))
    }

    /// The removals of this account that are not reported yet, each with
    /// how many changes of this device to the project were never sent.
    pub(super) fn removals_to_report(
        &self,
    ) -> Result<Vec<(tracker_store::RemovedProject, usize)>, SyncError> {
        let removed: Vec<_> = self
            .store
            .removed_projects()?
            .into_iter()
            .filter(|removed| !removed.reported)
            .collect();
        if removed.is_empty() {
            return Ok(Vec::new());
        }
        let outbox = self.store.outbox()?;
        Ok(removed
            .into_iter()
            .map(|removed| {
                let unsent = outbox
                    .iter()
                    .filter(|entry| entry.op.project == removed.project)
                    .count();
                (removed, unsent)
            })
            .collect())
    }
}
