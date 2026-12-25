//! The sync engine: pushes the outbox and pulls each stream through the relay,
//! encrypting, signing and verifying envelopes, applying pulled ops through the
//! same fold, and repairing a relay that lost data.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
};

use tracker_core::{
    AccountId, ActorId, Adoption, HlcClock, Op, OpId, OpMeta, ProjectId, adopt_account,
    default_project, reassign_tasks,
};
use tracker_crypto::{
    KeyEpoch, KeyringRecord, ProjectKey, ProjectOpIdKey, SecureRandom, random_bytes,
    verify_signature,
};
use tracker_proto::{
    Action, AuthProof, ChallengeRequest, ChallengeResponse, Ciphertext, Device, DeviceId,
    DeviceKey, DeviceList, DeviceListChain, Envelope, EnvelopeHeader, EnvelopeSignature, ErrorCode,
    Info, Origin, Proof, Pull, Push, PushResult, Sequence, Session, SessionRequest, SessionToken,
    StreamId, SyncAccountId, WireOpId, device_certificate_frame, from_json,
};
use tracker_store::{
    Enrollment, EnrollmentState, KeyringEntry, Pulled, PulledRecord, Signer, Store, StreamCursor,
    StreamKind,
};

use crate::{
    DeviceSecrets, SecretStore, SyncError, Transport, keyring::KeyringState, lock::SyncLock,
    relay::Relay,
};

#[cfg(feature = "sharing")]
mod authorship;
#[cfg(feature = "sharing")]
mod device_cuts;
mod device_list;
mod envelope_digests;
#[cfg(feature = "sharing")]
mod invite;
#[cfg(feature = "sharing")]
mod membership;
#[cfg(feature = "sharing")]
mod removal;
#[cfg(feature = "sharing")]
mod remove;
mod remove_device;
#[cfg(feature = "sharing")]
mod repair;
mod repair_device_list;
#[cfg(feature = "sharing")]
mod roster;
#[cfg(feature = "sharing")]
mod sharing;

#[cfg(feature = "sharing")]
pub use invite::{
    InvitationOutcome, PendingInvitation, ProjectRoster, RosterPerson, SharingReport,
};
#[cfg(feature = "sharing")]
pub use membership::{
    AcceptError, Accepted, InvitationRef, InvitationSummary, Left, ReceivedInvitation, SenderCheck,
};
#[cfg(feature = "sharing")]
pub use removal::KeyUpdateFault;
#[cfg(feature = "sharing")]
pub use remove::RemovalOutcome;
pub use remove_device::{DeviceChanges, DeviceRemoval, Retirement};
#[cfg(feature = "sharing")]
pub use repair::{
    DeviceCutRef, DisplacedOp, RegisteredDevice, RepairReport, SharedRepair, SharedRepairOutcome,
    UnrecoverableOp, WaitingAccount,
};
pub use repair_device_list::DeviceListRepair;
#[cfg(feature = "sharing")]
pub use repair_device_list::{AccountListOutcome, AccountListRepair};
#[cfg(feature = "sharing")]
pub use roster::RosterFault;
#[cfg(feature = "sharing")]
pub use sharing::{BundleError, PublishedBundle, SharingError, VerifiedBundle};

/// What a push did. Ops over the relay's size limit stay in the outbox, and
/// ops in conflict are no longer retried.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushReport {
    pub pushed: usize,
    /// Ops whose sealed size is over `limit`. Only a higher relay limit
    /// sends them: editing the task adds an op but leaves these waiting.
    pub too_large: Vec<TooLarge>,
    /// The relay's `max_ciphertext_bytes`, or 0 if push did not ask.
    pub limit: u64,
    pub conflicts: Vec<OpId>,
    /// Ops of a shared project that this account may not write: another
    /// person's actor in a project it joined, a kind only the owner writes,
    /// or a `member.set` for another person. Every other device would reject
    /// them, so they leave the outbox unsent, as an op in conflict does, and
    /// only the push that refused them reports them. They stay in the log,
    /// which is append-only, so this device shows them until a newer op
    /// replaces them.
    pub refused: Vec<OpId>,
    /// Shared project streams not pushed because their roster has a fault.
    pub stopped: Vec<StreamId>,
}

impl PushReport {
    /// Adds what a later push in the same sync did. Ops too large for the
    /// relay stay in the outbox, so they are what the later push found.
    #[cfg(feature = "sharing")]
    pub(crate) fn add(&mut self, later: Self) {
        self.pushed += later.pushed;
        self.limit = later.limit;
        self.too_large = later.too_large;
        self.conflicts.extend(later.conflicts);
        self.refused.extend(later.refused);
        for stream in later.stopped {
            if !self.stopped.contains(&stream) {
                self.stopped.push(stream);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLarge {
    pub op: OpId,
    /// Sealed size in bytes.
    pub bytes: u64,
}

/// What a pull did. Faults name streams that stopped; rejected records and
/// conflicts were kept and their streams went on.
#[derive(Debug, Default)]
pub struct PullReport {
    pub applied: usize,
    /// Ops held because their clock is more than a day ahead.
    pub quarantined: usize,
    /// Held ops applied now that local time has caught up.
    pub released: usize,
    pub rejected: usize,
    pub conflicts: Vec<OpId>,
    pub faults: Vec<(StreamId, SyncError)>,
}

/// How far ahead of local time a remote op may be before it is held (§6.1).
pub const SKEW_LIMIT_MS: u64 = 24 * 60 * 60 * 1000;

/// How many times one sync proposes keyring records after losing a race.
const KEYRING_ATTEMPTS: usize = 8;
const PAGE: u32 = 256;

/// A signed-in session, and the device it belongs to.
#[derive(Clone, Copy)]
pub(crate) struct DeviceSession {
    device_key: [u8; 32],
    token: SessionToken,
}

/// Syncs one enrolled store. Only one engine runs per store at a time.
pub struct SyncEngine<'a, T: ?Sized> {
    store: &'a mut Store,
    relay: Relay<'a, T>,
    origin: Origin,
    enrollment: Enrollment,
    account_id: SyncAccountId,
    keyring_stream: StreamId,
    device_id: DeviceId,
    secrets: DeviceSecrets,
    keyring: KeyringState,
    /// The account's verified device list; `None` while it has none, so that
    /// the rules from before device lists hold.
    device_list: Option<DeviceListChain>,
    /// Device keys whose certificates were checked against the account key.
    devices: RefCell<HashMap<DeviceId, DeviceKey>>,
    /// Devices of roster accounts, by account and device ID, never by
    /// device ID alone; `None` for one the relay does not hold.
    #[cfg(feature = "sharing")]
    roster_devices: RefCell<HashMap<(SyncAccountId, DeviceId), Option<DeviceKey>>>,
    /// Each shared project's roster as this engine read it: `None` if it
    /// verified, else its fault, which stops the project's stream.
    #[cfg(feature = "sharing")]
    roster_checks: HashMap<[u8; 16], Option<RosterFault>>,
    /// Other accounts' device lists and device cuts in shared projects.
    #[cfg(feature = "sharing")]
    device_cuts: device_cuts::DeviceCuts,
    /// Applied ops that a newly verified cut or device manifest rejected
    /// since the last pull report, which counts them.
    cut_rejected: usize,
    session: RefCell<Option<SessionToken>>,
    _lock: SyncLock,
}

impl<'a, T: Transport + ?Sized> SyncEngine<'a, T> {
    pub fn open(
        store: &'a mut Store,
        transport: &'a T,
        secrets: &dyn SecretStore,
    ) -> Result<Self, SyncError> {
        let lock = SyncLock::acquire(store.path())?;
        transport.close_idle_connections();
        let enrollment = store
            .enrollment()?
            .filter(|enrollment| enrollment.state == EnrollmentState::Enrolled)
            .ok_or(SyncError::NotEnrolled)?;
        let secrets = secrets.load()?.ok_or(SyncError::SecretsMissing)?;
        if secrets.device.public() != enrollment.device_key {
            return Err(SyncError::SecretsMissing);
        }
        let (_, device) = store.local_identity()?.ok_or(SyncError::NotEnrolled)?;
        let origin = enrollment.relay.parse().map_err(|_| {
            SyncError::InvalidResponse("the recorded relay origin is invalid".to_owned())
        })?;
        let account_id = SyncAccountId::from_bytes(enrollment.account_id);
        let keyring_stream = StreamId::from_bytes(enrollment.keyring_stream);
        let device_list = device_list::stored_device_list(
            store,
            tracker_proto::AccountKey::from_bytes(enrollment.account_key),
        )?;
        let keyring = keyring_state(
            store,
            &secrets,
            account_id,
            enrollment.keyring_stream,
            device_list.as_ref(),
        )?;
        let mut devices = HashMap::new();
        devices.insert(
            DeviceId::from_bytes(*device.as_bytes()),
            DeviceKey::from_bytes(enrollment.device_key),
        );
        Ok(Self {
            store,
            relay: Relay { transport },
            origin,
            account_id,
            keyring_stream,
            device_id: DeviceId::from_bytes(*device.as_bytes()),
            enrollment,
            secrets,
            keyring,
            device_list,
            devices: RefCell::new(devices),
            #[cfg(feature = "sharing")]
            roster_devices: RefCell::new(HashMap::new()),
            #[cfg(feature = "sharing")]
            roster_checks: HashMap::new(),
            #[cfg(feature = "sharing")]
            device_cuts: device_cuts::DeviceCuts::default(),
            cut_rejected: 0,
            session: RefCell::new(None),
            _lock: lock,
        })
    }

    /// Continues a session from an earlier engine, if it is this device's.
    /// If the session has ended, the engine signs in again.
    pub(crate) fn resume_session(&self, session: Option<DeviceSession>) {
        *self.session.borrow_mut() = session
            .filter(|session| session.device_key == self.enrollment.device_key)
            .map(|session| session.token);
    }

    /// The current session, for a later engine to continue.
    pub(crate) fn session(&self) -> Option<DeviceSession> {
        let token = *self.session.borrow();
        token.map(|token| DeviceSession {
            device_key: self.enrollment.device_key,
            token,
        })
    }

    /// Opens the engine against a relay at another origin, for
    /// `tracker sync repair --relay`. The store switches to it only after a
    /// repair there succeeds.
    pub fn open_at(
        store: &'a mut Store,
        transport: &'a T,
        secrets: &dyn SecretStore,
        origin: Origin,
    ) -> Result<Self, SyncError> {
        let mut engine = Self::open(store, transport, secrets)?;
        engine.origin = origin;
        Ok(engine)
    }

    /// Restores what the relay lost, as after a restore from an older backup
    /// (docs/sync-wire-protocol.md, "Relay restore and repair"): registers
    /// this device or account again if needed, re-appends keyring records the
    /// relay lost, pulls every project stream from the start, and pushes every
    /// op in the local log. Each step is idempotent, so an interrupted repair
    /// can run again. Local history is never deleted. On success, a store
    /// opened with `open_at` switches to the new relay.
    #[cfg(not(feature = "sharing"))]
    pub fn repair(
        &mut self,
        invite: Option<tracker_proto::InviteCode>,
        random: &mut impl SecureRandom,
        now: u64,
    ) -> Result<(), SyncError> {
        self.ensure_registered(invite)?;
        self.repair_device_list()?;
        self.repair_keyring(random)?;
        let streams: Vec<[u8; 32]> = self
            .keyring
            .projects()
            .filter_map(|project| self.keyring.latest(project).map(|(stream, _, _)| stream))
            .collect();
        for stream in &streams {
            self.store.reset_stream_cursor(stream)?;
        }
        let pulled = self.pull(now)?;
        if let Some((_, error)) = pulled.faults.into_iter().next() {
            return Err(error);
        }
        self.store.requeue_log()?;
        self.push(random)?;
        if self.origin.as_str() != self.enrollment.relay {
            self.store.set_enrollment_relay(self.origin.as_str())?;
        }
        self.store.record_sync_success(now)?;
        Ok(())
    }

    /// Signs in, registering this device again, or the whole account, if the
    /// relay no longer knows it. Both use only stored keys, not the phrase.
    fn ensure_registered(
        &self,
        invite: Option<tracker_proto::InviteCode>,
    ) -> Result<(), SyncError> {
        let unknown = |error: &SyncError| {
            matches!(
                error,
                SyncError::Rejected {
                    code: ErrorCode::NotFound | ErrorCode::InvalidProof | ErrorCode::InvalidToken,
                    ..
                }
            )
        };
        match self.sign_in() {
            Ok(_) => return Ok(()),
            Err(error) if unknown(&error) => {}
            Err(error) => return Err(error),
        }
        match self.register(Action::Join, None) {
            Ok(()) => Ok(()),
            Err(error) if unknown(&error) => self.register(Action::Create, invite),
            Err(error) => Err(error),
        }
    }

    fn register(
        &self,
        action: Action,
        invite: Option<tracker_proto::InviteCode>,
    ) -> Result<(), SyncError> {
        let device_key = DeviceKey::from_bytes(self.enrollment.device_key);
        let certificate = tracker_proto::Certificate::from_bytes(self.enrollment.certificate);
        let challenge: ChallengeResponse = self.relay.post(
            "/v1/challenges",
            &ChallengeRequest {
                action,
                account_id: self.account_id,
                device_id: self.device_id,
                device_key,
            },
            None,
        )?;
        let proof = Proof::from_bytes(
            self.secrets.device.sign(
                &AuthProof {
                    action,
                    origin: &self.origin,
                    account: self.account_id,
                    device: self.device_id,
                    device_key,
                    challenge: challenge.challenge,
                }
                .frame(),
            ),
        );
        let registered: tracker_proto::Account = if action == Action::Create {
            self.relay.post(
                "/v1/accounts",
                &tracker_proto::CreateAccount {
                    challenge: challenge.challenge,
                    proof,
                    account_key: tracker_proto::AccountKey::from_bytes(self.enrollment.account_key),
                    certificate,
                    invite_code: invite,
                },
                None,
            )?
        } else {
            self.relay.post(
                "/v1/devices",
                &tracker_proto::JoinDevice {
                    challenge: challenge.challenge,
                    proof,
                    certificate,
                },
                None,
            )?
        };
        if registered.account_id != self.account_id
            || registered.keyring_stream != self.keyring_stream
        {
            return Err(SyncError::IdentityMismatch);
        }
        Ok(())
    }

    /// Makes the relay's keyring hold every record this store has confirmed,
    /// re-appending lost ones in their original order, then takes the
    /// relay's keyring as the local copy.
    fn repair_keyring(&mut self, random: &mut impl SecureRandom) -> Result<(), SyncError> {
        let local: Vec<(KeyringEntry, KeyringRecord)> = {
            let mut entries: Vec<KeyringEntry> = self
                .store
                .keyring_entries()?
                .into_iter()
                .filter(|entry| entry.seq.is_some())
                .collect();
            entries.sort_by_key(|entry| entry.seq);
            let mut local = Vec::with_capacity(entries.len());
            for entry in entries {
                // A record kept as rejected does not go back: sealed again by
                // this device, it would count everywhere.
                let envelope = parse_envelope(&entry.envelope)?;
                if device_list::rejected_by_manifest(
                    self.store,
                    self.device_list.as_ref(),
                    self.account_id,
                    &envelope,
                )? {
                    continue;
                }
                let record = open_keyring_entry(&self.secrets, self.account_id, &entry)?;
                local.push((entry, record));
            }
            local
        };
        for _ in 0..KEYRING_ATTEMPTS {
            let (relayed, state, head) = self.read_whole_keyring()?;
            let mut state = state;
            let mut missing = Vec::new();
            for (entry, record) in &local {
                match relayed
                    .iter()
                    .find(|(stored, _)| stored.record_id == entry.record_id)
                {
                    Some((_, theirs)) if theirs.encode() == record.encode() => {}
                    Some(_) => {
                        return Err(SyncError::Keyring(
                            "the relay holds another record with a local record's ID".to_owned(),
                        ));
                    }
                    None => {
                        state.apply(copy_record(record)?).map_err(|conflict| {
                            SyncError::Keyring(format!("cannot repair the keyring: {conflict}"))
                        })?;
                        missing.push((entry.record_id, copy_record(record)?));
                    }
                }
            }
            if missing.is_empty() {
                let last = relayed
                    .last()
                    .map(|(entry, _)| (entry.seq.unwrap_or(0), entry.record_id));
                let cursor = StreamCursor {
                    stream: *self.keyring_stream.as_bytes(),
                    kind: StreamKind::Keyring,
                    seq: last.map_or(0, |(seq, _)| seq),
                    op: last.map(|(_, id)| id),
                };
                let entries: Vec<KeyringEntry> =
                    relayed.into_iter().map(|(entry, _)| entry).collect();
                self.record_keyring_entries(&entries)?;
                self.store.replace_keyring(&entries, &cursor)?;
                self.keyring = state;
                #[cfg(feature = "sharing")]
                self.replace_shared_projects()?;
                return Ok(());
            }
            let mut head = head;
            for (record_id, record) in missing {
                let envelope =
                    self.seal_keyring_record(&record, WireOpId::from_bytes(record_id), random)?;
                let push = Push {
                    envelopes: vec![envelope],
                    if_head: Some(
                        Sequence::new(head)
                            .ok_or(SyncError::Keyring("head out of range".to_owned()))?,
                    ),
                };
                let path = format!("/v1/streams/{}/ops", self.keyring_stream);
                match self
                    .authorized(|token| self.relay.post::<_, PushResult>(&path, &push, Some(token)))
                {
                    Ok(result) => {
                        self.record_pushed(
                            self.account_id,
                            self.keyring_stream,
                            &push.envelopes,
                            &result.entries,
                        )?;
                        if let Some(entry) = result.entries.first() {
                            head = entry.seq.get();
                        }
                    }
                    // Another device appended; read the keyring again.
                    Err(SyncError::Rejected {
                        code: ErrorCode::HeadChanged,
                        ..
                    }) => break,
                    Err(error) => return Err(error),
                }
            }
        }
        Err(SyncError::Busy)
    }

    /// The relay's whole keyring, verified and opened, with the rules applied
    /// in order, and its head.
    #[expect(clippy::type_complexity, reason = "a private helper's tuple")]
    fn read_whole_keyring(
        &self,
    ) -> Result<(Vec<(KeyringEntry, KeyringRecord)>, KeyringState, u64), SyncError> {
        let stream = self.keyring_stream;
        let mut state = KeyringState::new(*stream.as_bytes());
        let mut entries = Vec::new();
        let mut cursor = StreamCursor {
            stream: *stream.as_bytes(),
            kind: StreamKind::Keyring,
            seq: 0,
            op: None,
        };
        loop {
            let Some(pull) = self.fetch_page(&stream, &cursor)? else {
                return Ok((entries, state, 0));
            };
            for entry in &pull.entries {
                let header = self.verify_envelope(&entry.envelope, stream, true)?;
                let record = KeyringRecord::open(
                    &self.secrets.keyring_key,
                    &header.aad(),
                    entry.envelope.ciphertext.as_bytes(),
                )
                .map_err(|error| SyncError::Keyring(error.to_string()))?;
                if !device_list::rejected_by_manifest(
                    self.store,
                    self.device_list.as_ref(),
                    self.account_id,
                    &entry.envelope,
                )? {
                    state
                        .apply(copy_record(&record)?)
                        .map_err(|conflict| SyncError::Keyring(conflict.to_string()))?;
                }
                let json = serde_json::to_string(&entry.envelope)
                    .map_err(|error| SyncError::Keyring(error.to_string()))?;
                entries.push((
                    KeyringEntry {
                        record_id: *entry.envelope.op_id.as_bytes(),
                        seq: Some(entry.seq.get()),
                        envelope: json,
                    },
                    record,
                ));
            }
            match pull.entries.last() {
                Some(last) if last.seq != pull.head => {
                    cursor.seq = last.seq.get();
                    cursor.op = Some(*last.envelope.op_id.as_bytes());
                }
                _ => return Ok((entries, state, pull.head.get())),
            }
        }
    }

    /// The account's person ID and Inbox, once the keyring confirms them.
    pub fn keyring_identity(&self) -> Option<([u8; 16], [u8; 16])> {
        self.keyring.identity()
    }

    /// A project's stream and its key at `epoch`, once confirmed: an own
    /// project, or one shared with this account.
    pub fn project_key(
        &self,
        project: &[u8; 16],
        epoch: KeyEpoch,
    ) -> Option<([u8; 32], &ProjectKey)> {
        let (stream, _, _) = self.mapped(project)?;
        Some((stream, self.keyring.key(project, epoch)?))
    }

    pub fn latest_epoch(&self, project: &[u8; 16]) -> Option<KeyEpoch> {
        self.mapped(project).map(|(_, epoch, _)| epoch)
    }

    /// The stream, latest epoch and key that the keyring maps for a project,
    /// own or shared with this account, whether or not it syncs.
    fn mapped(&self, project: &[u8; 16]) -> Option<([u8; 32], KeyEpoch, &ProjectKey)> {
        let own = self.keyring.latest(project);
        #[cfg(feature = "sharing")]
        let own = own.or_else(|| self.keyring.joined_latest(project));
        own
    }

    /// Where a project syncs: an own project on this account's route, or a
    /// project shared with this account, while it has not left, on its
    /// owner's. `None` for a project that does not sync.
    fn route(&self, project: &[u8; 16]) -> Option<Route> {
        if let Some((stream, _, _)) = self.keyring.latest(project) {
            return Some(Route {
                owner: self.account_id,
                stream: StreamId::from_bytes(stream),
                joined: false,
            });
        }
        #[cfg(feature = "sharing")]
        if let Some((stream, _, _)) = self.keyring.joined_latest(project)
            && !self.keyring.has_left(project)
        {
            let owner = self
                .keyring
                .joined()
                .find(|(joined, _)| *joined == project)
                .map(|(_, joined)| joined.owner)?;
            return Some(Route {
                owner: SyncAccountId::from_bytes(owner),
                stream: StreamId::from_bytes(stream),
                joined: true,
            });
        }
        None
    }

    /// The projects that sync: own ones, then shared ones not left.
    fn synced_projects(&self) -> Vec<[u8; 16]> {
        let own = self.keyring.projects().copied();
        #[cfg(feature = "sharing")]
        let own = own.chain(
            self.keyring
                .joined()
                .map(|(project, _)| *project)
                .filter(|project| !self.keyring.has_left(project)),
        );
        own.collect()
    }

    /// The op-ID key of a project's stream: derived for an own project, from
    /// the type `04` record for a shared one.
    fn project_op_id_key(&self, project: &[u8; 16], route: &Route) -> Option<ProjectOpIdKey> {
        if !route.joined {
            return Some(self.secrets.op_id_key.for_stream(route.stream.as_bytes()));
        }
        #[cfg(feature = "sharing")]
        if let Some(key) = self.keyring.joined_op_id_key(project) {
            return Some(ProjectOpIdKey::from_bytes(*key.expose()));
        }
        let _ = project;
        None
    }

    /// Uploads the outbox. Ops wait until the keyring confirms the account
    /// identity and their project's key. Each op is sealed once and its
    /// envelope kept, so a retry after a lost response sends the same bytes.
    pub fn push(&mut self, random: &mut impl SecureRandom) -> Result<PushReport, SyncError> {
        let mut report = PushReport::default();
        if self.keyring.identity().is_none() {
            return Ok(report);
        }
        let info: Info = self.relay.get("/v1/info", None)?;
        report.limit = info.max_ciphertext_bytes;
        let (person, _) = self.keyring.identity().unwrap_or_default();
        let mut streams: BTreeMap<StreamId, (Route, Vec<(Op, Envelope)>)> = BTreeMap::new();
        #[cfg(feature = "sharing")]
        let mut others = Vec::new();
        for entry in self.store.outbox()? {
            let project = *entry.op.project.as_bytes();
            let Some(route) = self.route(&project) else {
                continue;
            };
            #[cfg(feature = "sharing")]
            let mut entry = entry;
            // Whether the relay accepted the op already, which only the kept
            // envelope of a shared project shows.
            #[cfg(feature = "sharing")]
            let mut accepted = false;
            // Before sealing, whatever wrote the op: a member's device never
            // seals another person's op, and no device uploads an op that
            // others would reject.
            #[cfg(feature = "sharing")]
            if self.roster_target(&project).is_some() {
                // Another account signed it, so it came from the relay, and
                // only an earlier repair queued it. It is never sealed here;
                // repair uploads its kept envelope instead.
                if self
                    .store
                    .op_signer(entry.op.id)?
                    .is_some_and(|signer| *signer.account.as_bytes() != *self.account_id.as_bytes())
                {
                    others.push(entry.op.id);
                    continue;
                }
                // An op already uploaded goes again as the envelope kept for
                // it, unchanged.
                if entry.envelope.is_none() {
                    entry.envelope = self.store.kept_envelope(entry.op.id)?;
                    accepted = entry.envelope.is_some();
                }
                match self.roster_gate(&project) {
                    Ok(()) => {}
                    Err(SyncError::RelayFault(_)) => {
                        if !report.stopped.contains(&route.stream) {
                            report.stopped.push(route.stream);
                        }
                        continue;
                    }
                    Err(error) => return Err(error),
                }
                // Removed from the project: its changes stay on this device.
                if self.is_removed(&project)? {
                    continue;
                }
                if !self.may_upload(&entry.op, &route) {
                    report.refused.push(entry.op.id);
                    continue;
                }
            }
            if route.joined && *entry.op.actor.as_bytes() != person {
                report.refused.push(entry.op.id);
                continue;
            }
            let stream = route.stream;
            #[cfg_attr(not(feature = "sharing"), allow(unused_mut))]
            let mut held = entry.envelope.as_deref().map(parse_envelope).transpose()?;
            // One sealed at an epoch closed since waits for the cut, then is
            // sealed again if the manifest lacks it; see `held_envelope`.
            #[cfg(feature = "sharing")]
            if let Some(envelope) = &held {
                match self.held_envelope(&project, envelope, accepted)? {
                    removal::Held::Push => {}
                    removal::Held::Wait => continue,
                    removal::Held::Reseal => held = None,
                }
            }
            let envelope = match held {
                Some(envelope) => envelope,
                None => {
                    #[cfg(feature = "sharing")]
                    let sealing = self.seal_key(&project)?;
                    #[cfg(not(feature = "sharing"))]
                    let sealing = self.mapped(&project).map(|(_, epoch, key)| (epoch, key));
                    let Some((epoch, key)) = sealing else {
                        continue;
                    };
                    let op_id_key = self.project_op_id_key(&project, &route).ok_or_else(|| {
                        SyncError::Keyring("a shared project's op-ID key is missing".to_owned())
                    })?;
                    let envelope =
                        self.seal_op(&entry.op, &route, &op_id_key, epoch, key, random)?;
                    let json = serde_json::to_string(&envelope)
                        .map_err(|error| SyncError::Keyring(error.to_string()))?;
                    self.store.set_outbox_envelope(entry.op.id, &json)?;
                    envelope
                }
            };
            let bytes = envelope.ciphertext.as_bytes().len() as u64;
            if bytes > info.max_ciphertext_bytes {
                report.too_large.push(TooLarge {
                    op: entry.op.id,
                    bytes,
                });
                continue;
            }
            streams
                .entry(stream)
                .or_insert_with(|| (route, Vec::new()))
                .1
                .push((entry.op, envelope));
        }
        #[cfg(feature = "sharing")]
        self.store.drop_from_outbox(&others)?;
        for op in &report.refused {
            self.store.mark_outbox_conflict(*op)?;
        }
        for (route, items) in streams.into_values() {
            for batch in batches(&items, &info) {
                // Never `if_head`: other people append to a shared stream.
                let push = Push {
                    envelopes: batch.iter().map(|(_, envelope)| envelope.clone()).collect(),
                    if_head: None,
                };
                let path = format!("{}/ops", self.stream_path(&route));
                let result: PushResult =
                    self.authorized(|token| self.relay.post(&path, &push, Some(token)))?;
                if result.entries.len() != batch.len() {
                    return Err(SyncError::InvalidResponse(
                        "the push result has the wrong number of entries".to_owned(),
                    ));
                }
                let mut acknowledged = Vec::new();
                let mut already_held = Vec::new();
                for ((op, sent), entry) in batch.iter().zip(&result.entries) {
                    if entry.envelope == *sent {
                        acknowledged.push(op.id);
                    } else if self.holds_same_op(&route, op, &entry.envelope)? {
                        let json = serde_json::to_string(&entry.envelope)
                            .map_err(|error| SyncError::Keyring(error.to_string()))?;
                        already_held.push((op.id, json));
                    } else {
                        self.store.mark_outbox_conflict(op.id)?;
                        report.conflicts.push(op.id);
                    }
                }
                self.record_pushed(
                    route.owner,
                    route.stream,
                    batch.iter().map(|(_, envelope)| envelope),
                    &result.entries,
                )?;
                report.pushed += acknowledged.len() + already_held.len();
                self.store.acknowledge(&acknowledged)?;
                self.store.acknowledge_held(&already_held)?;
            }
        }
        Ok(report)
    }

    /// Pulls every project stream the keyring maps and applies new ops
    /// through the fold, committing each page with its cursor. A stream whose
    /// records are not authentic, or whose key is missing, stops and is
    /// reported; the others go on. `now` is the receive time in Unix ms.
    pub fn pull(&mut self, now: u64) -> Result<PullReport, SyncError> {
        let mut report = PullReport {
            released: self.store.release_quarantine(now, SKEW_LIMIT_MS)?,
            ..PullReport::default()
        };
        // The store decides from this which pulled envelopes to keep.
        #[cfg(feature = "sharing")]
        self.replace_shared_projects()?;
        for project in self.synced_projects() {
            match self.pull_project(project, now, &mut report, None) {
                Ok(()) => {}
                Err(error) if error.stops_one_stream() => {
                    let stream = self.route(&project).map(|route| route.stream);
                    report.faults.push((
                        stream.unwrap_or_else(|| StreamId::from_bytes([0; 32])),
                        error,
                    ));
                }
                Err(error) => return Err(error),
            }
        }
        // A page of each stream an earlier version pulled, so that the
        // one-time read never holds a sync up for long.
        for (stream, error) in self.read_older_envelopes(1)? {
            if !report.faults.iter().any(|(faulty, _)| *faulty == stream) {
                report.faults.push((stream, error));
            }
        }
        // A stream whose one-time read just finished can be judged now.
        self.judge_own_streams_again()?;
        report.rejected += std::mem::take(&mut self.cut_rejected);
        #[cfg(feature = "sharing")]
        {
            report.applied += std::mem::take(&mut self.device_cuts.reapplied);
        }
        Ok(report)
    }

    /// Pulls one project's stream after its cursor. `seen`, if given,
    /// collects the wire op IDs the relay returned and the conflicts with
    /// the signer of the relay's envelope, as repair needs.
    fn pull_project(
        &mut self,
        project: [u8; 16],
        now: u64,
        report: &mut PullReport,
        mut seen: Option<&mut Seen>,
    ) -> Result<(), SyncError> {
        let Some(route) = self.route(&project) else {
            return Ok(());
        };
        #[cfg(feature = "sharing")]
        {
            self.roster_gate(&project)?;
            if self.is_removed(&project)? {
                return Ok(());
            }
        }
        let stream = route.stream;
        loop {
            let cursor = self.cursor(&stream)?;
            let Some(pull) = self.fetch_route_page(&route, &cursor)? else {
                return Ok(());
            };
            #[cfg(feature = "sharing")]
            let own = self.roster_target(&project).is_none();
            #[cfg(not(feature = "sharing"))]
            let own = true;
            if own {
                self.refresh_device_list_for(
                    pull.entries.iter().map(|entry| entry.envelope.device),
                )?;
            }
            let mut records = Vec::with_capacity(pull.entries.len());
            // The error that stops the stream at an envelope, after the
            // entries before it are applied.
            #[cfg_attr(not(feature = "sharing"), allow(unused_mut))]
            let mut stalled: Option<SyncError> = None;
            for entry in &pull.entries {
                let (content, signer) = match self.decode_entry(project, &route, &entry.envelope) {
                    Ok(decoded) => decoded,
                    #[cfg(feature = "sharing")]
                    Err(
                        error @ (SyncError::RemovalInProgress | SyncError::DeviceCutUnreadable),
                    ) => {
                        stalled = Some(error);
                        break;
                    }
                    Err(error @ SyncError::DeviceRemovalUnreadable) => {
                        stalled = Some(error);
                        break;
                    }
                    Err(error) => return Err(error),
                };
                let content = match content {
                    Ok(op) if op.hlc.wall_ms() > now.saturating_add(SKEW_LIMIT_MS) => {
                        Pulled::Future(op)
                    }
                    Ok(op) => Pulled::Op(op),
                    Err(reason) => Pulled::Rejected(reason),
                };
                let digest = if own {
                    let digest = entry
                        .envelope
                        .digest(route.owner)
                        .map_err(|error| SyncError::RelayFault(error.to_string()))?;
                    Some(*digest.as_bytes())
                } else {
                    None
                };
                records.push(PulledRecord {
                    seq: entry.seq.get(),
                    envelope: serde_json::to_string(&entry.envelope)
                        .map_err(|error| SyncError::InvalidResponse(error.to_string()))?,
                    content,
                    signer,
                    digest,
                });
            }
            let Some(last) = pull.entries[..records.len()].last() else {
                return stalled.map_or(Ok(()), Err);
            };
            let next = StreamCursor {
                stream: *stream.as_bytes(),
                kind: StreamKind::Project,
                seq: last.seq.get(),
                op: Some(*last.envelope.op_id.as_bytes()),
            };
            self.record_signers(
                route.owner,
                stream,
                pull.entries[..records.len()]
                    .iter()
                    .map(|entry| &entry.envelope),
            )?;
            let page = self.store.apply_pulled(&records, now, &next)?;
            // A member's verified envelope at an epoch shows that they hold
            // its key: the owner's saved key updates up to it are done.
            #[cfg(feature = "sharing")]
            if !route.joined {
                let mut verified: BTreeMap<tracker_core::SyncAccountId, u32> = BTreeMap::new();
                for (record, entry) in records.iter().zip(&pull.entries) {
                    if let (Pulled::Op(_) | Pulled::Future(_), Some(signer)) =
                        (&record.content, record.signer)
                        && *signer.account.as_bytes() != *self.account_id.as_bytes()
                    {
                        let epoch = verified.entry(signer.account).or_default();
                        *epoch = (*epoch).max(entry.envelope.key_epoch);
                    }
                }
                for (account, epoch) in verified {
                    self.store
                        .forget_key_updates(stream.as_bytes(), account, epoch)?;
                }
            }
            if let Some(seen) = seen.as_deref_mut() {
                seen.ops.extend(
                    pull.entries[..records.len()]
                        .iter()
                        .map(|entry| *entry.envelope.op_id.as_bytes()),
                );
                for conflict in &page.conflicts {
                    let by = records.iter().find_map(|record| match &record.content {
                        Pulled::Op(op) | Pulled::Future(op) if op.id == *conflict => {
                            Some(record.signer.map(|signer| signer.account))
                        }
                        _ => None,
                    });
                    seen.conflicts.push((*conflict, by.flatten()));
                }
            }
            report.applied += page.appended;
            report.rejected += page.rejected;
            report.quarantined += page.quarantined;
            report.conflicts.extend(page.conflicts);
            if let Some(error) = stalled {
                return Err(error);
            }
            if last.seq == pull.head {
                return Ok(());
            }
        }
    }

    /// Opens an entry. An error stops the stream: the record is not authentic,
    /// or its key is missing. `Ok(Err(reason))` is an authentic record that
    /// cannot be applied, which every device rejects alike. Returns the
    /// signer: in a stream that is not shared, this account and the
    /// envelope's device; in a shared one, the account the authorship rules
    /// chose, `None` only for a rejected record whose signer they could not
    /// choose.
    fn decode_entry(
        &mut self,
        project: [u8; 16],
        route: &Route,
        envelope: &Envelope,
    ) -> Result<(Result<Op, String>, Option<Signer>), SyncError> {
        #[cfg(feature = "sharing")]
        if let Some(target) = self.roster_target(&project) {
            return self.decode_shared(project, route, &target, envelope);
        }
        let header = self.verify_envelope(envelope, route.stream, false)?;
        match self.own_verdict(envelope)? {
            device_list::OwnVerdict::Accept => {}
            device_list::OwnVerdict::NotApplicable => {
                return Ok((
                    Err(device_list::NOT_IN_MANIFEST.to_owned()),
                    Some(self.own_signer(envelope)),
                ));
            }
            device_list::OwnVerdict::Wait => return Err(SyncError::DeviceRemovalUnreadable),
        }
        let decoded = self.decode_verified(project, route, envelope, &header)?;
        Ok((decoded, Some(self.own_signer(envelope))))
    }

    /// This account's device that signed an envelope it verified.
    fn own_signer(&self, envelope: &Envelope) -> Signer {
        Signer {
            account: tracker_core::SyncAccountId::from_bytes(*self.account_id.as_bytes()),
            device: tracker_core::DeviceId::from_bytes(*envelope.device.as_bytes()),
        }
    }

    fn decode_verified(
        &mut self,
        project: [u8; 16],
        route: &Route,
        envelope: &Envelope,
        header: &EnvelopeHeader,
    ) -> Result<Result<Op, String>, SyncError> {
        let epoch = KeyEpoch::new(envelope.key_epoch)
            .ok_or_else(|| SyncError::RelayFault("a project envelope has epoch 0".to_owned()))?;
        if self.keyring.key(&project, epoch).is_none() {
            self.pull_keyring()?;
        }
        let Some(key) = self.keyring.key(&project, epoch) else {
            return Err(SyncError::Keyring(
                "a project's key for an epoch is missing; its stream waits".to_owned(),
            ));
        };
        let Ok(plaintext) = key.open(&header.aad(), envelope.ciphertext.as_bytes()) else {
            return Ok(Err("it does not decrypt under its epoch's key".to_owned()));
        };
        let op = match Op::from_received_cbor(&plaintext) {
            Ok(op) => op,
            Err(error) => return Ok(Err(format!("it is not a valid op: {error}"))),
        };
        if op.is_supported() && !op.has_valid_body() {
            return Ok(Err(
                "its body is invalid for its kind and version".to_owned()
            ));
        }
        if *op.project.as_bytes() != project {
            return Ok(Err("it belongs to another project".to_owned()));
        }
        let op_id_key = self.project_op_id_key(&project, route).ok_or_else(|| {
            SyncError::Keyring("a shared project's op-ID key is missing".to_owned())
        })?;
        if op_id_key.wire_op_id(op.id.as_bytes()) != *envelope.op_id.as_bytes() {
            return Ok(Err("its op ID does not match the op".to_owned()));
        }
        Ok(Ok(op))
    }

    /// Whether another device's envelope for an op's ID holds the same op, as
    /// when two devices upload one imported history.
    fn holds_same_op(
        &mut self,
        route: &Route,
        op: &Op,
        envelope: &Envelope,
    ) -> Result<bool, SyncError> {
        let header = self.verify_project_envelope(op.project.as_bytes(), route, envelope)?;
        let epoch = KeyEpoch::new(envelope.key_epoch)
            .ok_or_else(|| SyncError::RelayFault("a project envelope has epoch 0".to_owned()))?;
        let Some(key) = self.keyring.key(op.project.as_bytes(), epoch) else {
            return Ok(false);
        };
        let Ok(plaintext) = key.open(&header.aad(), envelope.ciphertext.as_bytes()) else {
            return Ok(false);
        };
        Ok(Op::from_cbor(&plaintext).is_ok_and(|relayed| relayed == *op))
    }

    /// Seals an op for its project stream. The wire op ID hides the op's
    /// UUIDv7 time and is the same on every device and at every epoch.
    /// In a shared stream the header names the owner's account, and the
    /// op-ID key is the project's.
    fn seal_op(
        &self,
        op: &Op,
        route: &Route,
        op_id_key: &ProjectOpIdKey,
        epoch: KeyEpoch,
        key: &ProjectKey,
        random: &mut impl SecureRandom,
    ) -> Result<Envelope, SyncError> {
        let stream = route.stream;
        let op_id = WireOpId::from_bytes(op_id_key.wire_op_id(op.id.as_bytes()));
        let header = EnvelopeHeader {
            account: route.owner,
            stream,
            op_id,
            key_epoch: epoch.get(),
            device: self.device_id,
        };
        let plaintext = op
            .to_cbor()
            .map_err(|error| SyncError::Keyring(format!("an op cannot be encoded: {error}")))?;
        let ciphertext = Ciphertext::try_from(key.seal(&header.aad(), &plaintext, random)?)
            .map_err(|_| SyncError::Keyring("a sealed op is too short".to_owned()))?;
        let sig = EnvelopeSignature::from_bytes(
            self.secrets
                .device
                .sign(&header.signature_frame(&ciphertext)),
        );
        Ok(Envelope {
            v: tracker_proto::VERSION,
            stream,
            op_id,
            key_epoch: epoch.get(),
            device: self.device_id,
            ciphertext,
            sig,
        })
    }

    /// Pulls the keyring, then proposes the identity and project keys this
    /// store needs, until the relay has confirmed them all.
    /// Returns what adoption changed, if this sync adopted the account.
    pub fn sync_keyring(
        &mut self,
        random: &mut impl SecureRandom,
    ) -> Result<Option<Adoption>, SyncError> {
        self.pull_keyring()?;
        let mut adoption = self.adopt_identity()?;
        for _ in 0..KEYRING_ATTEMPTS {
            self.drop_settled_proposals()?;
            // An identity proposal that lost a race leaves another device's
            // identity confirmed; adopt it before anything is pushed under
            // the former ID.
            if adoption.is_none() {
                adoption = self.adopt_identity()?;
            }
            self.propose_missing(random)?;
            let proposals: Vec<KeyringEntry> = self
                .store
                .keyring_entries()?
                .into_iter()
                .filter(|entry| entry.seq.is_none())
                .collect();
            if proposals.is_empty() {
                return Ok(adoption);
            }
            self.append_proposals(&proposals)?;
        }
        self.drop_settled_proposals()?;
        if self
            .store
            .keyring_entries()?
            .iter()
            .any(|entry| entry.seq.is_none())
        {
            return Err(SyncError::Busy);
        }
        Ok(adoption)
    }

    /// Appends proposals to the keyring, each on the head this device last
    /// pulled, then pulls. A proposal counts only once a pull confirms it; one
    /// that lost a race to another device is settled by the next
    /// `drop_settled_proposals`.
    fn append_proposals(&mut self, proposals: &[KeyringEntry]) -> Result<(), SyncError> {
        let mut head = self.cursor(&self.keyring_stream)?.seq;
        for proposal in proposals {
            let envelope = parse_envelope(&proposal.envelope)?;
            let push = Push {
                envelopes: vec![envelope],
                if_head: Some(
                    Sequence::new(head)
                        .ok_or(SyncError::Keyring("head out of range".to_owned()))?,
                ),
            };
            let path = format!("/v1/streams/{}/ops", self.keyring_stream);
            match self
                .authorized(|token| self.relay.post::<_, PushResult>(&path, &push, Some(token)))
            {
                Ok(result) => {
                    self.record_pushed(
                        self.account_id,
                        self.keyring_stream,
                        &push.envelopes,
                        &result.entries,
                    )?;
                    if let Some(entry) = result.entries.first() {
                        head = entry.seq.get();
                    }
                }
                // Another device appended first; pull and look again.
                Err(SyncError::Rejected {
                    code: ErrorCode::HeadChanged,
                    ..
                }) => break,
                Err(error) => return Err(error),
            }
        }
        self.pull_keyring()
    }

    /// Adopts the account's person ID and Inbox once the keyring confirms them,
    /// if this device still uses its own, and names the person as the actor of
    /// the ops it holds (ADR 0022). Returns what changed.
    pub fn adopt_identity(&mut self) -> Result<Option<Adoption>, SyncError> {
        let Some((person, inbox)) = self.keyring.identity() else {
            return Ok(None);
        };
        let person = AccountId::from_bytes(person);
        self.store.set_account_inbox(ProjectId::from_bytes(inbox))?;
        let mut write = self.store.begin_write()?;
        let Some((account, device)) = write.local_identity()? else {
            return Ok(None);
        };
        let mut former = write.accounts()?;
        former.remove(&person);
        let adopting = account != person;
        if adopting {
            // Before anything is queued for upload, so no other device ever
            // sees the former ID as an actor.
            write.restamp_actor(person)?;
            write.adopt_account(person)?;
        }
        let now = now_ms();
        let mut clock = match write.last_hlc()? {
            Some(last) => HlcClock::resume(device, last),
            None => HlcClock::new(device),
        };
        let next_meta = || -> Result<OpMeta, tracker_core::Error> {
            Ok(OpMeta {
                id: OpId::from(uuid::Uuid::now_v7()),
                device,
                actor: ActorId::from_bytes(*person.as_bytes()),
                hlc: clock.tick(now)?,
            })
        };
        let failed = |error| SyncError::Keyring(format!("adoption failed: {error}"));
        let (ops, adoption) = if adopting {
            let (ops, adoption) = adopt_account(
                write.view(),
                person,
                &former,
                ProjectId::from_bytes(inbox),
                next_meta,
            )
            .map_err(failed)?;
            (ops, Some(adoption))
        } else {
            // A store that adopted before adoption reassigned its tasks
            // (TRK-241); none are left after this.
            let ops = reassign_tasks(write.view(), person, &former, next_meta).map_err(failed)?;
            if ops.is_empty() {
                return Ok(None);
            }
            (ops, None)
        };
        for op in &ops {
            write.append(op, now)?;
        }
        write.commit()?;
        Ok(adoption)
    }

    /// Proposes the identity record and a key for each local project the
    /// keyring does not map, unless a proposal is already waiting.
    fn propose_missing(&mut self, random: &mut impl SecureRandom) -> Result<(), SyncError> {
        let pending: Vec<KeyringRecord> = self
            .store
            .keyring_entries()?
            .iter()
            .filter(|entry| entry.seq.is_none())
            .map(|entry| open_keyring_entry(&self.secrets, self.account_id, entry))
            .collect::<Result<_, _>>()?;
        let view = self.store.load_summary()?;
        let mut records = Vec::new();
        let identity_pending = pending
            .iter()
            .any(|record| matches!(record, KeyringRecord::AccountIdentity { .. }));
        if self.keyring.identity().is_none() && !identity_pending {
            // A joining device has no Inbox until it adopts the account's.
            if let (Some((person, _)), Some(inbox)) =
                (self.store.local_identity()?, default_project(&view))
            {
                records.push(KeyringRecord::AccountIdentity {
                    person_id: *person.as_bytes(),
                    inbox_project_id: *inbox.as_bytes(),
                });
            }
        }
        // A device of an account with a device list names itself once, with
        // the host name, unless the keyring already names it.
        let own = *self.device_id.as_bytes();
        let name_pending = pending.iter().any(|record| {
            matches!(record, KeyringRecord::Unknown { record_type, body }
                if tracker_crypto::DeviceNameRecord::decode(*record_type, body)
                    .is_ok_and(|name| name.is_some_and(|name| name.device_id() == own)))
        });
        if self.device_list.is_some()
            && !self.keyring.device_names().contains_key(&own)
            && !name_pending
            && let Some(name) =
                host_name().and_then(|name| tracker_crypto::DeviceNameRecord::new(own, name))
        {
            let encoded = name.encode();
            records.push(KeyringRecord::Unknown {
                record_type: encoded[0],
                body: zeroize::Zeroizing::new(encoded[1..].to_vec()),
            });
        }
        for project in view.projects.keys() {
            let project = *project.as_bytes();
            let mapped = self.mapped(&project).is_some();
            let proposed = pending.iter().any(|record| {
                matches!(record, KeyringRecord::ProjectKey { project_id, .. } if *project_id == project)
            });
            if !mapped && !proposed {
                records.push(KeyringRecord::ProjectKey {
                    project_id: project,
                    stream: random_bytes(random)?,
                    epoch: KeyEpoch::FIRST,
                    key: ProjectKey::generate(random)?,
                });
            }
        }
        for record in records {
            let record_id = WireOpId::from_bytes(random_bytes(random)?);
            let envelope = self.seal_keyring_record(&record, record_id, random)?;
            let json = serde_json::to_string(&envelope)
                .map_err(|error| SyncError::Keyring(error.to_string()))?;
            self.store
                .propose_keyring_entry(record_id.as_bytes(), &json)?;
        }
        Ok(())
    }

    /// Drops proposals that the confirmed keyring already covers, as after
    /// another device won a race for the same project or identity.
    fn drop_settled_proposals(&mut self) -> Result<(), SyncError> {
        for entry in self.store.keyring_entries()? {
            if entry.seq.is_some() {
                continue;
            }
            let settled = match open_keyring_entry(&self.secrets, self.account_id, &entry)? {
                // A key of a later epoch, as for a removal, is settled only
                // once the keyring holds a key of that epoch.
                KeyringRecord::ProjectKey {
                    project_id, epoch, ..
                } => self.keyring.key(&project_id, epoch).is_some(),
                KeyringRecord::AccountIdentity { .. } => self.keyring.identity().is_some(),
                KeyringRecord::Unknown { record_type, body } => {
                    self.keyring.settles_unknown(record_type, &body)
                }
            };
            if settled {
                self.store.drop_keyring_proposal(&entry.record_id)?;
            }
        }
        Ok(())
    }

    fn seal_keyring_record(
        &self,
        record: &KeyringRecord,
        record_id: WireOpId,
        random: &mut impl SecureRandom,
    ) -> Result<Envelope, SyncError> {
        let header = EnvelopeHeader {
            account: self.account_id,
            stream: self.keyring_stream,
            op_id: record_id,
            key_epoch: 0,
            device: self.device_id,
        };
        let sealed = record.seal(&self.secrets.keyring_key, &header.aad(), random)?;
        let ciphertext = Ciphertext::try_from(sealed)
            .map_err(|_| SyncError::Keyring("sealed record is too short".to_owned()))?;
        let sig = EnvelopeSignature::from_bytes(
            self.secrets
                .device
                .sign(&header.signature_frame(&ciphertext)),
        );
        Ok(Envelope {
            v: tracker_proto::VERSION,
            stream: self.keyring_stream,
            op_id: record_id,
            key_epoch: 0,
            device: self.device_id,
            ciphertext,
            sig,
        })
    }

    /// Pulls keyring records after the cursor, verifies them and stores each
    /// page with the cursor. Any invalid record stops the pull. Then the
    /// store's image of the shared projects follows the verified keyring.
    fn pull_keyring(&mut self) -> Result<(), SyncError> {
        self.pull_keyring_pages()?;
        #[cfg(feature = "sharing")]
        self.replace_shared_projects()?;
        self.store_device_names()
    }

    /// Rebuilds the keyring from the stored records after a removed device's
    /// manifest is verified: a record it signed that the manifest lacks is
    /// no longer applied. An honest relay never causes this.
    fn judge_keyring_again(&mut self) -> Result<(), SyncError> {
        self.keyring = keyring_state(
            self.store,
            &self.secrets,
            self.account_id,
            *self.keyring_stream.as_bytes(),
            self.device_list.as_ref(),
        )?;
        #[cfg(feature = "sharing")]
        self.replace_shared_projects()?;
        self.store_device_names()
    }

    /// Keeps the store's device names as the keyring decides them.
    fn store_device_names(&mut self) -> Result<(), SyncError> {
        let names: BTreeMap<tracker_core::DeviceId, String> = self
            .keyring
            .device_names()
            .iter()
            .map(|(device, name)| (tracker_core::DeviceId::from_bytes(*device), name.clone()))
            .collect();
        if self.store.device_names()? != names {
            self.store.replace_device_names(&names)?;
        }
        Ok(())
    }

    fn pull_keyring_pages(&mut self) -> Result<(), SyncError> {
        let stream = self.keyring_stream;
        loop {
            let cursor = self.cursor(&stream)?;
            let Some(pull) = self.fetch_page(&stream, &cursor)? else {
                return Ok(());
            };
            self.refresh_device_list_for(pull.entries.iter().map(|entry| entry.envelope.device))?;
            // Set when a removed device's envelope waits for its manifest:
            // the entries before it are stored and the keyring stops there.
            let mut stalled = false;
            let proposals: HashMap<[u8; 32], KeyringEntry> = self
                .store
                .keyring_entries()?
                .into_iter()
                .filter(|entry| entry.seq.is_none())
                .map(|entry| (entry.record_id, entry))
                .collect();
            let mut page = Vec::with_capacity(pull.entries.len());
            for entry in &pull.entries {
                let header = self.verify_envelope(&entry.envelope, stream, true)?;
                let json = serde_json::to_string(&entry.envelope)
                    .map_err(|error| SyncError::Keyring(error.to_string()))?;
                match self.own_verdict(&entry.envelope)? {
                    device_list::OwnVerdict::Accept => {}
                    // Kept as a rejected record: stored and never applied,
                    // and the cursor advances. It is not a keyring error.
                    device_list::OwnVerdict::NotApplicable => {
                        page.push((entry.seq, entry.envelope.op_id, json));
                        continue;
                    }
                    device_list::OwnVerdict::Wait => {
                        stalled = true;
                        break;
                    }
                }
                let sealed = entry.envelope.ciphertext.as_bytes();
                let record = KeyringRecord::open(&self.secrets.keyring_key, &header.aad(), sealed)
                    .map_err(|error| SyncError::Keyring(error.to_string()))?;
                // A relayed record with our proposal's ID must be our record.
                if let Some(proposal) = proposals.get(entry.envelope.op_id.as_bytes()) {
                    let ours = open_keyring_entry(&self.secrets, self.account_id, proposal)?;
                    if ours.encode() != record.encode() {
                        return Err(SyncError::Keyring(
                            "a relayed record differs from the proposal with its ID".to_owned(),
                        ));
                    }
                }
                self.keyring
                    .apply(record)
                    .map_err(|conflict| SyncError::Keyring(conflict.to_string()))?;
                page.push((entry.seq, entry.envelope.op_id, json));
            }
            let last = page.last().map(|(seq, op, _)| (*seq, *op));
            if let Some((seq, op)) = last {
                self.record_signers(
                    self.account_id,
                    stream,
                    pull.entries.iter().map(|entry| &entry.envelope),
                )?;
                let entries: Vec<KeyringEntry> = page
                    .into_iter()
                    .map(|(seq, op, envelope)| KeyringEntry {
                        record_id: *op.as_bytes(),
                        seq: Some(seq.get()),
                        envelope,
                    })
                    .collect();
                self.store.commit_keyring_page(
                    &entries,
                    &StreamCursor {
                        stream: *stream.as_bytes(),
                        kind: StreamKind::Keyring,
                        seq: seq.get(),
                        op: Some(*op.as_bytes()),
                    },
                )?;
            }
            if stalled {
                return Err(SyncError::DeviceRemovalUnreadable);
            }
            if last.is_none_or(|(seq, _)| seq == pull.head) {
                return Ok(());
            }
        }
    }

    fn cursor(&self, stream: &StreamId) -> Result<StreamCursor, SyncError> {
        Ok(self
            .store
            .stream_cursor(stream.as_bytes())?
            .unwrap_or(StreamCursor {
                stream: *stream.as_bytes(),
                kind: if *stream == self.keyring_stream {
                    StreamKind::Keyring
                } else {
                    StreamKind::Project
                },
                seq: 0,
                op: None,
            }))
    }

    /// The path of a project's stream: this account's own route, or the
    /// owner-addressed one for a stream shared with it.
    fn stream_path(&self, route: &Route) -> String {
        if route.owner == self.account_id {
            format!("/v1/streams/{}", route.stream)
        } else {
            format!("/v1/accounts/{}/streams/{}", route.owner, route.stream)
        }
    }

    /// Fetches the page after `cursor` of one of this account's streams.
    fn fetch_page(
        &self,
        stream: &StreamId,
        cursor: &StreamCursor,
    ) -> Result<Option<Pull>, SyncError> {
        self.fetch_path_page(&format!("/v1/streams/{stream}"), cursor)
    }

    fn fetch_route_page(
        &self,
        route: &Route,
        cursor: &StreamCursor,
    ) -> Result<Option<Pull>, SyncError> {
        self.fetch_path_page(&self.stream_path(route), cursor)
    }

    /// Fetches the page after `cursor`, checking that it continues the stream.
    /// `None` means the stream does not exist on the relay yet.
    fn fetch_path_page(
        &self,
        stream_path: &str,
        cursor: &StreamCursor,
    ) -> Result<Option<Pull>, SyncError> {
        let mut path = format!("{stream_path}?after={}&limit={PAGE}", cursor.seq);
        if let Some(op) = cursor.op {
            path.push_str(&format!("&after_op={}", WireOpId::from_bytes(op)));
        }
        let pull: Pull = match self.authorized(|token| self.relay.get(&path, Some(token))) {
            Ok(pull) => pull,
            Err(SyncError::Rejected {
                code: ErrorCode::NotFound,
                ..
            }) if cursor.seq == 0 => return Ok(None),
            Err(SyncError::Rejected {
                code: ErrorCode::InvalidCursor,
                ..
            }) => return Err(SyncError::RelayBehind),
            Err(error) => return Err(error),
        };
        if pull.head.get() < cursor.seq {
            return Err(SyncError::RelayBehind);
        }
        for (offset, entry) in pull.entries.iter().enumerate() {
            if entry.seq.get() != cursor.seq + offset as u64 + 1 || entry.seq > pull.head {
                return Err(SyncError::RelayFault(
                    "the page skips sequence numbers".to_owned(),
                ));
            }
        }
        if pull.entries.is_empty() && pull.head.get() > cursor.seq {
            return Err(SyncError::RelayFault(
                "the page is empty before the head".to_owned(),
            ));
        }
        Ok(Some(pull))
    }

    /// Checks a project envelope's signer. In a shared stream it may be a
    /// certified device of any account on the roster (rule 1 of
    /// "Authorship").
    fn verify_project_envelope(
        &mut self,
        project: &[u8; 16],
        route: &Route,
        envelope: &Envelope,
    ) -> Result<EnvelopeHeader, SyncError> {
        #[cfg(feature = "sharing")]
        if let Some(target) = self.roster_target(project) {
            let header = place(envelope, route.owner, route.stream, false)?;
            self.roster_signer(&target, envelope, &header)?;
            return Ok(header);
        }
        let _ = project;
        self.verify_envelope(envelope, route.stream, false)
    }

    /// Checks a relayed envelope of this account's: version, place, epoch
    /// rule, signer certificate and signature. Returns its header.
    fn verify_envelope(
        &self,
        envelope: &Envelope,
        stream: StreamId,
        keyring: bool,
    ) -> Result<EnvelopeHeader, SyncError> {
        let header = place(envelope, self.account_id, stream, keyring)?;
        let signer = self.device_key(envelope.device)?;
        verify_signature(
            signer.as_bytes(),
            &header.signature_frame(&envelope.ciphertext),
            envelope.sig.as_bytes(),
        )
        .map_err(|_| SyncError::RelayFault("the envelope signature is invalid".to_owned()))?;
        Ok(header)
    }

    /// The key of an enrolled device, checked against its account certificate.
    fn device_key(&self, device: DeviceId) -> Result<DeviceKey, SyncError> {
        // For an account with a device list, a certificate alone no longer
        // counts: the list gives the key.
        if let Some(listed) = self.listed_key(device) {
            return listed;
        }
        if let Some(key) = self.devices.borrow().get(&device) {
            return Ok(*key);
        }
        let path = format!("/v1/devices/{device}");
        let listed: Device = match self.authorized(|token| self.relay.get(&path, Some(token))) {
            Err(SyncError::Rejected {
                code: ErrorCode::NotFound,
                ..
            }) => {
                return Err(SyncError::RelayFault(
                    "an envelope's signer is not enrolled".to_owned(),
                ));
            }
            other => other?,
        };
        let frame = device_certificate_frame(self.account_id, device, listed.device_key);
        verify_signature(
            &self.enrollment.account_key,
            &frame,
            listed.certificate.as_bytes(),
        )
        .map_err(|_| SyncError::RelayFault("a device certificate is invalid".to_owned()))?;
        if listed.device_id != device {
            return Err(SyncError::RelayFault(
                "the relay returned another device".to_owned(),
            ));
        }
        // Kept so that repair can register the device again if a relay
        // forgets it, and return the envelopes it signed.
        #[cfg(feature = "sharing")]
        match self.store.store_device(&tracker_store::DeviceRecord {
            account: tracker_core::SyncAccountId::from_bytes(*self.account_id.as_bytes()),
            device: tracker_core::DeviceId::from_bytes(*device.as_bytes()),
            device_key: *listed.device_key.as_bytes(),
            certificate: *listed.certificate.as_bytes(),
        }) {
            Err(tracker_store::Error::DeviceConflict) => {
                return Err(SyncError::RelayFault(
                    "the relay returned another key for a device that this device stored"
                        .to_owned(),
                ));
            }
            result => result?,
        }
        self.devices.borrow_mut().insert(device, listed.device_key);
        Ok(listed.device_key)
    }

    /// This device's ID in the account.
    pub fn device_id(&self) -> DeviceId {
        self.device_id
    }

    /// The account's enrolled devices. Each certificate is checked against the
    /// pinned account key; an invalid one is a relay fault.
    pub fn devices(&self) -> Result<Vec<Device>, SyncError> {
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
                verify_signature(
                    &self.enrollment.account_key,
                    &frame,
                    device.certificate.as_bytes(),
                )
                .map_err(|_| {
                    SyncError::RelayFault(format!(
                        "device {} has an invalid certificate",
                        device.device_id
                    ))
                })?;
            }
            devices.extend(page.devices);
            match page.next_after {
                Some(next) => after = Some(next),
                None => return Ok(devices),
            }
        }
    }

    /// Runs `call` with a session, signing in again once if the session expired.
    fn authorized<R>(
        &self,
        call: impl Fn(&SessionToken) -> Result<R, SyncError>,
    ) -> Result<R, SyncError> {
        let cached = *self.session.borrow();
        let token = match cached {
            Some(token) => token,
            None => self.sign_in_enrolled()?,
        };
        match call(&token) {
            Err(SyncError::Rejected {
                code: ErrorCode::InvalidToken,
                ..
            }) => call(&self.sign_in_enrolled()?),
            result => result,
        }
    }

    /// Signs in as the enrolled device. Its proof is built from a fresh
    /// challenge and the stored keys, so a refusal most likely means the
    /// relay lost this device or account. `ensure_registered` calls
    /// `sign_in` directly, since it handles that case itself.
    fn sign_in_enrolled(&self) -> Result<SessionToken, SyncError> {
        self.sign_in().map_err(|error| match error {
            SyncError::Rejected {
                code: ErrorCode::InvalidProof,
                request_id,
                ..
            } => SyncError::SignInRefused {
                origin: self.origin.as_str().to_owned(),
                request_id,
            },
            error => error,
        })
    }

    fn sign_in(&self) -> Result<SessionToken, SyncError> {
        let token = request_session(
            &self.relay,
            &self.origin,
            self.account_id,
            self.device_id,
            &self.secrets,
        )?;
        *self.session.borrow_mut() = Some(token);
        Ok(token)
    }
}

/// Asks the relay for a session as the device whose keys `secrets` holds.
pub(crate) fn request_session<T: Transport + ?Sized>(
    relay: &Relay<'_, T>,
    origin: &Origin,
    account_id: SyncAccountId,
    device_id: DeviceId,
    secrets: &DeviceSecrets,
) -> Result<SessionToken, SyncError> {
    let device_key = DeviceKey::from_bytes(secrets.device.public());
    let challenge: ChallengeResponse = relay.post(
        "/v1/challenges",
        &ChallengeRequest {
            action: Action::Session,
            account_id,
            device_id,
            device_key,
        },
        None,
    )?;
    let proof = Proof::from_bytes(
        secrets.device.sign(
            &AuthProof {
                action: Action::Session,
                origin,
                account: account_id,
                device: device_id,
                device_key,
                challenge: challenge.challenge,
            }
            .frame(),
        ),
    );
    let session: Session = relay.post(
        "/v1/sessions",
        &SessionRequest {
            challenge: challenge.challenge,
            proof,
        },
        None,
    )?;
    Ok(session.token)
}

/// What a pull from the start of a stream found on the relay: every wire op
/// ID, and each op held here that the relay holds otherwise, with the
/// account that signed the relay's envelope, if known.
#[derive(Debug, Default)]
#[cfg_attr(not(feature = "sharing"), allow(dead_code))]
pub(crate) struct Seen {
    pub ops: std::collections::HashSet<[u8; 32]>,
    pub conflicts: Vec<(OpId, Option<tracker_core::SyncAccountId>)>,
}

/// Where a project's stream is: the owning account, the stream, and whether
/// it is shared with this account by its owner (type `04`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Route {
    pub owner: SyncAccountId,
    pub stream: StreamId,
    pub joined: bool,
}

/// An envelope's header for `account`, once its version, stream and epoch
/// rule match where it was read.
fn place(
    envelope: &Envelope,
    account: SyncAccountId,
    stream: StreamId,
    keyring: bool,
) -> Result<EnvelopeHeader, SyncError> {
    let header = envelope
        .header(account)
        .map_err(|error| SyncError::RelayFault(error.to_string()))?;
    if envelope.stream != stream || (envelope.key_epoch == 0) != keyring {
        return Err(SyncError::RelayFault(
            "the envelope is in the wrong place".to_owned(),
        ));
    }
    Ok(header)
}

fn parse_envelope(json: &str) -> Result<Envelope, SyncError> {
    from_json(json.as_bytes())
        .map_err(|error| SyncError::Keyring(format!("a stored envelope is invalid: {error}")))
}

/// The confirmed keyring as stored, with the rules applied in order. A record
/// whose removed signing device's verified manifest lacks it is kept and not
/// applied.
fn keyring_state(
    store: &Store,
    secrets: &DeviceSecrets,
    account_id: SyncAccountId,
    keyring_stream: [u8; 32],
    device_list: Option<&DeviceListChain>,
) -> Result<KeyringState, SyncError> {
    let mut keyring = KeyringState::new(keyring_stream);
    for entry in store.keyring_entries()? {
        if entry.seq.is_none() {
            continue;
        }
        if device_list.is_some()
            && device_list::rejected_by_manifest(
                store,
                device_list,
                account_id,
                &parse_envelope(&entry.envelope)?,
            )?
        {
            continue;
        }
        let record = open_keyring_entry(secrets, account_id, &entry)?;
        keyring
            .apply(record)
            .map_err(|conflict| SyncError::Keyring(conflict.to_string()))?;
    }
    Ok(keyring)
}

/// Opens a stored keyring entry. Stored entries were verified when they
/// arrived or were sealed here.
fn open_keyring_entry(
    secrets: &DeviceSecrets,
    account: SyncAccountId,
    entry: &KeyringEntry,
) -> Result<KeyringRecord, SyncError> {
    let envelope = parse_envelope(&entry.envelope)?;
    let header = envelope
        .header(account)
        .map_err(|error| SyncError::Keyring(error.to_string()))?;
    KeyringRecord::open(
        &secrets.keyring_key,
        &header.aad(),
        envelope.ciphertext.as_bytes(),
    )
    .map_err(|error| SyncError::Keyring(error.to_string()))
}

/// Splits a stream's envelopes into pushes within the relay's limits.
fn batches<'b, X>(items: &'b [(X, Envelope)], info: &Info) -> Vec<&'b [(X, Envelope)]> {
    let mut batches = Vec::new();
    let mut start = 0;
    let mut bytes = 0;
    for (index, (_, envelope)) in items.iter().enumerate() {
        let size = envelope.ciphertext.as_bytes().len() as u64;
        let full = (index - start) as u64 >= info.max_batch_envelopes.max(1)
            || bytes + size > info.max_batch_bytes;
        if full && index > start {
            batches.push(&items[start..index]);
            start = index;
            bytes = 0;
        }
        bytes += size;
    }
    if start < items.len() {
        batches.push(&items[start..]);
    }
    batches
}

/// This computer's host name, the default name of a device.
fn host_name() -> Option<String> {
    let uname = rustix::system::uname();
    let name = uname.nodename().to_str().ok()?;
    Some(name.to_owned())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// A second copy of a record. Records are not `Clone`, since they can hold
/// keys; this goes through their wiped encoding.
fn copy_record(record: &KeyringRecord) -> Result<KeyringRecord, SyncError> {
    KeyringRecord::decode(&record.encode()).map_err(|error| SyncError::Keyring(error.to_string()))
}
