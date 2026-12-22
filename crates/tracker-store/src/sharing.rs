//! What a device keeps for sharing (sharing design §6, encryption
//! specification "Sharing"): verified rosters, the shared projects that the
//! keyring maps, kept envelopes, the signer of each op, other accounts' key
//! bundles and devices, invitations, and local project aliases.
//!
//! Secrets stay in the keyring and the secret store: no content key, op-ID key
//! or encryption seed is stored here. Frames that `tracker-proto` defines,
//! such as a roster entry or an invitation, are kept as the caller's JSON,
//! byte for byte, since repair sends them again unchanged. The caller verifies
//! them; the store checks only what its tables can.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};
use tracker_core::{AccountId, DeviceId, OpId, ProjectId, SyncAccountId};
use uuid::Uuid;

use crate::{Error, PulledRecord, Store, sync::fixed};

/// The account and device whose signature an op's envelope carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signer {
    pub account: SyncAccountId,
    pub device: DeviceId,
}

/// Who uploaded an op, for the activity log: "Dana, uploaded by Ray".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uploader {
    pub signer: Signer,
    /// The signer account's person on the roster of the op's project, if the
    /// project is shared and the roster lists the account.
    pub person: Option<AccountId>,
    /// Whether that person is not the op's actor, so the log names both.
    pub other_than_actor: bool,
}

/// A record of a roster entry, as the caller decoded and verified it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterRecord {
    /// Type `01`, at index 1 only.
    Owner {
        account_key: [u8; 32],
        person: AccountId,
        epoch: u32,
    },
    /// Type `02`: a member from `epoch` on.
    Add {
        account: SyncAccountId,
        account_key: [u8; 32],
        person: AccountId,
        epoch: u32,
    },
}

impl RosterRecord {
    const fn epoch(&self) -> u32 {
        match self {
            Self::Owner { epoch, .. } | Self::Add { epoch, .. } => *epoch,
        }
    }
}

/// A verified roster entry: its index, its record, and the entry as received
/// (the `RosterEntry` JSON, with its signature).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterEntryRecord {
    pub index: u64,
    pub record: RosterRecord,
    pub entry: String,
}

/// An account on a verified roster, and the first key epoch it may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RosterMember {
    pub account: SyncAccountId,
    pub account_key: [u8; 32],
    pub person: AccountId,
    /// 1 for the owner.
    pub from_epoch: u32,
    pub index: u64,
}

/// How this account holds a shared project, from its keyring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedRole {
    /// Type `07`: this account owns it.
    Own,
    /// Type `04`, with the latest type `06` state.
    Joined { left: bool },
}

/// The local image of a keyring record that makes a project shared. The
/// keyring is the authority; `replace_shared_projects` rewrites this from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedProject {
    pub project: ProjectId,
    pub stream: [u8; 32],
    pub owner: SyncAccountId,
    pub owner_key: [u8; 32],
    pub role: SharedRole,
}

/// A person on the verified roster of a shared project, own or joined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedPerson {
    pub project: ProjectId,
    pub account: SyncAccountId,
    pub person: AccountId,
    pub is_owner: bool,
}

/// A key bundle that the caller verified. `keys` maps each `alg` to its
/// public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBundleRecord {
    pub account: SyncAccountId,
    pub account_key: [u8; 32],
    pub person: AccountId,
    pub keys: BTreeMap<u8, Vec<u8>>,
}

/// Another account's device, whose certificate the caller verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceRecord {
    pub account: SyncAccountId,
    pub device: DeviceId,
    pub device_key: [u8; 32],
    pub certificate: [u8; 64],
}

/// How far an owner's device has got with an invitation. Each step is
/// recorded before the next is sent, so the next sync can finish it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum InvitationStep {
    Intended,
    EntryAppended,
    InviteEmitted,
    Sealed,
    Posted,
}

impl InvitationStep {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Intended => "intended",
            Self::EntryAppended => "entry_appended",
            Self::InviteEmitted => "invite_emitted",
            Self::Sealed => "sealed",
            Self::Posted => "posted",
        }
    }

    fn parse(text: &str) -> Result<Self, Error> {
        match text {
            "intended" => Ok(Self::Intended),
            "entry_appended" => Ok(Self::EntryAppended),
            "invite_emitted" => Ok(Self::InviteEmitted),
            "sealed" => Ok(Self::Sealed),
            "posted" => Ok(Self::Posted),
            _ => Err(Error::InvalidViewValue("invitation step")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingInvitation {
    pub invite_id: [u8; 32],
    pub project: ProjectId,
    pub owner: SyncAccountId,
    pub stream: [u8; 32],
    pub recipient: SyncAccountId,
    pub person: AccountId,
    pub step: InvitationStep,
    /// The `member.invite` op; none when the person was already on the roster.
    pub invite_op: Option<OpId>,
    /// The sealed `Invitation` JSON, from the `Sealed` step on.
    pub invitation: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncomingState {
    Seen,
    Accepted,
    Declined,
}

impl IncomingState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Seen => "seen",
            Self::Accepted => "accepted",
            Self::Declined => "declined",
        }
    }

    fn parse(text: &str) -> Result<Self, Error> {
        match text {
            "seen" => Ok(Self::Seen),
            "accepted" => Ok(Self::Accepted),
            "declined" => Ok(Self::Declined),
            _ => Err(Error::InvalidViewValue("incoming invitation state")),
        }
    }
}

/// An invitation from this account's mailbox, still sealed. The wire
/// identity is `(sender, recipient, stream, invite_id)`; the recipient is
/// always this account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingInvitation {
    pub sender: SyncAccountId,
    pub stream: [u8; 32],
    pub invite_id: [u8; 32],
    /// The `Invitation` JSON as the mailbox returned it.
    pub invitation: String,
    pub state: IncomingState,
    /// Unix milliseconds when this device first saw it; the listing order.
    pub seen_at: u64,
}

impl Store {
    /// Appends verified roster entries and their members, in one transaction.
    /// Each entry must have the next index. An entry already stored is
    /// skipped if identical and refused if not. A pending proposal at or
    /// below the new head is dropped: it was confirmed or lost the race.
    pub fn commit_roster_entries(
        &self,
        owner: SyncAccountId,
        stream: &[u8; 32],
        entries: &[RosterEntryRecord],
    ) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        let mut head = roster_head_from(&transaction, owner, stream)?;
        for entry in entries {
            if entry.index <= head {
                let stored = roster_entries_from(&transaction, owner, stream, Some(entry.index))?;
                if stored.first() != Some(entry) {
                    return Err(Error::RosterConflict(entry.index));
                }
                continue;
            }
            if entry.index != head + 1 {
                return Err(Error::RosterGap {
                    expected: head + 1,
                    found: entry.index,
                });
            }
            let index = crate::log::to_i64(entry.index, "roster index")?;
            transaction.execute(
                "INSERT INTO sync_roster_entries (owner, stream, idx, epoch, entry)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    owner.as_bytes(),
                    stream,
                    index,
                    entry.record.epoch(),
                    entry.entry
                ],
            )?;
            let (account, account_key, person, from_epoch) = match entry.record {
                RosterRecord::Owner {
                    account_key,
                    person,
                    ..
                } => (owner, account_key, person, 1),
                RosterRecord::Add {
                    account,
                    account_key,
                    person,
                    epoch,
                } => (account, account_key, person, epoch),
            };
            transaction.execute(
                "INSERT INTO sync_roster_members
                    (owner, stream, account, account_key, person, from_epoch, idx)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    owner.as_bytes(),
                    stream,
                    account.as_bytes(),
                    account_key,
                    person.to_string(),
                    from_epoch,
                    index,
                ],
            )?;
            head = entry.index;
        }
        transaction.execute(
            "DELETE FROM sync_roster_proposals WHERE owner = ?1 AND stream = ?2 AND idx <= ?3",
            params![
                owner.as_bytes(),
                stream,
                crate::log::to_i64(head, "roster index")?
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// The verified entries in index order.
    pub fn roster_entries(
        &self,
        owner: SyncAccountId,
        stream: &[u8; 32],
    ) -> Result<Vec<RosterEntryRecord>, Error> {
        roster_entries_from(self.connection(), owner, stream, None)
    }

    /// The index of the last verified entry; 0 if none.
    pub fn roster_head(&self, owner: SyncAccountId, stream: &[u8; 32]) -> Result<u64, Error> {
        roster_head_from(self.connection(), owner, stream)
    }

    /// The highest epoch in any verified entry, if there is one.
    pub fn roster_epoch(
        &self,
        owner: SyncAccountId,
        stream: &[u8; 32],
    ) -> Result<Option<u32>, Error> {
        Ok(self.connection().query_row(
            "SELECT MAX(epoch) FROM sync_roster_entries WHERE owner = ?1 AND stream = ?2",
            params![owner.as_bytes(), stream],
            |row| row.get(0),
        )?)
    }

    /// The accounts on the verified roster, the owner first.
    pub fn roster_members(
        &self,
        owner: SyncAccountId,
        stream: &[u8; 32],
    ) -> Result<Vec<RosterMember>, Error> {
        let mut statement = self.connection().prepare(
            "SELECT account, account_key, person, from_epoch, idx FROM sync_roster_members
             WHERE owner = ?1 AND stream = ?2 ORDER BY idx",
        )?;
        let rows = statement.query_map(params![owner.as_bytes(), stream], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, u32>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })?;
        rows.map(|row| {
            let (account, account_key, person, from_epoch, index) = row?;
            Ok(RosterMember {
                account: SyncAccountId::from_bytes(fixed(account)?),
                account_key: fixed(account_key)?,
                person: AccountId::from(Uuid::parse_str(&person)?),
                from_epoch,
                index: to_u64(index, "roster index")?,
            })
        })
        .collect()
    }

    /// Saves the entry this device is about to append, before it is sent, so
    /// a retry sends the same bytes. One per roster.
    pub fn propose_roster_entry(
        &self,
        owner: SyncAccountId,
        stream: &[u8; 32],
        index: u64,
        entry: &str,
    ) -> Result<(), Error> {
        self.connection().execute(
            "INSERT INTO sync_roster_proposals (owner, stream, idx, entry) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (owner, stream) DO UPDATE SET idx = excluded.idx, entry = excluded.entry",
            params![
                owner.as_bytes(),
                stream,
                crate::log::to_i64(index, "roster index")?,
                entry
            ],
        )?;
        Ok(())
    }

    /// The pending proposal's index and entry. It is not a verified entry.
    pub fn roster_proposal(
        &self,
        owner: SyncAccountId,
        stream: &[u8; 32],
    ) -> Result<Option<(u64, String)>, Error> {
        self.connection()
            .query_row(
                "SELECT idx, entry FROM sync_roster_proposals WHERE owner = ?1 AND stream = ?2",
                params![owner.as_bytes(), stream],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?
            .map(|(index, entry)| Ok((to_u64(index, "roster index")?, entry)))
            .transpose()
    }

    /// Rewrites the shared-project image from the verified keyring, in one
    /// transaction.
    pub fn replace_shared_projects(&self, projects: &[SharedProject]) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        transaction.execute("DELETE FROM sync_shared_projects", [])?;
        let mut statement = transaction.prepare(
            "INSERT INTO sync_shared_projects (project, stream, owner, owner_key, role, has_left)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for shared in projects {
            let (role, left) = match shared.role {
                SharedRole::Own => ("own", false),
                SharedRole::Joined { left } => ("joined", left),
            };
            statement.execute(params![
                shared.project.to_string(),
                shared.stream,
                shared.owner.as_bytes(),
                shared.owner_key,
                role,
                left,
            ])?;
        }
        drop(statement);
        transaction.commit()?;
        Ok(())
    }

    pub fn shared_projects(&self) -> Result<Vec<SharedProject>, Error> {
        shared_projects_from(self.connection())
    }

    /// The people on the verified rosters of the shared projects, by project,
    /// the owner first. Reads only what this device stored.
    pub fn shared_people(&self) -> Result<Vec<SharedPerson>, Error> {
        shared_people_from(self.connection())
    }

    /// The envelope kept for an op of a shared project.
    pub fn kept_envelope(&self, op: OpId) -> Result<Option<String>, Error> {
        Ok(self
            .connection()
            .query_row(
                "SELECT envelope FROM sync_kept_envelopes WHERE op_id = ?1",
                [op.to_string()],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Every envelope kept for a stream, by op ID, as repair sends them.
    pub fn kept_envelopes(&self, stream: &[u8; 32]) -> Result<Vec<(OpId, String)>, Error> {
        let mut statement = self.connection().prepare(
            "SELECT op_id, envelope FROM sync_kept_envelopes WHERE stream = ?1 ORDER BY op_id",
        )?;
        let rows = statement.query_map([stream], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (op, envelope) = row?;
            Ok((OpId::from(Uuid::parse_str(&op)?), envelope))
        })
        .collect()
    }

    /// Who signed an op's envelope. `None` for an op that no sync stored a
    /// signer for, such as every op from before sharing.
    pub fn op_signer(&self, op: OpId) -> Result<Option<Signer>, Error> {
        self.connection()
            .query_row(
                "SELECT account, device FROM sync_signers WHERE op_id = ?1",
                [op.to_string()],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?
            .map(|(account, device)| {
                Ok(Signer {
                    account: SyncAccountId::from_bytes(fixed(account)?),
                    device: DeviceId::from_bytes(fixed(device)?),
                })
            })
            .transpose()
    }

    /// Who uploaded an op: its signer, the signer's person on the roster of
    /// the op's shared project, and whether that person is not the actor.
    /// `None` for an op with no stored signer.
    pub fn op_uploader(&self, op: OpId) -> Result<Option<Uploader>, Error> {
        let Some(signer) = self.op_signer(op)? else {
            return Ok(None);
        };
        let row: Option<(String, Option<String>)> = self
            .connection()
            .query_row(
                "SELECT ops.actor, members.person
                 FROM ops
                 LEFT JOIN sync_shared_projects shared ON shared.project = ops.project
                 LEFT JOIN sync_roster_members members
                   ON members.owner = shared.owner AND members.stream = shared.stream
                  AND members.account = ?2
                 WHERE ops.id = ?1",
                params![op.to_string(), signer.account.as_bytes()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (actor, person) = match row {
            Some((actor, person)) => (
                Some(Uuid::parse_str(&actor)?),
                person
                    .map(|person| Uuid::parse_str(&person).map(AccountId::from))
                    .transpose()?,
            ),
            None => (None, None),
        };
        Ok(Some(Uploader {
            signer,
            person,
            other_than_actor: match (person, actor) {
                (Some(person), Some(actor)) => person.into_uuid() != actor,
                _ => false,
            },
        }))
    }

    /// Stores a verified key bundle. A bundle only grows: one that does not
    /// extend the stored bundle is refused, which the caller reports as a
    /// relay fault.
    pub fn store_key_bundle(&self, bundle: &KeyBundleRecord) -> Result<(), Error> {
        if !(1..=8).contains(&bundle.keys.len()) {
            return Err(Error::InvalidViewValue("key bundle key count"));
        }
        let transaction = self.connection().unchecked_transaction()?;
        if let Some(stored) = key_bundle_from(&transaction, bundle.account)? {
            let extends = stored.account_key == bundle.account_key
                && stored.person == bundle.person
                && stored
                    .keys
                    .iter()
                    .all(|(alg, key)| bundle.keys.get(alg) == Some(key));
            if !extends {
                return Err(Error::KeyBundleNotExtended);
            }
        } else {
            transaction.execute(
                "INSERT INTO sync_key_bundles (account, account_key, person) VALUES (?1, ?2, ?3)",
                params![
                    bundle.account.as_bytes(),
                    bundle.account_key,
                    bundle.person.to_string()
                ],
            )?;
        }
        for (alg, key) in &bundle.keys {
            transaction.execute(
                "INSERT INTO sync_key_bundle_keys (account, alg, kem_public) VALUES (?1, ?2, ?3)
                 ON CONFLICT (account, alg) DO NOTHING",
                params![bundle.account.as_bytes(), alg, key],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn key_bundle(&self, account: SyncAccountId) -> Result<Option<KeyBundleRecord>, Error> {
        key_bundle_from(self.connection(), account)
    }

    /// Stores a device whose certificate verified under its account's key.
    /// Storing it again is harmless; another key for the same account and
    /// device ID is refused.
    pub fn store_device(&self, device: &DeviceRecord) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        match device_from(&transaction, device.account, device.device)? {
            Some(stored) if stored == *device => {}
            Some(_) => return Err(Error::DeviceConflict),
            None => {
                transaction.execute(
                    "INSERT INTO sync_devices (account, device, device_key, certificate)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        device.account.as_bytes(),
                        device.device.as_bytes(),
                        device.device_key,
                        device.certificate,
                    ],
                )?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// A device by account and device ID: never by device ID alone, since
    /// another account may certify the same ID.
    pub fn device_record(
        &self,
        account: SyncAccountId,
        device: DeviceId,
    ) -> Result<Option<DeviceRecord>, Error> {
        device_from(self.connection(), account, device)
    }

    /// Whether an op of the project in the log, which holds the outbox's ops
    /// too, has `actor` as its actor. An owner refuses to invite such a
    /// person (docs/sync-encryption.md, "Roster").
    pub fn project_has_actor(&self, project: ProjectId, actor: AccountId) -> Result<bool, Error> {
        Ok(self.connection().query_row(
            "SELECT EXISTS (SELECT 1 FROM ops WHERE project = ?1 AND actor = ?2)",
            params![project.to_string(), actor.to_string()],
            |row| row.get(0),
        )?)
    }

    /// Records the intent to invite, the first step.
    pub fn record_invitation_intent(&self, invitation: &OutgoingInvitation) -> Result<(), Error> {
        if invitation.step != InvitationStep::Intended
            || invitation.invite_op.is_some()
            || invitation.invitation.is_some()
        {
            return Err(Error::InvitationStep);
        }
        self.connection().execute(
            "INSERT INTO sync_outgoing_invitations
                (invite_id, project, owner, stream, recipient, person, step)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'intended')",
            params![
                invitation.invite_id,
                invitation.project.to_string(),
                invitation.owner.as_bytes(),
                invitation.stream,
                invitation.recipient.as_bytes(),
                invitation.person.to_string(),
            ],
        )?;
        Ok(())
    }

    /// The roster entry that adds the invitee is verified.
    pub fn mark_invitation_entry_appended(&self, invite_id: &[u8; 32]) -> Result<(), Error> {
        advance_invitation(
            self.connection(),
            invite_id,
            InvitationStep::EntryAppended,
            None,
            None,
        )
    }

    /// Saves the sealed invitation before it is posted, so a retry posts the
    /// same bytes.
    pub fn record_sealed_invitation(
        &self,
        invite_id: &[u8; 32],
        invitation: &str,
    ) -> Result<(), Error> {
        advance_invitation(
            self.connection(),
            invite_id,
            InvitationStep::Sealed,
            None,
            Some(invitation),
        )
    }

    /// The mailbox accepted it. Repair posts it again until the invitee's
    /// first `member.set` arrives.
    pub fn mark_invitation_posted(&self, invite_id: &[u8; 32]) -> Result<(), Error> {
        advance_invitation(
            self.connection(),
            invite_id,
            InvitationStep::Posted,
            None,
            None,
        )
    }

    pub fn outgoing_invitations(&self) -> Result<Vec<OutgoingInvitation>, Error> {
        let mut statement = self.connection().prepare(
            "SELECT invite_id, project, owner, stream, recipient, person, step, invite_op,
                    invitation
             FROM sync_outgoing_invitations ORDER BY project, recipient, invite_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Vec<u8>>(2)?,
                row.get::<_, Vec<u8>>(3)?,
                row.get::<_, Vec<u8>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
            ))
        })?;
        rows.map(|row| {
            let (invite_id, project, owner, stream, recipient, person, step, op, invitation) = row?;
            Ok(OutgoingInvitation {
                invite_id: fixed(invite_id)?,
                project: ProjectId::from(Uuid::parse_str(&project)?),
                owner: SyncAccountId::from_bytes(fixed(owner)?),
                stream: fixed(stream)?,
                recipient: SyncAccountId::from_bytes(fixed(recipient)?),
                person: AccountId::from(Uuid::parse_str(&person)?),
                step: InvitationStep::parse(&step)?,
                invite_op: op
                    .map(|op| Ok::<_, Error>(OpId::from(Uuid::parse_str(&op)?)))
                    .transpose()?,
                invitation,
            })
        })
        .collect()
    }

    pub fn forget_outgoing_invitation(&self, invite_id: &[u8; 32]) -> Result<(), Error> {
        self.connection().execute(
            "DELETE FROM sync_outgoing_invitations WHERE invite_id = ?1",
            [invite_id],
        )?;
        Ok(())
    }

    /// Records an invitation seen in the mailbox. Seeing it again changes
    /// nothing.
    pub fn record_incoming_invitation(&self, invitation: &IncomingInvitation) -> Result<(), Error> {
        self.connection().execute(
            "INSERT INTO sync_incoming_invitations
                (sender, stream, invite_id, invitation, state, seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (sender, stream, invite_id) DO NOTHING",
            params![
                invitation.sender.as_bytes(),
                invitation.stream,
                invitation.invite_id,
                invitation.invitation,
                invitation.state.as_str(),
                crate::log::to_i64(invitation.seen_at, "seen_at")?,
            ],
        )?;
        Ok(())
    }

    /// Accepts or declines a seen invitation. Either is final.
    pub fn set_incoming_invitation_state(
        &self,
        sender: SyncAccountId,
        stream: &[u8; 32],
        invite_id: &[u8; 32],
        state: IncomingState,
    ) -> Result<(), Error> {
        let changed = self.connection().execute(
            "UPDATE sync_incoming_invitations SET state = ?4
             WHERE sender = ?1 AND stream = ?2 AND invite_id = ?3
               AND (state = 'seen' OR state = ?4)",
            params![sender.as_bytes(), stream, invite_id, state.as_str()],
        )?;
        if changed == 0 {
            return Err(Error::InvitationStep);
        }
        Ok(())
    }

    /// In the order they were first seen.
    pub fn incoming_invitations(&self) -> Result<Vec<IncomingInvitation>, Error> {
        let mut statement = self.connection().prepare(
            "SELECT sender, stream, invite_id, invitation, state, seen_at
             FROM sync_incoming_invitations ORDER BY seen_at, sender, stream, invite_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
            ))
        })?;
        rows.map(|row| {
            let (sender, stream, invite_id, invitation, state, seen_at) = row?;
            Ok(IncomingInvitation {
                sender: SyncAccountId::from_bytes(fixed(sender)?),
                stream: fixed(stream)?,
                invite_id: fixed(invite_id)?,
                invitation,
                state: IncomingState::parse(&state)?,
                seen_at: to_u64(seen_at, "seen_at")?,
            })
        })
        .collect()
    }

    /// Forgets an invitation once the mailbox no longer holds it.
    pub fn forget_incoming_invitation(
        &self,
        sender: SyncAccountId,
        stream: &[u8; 32],
        invite_id: &[u8; 32],
    ) -> Result<(), Error> {
        self.connection().execute(
            "DELETE FROM sync_incoming_invitations
             WHERE sender = ?1 AND stream = ?2 AND invite_id = ?3",
            params![sender.as_bytes(), stream, invite_id],
        )?;
        Ok(())
    }

    /// Local project keys for shared projects whose owner's key collides with
    /// one of this store's (design §6.9). Never synced.
    pub fn project_aliases(&self) -> Result<BTreeMap<ProjectId, String>, Error> {
        project_aliases_from(self.connection())
    }

    /// Sets or changes a project's alias, a valid project key that the caller
    /// checked is free. It is stored in upper case.
    pub fn set_project_alias(&self, project: ProjectId, alias: &str) -> Result<(), Error> {
        let alias = tracker_core::normalize_key(alias)?;
        self.connection().execute(
            "INSERT INTO project_aliases (project, alias) VALUES (?1, ?2)
             ON CONFLICT (project) DO UPDATE SET alias = excluded.alias",
            params![project.to_string(), alias],
        )?;
        Ok(())
    }

    /// Gives each joined project whose owner's key another project here
    /// shows a local alias (design §6.9), in project order, and returns the
    /// aliases it added. A project that has an alias keeps it.
    pub fn alias_joined_projects(&self) -> Result<Vec<(ProjectId, String)>, Error> {
        let joined: Vec<_> = self
            .shared_projects()?
            .into_iter()
            .filter(|shared| matches!(shared.role, SharedRole::Joined { .. }))
            .map(|shared| shared.project)
            .collect();
        let mut aliases = self.project_aliases()?;
        let mut added = Vec::new();
        if joined.iter().all(|project| aliases.contains_key(project)) {
            return Ok(added);
        }
        let view = self.load_summary()?;
        for project in joined {
            if aliases.contains_key(&project) {
                continue;
            }
            if let Some(alias) = tracker_core::derive_alias(&view, project, &aliases) {
                self.set_project_alias(project, &alias)?;
                aliases.insert(project, alias.clone());
                added.push((project, alias));
            }
        }
        Ok(added)
    }

    pub fn remove_project_alias(&self, project: ProjectId) -> Result<(), Error> {
        self.connection().execute(
            "DELETE FROM project_aliases WHERE project = ?1",
            [project.to_string()],
        )?;
        Ok(())
    }
}

/// Moves an invitation forward, never back. Repeating the current step is
/// harmless; a step may be skipped, as for a person already on the roster.
pub(crate) fn advance_invitation(
    connection: &Connection,
    invite_id: &[u8; 32],
    step: InvitationStep,
    op: Option<OpId>,
    invitation: Option<&str>,
) -> Result<(), Error> {
    let current: Option<String> = connection
        .query_row(
            "SELECT step FROM sync_outgoing_invitations WHERE invite_id = ?1",
            [invite_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(current) = current else {
        return Err(Error::InvitationNotFound);
    };
    let current = InvitationStep::parse(&current)?;
    if current > step {
        return Err(Error::InvitationStep);
    }
    connection.execute(
        "UPDATE sync_outgoing_invitations
         SET step = ?2, invite_op = COALESCE(?3, invite_op), invitation = COALESCE(?4, invitation)
         WHERE invite_id = ?1",
        params![
            invite_id,
            step.as_str(),
            op.map(|op| op.to_string()),
            invitation
        ],
    )?;
    Ok(())
}

fn roster_head_from(
    connection: &Connection,
    owner: SyncAccountId,
    stream: &[u8; 32],
) -> Result<u64, Error> {
    let head: Option<i64> = connection.query_row(
        "SELECT MAX(idx) FROM sync_roster_entries WHERE owner = ?1 AND stream = ?2",
        params![owner.as_bytes(), stream],
        |row| row.get(0),
    )?;
    head.map_or(Ok(0), |head| to_u64(head, "roster index"))
}

fn roster_entries_from(
    connection: &Connection,
    owner: SyncAccountId,
    stream: &[u8; 32],
    index: Option<u64>,
) -> Result<Vec<RosterEntryRecord>, Error> {
    let index = index
        .map(|index| crate::log::to_i64(index, "roster index"))
        .transpose()?;
    let mut statement = connection.prepare(
        "SELECT e.idx, e.epoch, e.entry, m.account, m.account_key, m.person
         FROM sync_roster_entries e
         JOIN sync_roster_members m
           ON m.owner = e.owner AND m.stream = e.stream AND m.idx = e.idx
         WHERE e.owner = ?1 AND e.stream = ?2 AND (?3 IS NULL OR e.idx = ?3)
         ORDER BY e.idx",
    )?;
    let rows = statement.query_map(params![owner.as_bytes(), stream, index], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, u32>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Vec<u8>>(3)?,
            row.get::<_, Vec<u8>>(4)?,
            row.get::<_, String>(5)?,
        ))
    })?;
    rows.map(|row| {
        let (index, epoch, entry, account, account_key, person) = row?;
        let index = to_u64(index, "roster index")?;
        let account_key = fixed(account_key)?;
        let person = AccountId::from(Uuid::parse_str(&person)?);
        let record = if index == 1 {
            RosterRecord::Owner {
                account_key,
                person,
                epoch,
            }
        } else {
            RosterRecord::Add {
                account: SyncAccountId::from_bytes(fixed(account)?),
                account_key,
                person,
                epoch,
            }
        };
        Ok(RosterEntryRecord {
            index,
            record,
            entry,
        })
    })
    .collect()
}

fn key_bundle_from(
    connection: &Connection,
    account: SyncAccountId,
) -> Result<Option<KeyBundleRecord>, Error> {
    let Some((account_key, person)) = connection
        .query_row(
            "SELECT account_key, person FROM sync_key_bundles WHERE account = ?1",
            [account.as_bytes()],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let mut statement = connection
        .prepare("SELECT alg, kem_public FROM sync_key_bundle_keys WHERE account = ?1")?;
    let keys = statement
        .query_map([account.as_bytes()], |row| {
            Ok((row.get::<_, u8>(0)?, row.get::<_, Vec<u8>>(1)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(Some(KeyBundleRecord {
        account,
        account_key: fixed(account_key)?,
        person: AccountId::from(Uuid::parse_str(&person)?),
        keys,
    }))
}

fn device_from(
    connection: &Connection,
    account: SyncAccountId,
    device: DeviceId,
) -> Result<Option<DeviceRecord>, Error> {
    connection
        .query_row(
            "SELECT device_key, certificate FROM sync_devices WHERE account = ?1 AND device = ?2",
            params![account.as_bytes(), device.as_bytes()],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?
        .map(|(device_key, certificate)| {
            Ok(DeviceRecord {
                account,
                device,
                device_key: fixed(device_key)?,
                certificate: fixed(certificate)?,
            })
        })
        .transpose()
}

pub(crate) fn is_shared_stream(connection: &Connection, stream: &[u8; 32]) -> Result<bool, Error> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM sync_shared_projects WHERE stream = ?1)",
        [stream],
        |row| row.get(0),
    )?)
}

/// What `keep_pulled` did with a record of an op that matches the one held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kept {
    Stored,
    /// The op's envelope is kept for another stream, and stays there: an op
    /// ID belongs to one project stream.
    OtherStream,
    /// Another account signed what is kept for the op. This is the displaced
    /// op of the specification, a conflict.
    OtherAccount,
}

/// Stores the signer of a pulled op and, in a shared project, its envelope.
/// The caller has checked that the op equals any op held under its ID. The
/// relay's copy on the op's own stream replaces one kept before, as from a
/// push, and its signer replaces the stored one only within one account, so
/// that the kept envelope and its signer stay together. Nothing moves to
/// another stream or account; the statements refuse that too.
pub(crate) fn keep_pulled(
    connection: &Connection,
    op: OpId,
    record: &PulledRecord,
    shared: bool,
    stream: &[u8; 32],
) -> Result<Kept, Error> {
    let kept_stream: Option<Vec<u8>> = connection
        .query_row(
            "SELECT stream FROM sync_kept_envelopes WHERE op_id = ?1",
            [op.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    if kept_stream.is_some_and(|kept| kept != stream) {
        return Ok(Kept::OtherStream);
    }
    let account: Option<Vec<u8>> = connection
        .query_row(
            "SELECT account FROM sync_signers WHERE op_id = ?1",
            [op.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    if let (Some(account), Some(signer)) = (account, record.signer)
        && account != signer.account.as_bytes()
    {
        return Ok(Kept::OtherAccount);
    }
    if let Some(signer) = record.signer {
        connection.execute(
            "INSERT INTO sync_signers (op_id, account, device) VALUES (?1, ?2, ?3)
             ON CONFLICT (op_id) DO UPDATE SET device = excluded.device
             WHERE sync_signers.account = excluded.account",
            params![
                op.to_string(),
                signer.account.as_bytes(),
                signer.device.as_bytes()
            ],
        )?;
    }
    if shared {
        connection.execute(
            "INSERT INTO sync_kept_envelopes (op_id, stream, envelope) VALUES (?1, ?2, ?3)
             ON CONFLICT (op_id) DO UPDATE SET envelope = excluded.envelope
             WHERE sync_kept_envelopes.stream = excluded.stream",
            params![op.to_string(), stream, record.envelope],
        )?;
    }
    Ok(Kept::Stored)
}

/// This store's account and device, which sign what it pushes.
pub(crate) fn own_signer(connection: &Connection) -> Result<Option<Signer>, Error> {
    let account: Option<Vec<u8>> = connection
        .query_row("SELECT account_id FROM sync_enrollment", [], |row| {
            row.get(0)
        })
        .optional()?;
    let identity = crate::identity::local_identity_from(connection)?;
    match (account, identity) {
        (Some(account), Some((_, device))) => Ok(Some(Signer {
            account: SyncAccountId::from_bytes(fixed(account)?),
            device,
        })),
        _ => Ok(None),
    }
}

/// Keeps the envelope of an acknowledged op of a shared project, unless one
/// is already kept, and records this device as its signer.
pub(crate) fn keep_pushed(
    connection: &Connection,
    op: OpId,
    signer: Option<&Signer>,
) -> Result<(), Error> {
    let kept = connection.execute(
        "INSERT INTO sync_kept_envelopes (op_id, stream, envelope)
         SELECT outbox.op_id, shared.stream, outbox.envelope
         FROM outbox
         JOIN ops ON ops.id = outbox.op_id
         JOIN sync_shared_projects shared ON shared.project = ops.project
         WHERE outbox.op_id = ?1 AND outbox.envelope IS NOT NULL
         ON CONFLICT (op_id) DO NOTHING",
        [op.to_string()],
    )?;
    if kept > 0
        && let Some(signer) = signer
    {
        connection.execute(
            "INSERT INTO sync_signers (op_id, account, device) VALUES (?1, ?2, ?3)
             ON CONFLICT (op_id) DO NOTHING",
            params![
                op.to_string(),
                signer.account.as_bytes(),
                signer.device.as_bytes()
            ],
        )?;
    }
    Ok(())
}

fn to_u64(value: i64, field: &'static str) -> Result<u64, Error> {
    u64::try_from(value).map_err(|_| Error::ValueOutOfRange(field))
}

/// Sync tables for sharing. Account IDs, streams, keys and device IDs are raw
/// bytes, as in the other sync tables; project, person and op IDs are text,
/// as in the log, so that they join with it. None of them is a secret.
pub(super) const SHARING_SCHEMA: &str = r#"
CREATE TABLE sync_shared_projects (
    project TEXT PRIMARY KEY CHECK (length(project) = 36),
    stream BLOB NOT NULL UNIQUE CHECK (length(stream) = 32),
    owner BLOB NOT NULL CHECK (length(owner) = 32),
    owner_key BLOB NOT NULL CHECK (length(owner_key) = 32),
    role TEXT NOT NULL CHECK (role IN ('own', 'joined')),
    has_left INTEGER NOT NULL CHECK (has_left IN (0, 1)),
    CHECK (role = 'joined' OR has_left = 0)
) WITHOUT ROWID;
CREATE TABLE sync_roster_entries (
    owner BLOB NOT NULL CHECK (length(owner) = 32),
    stream BLOB NOT NULL CHECK (length(stream) = 32),
    idx INTEGER NOT NULL CHECK (idx >= 1),
    epoch INTEGER NOT NULL CHECK (epoch BETWEEN 1 AND 4294967295),
    entry TEXT NOT NULL,
    PRIMARY KEY (owner, stream, idx)
) WITHOUT ROWID;
CREATE TABLE sync_roster_members (
    owner BLOB NOT NULL,
    stream BLOB NOT NULL,
    account BLOB NOT NULL CHECK (length(account) = 32),
    account_key BLOB NOT NULL CHECK (length(account_key) = 32),
    person TEXT NOT NULL CHECK (length(person) = 36),
    from_epoch INTEGER NOT NULL CHECK (from_epoch BETWEEN 1 AND 4294967295),
    idx INTEGER NOT NULL,
    PRIMARY KEY (owner, stream, account),
    UNIQUE (owner, stream, person),
    UNIQUE (owner, stream, idx),
    FOREIGN KEY (owner, stream, idx) REFERENCES sync_roster_entries (owner, stream, idx),
    CHECK ((idx = 1) = (account = owner)),
    CHECK (idx > 1 OR from_epoch = 1)
) WITHOUT ROWID;
CREATE TABLE sync_roster_proposals (
    owner BLOB NOT NULL CHECK (length(owner) = 32),
    stream BLOB NOT NULL CHECK (length(stream) = 32),
    idx INTEGER NOT NULL CHECK (idx >= 1),
    entry TEXT NOT NULL,
    PRIMARY KEY (owner, stream)
) WITHOUT ROWID;
CREATE TABLE sync_kept_envelopes (
    op_id TEXT PRIMARY KEY CHECK (length(op_id) = 36),
    stream BLOB NOT NULL CHECK (length(stream) = 32),
    envelope TEXT NOT NULL
) WITHOUT ROWID;
CREATE INDEX sync_kept_envelopes_stream ON sync_kept_envelopes (stream);
CREATE TABLE sync_signers (
    op_id TEXT PRIMARY KEY CHECK (length(op_id) = 36),
    account BLOB NOT NULL CHECK (length(account) = 32),
    device BLOB NOT NULL CHECK (length(device) = 16)
) WITHOUT ROWID;
CREATE TABLE sync_key_bundles (
    account BLOB PRIMARY KEY CHECK (length(account) = 32),
    account_key BLOB NOT NULL CHECK (length(account_key) = 32),
    person TEXT NOT NULL CHECK (length(person) = 36)
) WITHOUT ROWID;
CREATE TABLE sync_key_bundle_keys (
    account BLOB NOT NULL REFERENCES sync_key_bundles (account),
    alg INTEGER NOT NULL CHECK (alg BETWEEN 1 AND 255),
    kem_public BLOB NOT NULL CHECK (
        length(kem_public) BETWEEN 1 AND 4096 AND (alg <> 1 OR length(kem_public) = 1216)
    ),
    PRIMARY KEY (account, alg)
) WITHOUT ROWID;
CREATE TABLE sync_devices (
    account BLOB NOT NULL CHECK (length(account) = 32),
    device BLOB NOT NULL CHECK (length(device) = 16),
    device_key BLOB NOT NULL CHECK (length(device_key) = 32),
    certificate BLOB NOT NULL CHECK (length(certificate) = 64),
    PRIMARY KEY (account, device)
) WITHOUT ROWID;
CREATE TABLE sync_outgoing_invitations (
    invite_id BLOB PRIMARY KEY CHECK (length(invite_id) = 32),
    project TEXT NOT NULL CHECK (length(project) = 36),
    owner BLOB NOT NULL CHECK (length(owner) = 32),
    stream BLOB NOT NULL CHECK (length(stream) = 32),
    recipient BLOB NOT NULL CHECK (length(recipient) = 32),
    person TEXT NOT NULL CHECK (length(person) = 36),
    step TEXT NOT NULL CHECK (
        step IN ('intended', 'entry_appended', 'invite_emitted', 'sealed', 'posted')
    ),
    invite_op TEXT CHECK (length(invite_op) = 36),
    invitation TEXT,
    CHECK (recipient <> owner),
    CHECK ((step IN ('sealed', 'posted')) = (invitation IS NOT NULL)),
    CHECK (invite_op IS NULL OR step NOT IN ('intended', 'entry_appended')),
    CHECK (step <> 'invite_emitted' OR invite_op IS NOT NULL)
) WITHOUT ROWID;
CREATE TABLE sync_incoming_invitations (
    sender BLOB NOT NULL CHECK (length(sender) = 32),
    stream BLOB NOT NULL CHECK (length(stream) = 32),
    invite_id BLOB NOT NULL CHECK (length(invite_id) = 32),
    invitation TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('seen', 'accepted', 'declined')),
    seen_at INTEGER NOT NULL CHECK (seen_at >= 0),
    PRIMARY KEY (sender, stream, invite_id)
) WITHOUT ROWID;
CREATE TABLE project_aliases (
    project TEXT PRIMARY KEY CHECK (length(project) = 36),
    alias TEXT NOT NULL UNIQUE CHECK (
        length(alias) BETWEEN 2 AND 10
        AND alias GLOB '[A-Z]*'
        AND alias NOT GLOB '*[^A-Z0-9]*'
    )
) WITHOUT ROWID;
"#;

pub(crate) fn shared_people_from(connection: &Connection) -> Result<Vec<SharedPerson>, Error> {
    let mut statement = connection.prepare(
        "SELECT p.project, m.account, m.person, m.idx FROM sync_shared_projects p
         JOIN sync_roster_members m ON m.owner = p.owner AND m.stream = p.stream
         ORDER BY p.project, m.idx",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Vec<u8>>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;
    rows.map(|row| {
        let (project, account, person, index) = row?;
        Ok(SharedPerson {
            project: ProjectId::from(Uuid::parse_str(&project)?),
            account: SyncAccountId::from_bytes(fixed(account)?),
            person: AccountId::from(Uuid::parse_str(&person)?),
            is_owner: index == 1,
        })
    })
    .collect()
}

pub(crate) fn shared_projects_from(connection: &Connection) -> Result<Vec<SharedProject>, Error> {
    let mut statement = connection.prepare(
        "SELECT project, stream, owner, owner_key, role, has_left FROM sync_shared_projects
         ORDER BY project",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Vec<u8>>(1)?,
            row.get::<_, Vec<u8>>(2)?,
            row.get::<_, Vec<u8>>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, bool>(5)?,
        ))
    })?;
    rows.map(|row| {
        let (project, stream, owner, owner_key, role, left) = row?;
        Ok(SharedProject {
            project: ProjectId::from(Uuid::parse_str(&project)?),
            stream: fixed(stream)?,
            owner: SyncAccountId::from_bytes(fixed(owner)?),
            owner_key: fixed(owner_key)?,
            role: match role.as_str() {
                "own" => SharedRole::Own,
                "joined" => SharedRole::Joined { left },
                _ => return Err(Error::InvalidViewValue("shared project role")),
            },
        })
    })
    .collect()
}

pub(crate) fn project_aliases_from(
    connection: &rusqlite::Connection,
) -> Result<BTreeMap<ProjectId, String>, Error> {
    let mut statement = connection.prepare("SELECT project, alias FROM project_aliases")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.map(|row| {
        let (project, alias) = row?;
        Ok((ProjectId::from(Uuid::parse_str(&project)?), alias))
    })
    .collect()
}
