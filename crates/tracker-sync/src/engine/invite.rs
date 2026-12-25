//! Sharing a project and inviting people to it (docs/sync-encryption.md,
//! "Roster" and "Invitation"; sharing design §6.4, §6.5 and §6.7).
//!
//! An invitation goes through the steps of `InvitationStep`, and each is
//! persisted before what it sends: the intent, the roster entry (as the
//! roster's proposal), the `member.invite` op (in the transaction that marks
//! the step), and the sealed invitation. `finish_invitation` continues from
//! whichever step is stored, so the next sync finishes an interrupted one
//! without a second entry, op or encryption.

use tracker_core::{
    AccountId, ActorId, HlcClock, OpId, OpMeta, ProjectId, invite_member, normalize_display_name,
    set_member_name,
};
use tracker_crypto::{
    EpochKeys, InvitationContent, InvitationHeader, KemAlgorithm, KemPublicKey, KeyEpoch,
    KeyringRecord, ProjectKey, SecureRandom, SharingRecord, random_bytes,
};
use tracker_proto::{
    AccountKey, Ciphertext, Invitation, InvitationId, InvitationSignature, KemAlg, KemCiphertext,
    PersonId, RosterChain, RosterRecord, ShareCode, StreamId, VERSION, WireOpId, from_json,
};
use tracker_store::{
    InvitationStep, KeyringEntry, OutgoingInvitation, SharedProject, SharedRole, WriteTransaction,
};

use super::{
    KEYRING_ATTEMPTS, SyncEngine, open_keyring_entry,
    roster::{RosterError, RosterFault},
};
use crate::{SharingError, SyncError, Transport};

/// What `invite` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationOutcome {
    pub invite_id: [u8; 32],
    pub project: ProjectId,
    pub recipient: tracker_core::SyncAccountId,
    pub person: AccountId,
    /// Whether this invitation added the person to the roster, as for a
    /// removed person invited again. An invitation to a current member adds
    /// no entry and emits no `member.invite`.
    pub added: bool,
    /// `Posted` once the invitation is in the invitee's mailbox.
    pub step: InvitationStep,
}

/// An invitation that the invitee has not accepted yet: no `member.set` of
/// theirs is in the project. One before `Posted` is finished by the next
/// sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingInvitation {
    pub invite_id: [u8; 32],
    pub project: ProjectId,
    pub recipient: tracker_core::SyncAccountId,
    /// The recipient's share code, in full.
    pub recipient_code: ShareCode,
    pub person: AccountId,
    pub step: InvitationStep,
}

/// A shared project's verified roster, with what the project's ops say
/// about each person on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRoster {
    pub project: ProjectId,
    pub owner: tracker_core::SyncAccountId,
    pub stream: [u8; 32],
    /// The highest epoch of any entry; 0 before the first entry.
    pub roster_epoch: u32,
    /// In roster order, the owner first.
    pub people: Vec<RosterPerson>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterPerson {
    pub account: tracker_core::SyncAccountId,
    pub share_code: ShareCode,
    pub person: AccountId,
    pub is_owner: bool,
    /// The first key epoch of the membership; 1 for the owner.
    pub from_epoch: u32,
    /// The latest name from the person's `member.set`, if any.
    pub name: Option<String>,
    /// Whether a `member.set` of theirs is in the project, which is when
    /// they accepted. The owner's first one is written when sharing.
    pub accepted: bool,
    pub left: bool,
    /// The roster removed the account, and has not added it again.
    pub removed: bool,
}

/// What `sync_sharing` did.
#[derive(Debug, Default)]
pub struct SharingReport {
    /// Rosters pulled and verified.
    pub rosters: usize,
    /// Rosters the relay is at fault with, by project. They stop there.
    pub faults: Vec<(ProjectId, RosterFault)>,
    /// Interrupted invitations that this sync finished.
    pub finished: usize,
    /// Interrupted invitations that could not be finished, by invitation ID.
    /// They stay and are tried again by the next sync.
    pub unfinished: Vec<([u8; 32], SharingError)>,
    /// The relay does not report sharing, so no sharing request was sent.
    pub relay_without_sharing: bool,
    /// Invitations seen in the mailbox for the first time. None is
    /// accepted until the person accepts it.
    pub new_invitations: Vec<crate::InvitationRef>,
    /// Mailbox items, or a mailbox page, that are malformed: skipped.
    pub malformed_invitations: Vec<String>,
    /// Interrupted acceptances that this sync finished: the keyring held
    /// their record, and the invitation is now marked and deleted.
    pub acceptances_finished: usize,
    /// Shared projects that do not say this person's name yet, as after an
    /// acceptance interrupted before it. A sync given the configured name
    /// says it and leaves this empty; without one, it stays unsaid.
    pub names_unsaid: Vec<ProjectId>,
    /// Keyring records kept and not applied: an upgrade may be needed.
    pub skipped_records: Vec<crate::SkippedRecord>,
    /// Key updates applied: a later content key of a shared project.
    pub key_updates_applied: usize,
    /// Key updates that failed the recipient's checks, by update ID (`None`
    /// for an item too malformed to name). They stay on the relay.
    pub key_update_faults: Vec<(Option<[u8; 32]>, crate::KeyUpdateFault)>,
    /// Shared projects whose keyring lacks the key of the roster epoch,
    /// after a removal: they wait for the owner's key update.
    pub waiting_for_keys: Vec<ProjectId>,
    /// Removals from own projects that this sync took on to their cut.
    pub removals_continued: usize,
    /// Removals that could not go on, by project (`None` when completing
    /// them after the pull failed). They are tried again by the next sync.
    pub unfinished_removals: Vec<(Option<ProjectId>, SharingError)>,
    /// Removals whose `member.remove` this sync wrote, as on another device
    /// of the owner than the one that removed.
    pub removals_completed: usize,
    /// Joined projects whose roster removed this account, not reported yet,
    /// with how many of this device's changes there were never sent and
    /// never will be. The caller shows each once, then marks it with
    /// `Store::mark_removal_reported`.
    pub removed_from: Vec<(tracker_store::RemovedProject, usize)>,
    /// Device cuts that this sync wrote in own projects, one for each
    /// removed device of the owner or of a current member.
    pub device_cuts_written: usize,
    /// Own projects whose device cuts could not be written, by project.
    /// The next sync tries again.
    pub unfinished_device_cuts: Vec<(ProjectId, SharingError)>,
    /// Joined projects whose roster holds no device cut yet for a device
    /// that this account removed: they wait for their owner's device.
    pub waiting_for_device_cuts: Vec<ProjectId>,
    /// Other accounts' device lists whose reading stopped, by account: a
    /// relay fault, or a record that needs an upgrade. Verdicts use the
    /// entries verified before.
    pub device_list_faults: Vec<(tracker_core::SyncAccountId, SyncError)>,
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Invites the person of `code` to one of this account's own projects,
    /// sharing it first if it has no roster: type `07` in the keyring,
    /// roster entry 1 at the project's current key epoch, and the owner's
    /// `member.set` with `owner_name`, the configured display name, which
    /// the invitation also carries.
    ///
    /// Refused before anything is written: no display name, this account's
    /// own code, a relay without sharing, a project that is not this
    /// account's, an account with no key bundle, a person ID that is an actor
    /// in the project's log or outbox after syncing the stream, and one that
    /// the roster lists under another account, and while a removal from the
    /// project has no cut. Inviting a current member seals a new invitation
    /// and adds no entry; inviting a removed member adds them again.
    pub fn invite(
        &mut self,
        project: ProjectId,
        code: &ShareCode,
        owner_name: Option<&str>,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<InvitationOutcome, SharingError> {
        let name = owner_name.ok_or(SharingError::NoDisplayName)?;
        let name = normalize_display_name(name)
            .map_err(|error| SharingError::InvalidDisplayName(error.to_string()))?;
        let name = name.as_str();
        let recipient = code.account();
        if recipient == self.account_id {
            return Err(SharingError::OwnShareCode);
        }
        self.require_sharing()?;
        self.sync_keyring(random)?;
        let (own_person, _) = self.keyring.identity().ok_or(SharingError::NoIdentity)?;
        let raw = *project.as_bytes();
        if self.keyring.joined().any(|(joined, _)| *joined == raw) {
            return Err(SharingError::NotOwnProject);
        }
        if !self.store.load_summary()?.projects.contains_key(&project) {
            return Err(SharingError::ProjectNotFound);
        }
        // `sync_keyring` maps every local project, unless another device
        // keeps winning the race.
        let target = self.own_roster_target(&raw).ok_or(SyncError::Busy)?;
        self.publish_key_bundle(random)?;
        let report = self.sync_sharing(random, now)?;
        if let Some((_, fault)) = report
            .faults
            .into_iter()
            .find(|(faulty, _)| *faulty == project)
        {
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
        let bundle = self.fetch_key_bundle(code)?;
        let person = bundle.bundle.person_id;
        let chain = self.stored_chain(&target)?;
        if chain.uncut_epoch().is_some() {
            // The roster takes no entry but the cut until the removal is
            // finished, which the next sync does.
            return Err(SharingError::RemovalInProgress);
        }
        let added = match chain.account(&recipient) {
            // Removed earlier: added again with a new entry, as the same
            // person, whose ops are in the log already.
            Some(listed) if listed.person_id == person => !chain.is_current_member(&recipient),
            Some(_) => {
                return Err(SyncError::RelayFault(
                    "the key bundle names another person than the roster for its account"
                        .to_owned(),
                )
                .into());
            }
            None => {
                let core_person = AccountId::from_bytes(*person.as_bytes());
                if *person.as_bytes() == own_person
                    || chain
                        .accounts()
                        .iter()
                        .any(|listed| listed.person_id == person)
                {
                    return Err(SharingError::PersonOnRoster);
                }
                let quarantined =
                    self.store.quarantined()?.iter().any(|op| {
                        op.project == project && *op.actor.as_bytes() == *person.as_bytes()
                    });
                if quarantined || self.store.project_has_actor(project, core_person)? {
                    return Err(SharingError::PersonIsActor);
                }
                true
            }
        };
        self.emit_own_name(project, name, now)?;
        let invite_id: [u8; 32] = random_bytes(random).map_err(SyncError::from)?;
        let recipient = tracker_core::SyncAccountId::from_bytes(*recipient.as_bytes());
        let person = AccountId::from_bytes(*person.as_bytes());
        self.store.record_invitation_intent(&OutgoingInvitation {
            invite_id,
            project,
            owner: tracker_core::SyncAccountId::from_bytes(*self.account_id.as_bytes()),
            stream: *target.stream.as_bytes(),
            recipient,
            person,
            step: InvitationStep::Intended,
            invite_op: None,
            invitation: None,
        })?;
        let step = self.finish_invitation(invite_id, random, now)?;
        // Right after a roster is created or a member added, so that the
        // devices they removed before stop counting here. The invitation
        // is made either way, and the next sync tries again.
        self.write_project_device_cuts(&target).ok();
        self.push(random)?;
        Ok(InvitationOutcome {
            invite_id,
            project,
            recipient,
            person,
            added,
            step,
        })
    }

    /// Reads the rosters this account owns or is listed on, and finishes
    /// invitations that an earlier run left before `Posted`. Sends nothing if
    /// there is neither, and nothing at all to a relay without sharing.
    pub fn sync_sharing(
        &mut self,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<SharingReport, SyncError> {
        let mut report = SharingReport {
            skipped_records: self.keyring.skipped().to_vec(),
            ..SharingReport::default()
        };
        self.replace_shared_projects()?;
        let targets = self.synced_roster_targets();
        let mailbox = self.keyring.encryption_seed(KemAlgorithm::XWing).is_some();
        let unfinished: Vec<OutgoingInvitation> = self
            .store
            .outgoing_invitations()?
            .into_iter()
            .filter(|invitation| invitation.step < InvitationStep::Posted)
            .collect();
        // Only an account with an encryption key can have been invited.
        if targets.is_empty() && unfinished.is_empty() && !mailbox {
            return Ok(report);
        }
        match self.require_sharing() {
            Ok(()) => {}
            Err(SharingError::Sync(error)) => return Err(error),
            Err(_) => {
                report.relay_without_sharing = true;
                return Ok(report);
            }
        }
        for target in &targets {
            // A removal, once verified, is the end of that roster for this
            // account; an invitation back reads it again when accepted.
            if self.is_removed(&target.project)? {
                continue;
            }
            match self.sync_roster(target) {
                Ok(_) => report.rosters += 1,
                Err(RosterError::Fault(fault)) => report.faults.push((target.project_id(), fault)),
                Err(RosterError::Sync(error)) => return Err(error),
            }
        }
        self.read_roster_lists(&targets)?;
        for invitation in unfinished {
            if report
                .faults
                .iter()
                .any(|(project, _)| *project == invitation.project)
            {
                continue;
            }
            match self.finish_invitation(invitation.invite_id, random, now) {
                Ok(_) => report.finished += 1,
                Err(SharingError::Sync(error)) => return Err(error),
                Err(error) => report.unfinished.push((invitation.invite_id, error)),
            }
        }
        let faulted: Vec<ProjectId> = report.faults.iter().map(|(project, _)| *project).collect();
        report.removals_continued =
            self.continue_removals(&faulted, random, &mut report.unfinished_removals)?;
        // After the removals: a roster takes no `05` while an epoch has no
        // cut.
        report.device_cuts_written =
            self.write_device_cuts(&faulted, &mut report.unfinished_device_cuts)?;
        if mailbox {
            self.sync_mailbox(&mut report, now)?;
            self.apply_key_updates(&mut report, random)?;
        }
        report.removed_from = self.removals_to_report()?;
        report.waiting_for_keys = self.waiting_for_keys()?;
        report.waiting_for_device_cuts = self.waiting_for_device_cuts()?;
        report.device_list_faults = self.take_list_faults();
        report.names_unsaid = self.names_unsaid()?;
        Ok(report)
    }

    /// The verified roster of a shared project, own or joined, with the
    /// names and acceptance that its ops record. `None` if the project is
    /// not shared. Reads only what this device stored.
    pub fn roster(&self, project: ProjectId) -> Result<Option<ProjectRoster>, SharingError> {
        let Some(target) = self
            .roster_targets()
            .into_iter()
            .find(|target| target.project_id() == project)
        else {
            return Ok(None);
        };
        let chain = self.stored_chain(&target)?;
        let view = self.store.load_summary()?;
        let people = chain
            .accounts()
            .iter()
            // An account added again after a removal is listed once.
            .filter(|listed| {
                chain
                    .account(&listed.account_id)
                    .is_some_and(|first| first.index == listed.index)
            })
            .map(|listed| {
                let id = AccountId::from_bytes(*listed.person_id.as_bytes());
                let said = view.people.get(&(project, id));
                let is_owner = listed.index.get() == 1;
                RosterPerson {
                    account: tracker_core::SyncAccountId::from_bytes(*listed.account_id.as_bytes()),
                    share_code: ShareCode::from(listed.account_id),
                    person: id,
                    is_owner,
                    from_epoch: chain
                        .membership(&listed.account_id)
                        .last()
                        .map_or(listed.epoch, |range| range.first),
                    name: said.and_then(|person| person.name.clone()),
                    accepted: said.is_some_and(|person| person.accepted.is_some()),
                    left: said.is_some_and(|person| person.left),
                    removed: !chain.is_current_member(&listed.account_id),
                }
            })
            .collect();
        Ok(Some(ProjectRoster {
            project,
            owner: tracker_core::SyncAccountId::from_bytes(*target.owner.as_bytes()),
            stream: *target.stream.as_bytes(),
            roster_epoch: chain.epoch(),
            people,
        }))
    }

    /// Invitations that this account sent and whose invitee has not
    /// accepted yet, in project and recipient order.
    pub fn pending_invitations(&self) -> Result<Vec<PendingInvitation>, SharingError> {
        let view = self.store.load_summary()?;
        Ok(self
            .store
            .outgoing_invitations()?
            .into_iter()
            .filter(|invitation| {
                view.people
                    .get(&(invitation.project, invitation.person))
                    .is_none_or(|person| person.accepted.is_none())
            })
            .map(|invitation| PendingInvitation {
                invite_id: invitation.invite_id,
                project: invitation.project,
                recipient: invitation.recipient,
                recipient_code: ShareCode::from(tracker_proto::SyncAccountId::from_bytes(
                    *invitation.recipient.as_bytes(),
                )),
                person: invitation.person,
                step: invitation.step,
            })
            .collect())
    }

    /// Rewrites the store's image of the shared projects from the verified
    /// keyring, with the latest type `06` state of each joined project.
    pub(super) fn replace_shared_projects(&self) -> Result<(), SyncError> {
        let own_key = self.enrollment.account_key;
        let owner = tracker_core::SyncAccountId::from_bytes(*self.account_id.as_bytes());
        let mut projects: Vec<SharedProject> = self
            .keyring
            .rosters()
            .filter_map(|project| {
                let (stream, _, _) = self.keyring.latest(project)?;
                Some(SharedProject {
                    project: ProjectId::from_bytes(*project),
                    stream,
                    owner,
                    owner_key: own_key,
                    role: SharedRole::Own,
                })
            })
            .collect();
        projects.extend(
            self.keyring
                .joined()
                .map(|(project, joined)| SharedProject {
                    project: ProjectId::from_bytes(*project),
                    stream: joined.stream,
                    owner: tracker_core::SyncAccountId::from_bytes(joined.owner),
                    owner_key: joined.owner_key,
                    role: SharedRole::Joined {
                        left: self.keyring.has_left(project),
                    },
                }),
        );
        self.store.replace_shared_projects(&projects)?;
        Ok(())
    }

    /// Continues an invitation from its stored step until it is posted.
    fn finish_invitation(
        &mut self,
        invite_id: [u8; 32],
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<InvitationStep, SharingError> {
        loop {
            let invitation = self
                .store
                .outgoing_invitations()?
                .into_iter()
                .find(|invitation| invitation.invite_id == invite_id)
                .ok_or(tracker_store::Error::InvitationNotFound)?;
            match invitation.step {
                InvitationStep::Intended => {
                    self.append_invitee(&invitation, random)?;
                    self.store.mark_invitation_entry_appended(&invite_id)?;
                }
                InvitationStep::EntryAppended => {
                    let invited = self
                        .store
                        .load_summary()?
                        .people
                        .get(&(invitation.project, invitation.person))
                        .is_some_and(|person| person.invited.is_some() && !person.removed);
                    if invited {
                        // On the roster before this invitation: one
                        // `member.invite` goes with each roster entry, and
                        // one that adds a removed person again shows them
                        // invited again.
                        let sealed = self.seal_invitation(&invitation, random)?;
                        self.store.record_sealed_invitation(&invite_id, &sealed)?;
                    } else {
                        self.emit_member_invite(&invitation, now)?;
                    }
                }
                InvitationStep::InviteEmitted => {
                    let sealed = self.seal_invitation(&invitation, random)?;
                    self.store.record_sealed_invitation(&invite_id, &sealed)?;
                }
                InvitationStep::Sealed => {
                    self.post_invitation(&invitation)?;
                    self.store.mark_invitation_posted(&invite_id)?;
                }
                InvitationStep::Posted => return Ok(InvitationStep::Posted),
            }
        }
    }

    /// Makes the roster list the invitee: writes type `07` and entry 1 if the
    /// project is not shared yet, then the invitee's entry unless the roster
    /// lists their account already.
    fn append_invitee(
        &mut self,
        invitation: &OutgoingInvitation,
        random: &mut impl SecureRandom,
    ) -> Result<(), SharingError> {
        let project = *invitation.project.as_bytes();
        self.ensure_roster_record(project, random)?;
        self.replace_shared_projects()?;
        let target = self
            .own_roster_target(&project)
            .filter(|target| *target.stream.as_bytes() == invitation.stream)
            .ok_or_else(|| {
                SyncError::Keyring("an invitation's project has another stream now".to_owned())
            })?;
        let (own_person, _) = self.keyring.identity().ok_or(SharingError::NoIdentity)?;
        let epoch = self
            .keyring
            .latest(&project)
            .map(|(_, epoch, _)| epoch.get())
            .ok_or(SyncError::Busy)?;
        let owner_key = AccountKey::from_bytes(self.enrollment.account_key);
        self.append_roster(&target, |chain| {
            Ok((chain.head().get() == 0).then_some(RosterRecord::Owner {
                account_key: owner_key,
                person_id: PersonId::from_bytes(own_person),
                epoch,
            }))
        })?;
        let bundle = self
            .store
            .key_bundle(invitation.recipient)?
            .ok_or(SharingError::NoKeyBundle)?;
        let account_id = tracker_proto::SyncAccountId::from_bytes(*invitation.recipient.as_bytes());
        let account_key = AccountKey::from_bytes(bundle.account_key);
        let person_id = PersonId::from_bytes(*invitation.person.as_bytes());
        if bundle.person != invitation.person {
            return Err(SyncError::Keyring(
                "an invitation names another person than the stored key bundle".to_owned(),
            )
            .into());
        }
        self.append_roster(&target, |chain: &RosterChain| {
            if let Some(listed) = chain.account(&account_id) {
                return if listed.person_id != person_id || listed.account_key != account_key {
                    Err(SyncError::RelayFault(
                        "the roster lists the invitee's account with another person or key"
                            .to_owned(),
                    )
                    .into())
                } else if chain.is_current_member(&account_id) {
                    Ok(None)
                } else {
                    // Removed earlier: a new entry adds the account again.
                    Ok(Some(RosterRecord::Member {
                        account_id,
                        account_key,
                        person_id,
                        epoch: chain.epoch(),
                    }))
                };
            }
            if chain
                .accounts()
                .iter()
                .any(|listed| listed.person_id == person_id)
            {
                return Err(SharingError::PersonOnRoster);
            }
            Ok(Some(RosterRecord::Member {
                account_id,
                account_key,
                person_id,
                epoch: chain.epoch(),
            }))
        })?;
        Ok(())
    }

    /// Makes the keyring hold type `07` for an own project, with the
    /// keyring's append condition, so that the owner's other devices read
    /// its roster. Repeats are harmless.
    fn ensure_roster_record(
        &mut self,
        project: [u8; 16],
        random: &mut impl SecureRandom,
    ) -> Result<(), SyncError> {
        self.pull_keyring()?;
        for _ in 0..KEYRING_ATTEMPTS {
            self.drop_settled_proposals()?;
            if self.keyring.has_roster(&project) {
                return Ok(());
            }
            self.propose_sharing_record(
                &SharingRecord::Roster {
                    project_id: project,
                },
                random,
            )?;
            let proposals: Vec<KeyringEntry> = self
                .store
                .keyring_entries()?
                .into_iter()
                .filter(|entry| entry.seq.is_none())
                .collect();
            self.append_proposals(&proposals)?;
        }
        self.drop_settled_proposals()?;
        if self.keyring.has_roster(&project) {
            Ok(())
        } else {
            Err(SyncError::Busy)
        }
    }

    /// Proposes a keyring record of a sharing type, unless the same record
    /// waits already, as after an interrupted operation.
    pub(super) fn propose_sharing_record(
        &mut self,
        record: &SharingRecord,
        random: &mut impl SecureRandom,
    ) -> Result<(), SyncError> {
        let encoded = record.encode();
        for entry in self.store.keyring_entries()? {
            if entry.seq.is_none()
                && let KeyringRecord::Unknown { record_type, body } =
                    open_keyring_entry(&self.secrets, self.account_id, &entry)?
                && encoded.first() == Some(&record_type)
                && encoded[1..] == body[..]
            {
                return Ok(());
            }
        }
        let record = KeyringRecord::decode(&encoded)
            .map_err(|error| SyncError::Keyring(error.to_string()))?;
        let record_id = WireOpId::from_bytes(random_bytes(random)?);
        let envelope = self.seal_keyring_record(&record, record_id, random)?;
        let json = serde_json::to_string(&envelope)
            .map_err(|error| SyncError::Keyring(error.to_string()))?;
        self.store
            .propose_keyring_entry(record_id.as_bytes(), &json)?;
        Ok(())
    }

    /// Emits the owner's `member.set` with its display name for the project,
    /// unless the project already says that name for this person.
    pub(super) fn emit_own_name(
        &mut self,
        project: ProjectId,
        name: &str,
        now: u64,
    ) -> Result<(), SharingError> {
        let (person, _) = self.keyring.identity().ok_or(SharingError::NoIdentity)?;
        let person = AccountId::from_bytes(person);
        let mut write = self.store.begin_write()?;
        let current = write
            .view()
            .people
            .get(&(project, person))
            .and_then(|said| said.name.as_deref());
        if current == Some(name) {
            return Ok(());
        }
        let meta = op_meta(&write, person, now)?;
        let op = set_member_name(write.view(), project, name.to_owned(), meta)
            .map_err(SharingError::Op)?;
        write.append(&op, now)?;
        write.commit()?;
        Ok(())
    }

    /// Emits the invitation's `member.invite` in the transaction that marks
    /// the step, so it is never emitted twice.
    fn emit_member_invite(
        &mut self,
        invitation: &OutgoingInvitation,
        now: u64,
    ) -> Result<(), SharingError> {
        let (person, _) = self.keyring.identity().ok_or(SharingError::NoIdentity)?;
        let mut write = self.store.begin_write()?;
        let meta = op_meta(&write, AccountId::from_bytes(person), now)?;
        let op = invite_member(
            write.view(),
            invitation.project,
            invitation.person,
            invitation.recipient,
            meta,
        )
        .map_err(SharingError::Op)?;
        write.append(&op, now)?;
        write.mark_invitation_emitted(&invitation.invite_id, op.id)?;
        write.commit()?;
        Ok(())
    }

    /// Seals and signs the invitation to the invitee's stored key bundle,
    /// with every epoch key from 1 to the roster epoch, the project's name
    /// and the owner's display name in the project. Returns its JSON.
    fn seal_invitation(
        &self,
        invitation: &OutgoingInvitation,
        random: &mut impl SecureRandom,
    ) -> Result<String, SharingError> {
        let project = *invitation.project.as_bytes();
        let target = self
            .own_roster_target(&project)
            .ok_or_else(|| SyncError::Keyring("a shared project has no key".to_owned()))?;
        let chain = self.stored_chain(&target)?;
        let missing =
            || SyncError::Keyring("a key epoch of a shared project is missing".to_owned());
        let keys = (1..=chain.epoch())
            .map(|epoch| {
                let key = self.keyring.key(&project, KeyEpoch::new(epoch)?)?;
                Some(ProjectKey::from_bytes(*key.expose()))
            })
            .collect::<Option<Vec<_>>>()
            .and_then(EpochKeys::new)
            .ok_or_else(missing)?;
        let bundle = self
            .store
            .key_bundle(invitation.recipient)?
            .ok_or(SharingError::NoKeyBundle)?;
        let (alg, public) = bundle
            .keys
            .iter()
            .rev()
            .find_map(|(alg, key)| Some((KemAlgorithm::from_tag(*alg).ok()?, key)))
            .ok_or(SharingError::InvalidBundle(
                super::BundleError::NoSupportedKey,
            ))?;
        let recipient_key =
            KemPublicKey::new(alg, public).map_err(SharingError::InvalidEncryptionKey)?;
        let view = self.store.load_summary()?;
        let project_name = view
            .projects
            .get(&invitation.project)
            .ok_or(SharingError::ProjectNotFound)?
            .name
            .clone();
        let (person, _) = self.keyring.identity().ok_or(SharingError::NoIdentity)?;
        let owner_name = view
            .people
            .get(&(invitation.project, AccountId::from_bytes(person)))
            .and_then(|said| said.name.clone())
            .ok_or(SharingError::NoDisplayName)?;
        let header = InvitationHeader {
            sender_account: *self.account_id.as_bytes(),
            recipient_account: *invitation.recipient.as_bytes(),
            project_stream: invitation.stream,
            invite_id: invitation.invite_id,
            alg: alg.tag(),
            device: *self.device_id.as_bytes(),
        };
        let content = InvitationContent {
            project_id: project,
            op_id_key: self.secrets.op_id_key.for_stream(&invitation.stream),
            keys,
            project_name,
            owner_name,
        };
        let sealed = content
            .seal(&header, &recipient_key, random)
            .map_err(SharingError::Invitation)?;
        let sig = sealed.sign(&self.secrets.device);
        let invalid =
            |what: &str| SyncError::InvalidResponse(format!("a sealed {what} is invalid"));
        let wire = Invitation {
            v: VERSION,
            id: InvitationId::from_bytes(invitation.invite_id),
            from: self.account_id,
            to: tracker_proto::SyncAccountId::from_bytes(*invitation.recipient.as_bytes()),
            stream: StreamId::from_bytes(invitation.stream),
            alg: KemAlg::new(alg.tag()).ok_or_else(|| invalid("alg"))?,
            device: self.device_id,
            kem_ct: KemCiphertext::try_from(sealed.kem_ct().to_vec())
                .map_err(|_| invalid("kem_ct"))?,
            ciphertext: Ciphertext::try_from(sealed.ciphertext().to_vec())
                .map_err(|_| invalid("ciphertext"))?,
            sig: InvitationSignature::from_bytes(sig),
        };
        Ok(serde_json::to_string(&wire)
            .map_err(|error| SyncError::InvalidResponse(error.to_string()))?)
    }

    /// Posts the persisted sealed invitation, the same bytes every time.
    pub(super) fn post_invitation(
        &self,
        invitation: &OutgoingInvitation,
    ) -> Result<(), SharingError> {
        let json = invitation
            .invitation
            .as_deref()
            .ok_or(tracker_store::Error::InvitationStep)?;
        let sealed: Invitation = from_json(json.as_bytes()).map_err(|error| {
            SyncError::InvalidResponse(format!("a stored invitation is invalid: {error}"))
        })?;
        let path = format!("/v1/accounts/{}/mailbox", sealed.to);
        let held: Invitation =
            self.authorized(|token| self.relay.post(&path, &sealed, Some(token)))?;
        if held != sealed {
            return Err(SyncError::RelayFault(
                "the mailbox answered an invitation with another one".to_owned(),
            )
            .into());
        }
        Ok(())
    }
}

/// The meta of a new local op by `person`, on this store's device and clock.
pub(super) fn op_meta(
    write: &WriteTransaction<'_>,
    person: AccountId,
    now: u64,
) -> Result<OpMeta, SharingError> {
    let (_, device) = write.local_identity()?.ok_or(SyncError::NotEnrolled)?;
    let mut clock = match write.last_hlc()? {
        Some(last) => HlcClock::resume(device, last),
        None => HlcClock::new(device),
    };
    Ok(OpMeta {
        id: OpId::from(uuid::Uuid::now_v7()),
        device,
        actor: ActorId::from_bytes(*person.as_bytes()),
        hlc: clock.tick(now).map_err(SharingError::Op)?,
    })
}
