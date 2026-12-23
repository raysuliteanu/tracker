//! The owner's removal of a member (docs/sync-encryption.md, "Removing";
//! docs/sync-wire-protocol.md, "Removing a member"; ADR 0019).
//!
//! Each step is persisted before what it sends, as for an invitation: the
//! intent, the new content key (a keyring proposal), each key update, the
//! removal record and the cut (roster proposals), and the `member.remove`
//! op with the unassigning `task.set`s, in the transaction that forgets the
//! intent. The intent is local to one device and only says whom to remove
//! before the removal record exists. From then on any device of the owner
//! finishes the removal from what the roster and its log show: a removal
//! record whose cut is missing, then a removed person whom the log does not
//! show as removed.

use std::collections::BTreeSet;

use tracker_core::{AccountId, ProjectId, TaskPatch, TaskStatus, remove_member, set_task_fields};
use tracker_crypto::{
    KemAlgorithm, KemPublicKey, KeyEpoch, KeyUpdateContent, KeyUpdateHeader, KeyringRecord,
    ProjectKey, SecureRandom, random_bytes,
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

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Removes the account from one of this account's own shared projects:
    /// a new key epoch whose key reaches every other current member as a
    /// key update, the removal record, the cut of the closed epoch, then the
    /// `member.remove` op and the unassigning of the person's open tasks.
    ///
    /// Refused before anything is written: a relay that does not enforce
    /// removal, a project that is not this account's or not shared, the
    /// owner, an account that is not a current member, a removal from the
    /// project that this device has not finished, and a closed epoch with
    /// more changes than the relay's manifest limit. Withdrawing an
    /// invitation that was not accepted is the same removal.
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
        let Some(listed) = chain
            .account(&wire_account)
            .filter(|_| chain.is_current_member(&wire_account))
            .copied()
        else {
            return Err(SharingError::NotAMember);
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
    /// device recorded the intent of, or whose roster holds a removal record
    /// with no cut, and posts again the key updates of current members.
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
            let uncut = self.stored_chain(&target)?.uncut_epoch().is_some();
            let intended = intents
                .iter()
                .any(|intent| intent.project == target.project_id());
            if !uncut && !intended {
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

    /// Steps 2 to 5 for one own project, from where the intent, the keyring
    /// and the roster show the removal is.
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
        if let Some(intent) = intent
            && intent.step < RemovalStep::RemovalAppended
        {
            let account = tracker_proto::SyncAccountId::from_bytes(*intent.account.as_bytes());
            let appended = chain.removals().iter().any(|removal| {
                removal.account_id == account && removal.new_epoch == intent.new_epoch
            });
            if !appended {
                if chain.epoch() + 1 != intent.new_epoch
                    || !chain.is_current_member(&account)
                    || chain.uncut_epoch().is_some()
                {
                    // Another device of the owner changed the roster first.
                    self.store.forget_outgoing_removal(project)?;
                    return Err(SharingError::RemovalSuperseded);
                }
                let epoch = KeyEpoch::new(intent.new_epoch)
                    .ok_or_else(|| SyncError::Keyring("a removal names epoch 0".to_owned()))?;
                self.ensure_epoch_key(target, epoch, random)?;
                progress.key_updates =
                    self.send_key_updates(target, &chain, account, epoch, random)?;
                self.store
                    .advance_removal(project, RemovalStep::KeyUpdatesPosted)?;
                self.append_roster(target, |chain: &RosterChain| {
                    let done = chain.removals().iter().any(|removal| {
                        removal.account_id == account && removal.new_epoch == intent.new_epoch
                    });
                    if done {
                        return Ok(None);
                    }
                    if chain.epoch() + 1 != intent.new_epoch
                        || !chain.is_current_member(&account)
                        || chain.uncut_epoch().is_some()
                    {
                        return Err(SharingError::RemovalSuperseded);
                    }
                    Ok(Some(RosterRecord::Remove {
                        account_id: account,
                        new_epoch: intent.new_epoch,
                    }))
                })?;
            }
            self.store
                .advance_removal(project, RemovalStep::RemovalAppended)?;
            progress.step = Some(RemovalStep::RemovalAppended);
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

    /// Step 2: makes the owner's keyring hold a content key for `epoch`, with
    /// the keyring's condition. A key that is there already, as one left by a
    /// removal that never reached its record, or one that waits as this
    /// device's proposal, is used as it is.
    fn ensure_epoch_key(
        &mut self,
        target: &RosterTarget,
        epoch: KeyEpoch,
        random: &mut impl SecureRandom,
    ) -> Result<(), SyncError> {
        let project = target.project;
        self.pull_keyring()?;
        for _ in 0..KEYRING_ATTEMPTS {
            self.drop_settled_proposals()?;
            if self.keyring.key(&project, epoch).is_some() {
                return Ok(());
            }
            let mut proposals = Vec::new();
            let mut waiting = false;
            for entry in self.store.keyring_entries()? {
                if entry.seq.is_some() {
                    continue;
                }
                if let KeyringRecord::ProjectKey {
                    project_id,
                    epoch: proposed,
                    ..
                } = open_keyring_entry(&self.secrets, self.account_id, &entry)?
                {
                    waiting |= project_id == project && proposed == epoch;
                }
                proposals.push(entry);
            }
            if !waiting {
                let record = KeyringRecord::ProjectKey {
                    project_id: project,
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
                proposals.push(KeyringEntry {
                    record_id: *record_id.as_bytes(),
                    seq: None,
                    envelope: json,
                });
            }
            self.append_proposals(&proposals)?;
        }
        self.drop_settled_proposals()?;
        if self.keyring.key(&project, epoch).is_some() {
            Ok(())
        } else {
            Err(SyncError::Busy)
        }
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
            let saved = self
                .store
                .outgoing_key_updates()?
                .into_iter()
                .find(|saved| {
                    saved.stream == *target.stream.as_bytes()
                        && saved.recipient == core_recipient
                        && saved.epoch == epoch.get()
                });
            let json = match saved {
                Some(saved) => saved.key_update,
                None => {
                    let json = self.seal_key_update(target, &recipient, epoch, random)?;
                    self.store.record_key_update(&OutgoingKeyUpdate {
                        stream: *target.stream.as_bytes(),
                        recipient: core_recipient,
                        epoch: epoch.get(),
                        key_update: json.clone(),
                    })?;
                    json
                }
            };
            if self.post_key_update(&json)? {
                posted += 1;
            } else {
                // No longer a current member, as after another removal.
                self.store.forget_key_updates(
                    target.stream.as_bytes(),
                    core_recipient,
                    u32::MAX,
                )?;
            }
        }
        Ok(posted)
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
        let saved = self.store.outgoing_key_updates()?;
        if saved.is_empty() {
            return Ok(());
        }
        for target in self.synced_roster_targets() {
            if target.owner != self.account_id {
                continue;
            }
            let chain = self.stored_chain(&target)?;
            for update in saved
                .iter()
                .filter(|update| update.stream == *target.stream.as_bytes())
            {
                let recipient =
                    tracker_proto::SyncAccountId::from_bytes(*update.recipient.as_bytes());
                // The relay's answer that the recipient is no member is the
                // same as the roster's.
                let gone = !chain.is_current_member(&recipient)
                    || (update.epoch <= chain.epoch()
                        && !self.post_key_update(&update.key_update)?);
                if gone {
                    self.store.forget_key_updates(
                        target.stream.as_bytes(),
                        update.recipient,
                        u32::MAX,
                    )?;
                }
            }
        }
        Ok(())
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
