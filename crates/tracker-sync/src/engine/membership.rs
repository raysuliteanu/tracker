//! The invitee's side of sharing (docs/sync-encryption.md, "Invitation" and
//! "Keyring record types for sharing"; docs/sync-wire-protocol.md, "Mailbox";
//! sharing design §6.2, §6.5 and §6.7): reading the mailbox, accepting and
//! declining invitations, and leaving and rejoining a shared project.
//!
//! Acceptance is resumable. Its type `04` record is persisted as a keyring
//! proposal before it is sent, and any later keyring sync appends it once
//! the record still fits the keyring (`KeyringState::settles_unknown`). An
//! invitation whose record is confirmed is marked accepted and deleted from
//! the mailbox by the next sync or accept call. Only the accept call says
//! the person's name in the project, since a sync does not know the name.

use serde::Deserialize;
use thiserror::Error;
use tracker_core::{AccountId, ProjectId, normalize_display_name, set_member_left};
use tracker_crypto::{
    EpochKeys, InvitationContent, InvitationError, InvitationHeader, KemSeed, KeyEpoch,
    KeyringRecord, MembershipState, ProjectKey, ProjectOpIdKey, SealedInvitation, SecureRandom,
    SharingRecord,
};
use tracker_proto::{
    AccountKey, Invitation, InvitationId, ShareCode, StreamId, SyncAccountId, from_json,
};
use tracker_store::{IncomingInvitation, IncomingState, KeyringEntry};
use zeroize::Zeroizing;

use super::{
    KEYRING_ATTEMPTS, PAGE, PullReport, SyncEngine,
    invite::{SharingReport, op_meta},
    open_keyring_entry,
    roster::{RosterError, RosterFault, RosterTarget},
};
use crate::{SharingError, SyncError, Transport};

/// An invitation in this account's mailbox, by its wire identity. The
/// recipient is always this account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InvitationRef {
    pub sender: tracker_core::SyncAccountId,
    pub stream: [u8; 32],
    pub invite_id: [u8; 32],
}

impl InvitationRef {
    fn of(invitation: &IncomingInvitation) -> Self {
        Self {
            sender: invitation.sender,
            stream: invitation.stream,
            invite_id: invitation.invite_id,
        }
    }
}

/// An invitation this device has seen in the mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedInvitation {
    pub id: InvitationRef,
    /// The sender's full share code, which is always shown: anyone who
    /// knows this account's code can send an invitation under any name.
    pub sender_code: ShareCode,
    pub state: IncomingState,
    /// Unix milliseconds when this device first saw it.
    pub seen_at: u64,
    /// What the invitation says, if this account's encryption key opens it.
    /// Nothing in it is verified until it is accepted, and the sender chose
    /// the names: a front end escapes them.
    pub content: Option<InvitationSummary>,
    /// The sender already owns a project this account has joined, so
    /// accepting needs neither its share code nor an unverified sender.
    pub known_sender: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationSummary {
    pub project: ProjectId,
    pub project_name: String,
    pub owner_name: String,
    /// The number of key epochs it carries.
    pub epochs: u32,
}

/// How the person accepting vouches for the sender (step 2 of the
/// invitee's checks).
#[derive(Debug, Clone, Copy)]
pub enum SenderCheck<'a> {
    /// The sender's share code, as the person was given it. The sender must
    /// be its account.
    ShareCode(&'a ShareCode),
    /// No code: accepted only if the sender already owns a project this
    /// account has joined.
    KnownOwner,
    /// No code: the person explicitly accepts a sender that is not verified.
    Unverified,
}

/// What `accept` did.
#[derive(Debug)]
pub struct Accepted {
    pub project: ProjectId,
    pub owner: tracker_core::SyncAccountId,
    pub owner_code: ShareCode,
    /// From the invitation, chosen by the owner: a front end escapes them.
    pub project_name: String,
    pub owner_name: String,
    /// The owner's project key, once the project's ops are here.
    pub project_key: Option<String>,
    /// Tasks in the project after the first pull.
    pub tasks: usize,
    /// The keyring already held this project's record, as when another
    /// device of the account accepted, or an earlier call was interrupted.
    pub already_joined: bool,
    /// Whether the project now says this person's name. It is not said if
    /// the owner's ops of the project are not on the relay yet; a sync given
    /// the name says it once they are, as accepting again does.
    pub name_said: bool,
    /// The first pull of the project. Its faults leave the project joined.
    pub pull: PullReport,
}

/// What `leave` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Left {
    /// Local changes to the project that stay unsent until a rejoin.
    pub unsent: usize,
}

/// Why an invitation was not accepted. Steps 1 to 6 are the invitee's
/// ordered checks; the first failure is reported, the invitation stays in
/// the mailbox, and nothing is written to the keyring.
#[derive(Debug, Error)]
pub enum AcceptError {
    #[error("no display name is set; set one before accepting")]
    NoDisplayName,
    #[error("the display name is not valid: {0}")]
    InvalidDisplayName(String),
    #[error("no such invitation; sync first")]
    NotFound,
    #[error("that invitation was declined")]
    Declined,
    /// Step 1: the invitation's form or lengths.
    #[error("the invitation is malformed: {0}")]
    Malformed(String),
    /// Step 1: this account holds no encryption key for its `alg`.
    #[error("the invitation uses key algorithm {0}, for which this account has no encryption key")]
    UnsupportedAlgorithm(u8),
    /// Step 1.
    #[error("the invitation is addressed to another account")]
    WrongRecipient,
    /// Step 1.
    #[error("the invitation claims to come from this account")]
    OwnSender,
    /// Step 2: the sender is not the account of the share code given.
    #[error("the invitation comes from {sender}, not from the share code given")]
    SenderMismatch { sender: ShareCode },
    /// Step 2: no share code, no known owner and no explicit acceptance of
    /// an unverified sender.
    #[error(
        "the invitation comes from {sender}, which is not verified: give the sender's share code, or accept an unverified sender explicitly"
    )]
    SenderNotVerified { sender: ShareCode },
    /// Step 3: the relay is at fault with the sender's roster.
    #[error(transparent)]
    Roster(RosterFault),
    /// Step 3: the roster does not list this account, or does not exist.
    #[error("the sender's roster for the project does not list this account")]
    NotOnRoster,
    /// Step 3.
    #[error("the sender's roster lists this account with another account key")]
    RosterAccountKey,
    /// Step 3.
    #[error("the sender's roster lists this account with another person ID")]
    RosterPerson,
    /// Step 4: the sender's device is not certified by the roster's owner.
    #[error("the invitation's signing device is not certified by the project's owner")]
    SenderDeviceNotCertified,
    /// Step 4.
    #[error("the invitation's signature does not verify")]
    BadSignature,
    /// Step 5: decapsulation, opening, or the plaintext's rules, including
    /// epochs from 1 to the roster epoch.
    #[error("the invitation cannot be opened: {0}")]
    Unreadable(InvitationError),
    /// Step 6.
    #[error("the invitation names this account's keyring stream as the project stream")]
    KeyringStream,
    /// Step 6: the store or keyring holds the project ID as this account's
    /// own project.
    #[error(
        "this store already has a project with that ID; the owner can move the tasks to a new project and share that"
    )]
    ProjectHeld,
    /// Step 6: one of this account's own projects uses the stream.
    #[error("this store already has a project on that stream")]
    StreamHeld,
    /// Step 6: the keyring holds another record for the project or stream,
    /// as for a second invitation with other keys. Decline it.
    #[error(
        "this account has joined that project with other keys or on another stream; decline this invitation"
    )]
    AlreadyShared,
    #[error(transparent)]
    Sharing(SharingError),
    #[error(transparent)]
    Sync(#[from] SyncError),
}

impl From<tracker_store::Error> for AcceptError {
    fn from(error: tracker_store::Error) -> Self {
        Self::Sync(SyncError::Store(error))
    }
}

impl From<SharingError> for AcceptError {
    fn from(error: SharingError) -> Self {
        match error {
            SharingError::Sync(error) => Self::Sync(error),
            error => Self::Sharing(error),
        }
    }
}

/// An invitation that passed the six checks.
struct Checked {
    project: [u8; 16],
    stream: [u8; 32],
    /// The type `04` record it yields, encoded.
    record: Zeroizing<Vec<u8>>,
    content: InvitationContent,
    /// The keyring holds this very record already, or, for a project it
    /// holds a `04` for, the same mapping and keys.
    already: bool,
    /// Epochs of the invitation that the keyring lacks for a project it
    /// holds a `04` for: each is appended as type `05`.
    later: Vec<KeyEpoch>,
}

/// A mailbox page whose items are parsed one by one, so that one malformed
/// item is reported and does not hide the others.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayedMailbox {
    invitations: Vec<serde_json::Value>,
    next_after: Option<InvitationId>,
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// The invitations this device has seen, in the order it first saw
    /// them, with what each says where this account's key opens it. Reads
    /// only the store; a sync reads the mailbox.
    pub fn incoming_invitations(&self) -> Result<Vec<ReceivedInvitation>, SharingError> {
        Ok(self
            .store
            .incoming_invitations()?
            .into_iter()
            .map(|stored| {
                let content = self
                    .peek(&stored.invitation)
                    .map(|content| InvitationSummary {
                        project: ProjectId::from_bytes(content.project_id),
                        epochs: content.keys.latest().get(),
                        project_name: content.project_name,
                        owner_name: content.owner_name,
                    });
                ReceivedInvitation {
                    id: InvitationRef::of(&stored),
                    sender_code: ShareCode::from(SyncAccountId::from_bytes(
                        *stored.sender.as_bytes(),
                    )),
                    known_sender: self.owns_joined(stored.sender.as_bytes()),
                    state: stored.state,
                    seen_at: stored.seen_at,
                    content,
                }
            })
            .collect())
    }

    /// Accepts an invitation: the six checks in order, then one type `04`
    /// keyring record with every epoch key, appended with the keyring's
    /// condition. Then it marks the invitation accepted, deletes it from the
    /// mailbox, pulls the project from the owner's stream, says `name` in it
    /// with `member.set`, and pushes. Accepting again, or after another
    /// device of the account did, writes no second record.
    pub fn accept(
        &mut self,
        id: &InvitationRef,
        sender: SenderCheck<'_>,
        name: Option<&str>,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<Accepted, AcceptError> {
        let name = name.ok_or(AcceptError::NoDisplayName)?;
        let name = normalize_display_name(name)
            .map_err(|error| AcceptError::InvalidDisplayName(error.to_string()))?;
        let name = name.as_str();
        let stored = self.stored_invitation(id)?.ok_or(AcceptError::NotFound)?;
        if stored.state == IncomingState::Declined {
            return Err(AcceptError::Declined);
        }
        self.require_sharing()?;
        self.pull_keyring()?;
        let (project, content, already_joined) = if stored.state == IncomingState::Seen {
            let checked = self.check_invitation(&stored, sender)?;
            let already = checked.already || self.append_shared_project(&checked, random)?;
            for epoch in &checked.later {
                let key = checked.content.keys.get(*epoch).ok_or_else(|| {
                    SyncError::Keyring("an invitation's epoch key is missing".to_owned())
                })?;
                self.append_later_key(checked.project, *epoch, key, random)?;
            }
            self.store.set_incoming_invitation_state(
                stored.sender,
                &stored.stream,
                &stored.invite_id,
                IncomingState::Accepted,
            )?;
            (checked.project, checked.content, already)
        } else {
            let content = self.peek(&stored.invitation).ok_or_else(|| {
                SyncError::Keyring("an accepted invitation no longer opens".to_owned())
            })?;
            let project = content.project_id;
            if !self.keyring.joined().any(|(joined, _)| *joined == project) {
                return Err(SyncError::Keyring(
                    "an accepted invitation's project is not in the keyring".to_owned(),
                )
                .into());
            }
            (project, content, true)
        };
        self.replace_shared_projects()?;
        let target = self
            .roster_target(&project)
            .ok_or_else(|| SyncError::Keyring("a joined project has no roster".to_owned()))?;
        match self.sync_roster(&target) {
            Ok(_) => {}
            Err(RosterError::Fault(fault)) => return Err(AcceptError::Roster(fault)),
            Err(RosterError::Sync(error)) => return Err(error.into()),
        }
        self.delete_from_mailbox(&stored.invite_id)?;
        let mut pull = PullReport::default();
        if self.route(&project).is_some() {
            match self.pull_project(project, now, &mut pull, None) {
                Ok(()) => {}
                Err(error) if error.stops_one_stream() => pull.faults.push((target.stream, error)),
                Err(error) => return Err(error.into()),
            }
        }
        let project_id = ProjectId::from_bytes(project);
        let name_said = self
            .store
            .load_summary()?
            .projects
            .contains_key(&project_id)
            && !self.keyring.has_left(&project);
        if name_said {
            self.emit_own_name(project_id, name, now)?;
        }
        self.push(random)?;
        let view = self.store.load_summary()?;
        let project_key = view
            .projects
            .get(&project_id)
            .and_then(|shared| shared.key.clone());
        Ok(Accepted {
            project: project_id,
            owner: stored.sender,
            owner_code: ShareCode::from(SyncAccountId::from_bytes(*stored.sender.as_bytes())),
            project_name: content.project_name,
            owner_name: content.owner_name,
            project_key,
            tasks: view
                .tasks
                .values()
                .filter(|task| task.project == project_id)
                .count(),
            already_joined,
            name_said,
            pull,
        })
    }

    /// Declines an invitation: marks it declined and deletes it from the
    /// mailbox. Nothing else is written; the owner still sees it pending.
    pub fn decline(&mut self, id: &InvitationRef) -> Result<(), SharingError> {
        let stored = self
            .stored_invitation(id)?
            .ok_or(SharingError::InvitationNotFound)?;
        if stored.state == IncomingState::Accepted {
            return Err(SharingError::InvitationAccepted);
        }
        self.require_sharing()?;
        if stored.state == IncomingState::Seen {
            self.store.set_incoming_invitation_state(
                stored.sender,
                &stored.stream,
                &stored.invite_id,
                IncomingState::Declined,
            )?;
        }
        self.delete_from_mailbox(&stored.invite_id)?;
        Ok(())
    }

    /// Leaves a project shared with this account. While it still syncs, the
    /// device says so with a `member.set` that sets the left flag and pushes
    /// it; then it appends type `06` "left" with the keyring's condition,
    /// and every device of the account stops pulling and pushing the
    /// project. Its tasks stay in the store and its keys in the keyring;
    /// local changes to it wait in the outbox until a rejoin. Nothing is
    /// revoked, and the account stays on the roster (sharing design §6.2,
    /// §6.7). Leaving a project already left changes nothing.
    pub fn leave(
        &mut self,
        project: ProjectId,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<Left, SharingError> {
        let raw = *project.as_bytes();
        self.require_sharing()?;
        self.pull_keyring()?;
        self.require_joined(&raw)?;
        if !self.keyring.has_left(&raw) {
            self.emit_left(project, true, now)?;
            self.push(random)?;
            self.append_membership(raw, MembershipState::Left, random)?;
        }
        self.replace_shared_projects()?;
        let unsent = self
            .store
            .outbox()?
            .iter()
            .filter(|entry| entry.op.project == project)
            .count();
        Ok(Left { unsent })
    }

    /// Rejoins a project this account left: appends type `06` "rejoined"
    /// with the keyring's condition, pulls the project from where it
    /// stopped, clears the left flag with a `member.set`, and pushes. No
    /// new invitation is needed. Rejoining a joined project changes nothing.
    pub fn rejoin(
        &mut self,
        project: ProjectId,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<PullReport, SharingError> {
        let raw = *project.as_bytes();
        self.require_sharing()?;
        self.pull_keyring()?;
        self.require_joined(&raw)?;
        let mut pull = PullReport::default();
        if !self.keyring.has_left(&raw) {
            return Ok(pull);
        }
        self.append_membership(raw, MembershipState::Rejoined, random)?;
        self.replace_shared_projects()?;
        match self.pull_project(raw, now, &mut pull, None) {
            Ok(()) => {}
            Err(error) if error.stops_one_stream() => {
                let stream = self.route(&raw).map(|route| route.stream);
                pull.faults
                    .push((stream.unwrap_or(StreamId::from_bytes([0; 32])), error));
            }
            Err(error) => return Err(error.into()),
        }
        self.emit_left(project, false, now)?;
        self.push(random)?;
        Ok(pull)
    }

    /// Reads the whole mailbox, records each invitation not seen before, and
    /// tidies what an interrupted accept or decline left: an invitation that
    /// is marked or whose type `04` record is confirmed is deleted from the
    /// mailbox, and one no longer in it, unanswered, is forgotten. A
    /// malformed item is reported and skipped. Nothing is accepted here.
    pub(super) fn sync_mailbox(
        &mut self,
        report: &mut SharingReport,
        now: u64,
    ) -> Result<(), SyncError> {
        let mut held: Vec<(Invitation, String)> = Vec::new();
        let mut after: Option<InvitationId> = None;
        loop {
            let path = match after {
                Some(after) => format!("/v1/mailbox?after={after}&limit={PAGE}"),
                None => format!("/v1/mailbox?limit={PAGE}"),
            };
            let page: RelayedMailbox =
                match self.authorized(|token| self.relay.get(&path, Some(token))) {
                    Ok(page) => page,
                    Err(SyncError::InvalidResponse(reason)) => {
                        report.malformed_invitations.push(reason);
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                };
            for item in page.invitations {
                let json = item.to_string();
                match from_json::<Invitation>(json.as_bytes()) {
                    Ok(invitation) => held.push((invitation, json)),
                    Err(error) => report.malformed_invitations.push(error.to_string()),
                }
            }
            match page.next_after {
                Some(next) if after != Some(next) => after = Some(next),
                _ => break,
            }
        }
        let stored = self.store.incoming_invitations()?;
        for (invitation, json) in &held {
            let id = InvitationRef {
                sender: tracker_core::SyncAccountId::from_bytes(*invitation.from.as_bytes()),
                stream: *invitation.stream.as_bytes(),
                invite_id: *invitation.id.as_bytes(),
            };
            if stored.iter().any(|known| InvitationRef::of(known) == id) {
                continue;
            }
            self.store.record_incoming_invitation(&IncomingInvitation {
                sender: id.sender,
                stream: id.stream,
                invite_id: id.invite_id,
                invitation: json.clone(),
                state: IncomingState::Seen,
                seen_at: now,
            })?;
            report.new_invitations.push(id);
        }
        for known in self.store.incoming_invitations()? {
            let id = InvitationRef::of(&known);
            let in_mailbox = held.iter().any(|(invitation, _)| {
                invitation.from.as_bytes() == id.sender.as_bytes()
                    && *invitation.stream.as_bytes() == id.stream
                    && *invitation.id.as_bytes() == id.invite_id
            });
            match known.state {
                IncomingState::Seen if !in_mailbox => {
                    // Replaced by a newer one, or answered on another device.
                    self.store.forget_incoming_invitation(
                        known.sender,
                        &known.stream,
                        &known.invite_id,
                    )?;
                }
                IncomingState::Seen if self.joined_by(&known) => {
                    self.store.set_incoming_invitation_state(
                        known.sender,
                        &known.stream,
                        &known.invite_id,
                        IncomingState::Accepted,
                    )?;
                    self.delete_from_mailbox(&known.invite_id)?;
                    report.acceptances_finished += 1;
                }
                IncomingState::Accepted | IncomingState::Declined if in_mailbox => {
                    self.delete_from_mailbox(&known.invite_id)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Says `name`, the configured display name, with `member.set` in the
    /// shared projects that do not say this person's name yet (see
    /// `names_unsaid`). Returns the projects it said it in; push sends them.
    pub fn say_names_unsaid(&mut self, name: &str, now: u64) -> Result<Vec<ProjectId>, SyncError> {
        let mut said = Vec::new();
        for project in self.names_unsaid()? {
            match self.emit_own_name(project, name, now) {
                Ok(()) => said.push(project),
                Err(SharingError::Sync(error)) => return Err(error),
                // An invalid name stays unsaid, and the warning says so.
                Err(_) => {}
            }
        }
        Ok(said)
    }

    /// Shared projects, not left, whose ops are here but that do not say
    /// this person's name yet, as after an acceptance interrupted before it.
    pub(crate) fn names_unsaid(&self) -> Result<Vec<ProjectId>, SyncError> {
        let Some((person, _)) = self.keyring.identity() else {
            return Ok(Vec::new());
        };
        let person = AccountId::from_bytes(person);
        let view = self.store.load_summary()?;
        Ok(self
            .keyring
            .joined()
            .map(|(project, _)| ProjectId::from_bytes(*project))
            .filter(|project| {
                !self.keyring.has_left(project.as_bytes())
                    && view.projects.contains_key(project)
                    && view
                        .people
                        .get(&(*project, person))
                        .is_none_or(|said| said.accepted.is_none())
            })
            .collect())
    }

    fn stored_invitation(
        &self,
        id: &InvitationRef,
    ) -> Result<Option<IncomingInvitation>, SyncError> {
        Ok(self
            .store
            .incoming_invitations()?
            .into_iter()
            .find(|stored| InvitationRef::of(stored) == *id))
    }

    fn delete_from_mailbox(&self, invite_id: &[u8; 32]) -> Result<(), SyncError> {
        let path = format!("/v1/mailbox/{}", InvitationId::from_bytes(*invite_id));
        let _: serde_json::Value =
            self.authorized(|token| self.relay.delete(&path, Some(token)))?;
        Ok(())
    }

    /// Whether a type `04` record names this owner.
    fn owns_joined(&self, owner: &[u8; 32]) -> bool {
        self.keyring
            .joined()
            .any(|(_, joined)| joined.owner == *owner)
    }

    /// Opens a stored invitation with this account's key, without the
    /// checks, to show it or to compare it with the keyring.
    fn peek(&self, json: &str) -> Option<InvitationContent> {
        let invitation: Invitation = from_json(json.as_bytes()).ok()?;
        let sealed = sealed(&invitation).ok()?;
        let seed = self.keyring.encryption_seed(sealed.alg())?;
        sealed.open_unchecked_epochs(seed).ok()
    }

    /// Whether the keyring already holds the very type `04` record that a
    /// stored invitation yields, so that it was accepted.
    fn joined_by(&self, stored: &IncomingInvitation) -> bool {
        let Some(content) = self.peek(&stored.invitation) else {
            return false;
        };
        let Some((_, joined)) = self
            .keyring
            .joined()
            .find(|(project, _)| **project == content.project_id)
        else {
            return false;
        };
        let record = shared_project_record(
            &content,
            stored.stream,
            *stored.sender.as_bytes(),
            joined.owner_key,
        );
        self.keyring.joined_record(&content.project_id) == Some(record.as_slice())
    }

    /// The invitee's checks, in the specification's order, stopping at the
    /// first failure. Nothing is written to the keyring.
    fn check_invitation(
        &mut self,
        stored: &IncomingInvitation,
        sender_check: SenderCheck<'_>,
    ) -> Result<Checked, AcceptError> {
        // 1. Lengths, an `alg` this account has a seed for, the recipient.
        let invitation: Invitation = from_json(stored.invitation.as_bytes())
            .map_err(|error| AcceptError::Malformed(error.to_string()))?;
        invitation
            .header()
            .map_err(|error| AcceptError::Malformed(error.to_string()))?;
        let sealed = sealed(&invitation).map_err(|error| match error {
            InvitationError::UnknownAlgorithm(alg) => AcceptError::UnsupportedAlgorithm(alg),
            other => AcceptError::Malformed(other.to_string()),
        })?;
        let seed = self
            .keyring
            .encryption_seed(sealed.alg())
            .map(|seed| KemSeed::from_bytes(seed.alg(), seed.expose()))
            .ok_or(AcceptError::UnsupportedAlgorithm(invitation.alg.get()))?
            .map_err(|_| SyncError::Keyring("an encryption seed is invalid".to_owned()))?;
        if invitation.to != self.account_id {
            return Err(AcceptError::WrongRecipient);
        }
        let sender = invitation.from;
        if sender == self.account_id {
            return Err(AcceptError::OwnSender);
        }
        // 2. The sender's share code, a known owner, or an explicit choice.
        let sender_code = ShareCode::from(sender);
        match sender_check {
            SenderCheck::ShareCode(code) if code.account() != sender => {
                return Err(AcceptError::SenderMismatch {
                    sender: sender_code,
                });
            }
            SenderCheck::KnownOwner if !self.owns_joined(sender.as_bytes()) => {
                return Err(AcceptError::SenderNotVerified {
                    sender: sender_code,
                });
            }
            _ => {}
        }
        // 3. The roster verifies and lists this account as itself.
        let target = RosterTarget::invitation(sender, invitation.stream);
        let chain = match self.pull_roster(&target, None, false) {
            Ok(chain) => chain,
            Err(RosterError::Fault(fault)) => return Err(AcceptError::Roster(fault)),
            Err(RosterError::Sync(error)) => return Err(error.into()),
        };
        let (person, _) = self.keyring.identity().ok_or(SharingError::NoIdentity)?;
        let listed = chain
            .account(&self.account_id)
            .ok_or(AcceptError::NotOnRoster)?;
        if *listed.account_key.as_bytes() != self.enrollment.account_key {
            return Err(AcceptError::RosterAccountKey);
        }
        if *listed.person_id.as_bytes() != person {
            return Err(AcceptError::RosterPerson);
        }
        // 4. The sender's device is the owner's, and it signed this.
        let owner_key = owner_key(&chain).ok_or(AcceptError::NotOnRoster)?;
        let device_key = match self.roster_device_key(sender, &owner_key, invitation.device) {
            Ok(Some(key)) => key,
            Ok(None) | Err(SyncError::RelayFault(_)) => {
                return Err(AcceptError::SenderDeviceNotCertified);
            }
            Err(error) => return Err(error.into()),
        };
        sealed
            .verify_signature(device_key.as_bytes(), invitation.sig.as_bytes())
            .map_err(|_| AcceptError::BadSignature)?;
        // 5. It opens, with epochs 1 to some epoch not above the roster
        // epoch; the later ones arrive as key updates.
        let content = sealed
            .open_unchecked_epochs(&seed)
            .map_err(AcceptError::Unreadable)?;
        if content.keys.latest().get() > chain.epoch() {
            return Err(AcceptError::Unreadable(InvitationError::RosterEpoch));
        }
        // 6. Neither the project nor the stream is held otherwise.
        let stream = *invitation.stream.as_bytes();
        if stream == *self.keyring_stream.as_bytes() {
            return Err(AcceptError::KeyringStream);
        }
        let record =
            shared_project_record(&content, stream, *sender.as_bytes(), *owner_key.as_bytes());
        let (already, later) = match self.later_keys(&content, stream, sender, &owner_key) {
            Some(later) => (true, later),
            None => (
                self.shared_project_state(content.project_id, stream, &record)?,
                Vec::new(),
            ),
        };
        Ok(Checked {
            project: content.project_id,
            stream,
            record,
            content,
            already,
            later,
        })
    }

    /// For a project whose type `04` record the keyring holds, as for a
    /// member removed and invited again: the epochs of the invitation that
    /// the keyring lacks, if the invitation's mapping and the keys of every
    /// epoch both hold are identical to the keyring's. `None` otherwise,
    /// and then step 6 decides.
    fn later_keys(
        &self,
        content: &InvitationContent,
        stream: [u8; 32],
        sender: SyncAccountId,
        owner_key: &AccountKey,
    ) -> Option<Vec<KeyEpoch>> {
        let project = content.project_id;
        let (_, joined) = self
            .keyring
            .joined()
            .find(|(joined, _)| **joined == project)?;
        let same_mapping = joined.stream == stream
            && joined.owner == *sender.as_bytes()
            && joined.owner_key == *owner_key.as_bytes()
            && self
                .keyring
                .joined_op_id_key(&project)
                .is_some_and(|key| key.expose() == content.op_id_key.expose());
        let mut later = Vec::new();
        for (epoch, key) in content.keys.iter() {
            match self.keyring.key(&project, epoch) {
                Some(held) if held.expose() == key.expose() => {}
                Some(_) => return None,
                None => later.push(epoch),
            }
        }
        same_mapping.then_some(later)
    }

    /// Step 6 against the verified keyring as it is now, and the store:
    /// `true` if the keyring holds this very record.
    fn shared_project_state(
        &self,
        project: [u8; 16],
        stream: [u8; 32],
        record: &[u8],
    ) -> Result<bool, AcceptError> {
        if let Some(known) = self.keyring.joined_record(&project) {
            return if known == record {
                Ok(true)
            } else {
                Err(AcceptError::AlreadyShared)
            };
        }
        if self
            .keyring
            .joined()
            .any(|(_, joined)| joined.stream == stream)
        {
            return Err(AcceptError::AlreadyShared);
        }
        if self.keyring.latest(&project).is_some()
            || self
                .store
                .load_summary()?
                .projects
                .contains_key(&ProjectId::from_bytes(project))
        {
            return Err(AcceptError::ProjectHeld);
        }
        let own_stream = self.keyring.projects().any(|own| {
            self.keyring
                .latest(own)
                .is_some_and(|(mapped, _, _)| mapped == stream)
        });
        if own_stream || self.store.stream_cursor(&stream)?.is_some() {
            return Err(AcceptError::StreamHeld);
        }
        Ok(false)
    }

    /// Appends the checked record with the keyring's condition. Step 6 is
    /// evaluated again at each head, so after a lost race the same record
    /// from another device ends it, and any other record refuses it, with
    /// the proposal dropped. Returns whether another device wrote it.
    fn append_shared_project(
        &mut self,
        checked: &Checked,
        random: &mut impl SecureRandom,
    ) -> Result<bool, AcceptError> {
        let record = SharingRecord::decode(checked.record[0], &checked.record[1..])
            .ok()
            .flatten()
            .ok_or_else(|| SyncError::Keyring("a shared project record is invalid".to_owned()))?;
        let mut proposed = None;
        for _ in 0..KEYRING_ATTEMPTS {
            self.drop_settled_proposals()?;
            match self.shared_project_state(checked.project, checked.stream, &checked.record) {
                Ok(true) => {
                    let ours = match proposed {
                        Some(record_id) => self
                            .store
                            .keyring_entries()?
                            .iter()
                            .any(|entry| entry.record_id == record_id && entry.seq.is_some()),
                        None => false,
                    };
                    return Ok(!ours);
                }
                Ok(false) => {}
                Err(error) => {
                    self.drop_proposal(&checked.record)?;
                    return Err(error);
                }
            }
            self.propose_sharing_record(&record, random)?;
            proposed = self.proposal_of(&checked.record)?;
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

    /// The ID of the waiting proposal of `record`, if there is one.
    fn proposal_of(&self, record: &[u8]) -> Result<Option<[u8; 32]>, SyncError> {
        for entry in self.store.keyring_entries()? {
            if entry.seq.is_none()
                && let KeyringRecord::Unknown { record_type, body } =
                    open_keyring_entry(&self.secrets, self.account_id, &entry)?
                && record.first() == Some(&record_type)
                && record[1..] == body[..]
            {
                return Ok(Some(entry.record_id));
            }
        }
        Ok(None)
    }

    /// Drops a waiting proposal of `record`, so that no later sync appends a
    /// record that was refused.
    fn drop_proposal(&mut self, record: &[u8]) -> Result<(), SyncError> {
        while let Some(record_id) = self.proposal_of(record)? {
            self.store.drop_keyring_proposal(&record_id)?;
        }
        Ok(())
    }

    /// Fails unless the project is shared with this account by its owner.
    fn require_joined(&self, project: &[u8; 16]) -> Result<(), SharingError> {
        if self.keyring.joined().any(|(joined, _)| joined == project) {
            Ok(())
        } else if self.keyring.latest(project).is_some() {
            Err(SharingError::OwnProject)
        } else {
            Err(SharingError::ProjectNotFound)
        }
    }

    /// Appends type `06` with the keyring's condition until the confirmed
    /// keyring says `state`; the latest record decides.
    fn append_membership(
        &mut self,
        project: [u8; 16],
        state: MembershipState,
        random: &mut impl SecureRandom,
    ) -> Result<(), SyncError> {
        let left = state == MembershipState::Left;
        for _ in 0..KEYRING_ATTEMPTS {
            self.drop_settled_proposals()?;
            if self.keyring.has_left(&project) == left {
                return Ok(());
            }
            self.propose_sharing_record(
                &SharingRecord::Membership {
                    project_id: project,
                    state,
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
        if self.keyring.has_left(&project) == left {
            Ok(())
        } else {
            Err(SyncError::Busy)
        }
    }

    /// Emits this person's `member.set` with the left flag, unless the
    /// project already says it, or its ops are not here.
    fn emit_left(&mut self, project: ProjectId, left: bool, now: u64) -> Result<(), SharingError> {
        let (person, _) = self.keyring.identity().ok_or(SharingError::NoIdentity)?;
        let person = AccountId::from_bytes(person);
        let mut write = self.store.begin_write()?;
        if !write.view().projects.contains_key(&project) {
            return Ok(());
        }
        let current = write
            .view()
            .people
            .get(&(project, person))
            .is_some_and(|said| said.left);
        if current == left {
            return Ok(());
        }
        let meta = op_meta(&write, person, now)?;
        let op = set_member_left(write.view(), project, left, meta).map_err(SharingError::Op)?;
        write.append(&op, now)?;
        write.commit()?;
        Ok(())
    }
}

/// The checked form of a wire invitation: lengths and `alg`.
fn sealed(invitation: &Invitation) -> Result<SealedInvitation, InvitationError> {
    SealedInvitation::new(
        InvitationHeader {
            sender_account: *invitation.from.as_bytes(),
            recipient_account: *invitation.to.as_bytes(),
            project_stream: *invitation.stream.as_bytes(),
            invite_id: *invitation.id.as_bytes(),
            alg: invitation.alg.get(),
            device: *invitation.device.as_bytes(),
        },
        invitation.kem_ct.as_bytes().to_vec(),
        invitation.ciphertext.as_bytes().to_vec(),
    )
}

/// The owner's account key: that of roster entry 1.
fn owner_key(chain: &tracker_proto::RosterChain) -> Option<AccountKey> {
    chain
        .accounts()
        .iter()
        .find(|listed| listed.index.get() == 1)
        .map(|listed| listed.account_key)
}

/// The type `04` record that an opened invitation yields, encoded.
fn shared_project_record(
    content: &InvitationContent,
    stream: [u8; 32],
    owner: [u8; 32],
    owner_key: [u8; 32],
) -> Zeroizing<Vec<u8>> {
    let keys = content
        .keys
        .iter()
        .map(|(_, key)| ProjectKey::from_bytes(*key.expose()))
        .collect();
    let Some(keys) = EpochKeys::new(keys) else {
        return Zeroizing::new(Vec::new());
    };
    SharingRecord::SharedProject {
        project_id: content.project_id,
        project_stream: stream,
        owner_account: owner,
        owner_account_key: owner_key,
        op_id_key: ProjectOpIdKey::from_bytes(*content.op_id_key.expose()),
        keys,
    }
    .encode()
}
