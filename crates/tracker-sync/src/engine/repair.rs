//! `tracker sync repair` with shared projects (docs/sync-wire-protocol.md,
//! "Repair with shared projects" and "Repair with removals";
//! docs/sync-encryption.md, "Kept envelopes and repair"; sharing design
//! §6.6; ADR 0019).
//!
//! After the steps for the device's own account, each shared project is
//! repaired on its own: the roster is restored from the stored signed
//! entries, unchanged; devices the relay forgot are registered again from
//! their stored records; the stream is pulled from the start; every kept
//! envelope the relay did not return is uploaded unchanged; and on the
//! owner's devices only, the account's own ops with no kept envelope are
//! sealed again. No device seals another account's op. A project that cannot
//! be repaired yet is reported and skipped, and the others go on. Everything
//! is decided again from what the relay holds, so an interrupted repair
//! resumes by running again.
//!
//! With removals, the order follows what the relay accepts. Roster entries
//! go back in order, and the owner's device puts each cut's manifest just
//! before the cut, since the relay takes a cut only with its manifest and
//! only the owner may put one before it. A removal record with no cut,
//! which the owner's device stopped before, goes back only after the kept
//! envelopes of the epoch it closes, since from that record until the cut
//! the relay takes none of them; the owner's device then makes the cut from
//! what the relay holds. Once the roster is back, any current member puts
//! back a manifest the relay lost, before envelopes are pushed, so that the
//! relay takes the envelopes of closed epochs that the manifest lists. A
//! removed member's repair restores nothing of the project.
//!
//! With device lists (docs/sync-wire-protocol.md, "Repair with device
//! lists"), the account's own list goes back before the keyring, and the
//! lists of the other accounts on the rosters before the rosters, again once
//! a roster is back; see `repair_device_list`. A device cut goes back as a
//! cut does: the owner's device puts its manifest just before it, and any
//! current member puts back a device cut manifest the relay lost.

use std::collections::{BTreeMap, HashMap, HashSet};

use tracker_core::{Op, OpId, ProjectId};
use tracker_crypto::{KemAlgorithm, SecureRandom};
use tracker_proto::{
    CutManifest, CutPage, Device, DeviceCutManifest, DeviceId, DigestPage, Envelope,
    EnvelopeDigest, ErrorCode, Info, Push, PushResult, RosterEntry, RosterPull, RosterPush,
    RosterRecord, Sequence, VERSION, from_json,
};
use tracker_store::InvitationStep;

use super::{
    KEYRING_ATTEMPTS, PAGE, PullReport, SKEW_LIMIT_MS, Seen, SyncEngine, batches, parse_envelope,
    place,
    repair_device_list::{AccountListOutcome, AccountListRepair, DeviceListRepair},
    roster::{RosterError, RosterTarget, Signers, roster_fault},
};
use crate::{SharingError, SyncError, Transport};

type Account = tracker_core::SyncAccountId;

/// What `repair_with_report` did, for the CLI to print.
#[derive(Debug, Default)]
pub struct RepairReport {
    /// What went back of the account's own device list.
    pub device_list: DeviceListRepair,
    /// The device lists of the other accounts on this account's rosters
    /// that this device has verified entries of. One that waits for its
    /// account's own repair does not make the repair fail.
    pub account_lists: Vec<AccountListRepair>,
    /// The relay held no key bundle for this account, so it was published
    /// again.
    pub bundle_published: bool,
    /// Each shared project this account syncs, own or joined.
    pub projects: Vec<SharedRepair>,
}

impl RepairReport {
    /// The shared projects that repair skipped: they wait for their owner's
    /// repair, or stopped on a relay fault. `tracker sync repair` exits
    /// non-zero while there is one. A project that removed this account is
    /// not skipped: there is nothing left to repair in it.
    pub fn skipped(&self) -> Vec<ProjectId> {
        self.projects
            .iter()
            .filter(|project| {
                !matches!(
                    project.outcome,
                    SharedRepairOutcome::Repaired | SharedRepairOutcome::Removed
                )
            })
            .map(|project| project.project)
            .collect()
    }
}

/// The repair of one shared project.
#[derive(Debug)]
pub struct SharedRepair {
    pub project: ProjectId,
    pub owner: Account,
    /// Whether this account owns the project.
    pub is_owner: bool,
    pub outcome: SharedRepairOutcome,
    /// Devices the relay had forgotten, registered again from their records.
    pub devices_registered: Vec<RegisteredDevice>,
    /// Indexes of roster entries returned to the relay, unchanged.
    pub roster_entries_restored: Vec<u64>,
    /// Epochs whose verified cut manifest was put back on the relay.
    pub manifests_restored: Vec<u32>,
    /// Device cuts whose verified manifest was put back on the relay.
    pub device_cut_manifests_restored: Vec<DeviceCutRef>,
    /// Whether this owner's device finished a removal that had its removal
    /// record and no cut: it made the cut, after returning the envelopes of
    /// the closed epoch.
    pub removal_continued: bool,
    /// Ops whose kept envelope was uploaded unchanged.
    pub envelopes_uploaded: Vec<OpId>,
    /// This account's own ops with no kept envelope, sealed again and
    /// uploaded: only on the owner's devices.
    pub ops_sealed: Vec<OpId>,
    /// Recipients of invitations not yet accepted, posted again.
    pub invitations_reposted: Vec<Account>,
    /// Recipients of saved key updates, posted again: only on the owner's
    /// devices.
    pub key_updates_reposted: Vec<Account>,
    /// Ops held here whose ID the relay holds with another envelope. The
    /// relay keeps the first; the held op stays here and is not uploaded.
    pub displaced: Vec<DisplacedOp>,
    /// Ops that this device can neither upload nor seal: it holds no kept
    /// envelope and the op is another account's, or this is a member's
    /// device, or the relay refuses the kept envelope.
    pub unrecoverable: Vec<UnrecoverableOp>,
    /// Accounts the relay does not know, or whose devices it cannot register
    /// from here: their envelopes, and invitations to them, wait for that
    /// account's own repair.
    pub waiting: Vec<WaitingAccount>,
}

#[derive(Debug)]
pub enum SharedRepairOutcome {
    Repaired,
    /// The relay holds no roster of the project that this device may read
    /// or restore: the owner's account, roster or roster signer is gone. It
    /// waits for the owner's repair; nothing was uploaded for it.
    WaitsForOwner,
    /// The verified roster removed this account: nothing of the project is
    /// restored or uploaded, and its data stays on this device.
    Removed,
    /// A relay fault stops the project: a roster entry that conflicts with
    /// a verified one, or a stream that is not authentic.
    Stopped(SyncError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegisteredDevice {
    pub account: Account,
    pub device: tracker_core::DeviceId,
}

/// The device cut of an account's device in a shared project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceCutRef {
    pub account: Account,
    pub device: tracker_core::DeviceId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplacedOp {
    pub op: OpId,
    /// The account that signed the relay's envelope, if it is known.
    pub by: Option<Account>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnrecoverableOp {
    pub op: OpId,
    /// The account stored as its signer, if any.
    pub signer: Option<Account>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitingAccount {
    pub account: Account,
    /// Kept envelopes signed by the account's devices, not uploaded.
    pub envelopes: usize,
    /// Invitations to the account, not posted.
    pub invitations: usize,
    /// Key updates to the account, not posted.
    pub key_updates: usize,
}

/// Why one project's repair stops before its end.
enum Halt {
    WaitsForOwner,
    Removed,
    Sync(SyncError),
}

impl From<SyncError> for Halt {
    fn from(error: SyncError) -> Self {
        Self::Sync(error)
    }
}

impl From<tracker_store::Error> for Halt {
    fn from(error: tracker_store::Error) -> Self {
        Self::Sync(SyncError::Store(error))
    }
}

/// What the relay holds of a device this device knows.
enum Registration {
    Present,
    Registered,
    /// The relay does not know it, and this device cannot register it: its
    /// account is gone, is not a co-member here, or no record is stored.
    Unreachable,
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Restores what the relay lost, as after a restore from an older backup
    /// (docs/sync-wire-protocol.md, "Relay restore and repair" and "Repair
    /// with shared projects"), as `repair_with_report` does. Fails with
    /// `RepairIncomplete` if a shared project was skipped.
    pub fn repair(
        &mut self,
        invite: Option<tracker_proto::InviteCode>,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<(), SyncError> {
        let skipped = self.repair_with_report(invite, random, now)?.skipped();
        if skipped.is_empty() {
            Ok(())
        } else {
            Err(SyncError::RepairIncomplete { projects: skipped })
        }
    }

    /// The shared projects this store holds, own or joined, left or not:
    /// while there is one, `tracker sync repair --relay` is refused.
    pub fn shared_projects_held(&self) -> Vec<ProjectId> {
        let mut projects: Vec<ProjectId> = self
            .keyring
            .rosters()
            .copied()
            .chain(self.keyring.joined().map(|(project, _)| *project))
            .map(ProjectId::from_bytes)
            .collect();
        projects.sort();
        projects.dedup();
        projects
    }

    /// Registers this device or account again if needed, re-appends keyring
    /// records the relay lost, publishes the key bundle if the relay lost
    /// it, pulls every personal project stream from the start and pushes its
    /// ops, then repairs each shared project on its own (see the module).
    /// Each step is idempotent, so an interrupted repair can run again.
    /// Local history is never deleted. On success, a store opened with
    /// `open_at` switches to the new relay, which is refused before any
    /// request while the store holds a shared project.
    pub fn repair_with_report(
        &mut self,
        invite: Option<tracker_proto::InviteCode>,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<RepairReport, SyncError> {
        let moving = self.origin.as_str() != self.enrollment.relay;
        if moving {
            let projects = self.shared_projects_held();
            if !projects.is_empty() {
                return Err(SyncError::MoveRefused { projects });
            }
        }
        self.ensure_registered(invite)?;
        let device_list = self.repair_device_list()?;
        self.repair_keyring(random)?;
        let mut report = RepairReport {
            device_list,
            account_lists: Vec::new(),
            bundle_published: self.republish_bundle(random)?,
            projects: Vec::new(),
        };
        let targets = self.synced_roster_targets();
        // Before the rosters; a list the relay does not let this device
        // return yet goes again once that project's roster is back.
        let mut accounts = Vec::new();
        for target in &targets {
            accounts.extend(self.roster_accounts(target)?);
        }
        self.return_account_lists(&accounts, &mut report.account_lists)?;
        self.repair_personal(now)?;
        if !targets.is_empty() {
            let info: Info = self.relay.get("/v1/info", None)?;
            // A member's key of a later epoch, which the owner's repair may
            // have posted again, so that the stream can be read past it.
            if self.keyring.encryption_seed(KemAlgorithm::XWing).is_some() {
                self.apply_key_updates(&mut crate::SharingReport::default(), random)?;
            }
            for target in targets {
                let repaired =
                    self.repair_shared(&target, &info, random, now, &mut report.account_lists)?;
                report.projects.push(repaired);
            }
        }
        self.store.requeue_unshared_log()?;
        self.push(random)?;
        // Sealed means uploaded, which keeps the envelope: an op still in
        // the outbox, refused or in conflict was not.
        for project in &mut report.projects {
            let mut sealed = Vec::new();
            for op in project.ops_sealed.drain(..) {
                if self.store.kept_envelope(op)?.is_some() {
                    sealed.push(op);
                }
            }
            project.ops_sealed = sealed;
        }
        if moving {
            self.store.set_enrollment_relay(self.origin.as_str())?;
        }
        if report.skipped().is_empty() {
            self.store.record_sync_success(now)?;
        }
        Ok(report)
    }

    /// The accounts other than this one on the target's verified roster;
    /// none if the roster removed this account.
    fn roster_accounts(
        &mut self,
        target: &RosterTarget,
    ) -> Result<Vec<tracker_proto::SyncAccountId>, SyncError> {
        if self.is_removed(&target.project)? {
            return Ok(Vec::new());
        }
        let mut accounts = Vec::new();
        for account in self.stored_chain(target)?.accounts() {
            if account.account_id != self.account_id && !accounts.contains(&account.account_id) {
                accounts.push(account.account_id);
            }
        }
        Ok(accounts)
    }

    /// Returns the lists of `accounts` that `lists` has no outcome for yet,
    /// or one the relay refused, which a restored roster may now allow.
    fn return_account_lists(
        &mut self,
        accounts: &[tracker_proto::SyncAccountId],
        lists: &mut Vec<AccountListRepair>,
    ) -> Result<(), SyncError> {
        for account in accounts {
            let core = Account::from_bytes(*account.as_bytes());
            let earlier = lists.iter().position(|list| list.account == core);
            if let Some(position) = earlier
                && !matches!(lists[position].outcome, AccountListOutcome::Refused { .. })
            {
                continue;
            }
            let mut repaired = self.return_account_list(*account)?;
            match earlier {
                Some(position) => {
                    let mut entries = std::mem::take(&mut lists[position].entries_restored);
                    entries.append(&mut repaired.entries_restored);
                    repaired.entries_restored = entries;
                    lists[position] = repaired;
                }
                None => lists.push(repaired),
            }
        }
        Ok(())
    }

    /// Publishes the key bundle if the relay holds none for this account,
    /// once the account has an encryption key. Returns whether it did.
    fn republish_bundle(&mut self, random: &mut impl SecureRandom) -> Result<bool, SyncError> {
        if self.keyring.encryption_seed(KemAlgorithm::XWing).is_none() {
            return Ok(false);
        }
        match self.require_sharing() {
            Ok(()) => {}
            Err(SharingError::RelayWithoutSharing) => return Ok(false),
            Err(error) => return Err(sync_error(error)),
        }
        match self.get_bundle(self.account_id) {
            Ok(_) => Ok(false),
            Err(SharingError::NoKeyBundle) => {
                self.publish_key_bundle(random).map_err(sync_error)?;
                Ok(true)
            }
            Err(error) => Err(sync_error(error)),
        }
    }

    /// The streams of projects that are not shared, as before sharing: pulled
    /// from the start, the first fault failing the repair.
    fn repair_personal(&mut self, now: u64) -> Result<(), SyncError> {
        let personal: Vec<[u8; 16]> = self
            .keyring
            .projects()
            .filter(|project| !self.keyring.has_roster(project))
            .copied()
            .collect();
        for project in &personal {
            if let Some((stream, _, _)) = self.keyring.latest(project) {
                self.store.reset_stream_cursor(&stream)?;
            }
        }
        let mut pulled = PullReport {
            released: self.store.release_quarantine(now, SKEW_LIMIT_MS)?,
            ..PullReport::default()
        };
        let mut fault = None;
        for project in personal {
            match self.pull_project(project, now, &mut pulled, None) {
                Ok(()) => {}
                Err(error) if error.stops_one_stream() => {
                    fault.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        fault.map_or(Ok(()), Err)
    }

    /// Repairs one shared project. A relay fault, or a roster this device
    /// cannot restore, ends it with its outcome; other errors end the
    /// repair, which can run again.
    fn repair_shared(
        &mut self,
        target: &RosterTarget,
        info: &Info,
        random: &mut impl SecureRandom,
        now: u64,
        lists: &mut Vec<AccountListRepair>,
    ) -> Result<SharedRepair, SyncError> {
        let mut repair = SharedRepair {
            project: target.project_id(),
            owner: target.core_owner(),
            is_owner: target.owner == self.account_id,
            outcome: SharedRepairOutcome::Repaired,
            devices_registered: Vec::new(),
            roster_entries_restored: Vec::new(),
            manifests_restored: Vec::new(),
            device_cut_manifests_restored: Vec::new(),
            removal_continued: false,
            envelopes_uploaded: Vec::new(),
            ops_sealed: Vec::new(),
            invitations_reposted: Vec::new(),
            key_updates_reposted: Vec::new(),
            displaced: Vec::new(),
            unrecoverable: Vec::new(),
            waiting: Vec::new(),
        };
        let mut waiting = BTreeMap::new();
        let result =
            self.repair_shared_steps(target, info, random, now, &mut repair, &mut waiting, lists);
        repair.waiting = waiting.into_values().collect();
        match result {
            Ok(()) => {}
            Err(Halt::WaitsForOwner) => repair.outcome = SharedRepairOutcome::WaitsForOwner,
            Err(Halt::Removed) => repair.outcome = SharedRepairOutcome::Removed,
            Err(Halt::Sync(error)) if error.stops_one_stream() => {
                repair.outcome = SharedRepairOutcome::Stopped(error);
            }
            Err(Halt::Sync(error)) => return Err(error),
        }
        Ok(repair)
    }

    #[allow(clippy::too_many_arguments)]
    fn repair_shared_steps(
        &mut self,
        target: &RosterTarget,
        info: &Info,
        random: &mut impl SecureRandom,
        now: u64,
        repair: &mut SharedRepair,
        waiting: &mut BTreeMap<Account, WaitingAccount>,
        lists: &mut Vec<AccountListRepair>,
    ) -> Result<(), Halt> {
        let project = target.project;
        // A removed member's repair restores nothing of the project.
        if self.is_removed(&project)? {
            return Err(Halt::Removed);
        }
        // Step 1: the roster, which the authorship rules need for the rest.
        self.restore_roster(target, info, repair)?;
        if self.is_removed(&project)? {
            return Err(Halt::Removed);
        }
        // The relay lets this device return the lists of the roster's
        // accounts only once the roster is back.
        let accounts = self.roster_accounts(target)?;
        self.return_account_lists(&accounts, lists)?;
        self.restore_manifests(target, repair)?;
        // A removal with no cut stalls the closed epoch until the owner's
        // device makes the cut, from what the relay now holds of it.
        if self.stored_chain(target)?.uncut_epoch().is_some() {
            if !repair.is_owner {
                return Err(Halt::WaitsForOwner);
            }
            match self.finish_cut(target, random) {
                Ok(()) => repair.removal_continued = true,
                Err(SharingError::Sync(error)) => return Err(error.into()),
                Err(_) => return Err(SyncError::RemovalInProgress.into()),
            }
        }
        let route = self.route(&project).ok_or_else(|| {
            SyncError::Keyring("a shared project's stream is not mapped".to_owned())
        })?;
        let stream = *target.stream.as_bytes();
        let me = Account::from_bytes(*self.account_id.as_bytes());

        // Step 2: the devices that signed what this device holds.
        let unreachable = self.register_signers(target, repair)?;

        // The stream, from the start.
        self.store.reset_stream_cursor(&stream)?;
        let mut seen = Seen::default();
        match self.pull_project(project, now, &mut PullReport::default(), Some(&mut seen)) {
            Ok(()) => {}
            // The stream waits at an envelope this device cannot read yet,
            // for a key update or a cut: what the relay holds after it is
            // still not returned again.
            Err(SyncError::Keyring(_) | SyncError::RemovalInProgress) => {
                seen.ops.extend(self.relay_op_ids(target)?);
            }
            Err(error) => return Err(error.into()),
        }
        repair.displaced.extend(
            seen.conflicts
                .iter()
                .map(|&(op, by)| DisplacedOp { op, by }),
        );

        // Kept envelopes the relay did not return, in log order.
        self.upload_missing(
            target,
            info,
            &seen.ops,
            None,
            &unreachable,
            repair,
            Some(waiting),
        )?;
        let ops = self.project_ops(&project)?;

        // Ops with no kept envelope: only the owner's devices seal again,
        // and only the account's own ops.
        let kept: HashSet<OpId> = self
            .store
            .kept_envelopes(&stream)?
            .into_iter()
            .map(|(op, _)| op)
            .collect();
        let queued: HashSet<OpId> = self
            .store
            .outbox()?
            .into_iter()
            .map(|entry| entry.op.id)
            .collect();
        let op_id_key = self.project_op_id_key(&project, &route).ok_or_else(|| {
            SyncError::Keyring("a shared project's op-ID key is missing".to_owned())
        })?;
        // A member's person as actor, with no signer stored, is not taken
        // for the owner's own op.
        let members: HashSet<[u8; 16]> = self
            .store
            .roster_members(target.core_owner(), &stream)?
            .into_iter()
            .filter(|member| member.account != target.core_owner())
            .map(|member| *member.person.as_bytes())
            .collect();
        let mut seal = Vec::new();
        for op in &ops {
            if kept.contains(&op.id)
                || queued.contains(&op.id)
                || seen.ops.contains(&op_id_key.wire_op_id(op.id.as_bytes()))
            {
                continue;
            }
            let signer = self.store.op_signer(op.id)?.map(|signer| signer.account);
            let own = signer.map_or_else(
                || !members.contains(op.actor.as_bytes()),
                |signer| signer == me,
            );
            if repair.is_owner && own {
                seal.push(op.id);
            } else {
                repair
                    .unrecoverable
                    .push(UnrecoverableOp { op: op.id, signer });
            }
        }
        self.store.requeue_ops(&seal)?;
        repair.ops_sealed = seal;

        if repair.is_owner {
            self.repost_invitations(target, repair, waiting)?;
            // Sealed again from the keyring's keys: the device that saved
            // the removal's key updates may be lost with them.
            let without_bundle = self
                .seal_missing_key_updates(target, random)
                .map_err(sync_error)?;
            let sent = self.post_saved_key_updates(target)?;
            repair.key_updates_reposted = sent.posted;
            for account in without_bundle
                .into_iter()
                .chain(sent.refused)
                .chain(sent.remaining)
            {
                wait_for(waiting, account).key_updates += 1;
            }
        }
        Ok(())
    }

    /// Registers again the devices, other than this one, that signed the
    /// envelopes this device keeps for the project. Returns those it cannot
    /// register: their envelopes wait for their account's own repair.
    fn register_signers(
        &mut self,
        target: &RosterTarget,
        repair: &mut SharedRepair,
    ) -> Result<HashSet<(Account, tracker_core::DeviceId)>, Halt> {
        let me = Account::from_bytes(*self.account_id.as_bytes());
        let this_device = tracker_core::DeviceId::from_bytes(*self.device_id.as_bytes());
        let mut signers = Vec::new();
        for (op, _) in self.store.kept_envelopes(target.stream.as_bytes())? {
            if let Some(signer) = self.store.op_signer(op)?
                && (signer.account, signer.device) != (me, this_device)
                && !signers.contains(&(signer.account, signer.device))
            {
                signers.push((signer.account, signer.device));
            }
        }
        let mut unreachable = HashSet::new();
        for (account, device) in signers {
            match self.register_device(account, device)? {
                Registration::Present => {}
                Registration::Registered => {
                    let registered = RegisteredDevice { account, device };
                    if !repair.devices_registered.contains(&registered) {
                        repair.devices_registered.push(registered);
                    }
                }
                Registration::Unreachable => {
                    unreachable.insert((account, device));
                }
            }
        }
        Ok(unreachable)
    }

    /// The project's ops in the log, in log order.
    fn project_ops(&self, project: &[u8; 16]) -> Result<Vec<Op>, SyncError> {
        let mut ops: Vec<Op> = self
            .store
            .all_ops()?
            .into_iter()
            .filter(|op| op.project.as_bytes() == project)
            .collect();
        ops.sort_by_key(|op| (op.hlc, op.id));
        Ok(ops)
    }

    /// Uploads unchanged, in log order, the kept envelopes whose wire op ID
    /// the relay did not return, only those of key epoch `epoch` if one is
    /// given. One signed by an unreachable device is not sent, and is
    /// counted for its account in `waiting` if that is given.
    #[allow(clippy::too_many_arguments)]
    fn upload_missing(
        &mut self,
        target: &RosterTarget,
        info: &Info,
        seen: &HashSet<[u8; 32]>,
        epoch: Option<u32>,
        unreachable: &HashSet<(Account, tracker_core::DeviceId)>,
        repair: &mut SharedRepair,
        mut waiting: Option<&mut BTreeMap<Account, WaitingAccount>>,
    ) -> Result<(), SyncError> {
        let route = self.route(&target.project).ok_or_else(|| {
            SyncError::Keyring("a shared project's stream is not mapped".to_owned())
        })?;
        let order: HashMap<OpId, usize> = self
            .project_ops(&target.project)?
            .iter()
            .enumerate()
            .map(|(index, op)| (op.id, index))
            .collect();
        let mut kept = self
            .store
            .kept_envelopes(target.stream.as_bytes())?
            .into_iter()
            .map(|(op, json)| Ok((op, parse_envelope(&json)?)))
            .collect::<Result<Vec<(OpId, Envelope)>, SyncError>>()?;
        kept.sort_by_key(|(op, _)| (order.get(op).copied().unwrap_or(usize::MAX), *op));
        let mut upload = Vec::new();
        for (op, envelope) in kept {
            if seen.contains(envelope.op_id.as_bytes())
                || epoch.is_some_and(|epoch| envelope.key_epoch != epoch)
            {
                continue;
            }
            if let Some(signer) = self.store.op_signer(op)?
                && unreachable.contains(&(signer.account, signer.device))
            {
                if let Some(waiting) = waiting.as_deref_mut() {
                    wait_for(waiting, signer.account).envelopes += 1;
                }
                continue;
            }
            upload.push((op, envelope));
        }
        let path = format!("{}/ops", self.stream_path(&route));
        let mut rest = upload.as_slice();
        while !rest.is_empty() {
            let size = batches(rest, info)
                .first()
                .map_or(rest.len(), |batch| batch.len());
            let (batch, after) = rest.split_at(size);
            self.upload_kept(target, &path, batch.to_vec(), repair)?;
            rest = after;
        }
        Ok(())
    }

    /// Before a removal record that this device holds with no cut, and that
    /// the relay lacks, returns the kept envelopes of the epoch it closes:
    /// from that record until the cut the relay takes none of them, and the
    /// cut lists only what the relay holds when the owner's device makes it.
    fn return_closed_epoch(
        &mut self,
        target: &RosterTarget,
        info: &Info,
        epoch: u32,
        repair: &mut SharedRepair,
    ) -> Result<(), Halt> {
        let held = self.relay_op_ids(target)?;
        let unreachable = self.register_signers(target, repair)?;
        self.upload_missing(target, info, &held, Some(epoch), &unreachable, repair, None)?;
        Ok(())
    }

    /// The wire op IDs the project stream holds, read from sequence 0 and
    /// not verified or applied: only to tell what not to send again.
    fn relay_op_ids(&self, target: &RosterTarget) -> Result<HashSet<[u8; 32]>, SyncError> {
        let route = self.route(&target.project).ok_or_else(|| {
            SyncError::Keyring("a shared project's stream is not mapped".to_owned())
        })?;
        let mut held = HashSet::new();
        let mut cursor = tracker_store::StreamCursor {
            stream: *target.stream.as_bytes(),
            kind: tracker_store::StreamKind::Project,
            seq: 0,
            op: None,
        };
        while let Some(pull) = self.fetch_route_page(&route, &cursor)? {
            held.extend(
                pull.entries
                    .iter()
                    .map(|entry| *entry.envelope.op_id.as_bytes()),
            );
            match pull.entries.last() {
                Some(last) if last.seq != pull.head => {
                    cursor.seq = last.seq.get();
                    cursor.op = Some(*last.envelope.op_id.as_bytes());
                }
                _ => break,
            }
        }
        Ok(held)
    }

    /// Puts back, for each cut of the verified roster, the manifest this
    /// device verified if the relay lacks it. Only a current member gets
    /// here, and the relay takes from it only the manifest the cut names.
    fn restore_manifests(
        &mut self,
        target: &RosterTarget,
        repair: &mut SharedRepair,
    ) -> Result<(), SyncError> {
        let chain = self.stored_chain(target)?;
        for cut in chain.device_cuts() {
            let restored = DeviceCutRef {
                account: Account::from_bytes(*cut.account_id.as_bytes()),
                device: tracker_core::DeviceId::from_bytes(*cut.device_id.as_bytes()),
            };
            if repair.device_cut_manifests_restored.contains(&restored) {
                continue;
            }
            let path = format!(
                "{}?after=0&limit=1",
                device_cut_path(target, cut.account_id, cut.device_id)
            );
            match self.authorized(|token| self.relay.get::<DigestPage>(&path, Some(token))) {
                Ok(_) => {}
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) => {
                    if self.put_device_cut_manifest(target, cut.account_id, cut.device_id)? {
                        repair.device_cut_manifests_restored.push(restored);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        for cut in chain.cuts() {
            if repair.manifests_restored.contains(&cut.epoch) {
                continue;
            }
            let path = format!("{}?after=0&limit=1", cut_path(target, cut.epoch));
            match self.authorized(|token| self.relay.get::<CutPage>(&path, Some(token))) {
                Ok(_) => {}
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) => {
                    if self.put_manifest(target, cut.epoch)? {
                        repair.manifests_restored.push(cut.epoch);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Puts the verified manifest of `account`'s `device`'s device cut that
    /// this device stored, if it holds one. Returns whether it did.
    fn put_device_cut_manifest(
        &self,
        target: &RosterTarget,
        account: tracker_proto::SyncAccountId,
        device: DeviceId,
    ) -> Result<bool, SyncError> {
        let Some(digests) = self.store.device_cut_manifest(
            target.core_owner(),
            target.stream.as_bytes(),
            Account::from_bytes(*account.as_bytes()),
            tracker_core::DeviceId::from_bytes(*device.as_bytes()),
        )?
        else {
            return Ok(false);
        };
        let manifest = DeviceCutManifest {
            v: VERSION,
            owner: target.owner,
            stream: target.stream,
            account,
            device,
            digests: digests
                .into_iter()
                .map(EnvelopeDigest::from_bytes)
                .collect(),
        };
        let path = device_cut_path(target, account, device);
        let _: serde_json::Value =
            self.authorized(|token| self.relay.put(&path, &manifest, Some(token)))?;
        Ok(true)
    }

    /// Puts the verified manifest of `epoch` that this device stored, if it
    /// holds one. Returns whether it did.
    fn put_manifest(&self, target: &RosterTarget, epoch: u32) -> Result<bool, SyncError> {
        let Some(digests) =
            self.store
                .cut_manifest(target.core_owner(), target.stream.as_bytes(), epoch)?
        else {
            return Ok(false);
        };
        let manifest = CutManifest {
            v: VERSION,
            owner: target.owner,
            stream: target.stream,
            epoch,
            digests: digests
                .into_iter()
                .map(EnvelopeDigest::from_bytes)
                .collect(),
        };
        let path = cut_path(target, epoch);
        let _: serde_json::Value =
            self.authorized(|token| self.relay.put(&path, &manifest, Some(token)))?;
        Ok(true)
    }

    /// Returns to the relay the verified roster entries it lacks, unchanged
    /// and in order, after registering the owner's devices that signed them,
    /// then verifies the roster. A relay entry that differs from a verified
    /// one stops the project; a roster this device may not append to, or an
    /// owner's device it may not register, waits for the owner.
    ///
    /// The relay takes a cut only with its manifest stored, and only the
    /// owner may put one before the cut: so the owner's device puts the
    /// manifest it verified before each cut, and a member's device whose
    /// cut the relay refuses waits for the owner. Before a removal record
    /// with no cut, the envelopes of the epoch it closes go back first.
    fn restore_roster(
        &mut self,
        target: &RosterTarget,
        info: &Info,
        repair: &mut SharedRepair,
    ) -> Result<(), Halt> {
        let owner = target.core_owner();
        let stored = self
            .store
            .roster_entries(owner, target.stream.as_bytes())?
            .into_iter()
            .map(|record| {
                from_json::<RosterEntry>(record.entry.as_bytes()).map_err(|_| {
                    SyncError::InvalidResponse("a stored roster entry is not valid".to_owned())
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let uncut = self.stored_chain(target)?.uncut_epoch();
        let mut returned = false;
        // The index of a cut the relay refused, to tell a refusal from a race.
        let mut refused_cut = None;
        let mut attempts = 0;
        'read: while !stored.is_empty() {
            attempts += 1;
            if attempts > KEYRING_ATTEMPTS {
                return Err(SyncError::Busy.into());
            }
            let relayed = self.relay_roster(target)?;
            if let Some(index) = relayed
                .iter()
                .zip(&stored)
                .position(|(relayed, stored)| relayed != stored)
            {
                return Err(SyncError::RelayFault(format!(
                    "the relay holds another roster entry {} than the one this device verified",
                    index + 1
                ))
                .into());
            }
            let missing = stored.get(relayed.len()..).unwrap_or_default();
            let Some(next) = missing.first() else {
                break;
            };
            if refused_cut == Some(next.index.get()) {
                if !repair.is_owner {
                    return Err(Halt::WaitsForOwner);
                }
                return Err(SyncError::RelayFault(format!(
                    "the relay refuses roster entry {}, a cut this device verified",
                    next.index
                ))
                .into());
            }
            let mut devices: Vec<DeviceId> = Vec::new();
            for entry in missing {
                if !devices.contains(&entry.device)
                    && !(target.owner == self.account_id && entry.device == self.device_id)
                {
                    devices.push(entry.device);
                }
            }
            for device in devices {
                let device = tracker_core::DeviceId::from_bytes(*device.as_bytes());
                match self.register_device(owner, device)? {
                    Registration::Present => {}
                    Registration::Registered => repair.devices_registered.push(RegisteredDevice {
                        account: owner,
                        device,
                    }),
                    Registration::Unreachable => return Err(Halt::WaitsForOwner),
                }
            }
            let path = target.path();
            for entry in missing {
                let record = entry.record().map_err(|_| {
                    SyncError::InvalidResponse("a stored roster entry is not valid".to_owned())
                })?;
                match record {
                    RosterRecord::Cut { epoch, .. } if repair.is_owner => {
                        if self.put_manifest(target, epoch)?
                            && !repair.manifests_restored.contains(&epoch)
                        {
                            repair.manifests_restored.push(epoch);
                        }
                    }
                    // As for a cut: the relay takes a device cut only with
                    // its manifest, which only the owner puts before it.
                    RosterRecord::DeviceCut {
                        account_id,
                        device_id,
                        ..
                    } if repair.is_owner => {
                        let restored = DeviceCutRef {
                            account: Account::from_bytes(*account_id.as_bytes()),
                            device: tracker_core::DeviceId::from_bytes(*device_id.as_bytes()),
                        };
                        if self.put_device_cut_manifest(target, account_id, device_id)?
                            && !repair.device_cut_manifests_restored.contains(&restored)
                        {
                            repair.device_cut_manifests_restored.push(restored);
                        }
                    }
                    RosterRecord::Remove { new_epoch, .. }
                        if !returned && uncut == new_epoch.checked_sub(1) =>
                    {
                        self.return_closed_epoch(target, info, new_epoch - 1, repair)?;
                        returned = true;
                    }
                    _ => {}
                }
                let if_head = Sequence::new(entry.index.get() - 1).ok_or_else(|| {
                    SyncError::InvalidResponse("a stored roster index is not valid".to_owned())
                })?;
                // A cut and a device cut go back `returned`: the removed
                // member or device may have pushed to the restored relay,
                // and the verified manifest rightly lacks what it pushed.
                let push = RosterPush {
                    entry: entry.clone(),
                    if_head,
                    returned: matches!(
                        record,
                        RosterRecord::Cut { .. } | RosterRecord::DeviceCut { .. }
                    ),
                };
                match self.authorized(|token| {
                    self.relay.post::<_, RosterEntry>(&path, &push, Some(token))
                }) {
                    Ok(held) if held == *entry => {
                        repair.roster_entries_restored.push(entry.index.get());
                    }
                    Ok(_) => {
                        return Err(SyncError::RelayFault(
                            "the relay answered a roster entry with another one".to_owned(),
                        )
                        .into());
                    }
                    // Someone else returned entries meanwhile, or the relay
                    // lacks the manifest of this cut: read again.
                    Err(SyncError::Rejected {
                        code: ErrorCode::HeadChanged,
                        ..
                    }) => {
                        if matches!(
                            record,
                            RosterRecord::Cut { .. } | RosterRecord::DeviceCut { .. }
                        ) {
                            refused_cut = Some(entry.index.get());
                        }
                        continue 'read;
                    }
                    // Not in scope: this account is not on what the relay
                    // holds, and the entry does not add it.
                    Err(SyncError::Rejected {
                        code: ErrorCode::NotFound,
                        ..
                    }) => return Err(Halt::WaitsForOwner),
                    Err(error) => return Err(error.into()),
                }
            }
            break;
        }
        match self.sync_roster(target) {
            Ok(_) => Ok(()),
            Err(RosterError::Fault(fault)) => Err(roster_fault(fault).into()),
            Err(RosterError::Sync(error)) => Err(error.into()),
        }
    }

    /// The roster the relay holds, as it is: empty if the relay answers that
    /// there is none, or that this account may not read it.
    fn relay_roster(&self, target: &RosterTarget) -> Result<Vec<RosterEntry>, SyncError> {
        let mut entries: Vec<RosterEntry> = Vec::new();
        loop {
            let path = format!("{}?after={}&limit={PAGE}", target.path(), entries.len());
            let pull: RosterPull = match self.authorized(|token| self.relay.get(&path, Some(token)))
            {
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
                        "the relay's roster page skips entries".to_owned(),
                    ));
                }
                entries.push(entry);
            }
            if entries.len() as u64 >= pull.head.get() {
                return Ok(entries);
            }
        }
    }

    /// Registers a device the relay has forgotten, from the record stored
    /// when its certificate was verified. Any device of this account, or of
    /// an account the relay lists as a co-member, may be registered: a
    /// certificate proves itself.
    fn register_device(
        &self,
        account: Account,
        device: tracker_core::DeviceId,
    ) -> Result<Registration, SyncError> {
        let wire_account = tracker_proto::SyncAccountId::from_bytes(*account.as_bytes());
        let wire_device = DeviceId::from_bytes(*device.as_bytes());
        let record = self.store.device_record(account, device)?;
        let path = format!("/v1/accounts/{wire_account}/devices/{wire_device}");
        match self.authorized(|token| self.relay.get::<Device>(&path, Some(token))) {
            Ok(listed) => {
                if listed.device_id != wire_device
                    || record
                        .is_some_and(|record| record.device_key != *listed.device_key.as_bytes())
                {
                    return Err(SyncError::RelayFault(
                        "the relay holds another key for a device that this device stored"
                            .to_owned(),
                    ));
                }
                Ok(Registration::Present)
            }
            Err(SyncError::Rejected {
                code: ErrorCode::NotFound,
                ..
            }) => {
                let Some(record) = record else {
                    return Ok(Registration::Unreachable);
                };
                let body = tracker_proto::DeviceRecord {
                    device: Device {
                        device_id: wire_device,
                        device_key: tracker_proto::DeviceKey::from_bytes(record.device_key),
                        certificate: tracker_proto::Certificate::from_bytes(record.certificate),
                    },
                };
                let path = format!("/v1/accounts/{wire_account}/devices");
                match self
                    .authorized(|token| self.relay.post::<_, Device>(&path, &body, Some(token)))
                {
                    Ok(listed) if listed == body.device => {
                        // A lookup that found nothing must not stand.
                        self.roster_devices
                            .borrow_mut()
                            .remove(&(wire_account, wire_device));
                        Ok(Registration::Registered)
                    }
                    Ok(_) => Err(SyncError::RelayFault(
                        "the relay answered a device registration with another device".to_owned(),
                    )),
                    Err(SyncError::Rejected {
                        code: ErrorCode::NotFound | ErrorCode::IdentityConflict,
                        ..
                    }) => Ok(Registration::Unreachable),
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// Uploads kept envelopes unchanged, in one push. One the relay refuses
    /// as invalid is reported as unrecoverable and the rest go again; one
    /// whose op ID the relay holds otherwise was displaced.
    fn upload_kept(
        &mut self,
        target: &RosterTarget,
        path: &str,
        mut batch: Vec<(OpId, Envelope)>,
        repair: &mut SharedRepair,
    ) -> Result<(), SyncError> {
        while !batch.is_empty() {
            let push = Push {
                envelopes: batch.iter().map(|(_, envelope)| envelope.clone()).collect(),
                if_head: None,
            };
            match self
                .authorized(|token| self.relay.post::<_, PushResult>(path, &push, Some(token)))
            {
                Ok(result) => {
                    if result.entries.len() != batch.len() {
                        return Err(SyncError::InvalidResponse(
                            "the push result has the wrong number of entries".to_owned(),
                        ));
                    }
                    self.record_pushed(
                        target.owner,
                        target.stream,
                        batch.iter().map(|(_, envelope)| envelope),
                        &result.entries,
                    )?;
                    for ((op, sent), entry) in batch.iter().zip(&result.entries) {
                        if entry.envelope == *sent {
                            repair.envelopes_uploaded.push(*op);
                        } else {
                            let by = self.envelope_signer(target, &entry.envelope)?;
                            repair.displaced.push(DisplacedOp { op: *op, by });
                        }
                    }
                    return Ok(());
                }
                Err(SyncError::Rejected {
                    code: ErrorCode::InvalidEnvelope,
                    index: Some(index),
                    ..
                }) if usize::try_from(index).is_ok_and(|index| index < batch.len()) => {
                    let (op, _) = batch.remove(usize::try_from(index).unwrap_or_default());
                    let signer = self.store.op_signer(op)?.map(|signer| signer.account);
                    repair.unrecoverable.push(UnrecoverableOp { op, signer });
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// The account that signed a relayed envelope, if one is known.
    fn envelope_signer(
        &mut self,
        target: &RosterTarget,
        envelope: &Envelope,
    ) -> Result<Option<Account>, SyncError> {
        let Ok(header) = place(envelope, target.owner, target.stream, false) else {
            return Ok(None);
        };
        match self.roster_signer(target, envelope, &header) {
            Ok(Signers::Own) => Ok(Some(Account::from_bytes(*self.account_id.as_bytes()))),
            Ok(Signers::Roster { accounts, .. }) => Ok(match accounts.as_slice() {
                [account] => Some(Account::from_bytes(*account.account_id.as_bytes())),
                _ => None,
            }),
            Err(
                SyncError::RelayFault(_)
                | SyncError::DeviceCutUnreadable
                | SyncError::DeviceRemovalUnreadable,
            ) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Posts again, from their persisted sealed bytes, the invitations to
    /// this project that were sealed and not accepted: the relay may have
    /// lost them, and the sender cannot read the invitee's mailbox. An
    /// invitee the relay does not know waits for its own repair.
    fn repost_invitations(
        &mut self,
        target: &RosterTarget,
        repair: &mut SharedRepair,
        waiting: &mut BTreeMap<Account, WaitingAccount>,
    ) -> Result<(), SyncError> {
        let view = self.store.load_summary()?;
        for invitation in self.store.outgoing_invitations()? {
            if invitation.project != target.project_id()
                || invitation.step < InvitationStep::Sealed
                || view
                    .people
                    .get(&(invitation.project, invitation.person))
                    .is_some_and(|person| person.accepted.is_some())
            {
                continue;
            }
            match self.post_invitation(&invitation) {
                Ok(()) => {
                    if invitation.step == InvitationStep::Sealed {
                        self.store.mark_invitation_posted(&invitation.invite_id)?;
                    }
                    repair.invitations_reposted.push(invitation.recipient);
                }
                Err(SharingError::Sync(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                })) => wait_for(waiting, invitation.recipient).invitations += 1,
                Err(error) => return Err(sync_error(error)),
            }
        }
        Ok(())
    }
}

fn wait_for(
    waiting: &mut BTreeMap<Account, WaitingAccount>,
    account: Account,
) -> &mut WaitingAccount {
    waiting.entry(account).or_insert(WaitingAccount {
        account,
        envelopes: 0,
        invitations: 0,
        key_updates: 0,
    })
}

fn sync_error(error: SharingError) -> SyncError {
    match error {
        SharingError::Sync(error) => error,
        other => SyncError::RelayFault(other.to_string()),
    }
}

/// The path of the manifest of a device cut of the target's stream.
fn device_cut_path(
    target: &RosterTarget,
    account: tracker_proto::SyncAccountId,
    device: DeviceId,
) -> String {
    format!(
        "/v1/accounts/{}/streams/{}/device-cuts/{account}/{device}",
        target.owner, target.stream
    )
}

/// The path of the manifest of a cut of the target's stream.
fn cut_path(target: &RosterTarget, epoch: u32) -> String {
    format!(
        "/v1/accounts/{}/streams/{}/cuts/{epoch}",
        target.owner, target.stream
    )
}
