//! `tracker sync repair` with shared projects (docs/sync-wire-protocol.md,
//! "Repair with shared projects"; docs/sync-encryption.md, "Kept envelopes
//! and repair"; sharing design §6.6).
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

use std::collections::{BTreeMap, HashMap, HashSet};

use tracker_core::{Op, OpId, ProjectId};
use tracker_crypto::{KemAlgorithm, SecureRandom};
use tracker_proto::{
    Device, DeviceId, Envelope, ErrorCode, Info, Push, PushResult, RosterEntry, RosterPull,
    RosterPush, Sequence, from_json,
};
use tracker_store::InvitationStep;

use super::{
    KEYRING_ATTEMPTS, PAGE, PullReport, SKEW_LIMIT_MS, Seen, SyncEngine, batches, parse_envelope,
    place,
    roster::{RosterError, RosterTarget, Signers, roster_fault},
};
use crate::{SharingError, SyncError, Transport};

type Account = tracker_core::SyncAccountId;

/// What `repair_with_report` did, for the CLI to print.
#[derive(Debug, Default)]
pub struct RepairReport {
    /// The relay held no key bundle for this account, so it was published
    /// again.
    pub bundle_published: bool,
    /// Each shared project this account syncs, own or joined.
    pub projects: Vec<SharedRepair>,
}

impl RepairReport {
    /// The shared projects that repair skipped: they wait for their owner's
    /// repair, or stopped on a relay fault. `tracker sync repair` exits
    /// non-zero while there is one.
    pub fn skipped(&self) -> Vec<ProjectId> {
        self.projects
            .iter()
            .filter(|project| !matches!(project.outcome, SharedRepairOutcome::Repaired))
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
    /// Ops whose kept envelope was uploaded unchanged.
    pub envelopes_uploaded: Vec<OpId>,
    /// This account's own ops with no kept envelope, sealed again and
    /// uploaded: only on the owner's devices.
    pub ops_sealed: Vec<OpId>,
    /// Recipients of invitations not yet accepted, posted again.
    pub invitations_reposted: Vec<Account>,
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
    /// A relay fault stops the project: a roster entry that conflicts with
    /// a verified one, or a stream that is not authentic.
    Stopped(SyncError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegisteredDevice {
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
}

/// Why one project's repair stops before its end.
enum Halt {
    WaitsForOwner,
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
        self.repair_keyring(random)?;
        let mut report = RepairReport {
            bundle_published: self.republish_bundle(random)?,
            projects: Vec::new(),
        };
        self.repair_personal(now)?;
        let targets = self.synced_roster_targets();
        if !targets.is_empty() {
            let info: Info = self.relay.get("/v1/info", None)?;
            for target in targets {
                let repaired = self.repair_shared(&target, &info, now)?;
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
                Err(
                    error @ (SyncError::RelayFault(_)
                    | SyncError::RelayBehind
                    | SyncError::Keyring(_)),
                ) => {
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
        now: u64,
    ) -> Result<SharedRepair, SyncError> {
        let mut repair = SharedRepair {
            project: target.project_id(),
            owner: target.core_owner(),
            is_owner: target.owner == self.account_id,
            outcome: SharedRepairOutcome::Repaired,
            devices_registered: Vec::new(),
            roster_entries_restored: Vec::new(),
            envelopes_uploaded: Vec::new(),
            ops_sealed: Vec::new(),
            invitations_reposted: Vec::new(),
            displaced: Vec::new(),
            unrecoverable: Vec::new(),
            waiting: Vec::new(),
        };
        let mut waiting = BTreeMap::new();
        let result = self.repair_shared_steps(target, info, now, &mut repair, &mut waiting);
        repair.waiting = waiting.into_values().collect();
        match result {
            Ok(()) => {}
            Err(Halt::WaitsForOwner) => repair.outcome = SharedRepairOutcome::WaitsForOwner,
            Err(Halt::Sync(
                error @ (SyncError::RelayFault(_) | SyncError::RelayBehind | SyncError::Keyring(_)),
            )) => repair.outcome = SharedRepairOutcome::Stopped(error),
            Err(Halt::Sync(error)) => return Err(error),
        }
        Ok(repair)
    }

    fn repair_shared_steps(
        &mut self,
        target: &RosterTarget,
        info: &Info,
        now: u64,
        repair: &mut SharedRepair,
        waiting: &mut BTreeMap<Account, WaitingAccount>,
    ) -> Result<(), Halt> {
        // Step 1: the roster, which the authorship rules need for the rest.
        self.restore_roster(target, repair)?;
        let project = target.project;
        let route = self.route(&project).ok_or_else(|| {
            SyncError::Keyring("a shared project's stream is not mapped".to_owned())
        })?;
        let stream = *target.stream.as_bytes();
        let me = Account::from_bytes(*self.account_id.as_bytes());
        let this_device = tracker_core::DeviceId::from_bytes(*self.device_id.as_bytes());

        // Step 2: the devices that signed what this device holds.
        let mut signers = Vec::new();
        for (op, _) in self.store.kept_envelopes(&stream)? {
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
                Registration::Registered => repair
                    .devices_registered
                    .push(RegisteredDevice { account, device }),
                Registration::Unreachable => {
                    unreachable.insert((account, device));
                }
            }
        }

        // The stream, from the start.
        self.store.reset_stream_cursor(&stream)?;
        let mut seen = Seen::default();
        self.pull_project(project, now, &mut PullReport::default(), Some(&mut seen))?;
        repair.displaced.extend(
            seen.conflicts
                .iter()
                .map(|&(op, by)| DisplacedOp { op, by }),
        );

        // Kept envelopes the relay did not return, in log order.
        let mut ops: Vec<Op> = self
            .store
            .all_ops()?
            .into_iter()
            .filter(|op| *op.project.as_bytes() == project)
            .collect();
        ops.sort_by_key(|op| (op.hlc, op.id));
        let order: HashMap<OpId, usize> = ops
            .iter()
            .enumerate()
            .map(|(index, op)| (op.id, index))
            .collect();
        let mut kept = self
            .store
            .kept_envelopes(&stream)?
            .into_iter()
            .map(|(op, json)| Ok((op, parse_envelope(&json)?)))
            .collect::<Result<Vec<(OpId, Envelope)>, SyncError>>()?;
        kept.sort_by_key(|(op, _)| (order.get(op).copied().unwrap_or(usize::MAX), *op));
        let mut upload = Vec::new();
        for (op, envelope) in kept {
            if seen.ops.contains(envelope.op_id.as_bytes()) {
                continue;
            }
            if let Some(signer) = self.store.op_signer(op)?
                && unreachable.contains(&(signer.account, signer.device))
            {
                wait_for(waiting, signer.account).envelopes += 1;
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
        }
        Ok(())
    }

    /// Returns to the relay the verified roster entries it lacks, unchanged
    /// and in order, after registering the owner's devices that signed them,
    /// then verifies the roster. A relay entry that differs from a verified
    /// one stops the project; a roster this device may not append to, or an
    /// owner's device it may not register, waits for the owner.
    fn restore_roster(
        &mut self,
        target: &RosterTarget,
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
            if missing.is_empty() {
                break;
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
                let if_head = Sequence::new(entry.index.get() - 1).ok_or_else(|| {
                    SyncError::InvalidResponse("a stored roster index is not valid".to_owned())
                })?;
                let push = RosterPush {
                    entry: entry.clone(),
                    if_head,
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
                    // Someone else returned entries meanwhile: read again.
                    Err(SyncError::Rejected {
                        code: ErrorCode::HeadChanged,
                        ..
                    }) => continue 'read,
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
            Err(SyncError::RelayFault(_)) => Ok(None),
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
    })
}

fn sync_error(error: SharingError) -> SyncError {
    match error {
        SharingError::Sync(error) => error,
        other => SyncError::RelayFault(other.to_string()),
    }
}
