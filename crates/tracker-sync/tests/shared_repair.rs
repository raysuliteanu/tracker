//! `tracker sync repair` of shared projects (docs/sync-wire-protocol.md,
//! "Repair with shared projects"; docs/sync-encryption.md, "Kept envelopes
//! and repair"; sharing design §6.6): the owner restores the roster and the
//! stream from what it stored, members return the envelopes they hold, no
//! one seals another person's op, and what cannot be done yet is reported.
//!
//! Three accounts share `PROJECT`: Ray owns it from two devices, Dana and Eve
//! are members. A relay loses data by being replaced (total loss), restored
//! from a copy of its database (a backup), or edited directly.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use support::{InProcess, add_task, random, secrets, sharing::*};
use tracker_core::{ActorId, Hlc, Op, OpId, OpMeta, TaskPatch, set_task_fields};
use tracker_crypto::KeyEpoch;
use tracker_proto::{
    Ciphertext, DeviceId, Envelope, EnvelopeHeader, EnvelopeSignature, Invitation, Push, StreamId,
    WireOpId, from_json,
};
use tracker_store::Signer;
use tracker_sync::{
    Method, RepairReport, Request, Response, SecretStore, SharedRepair, SharedRepairOutcome,
    SyncEngine, SyncError, Transport, TransportError, sync_once,
};

/// Ray owns `PROJECT` from two devices; Dana and Eve accepted invitations.
/// Each wrote a task in it, and every device has synced it all.
struct Party {
    ray: Device,
    ray2: Device,
    dana: Device,
    eve: Device,
}

impl Party {
    fn all(&mut self) -> [&mut Device; 4] {
        [&mut self.ray, &mut self.ray2, &mut self.dana, &mut self.eve]
    }
}

fn party(relay: &InProcess) -> Party {
    let mut party = invited(relay);
    party
        .eve
        .accept_from(relay, &party.ray.code())
        .expect("Eve accepts");
    add_task(&mut party.eve.store, PROJECT, "Eve's");
    settle(relay, &mut party);
    party
}

/// As `party`, but Eve has not accepted the invitation yet.
fn invited(relay: &InProcess) -> Party {
    let mut party = with_dana(relay);
    party
        .ray
        .invite(relay, &party.eve.code())
        .expect("invite Eve");
    settle(relay, &mut party);
    party
}

/// As `party`, but Eve, enrolled, is not invited yet.
fn with_dana(relay: &InProcess) -> Party {
    let mut ray = account(relay, 1);
    add_task(&mut ray.store, PROJECT, "Ray's");
    ray.sync(relay);
    let ray2 = second_device(relay, 1);
    let mut dana = invitee(relay, 2);
    let eve = invitee(relay, 3);
    ray.invite(relay, &dana.code()).expect("invite Dana");
    dana.accept_from(relay, &ray.code()).expect("Dana accepts");
    let mut party = Party {
        ray,
        ray2,
        dana,
        eve,
    };
    add_task(&mut party.dana.store, PROJECT, "Dana's");
    add_task(&mut party.ray2.store, PROJECT, "Ray's second device");
    settle(relay, &mut party);
    party
}

/// Syncs every device twice, so each has what the others wrote.
fn settle(relay: &InProcess, party: &mut Party) {
    for _ in 0..2 {
        for device in party.all() {
            device.sync(relay);
        }
    }
}

fn repair(
    device: &mut Device,
    relay: &(impl Transport + ?Sized),
) -> Result<RepairReport, SyncError> {
    let file = secrets(device.home.path());
    let mut engine = SyncEngine::open(&mut device.store, relay, &file)?;
    engine.repair_with_report(None, &mut random(), now())
}

fn shared(report: &RepairReport) -> &SharedRepair {
    report
        .projects
        .iter()
        .find(|repaired| repaired.project == project())
        .expect("the shared project is in the report")
}

fn repaired(device: &mut Device, relay: &(impl Transport + ?Sized)) -> RepairReport {
    let report = repair(device, relay).expect("repair");
    let project = shared(&report);
    assert!(
        matches!(project.outcome, SharedRepairOutcome::Repaired),
        "{:?}",
        project.outcome
    );
    report
}

fn core_account(device: &Device) -> tracker_core::SyncAccountId {
    tracker_core::SyncAccountId::from_bytes(*device.account().as_bytes())
}

fn device_id(device: &Device) -> tracker_core::DeviceId {
    device
        .store
        .local_identity()
        .expect("read")
        .expect("identity")
        .1
}

/// What a device holds of the shared project: the ops with their signers,
/// and the kept envelopes.
#[derive(Debug, PartialEq, Eq)]
struct Held {
    signers: BTreeMap<OpId, Option<Signer>>,
    kept: BTreeMap<OpId, String>,
}

fn held(device: &mut Device, relay: &InProcess) -> Held {
    let stream = device.stream(relay);
    let signers = device
        .store
        .all_ops()
        .expect("ops")
        .into_iter()
        .filter(|op| op.project == project())
        .map(|op| (op.id, device.store.op_signer(op.id).expect("signer")))
        .collect();
    let kept = device
        .store
        .kept_envelopes(stream.as_bytes())
        .expect("kept")
        .into_iter()
        .collect();
    Held { signers, kept }
}

/// The relay's entries of the shared stream.
fn relayed(relay: &InProcess, owner: &Device, stream: StreamId) -> Vec<Envelope> {
    relay
        .entries(*owner.account().as_bytes(), *stream.as_bytes())
        .into_iter()
        .map(|entry| entry.envelope)
        .collect()
}

fn envelope(json: &str) -> Envelope {
    from_json(json.as_bytes()).expect("envelope")
}

/// The op of the shared project that `device` wrote with `title`.
fn task_op(device: &Device, title: &str) -> Op {
    device
        .store
        .all_ops()
        .expect("ops")
        .into_iter()
        .find(|op| {
            op.project == project()
                && op.kind == tracker_core::OpKind::TaskCreate
                && String::from_utf8_lossy(&op.body).contains(title)
        })
        .expect("the task's op")
}

// Relays that lose data.

/// A relay whose database is a file, so it can be copied and restored.
struct RelayFile {
    _dir: tempfile::TempDir,
    database: PathBuf,
    backup: PathBuf,
}

impl RelayFile {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("relay dir");
        Self {
            database: dir.path().join("relay.sqlite3"),
            backup: dir.path().join("backup.sqlite3"),
            _dir: dir,
        }
    }

    fn open(&self) -> InProcess {
        InProcess::at(&self.database).with_sharing()
    }

    /// Copies the database, as a backup does. The relay must be closed.
    fn back_up(&self) {
        copy_database(&self.database, &self.backup);
    }

    /// Restores the backup over the database. The relay must be closed.
    fn restore(&self) {
        copy_database(&self.backup, &self.database);
    }

    /// Edits the closed relay's database directly.
    fn edit(&self, sql: &str, params: impl rusqlite::Params) {
        let connection = rusqlite::Connection::open(&self.database).expect("open");
        connection.execute(sql, params).expect("edit");
    }
}

fn copy_database(from: &Path, to: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut source = from.as_os_str().to_owned();
        source.push(suffix);
        let mut target = to.as_os_str().to_owned();
        target.push(suffix);
        let _ = std::fs::remove_file(&target);
        if Path::new(&source).exists() {
            std::fs::copy(&source, &target).expect("copy");
        }
    }
}

/// Deletes a row of a device's own store, as an older version would lack it.
fn edit_store(device: &Device, sql: &str, params: impl rusqlite::Params) {
    let connection =
        rusqlite::Connection::open(device.home.path().join("tracker.sqlite3")).expect("open");
    connection.execute(sql, params).expect("edit");
}

// Transports.

/// Records each request that is not a read, apart from signing in.
struct Writes<T> {
    inner: T,
    log: Mutex<Vec<String>>,
}

impl<T> Writes<T> {
    fn new(inner: T) -> Self {
        Self {
            inner,
            log: Mutex::new(Vec::new()),
        }
    }

    fn taken(&self) -> Vec<String> {
        std::mem::take(&mut self.log.lock().expect("log"))
    }
}

impl<T: Transport> Transport for Writes<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let signing_in = request.path == "/v1/challenges" || request.path == "/v1/sessions";
        if request.method != Method::Get && !signing_in {
            self.log
                .lock()
                .expect("log")
                .push(format!("{:?} {}", request.method, request.path));
        }
        self.inner.send(request)
    }
}

/// Fails the `at`-th request (from 1), before the relay sees it or after.
struct FailAt<T> {
    inner: T,
    at: usize,
    after_sending: bool,
    seen: AtomicUsize,
}

impl<T: Transport> Transport for FailAt<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if self.seen.fetch_add(1, Ordering::SeqCst) + 1 == self.at {
            if self.after_sending {
                let _ = self.inner.send(request);
            }
            return Err(TransportError::Offline("connection dropped".to_owned()));
        }
        self.inner.send(request)
    }
}

/// Answers the first push to a path containing `path` with `status` and
/// `code`, as a relay over a limit does.
struct RefuseFirstPush<T> {
    inner: T,
    path: String,
    status: u16,
    code: &'static str,
    done: AtomicBool,
}

impl<T: Transport> Transport for RefuseFirstPush<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == Method::Post
            && request.path.contains(&self.path)
            && request.path.ends_with("/ops")
            && !self.done.swap(true, Ordering::SeqCst)
        {
            return Ok(Response {
                status: self.status,
                body: format!(r#"{{"code":"{}"}}"#, self.code).into_bytes(),
                retry_after: Some(1),
                request_id: None,
            });
        }
        self.inner.send(request)
    }
}

/// Every device repairs, then every device syncs until all agree.
fn everyone_repairs_and_syncs(relay: &InProcess, party: &mut Party) {
    for device in party.all() {
        repaired(device, relay);
    }
    settle(relay, party);
}

fn assert_converged(relay: &InProcess, party: &mut Party, before: &Held) {
    let titles = party.ray.titles(PROJECT);
    for device in party.all() {
        assert_eq!(device.titles(PROJECT), titles);
        let now = held(device, relay);
        for (op, signer) in &before.signers {
            assert_eq!(
                now.signers
                    .get(op)
                    .map(|signer| signer.map(|signer| signer.account)),
                Some(signer.map(|signer| signer.account)),
                "every device holds the op with its signer as before"
            );
        }
        for (op, kept) in &before.kept {
            assert_eq!(
                now.kept.get(op),
                Some(kept),
                "every device keeps the envelope it kept before"
            );
        }
    }
}

// Total loss.

#[test]
fn a_total_loss_repaired_by_the_owner_then_by_the_members_converges() {
    let lost = sharing_relay();
    let mut party = party(&lost);
    let before = held(&mut party.ray, &lost);
    let titles = party.ray.titles(PROJECT);
    assert_eq!(titles.len(), 4, "{titles:?}");
    let relay = sharing_relay();

    let report = repaired(&mut party.ray, &relay);
    assert!(report.bundle_published, "the key bundle is published again");
    let project = shared(&report);
    assert!(project.is_owner);
    assert_eq!(project.roster_entries_restored, vec![1, 2, 3]);
    assert!(
        project
            .devices_registered
            .iter()
            .any(|registered| registered.account == core_account(&party.ray)
                && registered.device == device_id(&party.ray2)),
        "the owner's other device is registered from its stored record: {:?}",
        project.devices_registered
    );
    let waiting: BTreeSet<_> = project
        .waiting
        .iter()
        .map(|waiting| waiting.account)
        .collect();
    assert_eq!(
        waiting,
        BTreeSet::from([core_account(&party.dana), core_account(&party.eve)]),
        "the members' envelopes wait for their accounts"
    );
    assert!(
        !project.ops_sealed.is_empty(),
        "history from before sharing"
    );
    for op in &project.ops_sealed {
        assert!(
            !before.kept.contains_key(op),
            "only ops whose envelope the owner did not keep are sealed"
        );
        assert!(
            before.signers[op].is_none_or(|signer| signer.account == core_account(&party.ray)),
            "only the owner's own ops are sealed"
        );
    }
    let stream = party.ray.stream(&relay);
    assert_eq!(
        relay_roster(&relay, &mut party.ray)
            .entries
            .iter()
            .map(|entry| serde_json::to_string(entry).expect("JSON"))
            .collect::<Vec<_>>(),
        party
            .ray
            .store
            .roster_entries(core_account(&party.ray), stream.as_bytes())
            .expect("entries")
            .into_iter()
            .map(|entry| entry.entry)
            .collect::<Vec<_>>(),
        "the roster is restored from the stored entries, unchanged"
    );

    everyone_repairs_and_syncs(&relay, &mut party);
    assert_eq!(party.dana.titles(PROJECT), titles);
    assert_converged(&relay, &mut party, &before);
}

#[test]
fn after_a_total_loss_a_member_waits_for_the_owner_and_uploads_nothing() {
    let lost = sharing_relay();
    let mut party = party(&lost);
    let before = held(&mut party.ray, &lost);
    let stream = party.ray.stream(&lost);
    let relay = sharing_relay();
    let writes = Writes::new(relay.clone());

    let error = {
        let file = secrets(party.dana.home.path());
        let mut engine = SyncEngine::open(&mut party.dana.store, &writes, &file).expect("engine");
        engine
            .repair(None, &mut random(), now())
            .expect_err("the project waits")
    };
    match &error {
        SyncError::RepairIncomplete { projects } => assert_eq!(projects, &vec![project()]),
        other => panic!("{other:?}"),
    }
    assert!(error.to_string().contains("owner"), "{error}");
    let report = repair(&mut party.dana, &writes).expect("repair again");
    let project = shared(&report);
    assert!(!project.is_owner);
    assert!(
        matches!(project.outcome, SharedRepairOutcome::WaitsForOwner),
        "{:?}",
        project.outcome
    );
    assert!(project.roster_entries_restored.is_empty());
    assert!(project.envelopes_uploaded.is_empty());
    assert!(project.ops_sealed.is_empty());
    assert_eq!(report.skipped(), vec![self::project()]);
    let shared_writes: Vec<String> = writes
        .taken()
        .into_iter()
        .filter(|write| write.contains(&stream.to_string()) || write.contains("/roster"))
        .collect();
    assert!(shared_writes.is_empty(), "{shared_writes:?}");
    assert!(relayed(&relay, &party.ray, stream).is_empty());

    let report = repaired(&mut party.ray, &relay);
    let project = shared(&report);
    assert!(
        project
            .envelopes_uploaded
            .contains(&task_op(&party.dana, "Dana's").id),
        "Dana's account is back, so the owner returns her envelope"
    );
    assert_eq!(
        project
            .waiting
            .iter()
            .map(|waiting| waiting.account)
            .collect::<Vec<_>>(),
        vec![core_account(&party.eve)]
    );
    repaired(&mut party.dana, &relay);
    everyone_repairs_and_syncs(&relay, &mut party);
    assert_converged(&relay, &mut party, &before);
}

// Partial losses.

#[test]
fn a_roster_shorter_than_verified_is_restored_unchanged_by_a_member() {
    let file = RelayFile::new();
    let relay = file.open();
    let mut party = with_dana(&relay);
    drop(relay);
    file.back_up();
    let relay = file.open();
    party
        .ray
        .invite(&relay, &party.eve.code())
        .expect("invite Eve");
    party
        .eve
        .accept_from(&relay, &party.ray.code())
        .expect("Eve accepts");
    add_task(&mut party.eve.store, PROJECT, "Eve's");
    settle(&relay, &mut party);
    let before = held(&mut party.ray, &relay);
    let stream = party.ray.stream(&relay);
    let verified = relay_roster(&relay, &mut party.ray).entries;
    assert_eq!(verified.len(), 3);
    drop(relay);
    file.restore();
    let relay = file.open();
    assert_eq!(relay_roster(&relay, &mut party.ray).entries.len(), 2);

    let report = repaired(&mut party.dana, &relay);
    let project = shared(&report);
    assert_eq!(project.roster_entries_restored, vec![3]);
    assert_eq!(relay_roster(&relay, &mut party.ray).entries, verified);
    let eve_op = task_op(&party.eve, "Eve's");
    assert!(
        project.envelopes_uploaded.contains(&eve_op.id),
        "a member returns another member's envelope"
    );
    let kept = envelope(
        &party
            .dana
            .store
            .kept_envelope(eve_op.id)
            .expect("kept")
            .expect("Dana keeps Eve's envelope"),
    );
    assert!(relayed(&relay, &party.ray, stream).contains(&kept));

    let report = repaired(&mut party.ray, &relay);
    let project = shared(&report);
    assert!(project.roster_entries_restored.is_empty());
    assert!(project.envelopes_uploaded.is_empty(), "Dana returned them");
    everyone_repairs_and_syncs(&relay, &mut party);
    assert_converged(&relay, &mut party, &before);
}

#[test]
fn a_stream_shorter_than_the_cursor_is_restored_from_kept_envelopes() {
    let file = RelayFile::new();
    let relay = file.open();
    let mut party = party(&relay);
    drop(relay);
    file.back_up();
    let relay = file.open();
    add_task(&mut party.dana.store, PROJECT, "Dana's later");
    add_task(&mut party.ray2.store, PROJECT, "Ray's second device later");
    settle(&relay, &mut party);
    let before = held(&mut party.ray, &relay);
    let stream = party.ray.stream(&relay);
    drop(relay);
    file.restore();
    let relay = file.open();
    let lost: Vec<OpId> = [
        task_op(&party.dana, "Dana's later").id,
        task_op(&party.ray2, "Ray's second device later").id,
    ]
    .into();

    let report = repaired(&mut party.ray, &relay);
    let project = shared(&report);
    assert!(project.roster_entries_restored.is_empty());
    assert!(project.ops_sealed.is_empty());
    assert!(project.waiting.is_empty(), "{:?}", project.waiting);
    let uploaded: BTreeSet<OpId> = project.envelopes_uploaded.iter().copied().collect();
    assert_eq!(uploaded, lost.iter().copied().collect());
    let relayed = relayed(&relay, &party.ray, stream);
    for op in &lost {
        let kept = envelope(&before.kept[op]);
        assert!(relayed.contains(&kept), "uploaded unchanged");
    }
    everyone_repairs_and_syncs(&relay, &mut party);
    assert_converged(&relay, &mut party, &before);
}

#[test]
fn an_emptied_mailbox_gets_the_pending_invitation_again_byte_identical() {
    let file = RelayFile::new();
    let relay = file.open();
    let mut party = invited(&relay);
    let posted = mailbox(&relay, &party.eve);
    assert_eq!(posted.len(), 1);
    drop(relay);
    file.edit("DELETE FROM invitations", []);
    let relay = file.open();
    assert!(mailbox(&relay, &party.eve).is_empty());

    let report = repaired(&mut party.ray, &relay);
    assert_eq!(
        shared(&report).invitations_reposted,
        vec![core_account(&party.eve)]
    );
    let stored = party
        .ray
        .store
        .outgoing_invitations()
        .expect("invitations")
        .into_iter()
        .find(|invitation| invitation.recipient == core_account(&party.eve))
        .and_then(|invitation| invitation.invitation)
        .expect("the sealed invitation");
    let again = mailbox(&relay, &party.eve);
    assert_eq!(again, posted);
    assert_eq!(
        serde_json::to_string(&again[0]).expect("JSON"),
        stored,
        "the same bytes"
    );
    let _: Invitation = from_json(stored.as_bytes()).expect("invitation");
    party
        .eve
        .accept_from(&relay, &party.ray.code())
        .expect("Eve accepts the invitation posted again");
}

#[test]
fn a_forgotten_device_of_a_member_who_never_comes_back_is_registered_again() {
    let file = RelayFile::new();
    let relay = file.open();
    let mut party = party(&relay);
    let stream = party.ray.stream(&relay);
    let entries = relayed(&relay, &party.ray, stream).len();
    drop(relay);
    let eve_device = device_id(&party.eve);
    file.edit(
        "DELETE FROM sessions WHERE device_id = ?1",
        [eve_device.as_bytes().to_vec()],
    );
    file.edit(
        "DELETE FROM devices WHERE device_id = ?1",
        [eve_device.as_bytes().to_vec()],
    );
    let relay = file.open();

    let report = repaired(&mut party.ray, &relay);
    let project = shared(&report);
    assert_eq!(
        project
            .devices_registered
            .iter()
            .map(|registered| (registered.account, registered.device))
            .collect::<Vec<_>>(),
        vec![(core_account(&party.eve), eve_device)]
    );
    assert!(project.envelopes_uploaded.is_empty());
    assert_eq!(relayed(&relay, &party.ray, stream).len(), entries);
    let token = sign_in(&relay, &party.dana);
    let listed: tracker_proto::Device = call(
        &relay,
        Method::Get,
        &format!(
            "/v1/accounts/{}/devices/{}",
            party.eve.account(),
            DeviceId::from_bytes(*eve_device.as_bytes())
        ),
        None,
        Some(&token),
    )
    .expect("the relay knows Eve's device again");
    assert_eq!(*listed.device_key.as_bytes(), party.eve.device_key());

    let again = repaired(&mut party.ray, &relay);
    assert!(shared(&again).devices_registered.is_empty(), "idempotent");
}

#[test]
fn an_op_of_a_member_who_never_comes_back_is_restored_with_its_original_signature() {
    let file = RelayFile::new();
    let relay = file.open();
    let mut party = party(&relay);
    drop(relay);
    file.back_up();
    let relay = file.open();
    add_task(&mut party.eve.store, PROJECT, "Eve's last");
    party.eve.sync(&relay);
    party.ray.sync(&relay);
    party.dana.sync(&relay);
    let op = task_op(&party.eve, "Eve's last").id;
    let kept = party
        .ray
        .store
        .kept_envelope(op)
        .expect("kept")
        .expect("Ray keeps Eve's envelope");
    let stream = party.ray.stream(&relay);
    drop(relay);
    file.restore();
    let relay = file.open();
    assert!(!relayed(&relay, &party.ray, stream).contains(&envelope(&kept)));

    let report = repaired(&mut party.ray, &relay);
    assert_eq!(shared(&report).envelopes_uploaded, vec![op]);
    assert!(
        relayed(&relay, &party.ray, stream).contains(&envelope(&kept)),
        "the relay holds the kept bytes"
    );
    assert_eq!(
        serde_json::to_string(
            relayed(&relay, &party.ray, stream)
                .iter()
                .find(|relayed| **relayed == envelope(&kept))
                .expect("relayed")
        )
        .expect("JSON"),
        kept
    );
    let eve = core_account(&party.eve);
    assert_eq!(
        party
            .ray
            .store
            .op_signer(op)
            .expect("signer")
            .map(|s| s.account),
        Some(eve)
    );
    repaired(&mut party.dana, &relay);
    party.dana.sync(&relay);
    assert_eq!(
        party
            .dana
            .store
            .op_signer(op)
            .expect("signer")
            .map(|s| s.account),
        Some(eve),
        "the signer is still Eve on another device"
    );
    assert!(
        party
            .dana
            .titles(PROJECT)
            .contains(&"Eve's last".to_owned())
    );
}

#[test]
fn an_op_with_no_kept_envelope_and_a_foreign_signer_is_reported_unrecoverable() {
    let file = RelayFile::new();
    let relay = file.open();
    let mut party = party(&relay);
    drop(relay);
    file.back_up();
    let relay = file.open();
    add_task(&mut party.eve.store, PROJECT, "Eve's unkept");
    party.eve.sync(&relay);
    party.ray.sync(&relay);
    party.dana.sync(&relay);
    let op = task_op(&party.eve, "Eve's unkept").id;
    let stream = party.ray.stream(&relay);
    drop(relay);
    for device in [&party.ray, &party.dana] {
        edit_store(
            device,
            "DELETE FROM sync_kept_envelopes WHERE op_id = ?1",
            [op.to_string()],
        );
    }
    file.restore();
    let relay = file.open();
    let entries = relayed(&relay, &party.ray, stream).len();

    for device in [&mut party.ray, &mut party.dana] {
        let report = repaired(device, &relay);
        let project = shared(&report);
        assert_eq!(
            project
                .unrecoverable
                .iter()
                .map(|lost| (lost.op, lost.signer))
                .collect::<Vec<_>>(),
            vec![(op, Some(core_account(&party.eve)))]
        );
        assert!(project.ops_sealed.is_empty(), "never sealed by another");
        assert!(
            device
                .store
                .outbox()
                .expect("outbox")
                .iter()
                .all(|entry| entry.op.id != op),
            "not left in the outbox"
        );
    }
    assert_eq!(relayed(&relay, &party.ray, stream).len(), entries);
}

/// After a loss, Dana uploads her own op under the ID of Eve's lost op
/// before anyone repairs. The relay keeps the first; repair reports it.
#[test]
fn a_displaced_op_is_reported_with_its_signer_and_the_relay_keeps_the_first() {
    let file = RelayFile::new();
    let relay = file.open();
    let mut party = party(&relay);
    drop(relay);
    file.back_up();
    let relay = file.open();
    add_task(&mut party.eve.store, PROJECT, "Eve's displaced");
    party.eve.sync(&relay);
    party.ray.sync(&relay);
    let eve_op = task_op(&party.eve, "Eve's displaced");
    let kept = party
        .ray
        .store
        .kept_envelope(eve_op.id)
        .expect("kept")
        .expect("Ray keeps Eve's envelope");
    let stream = party.ray.stream(&relay);
    drop(relay);
    file.restore();
    let relay = file.open();
    let forged = forge_under(&mut party, &relay, eve_op.id);

    let report = repair(&mut party.ray, &relay).expect("repair");
    let project = shared(&report);
    assert_eq!(
        project
            .displaced
            .iter()
            .map(|displaced| (displaced.op, displaced.by))
            .collect::<Vec<_>>(),
        vec![(eve_op.id, Some(core_account(&party.dana)))]
    );
    assert!(!project.envelopes_uploaded.contains(&eve_op.id));
    let relayed = relayed(&relay, &party.ray, stream);
    assert!(relayed.contains(&forged), "the relay keeps the first");
    assert!(!relayed.contains(&envelope(&kept)));
    assert_eq!(
        party.ray.store.kept_envelope(eve_op.id).expect("kept"),
        Some(kept),
        "the held op and its envelope are kept"
    );
    assert!(party.ray.store.all_ops().expect("ops").contains(&eve_op));
}

/// Seals a `task.set` by Dana under `id` and pushes it as Dana's device.
fn forge_under(party: &mut Party, relay: &InProcess, id: OpId) -> Envelope {
    let stream = party.ray.stream(relay);
    let (_, dana_device) = party
        .dana
        .store
        .local_identity()
        .expect("read")
        .expect("id");
    let view = party.dana.store.load_summary().expect("view");
    let task = *view
        .tasks
        .iter()
        .find(|(_, task)| task.project == project())
        .expect("a task")
        .0;
    let op = set_task_fields(
        &view,
        task,
        TaskPatch {
            title: Some("Dana's under Eve's ID".to_owned()),
            ..TaskPatch::default()
        },
        OpMeta {
            id,
            device: dana_device,
            actor: ActorId::from_bytes(*party.dana.person().as_bytes()),
            hlc: Hlc::new(now(), 0, dana_device),
        },
    )
    .expect("op");
    let op_id_key = secrets(party.ray.home.path())
        .load()
        .expect("load")
        .expect("secrets")
        .op_id_key
        .for_stream(stream.as_bytes());
    let device = DeviceId::from_bytes(*dana_device.as_bytes());
    let header = EnvelopeHeader {
        account: party.ray.account(),
        stream,
        op_id: WireOpId::from_bytes(op_id_key.wire_op_id(id.as_bytes())),
        key_epoch: 1,
        device,
    };
    let ciphertext = {
        let engine = party.ray.engine(relay);
        let (_, key) = engine.project_key(&PROJECT, KeyEpoch::FIRST).expect("key");
        Ciphertext::try_from(
            key.seal(&header.aad(), &op.to_cbor().expect("cbor"), &mut random())
                .expect("seal"),
        )
        .expect("ciphertext")
    };
    let signing = secrets(party.dana.home.path())
        .load()
        .expect("load")
        .expect("secrets")
        .device;
    let forged = Envelope {
        v: tracker_proto::VERSION,
        stream,
        op_id: header.op_id,
        key_epoch: 1,
        device,
        sig: EnvelopeSignature::from_bytes(signing.sign(&header.signature_frame(&ciphertext))),
        ciphertext,
    };
    let token = sign_in(relay, &party.dana);
    let _: tracker_proto::PushResult = call(
        relay,
        Method::Post,
        &format!("/v1/accounts/{}/streams/{stream}/ops", party.ray.account()),
        Some(serde_json::to_vec(&Push {
            envelopes: vec![forged.clone()],
            if_head: None,
        })),
        Some(&token),
    )
    .expect("the relay takes it");
    forged
}

// Interruption, limits and a healthy relay.

#[test]
fn an_owner_repair_interrupted_at_each_request_resumes_with_nothing_duplicated() {
    let lost = sharing_relay();
    let mut party = party(&lost);
    let before = held(&mut party.ray, &lost);
    let ops_before = party.ray.store.all_ops().expect("ops").len();
    let relay = sharing_relay();

    let mut attempts = 0;
    loop {
        attempts += 1;
        assert!(attempts < 500, "repair never finished");
        let failing = FailAt {
            inner: relay.clone(),
            at: attempts,
            after_sending: attempts % 2 == 0,
            seen: AtomicUsize::new(0),
        };
        match repair(&mut party.ray, &failing) {
            Ok(report) => {
                assert!(matches!(
                    shared(&report).outcome,
                    SharedRepairOutcome::Repaired
                ));
                if failing.seen.load(Ordering::SeqCst) < attempts {
                    break;
                }
            }
            Err(SyncError::Offline(_)) => {}
            Err(other) => panic!("attempt {attempts}: {other:?}"),
        }
    }
    assert!(attempts > 10, "repair sends many requests: {attempts}");
    assert_eq!(
        party.ray.store.all_ops().expect("ops").len(),
        ops_before,
        "no op is written twice"
    );
    let stream = party.ray.stream(&relay);
    assert_eq!(relay_roster(&relay, &mut party.ray).entries.len(), 3);
    let relayed = relayed(&relay, &party.ray, stream);
    let ids: BTreeSet<WireOpId> = relayed.iter().map(|envelope| envelope.op_id).collect();
    assert_eq!(ids.len(), relayed.len());
    everyone_repairs_and_syncs(&relay, &mut party);
    assert_eq!(
        relayed_count(&relay, &party.ray, stream),
        before.signers.len(),
        "one entry for each op of the project"
    );
    assert_converged(&relay, &mut party, &before);
}

fn relayed_count(relay: &InProcess, owner: &Device, stream: StreamId) -> usize {
    relayed(relay, owner, stream).len()
}

#[test]
fn a_rate_limit_or_quota_mid_repair_leaves_a_resumable_state() {
    for (status, code) in [(429, "rate_limited"), (403, "quota_exceeded")] {
        let lost = sharing_relay();
        let mut party = party(&lost);
        let before = held(&mut party.ray, &lost);
        let stream = party.ray.stream(&lost);
        let relay = sharing_relay();
        let refusing = RefuseFirstPush {
            inner: relay.clone(),
            path: stream.to_string(),
            status,
            code,
            done: AtomicBool::new(false),
        };

        let error = repair(&mut party.ray, &refusing).expect_err("refused mid-repair");
        assert!(
            matches!(error, SyncError::Rejected { status: refused, .. } if refused == status),
            "{error:?}"
        );
        repaired(&mut party.ray, &relay);
        everyone_repairs_and_syncs(&relay, &mut party);
        assert_eq!(
            relayed_count(&relay, &party.ray, stream),
            before.signers.len()
        );
        assert_converged(&relay, &mut party, &before);
    }
}

#[test]
fn repair_on_a_healthy_relay_writes_nothing_for_a_shared_project() {
    let relay = sharing_relay();
    let mut party = party(&relay);
    let stream = party.ray.stream(&relay);
    let entries = relayed_count(&relay, &party.ray, stream);
    let roster = relay_roster(&relay, &mut party.ray);
    let writes = Writes::new(relay.clone());

    for device in party.all() {
        let inbox = {
            let engine = device.engine(&relay);
            StreamId::from_bytes(
                engine
                    .project_key(&INBOX, KeyEpoch::FIRST)
                    .expect("inbox")
                    .0,
            )
        };
        let report = repaired(device, &writes);
        assert!(!report.bundle_published);
        let project = shared(&report);
        assert!(project.devices_registered.is_empty());
        assert!(project.roster_entries_restored.is_empty());
        assert!(project.envelopes_uploaded.is_empty());
        assert!(project.ops_sealed.is_empty());
        assert!(project.invitations_reposted.is_empty());
        assert!(project.displaced.is_empty());
        assert!(project.unrecoverable.is_empty());
        assert!(project.waiting.is_empty());
        // The personal project's ops are pushed again, as before sharing.
        let personal = format!("/v1/streams/{inbox}/ops");
        let other: Vec<String> = writes
            .taken()
            .into_iter()
            .filter(|write| !write.ends_with(&personal))
            .collect();
        assert!(other.is_empty(), "{other:?}");
    }
    assert_eq!(relayed_count(&relay, &party.ray, stream), entries);
    assert_eq!(relay_roster(&relay, &mut party.ray), roster);
}

// The outbox.

/// An earlier repair queued every op of the log, other people's too. Push
/// neither seals nor keeps them waiting: they are another account's, and
/// their kept envelope is what repair returns.
#[test]
fn ops_another_account_signed_leave_the_outbox_unsealed() {
    let relay = sharing_relay();
    let mut party = party(&relay);
    let stream = party.ray.stream(&relay);
    let entries = relayed(&relay, &party.ray, stream);
    for device in [&mut party.ray, &mut party.dana] {
        device.store.requeue_log().expect("requeue");
        let outcome = device.sync(&relay);
        assert!(
            outcome.push.refused.is_empty(),
            "{:?}",
            outcome.push.refused
        );
        let me = device.account();
        let others: Vec<OpId> = device
            .store
            .outbox()
            .expect("outbox")
            .into_iter()
            .filter(|entry| {
                device
                    .store
                    .op_signer(entry.op.id)
                    .expect("signer")
                    .is_some_and(|signer| *signer.account.as_bytes() != *me.as_bytes())
            })
            .map(|entry| entry.op.id)
            .collect();
        assert!(others.is_empty(), "{others:?}");
    }
    assert_eq!(
        relayed(&relay, &party.ray, stream),
        entries,
        "nothing sealed again"
    );
}

// Moving to another relay.

#[test]
fn repair_with_another_relay_is_refused_before_any_request_while_a_project_is_shared() {
    let relay = sharing_relay();
    let mut party = party(&relay);
    let other: tracker_sync::Origin = "https://other.example".parse().expect("origin");
    for device in [&mut party.ray, &mut party.dana] {
        let counting = support::Counting {
            inner: relay.clone(),
            path: "/",
            count: AtomicUsize::new(0),
        };
        let file = secrets(device.home.path());
        let mut engine = SyncEngine::open_at(&mut device.store, &counting, &file, other.clone())
            .expect("engine");
        assert_eq!(engine.shared_projects_held(), vec![project()]);
        let error = engine
            .repair_with_report(None, &mut random(), now())
            .expect_err("refused");
        match &error {
            SyncError::MoveRefused { projects } => assert_eq!(projects, &vec![project()]),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            engine.repair(None, &mut random(), now()),
            Err(SyncError::MoveRefused { .. })
        ));
        drop(engine);
        assert_eq!(counting.count.load(Ordering::SeqCst), 0, "no request");
    }
}

#[test]
fn a_store_with_no_shared_project_repairs_its_own_projects_as_before() {
    let lost = sharing_relay();
    let mut ray = account(&lost, 1);
    add_task(&mut ray.store, PROJECT, "Ray's");
    ray.sync(&lost);
    let relay = sharing_relay();

    let report = repair(&mut ray, &relay).expect("repair");
    assert!(report.projects.is_empty());
    assert!(report.skipped().is_empty());
    let outcome = sync_once(
        &mut ray.store,
        &relay,
        &secrets(ray.home.path()),
        &mut random(),
        now(),
        None,
    )
    .expect("sync");
    assert!(outcome.pull.faults.is_empty());
    let mut fresh = second_device(&relay, 1);
    fresh.sync(&relay);
    assert_eq!(fresh.titles(PROJECT), vec!["Ray's".to_owned()]);
}

/// An op the owner's device refused at push left the outbox; repair neither
/// seals it nor reports it as sealed.
#[test]
fn an_op_refused_at_push_is_not_sealed_or_reported_by_repair() {
    let lost = sharing_relay();
    let mut party = with_dana(&lost);
    let (_, device) = party.ray.store.local_identity().expect("read").expect("id");
    // The owner says a name for Dana, which no device may upload.
    let meta = OpMeta {
        id: OpId::from_bytes(*uuid::Uuid::now_v7().as_bytes()),
        device,
        actor: ActorId::from_bytes(*party.ray.person().as_bytes()),
        hlc: Hlc::new(now(), 0, device),
    };
    let refused = Op {
        id: meta.id,
        device: meta.device,
        actor: meta.actor,
        hlc: meta.hlc,
        project: project(),
        kind: tracker_core::OpKind::MemberSet,
        kind_ver: 1,
        body: tracker_core::encode_body(&tracker_core::MemberSet {
            person: party.dana.person(),
            name: Some("Not Dana".to_owned()),
            left: None,
        })
        .expect("body"),
    };
    party
        .ray
        .store
        .commit_local(&refused, now())
        .expect("local");
    assert_eq!(party.ray.sync(&lost).push.refused, vec![refused.id]);
    let relay = sharing_relay();

    let report = repaired(&mut party.ray, &relay);

    assert!(
        !shared(&report).ops_sealed.contains(&refused.id),
        "{:?}",
        shared(&report).ops_sealed
    );
    assert!(
        party
            .ray
            .store
            .kept_envelope(refused.id)
            .expect("kept")
            .is_none(),
        "never sealed"
    );
}
