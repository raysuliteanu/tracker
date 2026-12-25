//! `tracker sync repair` of shared projects that have had removals
//! (docs/sync-wire-protocol.md, "Repair with removals"; docs/sync-encryption.md,
//! "Removing a member"; ADR 0019): the owner restores removals and cuts in
//! order, each cut's manifest before it; a current member puts back a
//! manifest the relay lost; envelopes of closed epochs go back as the
//! manifest lists them; saved key updates are posted again; a removed
//! member's repair restores nothing; and an interrupted removal is finished.
//!
//! Alice owns `PROJECT`; Bob and Carol, and Dave if asked for, accepted
//! invitations, and each wrote a task at epoch 1. The relay loses data by
//! being replaced (total loss), restored from a copy of its database (a
//! backup), or edited directly.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

use support::{InProcess, add_task, random, secrets, sharing::*};
use tracker_core::{OpId, OpKind};
use tracker_proto::{CutPage, Envelope, RosterRecord, StreamId, SyncAccountId};
use tracker_sync::{
    Method, RemovalStep, RepairReport, Request, Response, SharedRepair, SharedRepairOutcome,
    SyncEngine, Transport, TransportError, sync_once,
};

fn core(account: SyncAccountId) -> tracker_core::SyncAccountId {
    tracker_core::SyncAccountId::from_bytes(*account.as_bytes())
}

struct Party {
    dir: tempfile::TempDir,
    database: PathBuf,
    relay: InProcess,
    stream: StreamId,
    alice: Device,
    bob: Device,
    carol: Device,
    dave: Option<Device>,
}

fn party(dave: bool) -> Party {
    let dir = tempfile::tempdir().expect("relay dir");
    let database = dir.path().join("relay.sqlite3");
    let relay = InProcess::at(&database).with_removal();
    let mut alice = account(&relay, 1);
    add_task(&mut alice.store, PROJECT, "Alice's");
    alice.sync(&relay);
    let stream = alice.stream(&relay);
    let mut members = Vec::new();
    for (seed, name) in [(2, "Bob's"), (3, "Carol's")]
        .into_iter()
        .chain(dave.then_some((4, "Dave's")))
    {
        let mut member = invitee(&relay, seed);
        alice.invite(&relay, &member.code()).expect("invite");
        member.accept_from(&relay, &alice.code()).expect("accepts");
        add_task(&mut member.store, PROJECT, name);
        member.sync(&relay);
        members.push(member);
    }
    let mut members = members.into_iter();
    let mut party = Party {
        dir,
        database,
        relay,
        stream,
        alice,
        bob: members.next().expect("Bob"),
        carol: members.next().expect("Carol"),
        dave: members.next(),
    };
    party.settle();
    party
}

impl Party {
    fn all(&mut self) -> Vec<&mut Device> {
        let mut all = vec![&mut self.alice, &mut self.bob, &mut self.carol];
        all.extend(self.dave.as_mut());
        all
    }

    /// Syncs every device twice, so each has what the others wrote.
    fn settle(&mut self) {
        let relay = self.relay.clone();
        for _ in 0..2 {
            for device in self.all() {
                device.sync(&relay);
            }
        }
    }

    /// Alice removes `account`, completely.
    fn remove(&mut self, account: SyncAccountId) {
        let relay = self.relay.clone();
        let outcome = self
            .alice
            .engine(&relay)
            .remove_member(project(), core(account), &mut random(), now())
            .expect("removed");
        assert_eq!(outcome.waiting, None, "complete");
    }

    /// The relay is replaced by an empty one.
    fn lose_everything(&mut self) {
        self.relay = InProcess::new().with_removal();
    }

    fn backup(&self) -> PathBuf {
        self.dir.path().join("backup.sqlite3")
    }

    /// Copies the relay's database, as a backup does.
    fn back_up(&mut self) {
        self.relay = InProcess::new();
        copy_database(&self.database, &self.backup());
        self.relay = InProcess::at(&self.database).with_removal();
    }

    /// Restores the backup over the relay's database.
    fn restore(&mut self) {
        self.relay = InProcess::new();
        copy_database(&self.backup(), &self.database);
        self.relay = InProcess::at(&self.database).with_removal();
    }

    /// Edits the relay's database directly, as a relay that loses data.
    fn edit_relay(&self, sql: &str) {
        let connection = rusqlite::Connection::open(&self.database).expect("open");
        connection
            .busy_timeout(std::time::Duration::from_secs(5))
            .expect("timeout");
        connection.execute(sql, []).expect("edit");
    }

    /// The records of the relay's roster.
    fn roster(&mut self) -> Vec<RosterRecord> {
        let relay = self.relay.clone();
        records(&relay_roster(&relay, &mut self.alice))
    }

    /// The relay's roster is the one Alice stored, entry by entry.
    fn assert_roster_restored(&mut self) {
        let relay = self.relay.clone();
        let relayed: Vec<String> = relay_roster(&relay, &mut self.alice)
            .entries
            .iter()
            .map(|entry| serde_json::to_string(entry).expect("JSON"))
            .collect();
        let stored: Vec<String> = self
            .alice
            .store
            .roster_entries(core(self.alice.account()), self.stream.as_bytes())
            .expect("entries")
            .into_iter()
            .map(|entry| entry.entry)
            .collect();
        assert_eq!(relayed, stored, "restored unchanged and in order");
    }

    /// The envelopes of `epoch` that the relay's stream holds.
    fn relay_envelopes(&self, epoch: u32) -> Vec<Envelope> {
        self.relay
            .entries(*self.alice.account().as_bytes(), *self.stream.as_bytes())
            .into_iter()
            .map(|entry| entry.envelope)
            .filter(|envelope| envelope.key_epoch == epoch)
            .collect()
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

fn repair(device: &mut Device, relay: &(impl Transport + ?Sized)) -> RepairReport {
    let file = secrets(device.home.path());
    let mut engine = SyncEngine::open(&mut device.store, relay, &file).expect("engine");
    engine
        .repair_with_report(None, &mut random(), now())
        .expect("repair")
}

fn shared(report: &RepairReport) -> &SharedRepair {
    report
        .projects
        .iter()
        .find(|repaired| repaired.project == project())
        .expect("the shared project is in the report")
}

fn repaired(device: &mut Device, relay: &(impl Transport + ?Sized)) -> RepairReport {
    let report = repair(device, relay);
    let outcome = &shared(&report).outcome;
    assert!(
        matches!(outcome, SharedRepairOutcome::Repaired),
        "{outcome:?}"
    );
    assert!(report.skipped().is_empty());
    report
}

/// The envelopes a device keeps for the project, by op: all of them, or
/// only those of the device's own account. A member's copy of an owner's op
/// can change: the owner seals again an op of its own whose envelope it did
/// not keep, and the relay keeps the first envelope it stores.
fn kept(device: &Device, stream: StreamId, all: bool) -> BTreeMap<OpId, String> {
    let own = |op: &OpId| {
        device
            .store
            .op_signer(*op)
            .expect("signer")
            .is_some_and(|signer| signer.account == core(device.account()))
    };
    device
        .store
        .kept_envelopes(stream.as_bytes())
        .expect("kept")
        .into_iter()
        .filter(|(op, _)| all || own(op))
        .collect()
}

/// What Alice and Bob keep before the relay loses data.
fn kept_before(party: &Party) -> [BTreeMap<OpId, String>; 2] {
    [
        kept(&party.alice, party.stream, true),
        kept(&party.bob, party.stream, false),
    ]
}

/// Alice and Bob end with the same tasks and every envelope they kept.
fn assert_converged(party: &mut Party, titles: &[String], before: &[BTreeMap<OpId, String>; 2]) {
    party.settle();
    let stream = party.stream;
    for (device, before) in [&party.alice, &party.bob].into_iter().zip(before) {
        assert_eq!(device.titles(PROJECT), titles);
        let now = kept(device, stream, true);
        for (op, envelope) in before {
            assert_eq!(now.get(op), Some(envelope), "the kept envelope stays");
        }
    }
}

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

fn is_cut(record: &RosterRecord, epoch: u32) -> bool {
    matches!(record, RosterRecord::Cut { epoch: cut, .. } if *cut == epoch)
}

#[test]
fn a_total_loss_after_a_removal_is_repaired_by_the_owner_a_member_and_the_removed_member() {
    let mut party = party(false);
    let carol = party.carol.account();
    party.remove(carol);
    party.settle();
    add_task(&mut party.bob.store, PROJECT, "Bob's at epoch 2");
    party.settle();
    let titles = party.alice.titles(PROJECT);
    assert_eq!(titles.len(), 4, "{titles:?}");
    let carol_titles = party.carol.titles(PROJECT);
    let before = kept_before(&party);
    party.lose_everything();
    let writes = Writes::new(party.relay.clone());

    let report = repaired(&mut party.alice, &writes);
    let project = shared(&report);
    assert_eq!(project.roster_entries_restored, vec![1, 2, 3, 4, 5]);
    assert_eq!(project.manifests_restored, vec![1]);
    // The manifest goes before the cut that names it.
    let log = writes.taken();
    let manifest = log
        .iter()
        .position(|write| write.starts_with("Put") && write.ends_with("/cuts/1"))
        .expect("the manifest is put");
    let roster_posts: Vec<usize> = log
        .iter()
        .enumerate()
        .filter(|(_, write)| write.starts_with("Post") && write.ends_with("/roster"))
        .map(|(at, _)| at)
        .collect();
    assert_eq!(roster_posts.len(), 5, "{log:?}");
    assert!(
        roster_posts[3] < manifest && manifest < roster_posts[4],
        "{log:?}"
    );
    party.assert_roster_restored();
    let waiting: Vec<_> = project
        .waiting
        .iter()
        .map(|waiting| waiting.account)
        .collect();
    assert!(waiting.contains(&core(party.bob.account())), "{waiting:?}");
    assert!(waiting.contains(&core(carol)), "{waiting:?}");

    repaired(&mut party.bob, &party.relay.clone());

    // Carol's repair restores nothing of the project and writes nothing to it.
    let report = repair(&mut party.carol, &writes);
    let project = shared(&report);
    assert!(
        matches!(project.outcome, SharedRepairOutcome::Removed),
        "{:?}",
        project.outcome
    );
    assert!(report.skipped().is_empty(), "a removal is not a skip");
    assert!(project.roster_entries_restored.is_empty());
    assert!(project.envelopes_uploaded.is_empty());
    let project_writes: Vec<String> = writes
        .taken()
        .into_iter()
        .filter(|write| write.contains(&party.stream.to_string()))
        .collect();
    assert!(project_writes.is_empty(), "{project_writes:?}");
    assert_eq!(
        party.carol.titles(PROJECT),
        carol_titles,
        "she keeps her data"
    );

    // Now that every account is back, Alice returns what waited for them:
    // Carol's change of the closed epoch, which the manifest lists.
    let relay = party.relay.clone();
    let report = repaired(&mut party.alice, &relay);
    assert!(shared(&report).waiting.is_empty());
    assert!(shared(&report).unrecoverable.is_empty());
    repaired(&mut party.bob, &relay);
    assert_converged(&mut party, &titles, &before);
    let outcome = party.carol.sync(&relay);
    assert!(outcome.pull.faults.is_empty());
    assert_eq!(party.carol.titles(PROJECT), carol_titles);
}

#[test]
fn a_member_repairing_first_waits_for_the_owner_then_finishes() {
    let mut party = party(false);
    let carol = party.carol.account();
    party.remove(carol);
    party.settle();
    let titles = party.alice.titles(PROJECT);
    let before = kept_before(&party);
    party.lose_everything();
    let relay = party.relay.clone();

    let report = repair(&mut party.bob, &relay);
    assert!(
        matches!(shared(&report).outcome, SharedRepairOutcome::WaitsForOwner),
        "{:?}",
        shared(&report).outcome
    );
    assert_eq!(report.skipped(), vec![project()]);

    repaired(&mut party.alice, &relay);
    party.assert_roster_restored();
    repaired(&mut party.bob, &relay);
    let report = repair(&mut party.carol, &relay);
    assert!(matches!(
        shared(&report).outcome,
        SharedRepairOutcome::Removed
    ));
    repaired(&mut party.alice, &relay);
    assert_converged(&mut party, &titles, &before);
}

#[test]
fn a_manifest_the_relay_lost_is_put_back_by_a_current_member() {
    let mut party = party(false);
    let carol = party.carol.account();
    party.remove(carol);
    party.settle();
    party.edit_relay("DELETE FROM cut_manifests");
    let relay = party.relay.clone();

    let report = repaired(&mut party.bob, &relay);
    assert_eq!(shared(&report).manifests_restored, vec![1]);
    let token = sign_in(&relay, &party.bob);
    let page: CutPage = call(
        &relay,
        Method::Get,
        &format!(
            "/v1/accounts/{}/streams/{}/cuts/1?after=0&limit=10",
            party.alice.account(),
            party.stream
        ),
        None,
        Some(&token),
    )
    .expect("the manifest is back");
    assert_eq!(page.epoch, 1);

    // A device that never saw it verifies the cut and reads the closed epoch.
    let mut laptop = second_device(&relay, 1);
    let outcome = laptop.sync(&relay);
    assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
    assert_eq!(laptop.titles(PROJECT), party.alice.titles(PROJECT));
    let report = repaired(&mut party.alice, &relay);
    assert!(
        shared(&report).manifests_restored.is_empty(),
        "held already"
    );
}

#[test]
fn a_removed_member_cannot_put_back_a_manifest() {
    let mut party = party(false);
    let carol = party.carol.account();
    party.remove(carol);
    party.settle();
    party.edit_relay("DELETE FROM cut_manifests");
    let relay = party.relay.clone();

    let report = repair(&mut party.carol, &relay);
    let project = shared(&report);
    assert!(matches!(project.outcome, SharedRepairOutcome::Removed));
    assert!(project.manifests_restored.is_empty());
}

#[test]
fn a_key_update_the_relay_lost_is_posted_again_by_the_owners_repair() {
    let mut party = party(false);
    let carol = party.carol.account();
    party.remove(carol);
    party.edit_relay("DELETE FROM key_updates");
    let relay = party.relay.clone();
    let outcome = party.bob.sync(&relay);
    assert_eq!(outcome.sharing.key_updates_applied, 0);
    assert_eq!(outcome.sharing.waiting_for_keys, vec![project()]);

    let report = repaired(&mut party.alice, &relay);
    assert_eq!(
        shared(&report).key_updates_reposted,
        vec![core(party.bob.account())]
    );

    let outcome = party.bob.sync(&relay);
    assert_eq!(outcome.sharing.key_updates_applied, 1);
    add_task(&mut party.bob.store, PROJECT, "Bob's at epoch 2");
    party.settle();
    assert!(
        party.relay_envelopes(2).len() >= 2,
        "member.remove and Bob's"
    );
    assert_eq!(party.alice.titles(PROJECT), party.bob.titles(PROJECT));
}

#[test]
fn a_key_update_to_a_member_the_relay_lost_waits_for_that_members_repair() {
    let mut party = party(false);
    let carol = party.carol.account();
    party.remove(carol);
    party.lose_everything();
    let relay = party.relay.clone();

    let report = repaired(&mut party.alice, &relay);
    let bob = shared(&report)
        .waiting
        .iter()
        .find(|waiting| waiting.account == core(party.bob.account()))
        .expect("Bob waits");
    assert_eq!(bob.key_updates, 1);
    assert_eq!(
        party
            .alice
            .store
            .outgoing_key_updates()
            .expect("saved")
            .len(),
        1,
        "kept for Bob's return"
    );

    repaired(&mut party.bob, &relay);
    let report = repaired(&mut party.alice, &relay);
    assert_eq!(
        shared(&report).key_updates_reposted,
        vec![core(party.bob.account())]
    );
    let outcome = party.bob.sync(&relay);
    assert_eq!(outcome.sharing.key_updates_applied, 1);
}

#[test]
fn a_restore_taken_between_the_removal_and_its_cut_is_repaired() {
    let mut party = party(false);
    let carol = party.carol.account();
    // The removal stops before its manifest reaches the relay.
    let failing = fail_once(&party.relay, Method::Put, "/cuts/", 0, false);
    let outcome = party
        .alice
        .engine(&failing)
        .remove_member(project(), core(carol), &mut random(), now())
        .expect("removal");
    assert_eq!(outcome.waiting, Some(RemovalStep::RemovalAppended));
    party.back_up();
    let relay = party.relay.clone();
    party.alice.sync(&relay);
    party.bob.sync(&relay);
    add_task(&mut party.bob.store, PROJECT, "Bob's at epoch 2");
    party.bob.sync(&relay);
    party.alice.sync(&relay);
    party.bob.sync(&relay);
    let titles = party.alice.titles(PROJECT);
    let before = kept_before(&party);
    party.restore();
    let relay = party.relay.clone();
    assert!(matches!(
        party.roster()[..],
        [.., RosterRecord::Remove { new_epoch: 2, .. }]
    ));

    // Bob holds the cut, but only the owner may put its manifest back.
    let report = repair(&mut party.bob, &relay);
    assert!(
        matches!(shared(&report).outcome, SharedRepairOutcome::WaitsForOwner),
        "{:?}",
        shared(&report).outcome
    );

    let report = repaired(&mut party.alice, &relay);
    let project = shared(&report);
    assert_eq!(project.roster_entries_restored, vec![5]);
    assert_eq!(project.manifests_restored, vec![1]);
    assert!(!project.removal_continued, "the cut was restored, not made");
    party.assert_roster_restored();

    repaired(&mut party.bob, &relay);
    // Carol never saw her removal: her repair learns of it.
    let report = repair(&mut party.carol, &relay);
    assert!(
        matches!(shared(&report).outcome, SharedRepairOutcome::Removed),
        "{:?}",
        shared(&report).outcome
    );
    assert_converged(&mut party, &titles, &before);
}

#[test]
fn an_interrupted_removal_the_relay_lost_is_finished_after_the_closed_epoch_returns() {
    let mut party = party(false);
    party.back_up();
    let relay = party.relay.clone();
    add_task(&mut party.bob.store, PROJECT, "Bob's late at epoch 1");
    party.bob.sync(&relay);
    party.alice.sync(&relay);
    let late = party
        .alice
        .store
        .all_ops()
        .expect("ops")
        .into_iter()
        .find(|op| String::from_utf8_lossy(&op.body).contains("late at epoch 1"))
        .expect("Alice holds Bob's late change")
        .id;
    let carol = party.carol.account();
    let failing = fail_once(&relay, Method::Put, "/cuts/", 0, false);
    let outcome = party
        .alice
        .engine(&failing)
        .remove_member(project(), core(carol), &mut random(), now())
        .expect("removal");
    assert_eq!(outcome.waiting, Some(RemovalStep::RemovalAppended));
    // The relay loses the removal record and Bob's late change.
    party.restore();
    let relay = party.relay.clone();
    assert!(
        !party
            .roster()
            .iter()
            .any(|record| matches!(record, RosterRecord::Remove { .. }))
    );

    let report = repaired(&mut party.alice, &relay);
    let project = shared(&report);
    assert_eq!(project.roster_entries_restored, vec![4]);
    assert!(project.removal_continued);
    assert!(
        project.envelopes_uploaded.contains(&late),
        "before the removal record"
    );
    assert!(
        project.unrecoverable.is_empty(),
        "{:?}",
        project.unrecoverable
    );
    assert!(is_cut(party.roster().last().expect("an entry"), 1));
    party.alice.sync(&relay);
    assert_eq!(party.alice.count_ops(OpKind::MemberRemove), 1);

    // Bob's late change is in the cut, so no device rejects it.
    repaired(&mut party.bob, &relay);
    party.settle();
    for device in [&party.alice, &party.bob] {
        assert!(
            device
                .titles(PROJECT)
                .contains(&"Bob's late at epoch 1".to_owned())
        );
    }
    assert_eq!(party.alice.titles(PROJECT), party.bob.titles(PROJECT));
}

#[test]
fn two_removals_are_restored_in_order_with_both_manifests() {
    let mut party = party(true);
    let carol = party.carol.account();
    party.remove(carol);
    party.settle();
    let dave = party.dave.as_ref().expect("Dave").account();
    party.remove(dave);
    party.settle();
    add_task(&mut party.bob.store, PROJECT, "Bob's at epoch 3");
    party.settle();
    let titles = party.alice.titles(PROJECT);
    let before = kept_before(&party);
    party.lose_everything();
    let relay = party.relay.clone();

    let report = repaired(&mut party.alice, &relay);
    let project = shared(&report);
    assert_eq!(project.roster_entries_restored, (1..=8).collect::<Vec<_>>());
    assert_eq!(project.manifests_restored, vec![1, 2]);
    party.assert_roster_restored();
    assert!(is_cut(&party.roster()[5], 1) && is_cut(&party.roster()[7], 2));

    repaired(&mut party.bob, &relay);
    for removed in [&mut party.carol, party.dave.as_mut().expect("Dave")] {
        let report = repair(removed, &relay);
        assert!(
            matches!(shared(&report).outcome, SharedRepairOutcome::Removed),
            "{:?}",
            shared(&report).outcome
        );
    }
    repaired(&mut party.alice, &relay);
    repaired(&mut party.bob, &relay);
    assert_converged(&mut party, &titles, &before);
}

#[test]
fn an_unsent_change_sealed_at_the_closed_epoch_is_sealed_again_once_by_repair() {
    let mut party = party(false);
    add_task(&mut party.bob.store, PROJECT, "Sealed too early");
    // Bob's device seals it at epoch 1, and loses the connection.
    let dropping = fail_once(&party.relay, Method::Post, "/ops", 0, false);
    let _ = tracker_sync::sync_once(
        &mut party.bob.store,
        &dropping,
        &secrets(party.bob.home.path()),
        &mut random(),
        now(),
        None,
    )
    .expect_err("the push is lost");
    let carol = party.carol.account();
    party.remove(carol);
    party.lose_everything();
    let relay = party.relay.clone();
    repaired(&mut party.alice, &relay);
    // Bob's account is back, so Alice's key update for epoch 2 reaches him.
    repaired(&mut party.bob, &relay);
    let report = repaired(&mut party.alice, &relay);
    assert_eq!(
        shared(&report).key_updates_reposted,
        vec![core(party.bob.account())]
    );

    let report = repaired(&mut party.bob, &relay);
    assert!(shared(&report).unrecoverable.is_empty());
    assert!(party.bob.store.outbox().expect("outbox").is_empty());
    let sealed_again: Vec<Envelope> = party
        .relay_envelopes(2)
        .into_iter()
        .filter(|envelope| envelope.device == party.bob.engine(&relay).device_id())
        .collect();
    assert_eq!(sealed_again.len(), 1, "sealed again at the roster epoch");

    let held = party.relay_envelopes(2).len();
    let report = repaired(&mut party.bob, &relay);
    assert!(shared(&report).envelopes_uploaded.is_empty(), "no loop");
    assert!(shared(&report).ops_sealed.is_empty());
    assert_eq!(party.relay_envelopes(2).len(), held);
    party.alice.sync(&relay);
    assert!(
        party
            .alice
            .titles(PROJECT)
            .contains(&"Sealed too early".to_owned())
    );
}

/// A removed member who pushes at the closed epoch to a relay restored to
/// before the removal, before the owner repairs: repair still puts the cut
/// back, and every remaining device rejects what the member pushed, also a
/// device that took it from the restored relay.
#[test]
fn a_cut_goes_back_although_the_removed_member_pushed_to_the_restored_relay() {
    let mut party = party(true);
    party.back_up();
    let bob = party.bob.account();
    party.remove(bob);
    let relay = party.relay.clone();
    // Carol learns of the removal before the restore; Dave does not.
    party.carol.sync(&relay);
    party.carol.sync(&relay);
    let titles = party.alice.titles(PROJECT);
    party.restore();
    let relay = party.relay.clone();
    let bob_device = party.bob.engine(&relay).device_id();
    let bobs = |party: &Party| {
        party
            .relay_envelopes(1)
            .iter()
            .filter(|envelope| envelope.device == bob_device)
            .count()
    };
    let before = bobs(&party);
    add_task(&mut party.bob.store, PROJECT, "after the removal");
    party.bob.sync(&relay);
    assert_eq!(
        bobs(&party),
        before + 1,
        "the restored relay took the removed member's new envelope"
    );
    let dave = party.dave.as_mut().expect("Dave");
    dave.sync(&relay);
    assert!(
        dave.titles(PROJECT)
            .contains(&"after the removal".to_owned()),
        "Dave took it from the restored relay"
    );
    let _ = sync_once(
        &mut party.carol.store,
        &relay,
        &secrets(party.carol.home.path()),
        &mut random(),
        now(),
        None,
    );

    repaired(&mut party.alice, &relay);

    assert!(
        party.roster().iter().any(|record| is_cut(record, 1)),
        "the relay holds the cut of epoch 1"
    );
    party.assert_roster_restored();
    add_task(&mut party.bob.store, PROJECT, "after the repair");
    let outcome = party.bob.sync(&relay);
    assert_eq!(
        outcome.sharing.removed_from.len(),
        1,
        "Bob is removed again"
    );
    assert_eq!(bobs(&party), before + 1, "and the relay refuses his push");
    // Carol knew more than the restored relay, so she repairs too.
    repaired(&mut party.carol, &relay);
    party.settle();
    // What Bob left on the relay stalls no one's stream.
    add_task(&mut party.carol.store, PROJECT, "Carol's after the repair");
    party.settle();
    let mut titles = titles;
    titles.push("Carol's after the repair".to_owned());
    titles.sort();
    let mut laptop = second_device(&relay, 1);
    let dave = party.dave.as_mut().expect("Dave");
    for (who, device) in [
        ("Alice", &mut party.alice),
        ("Carol", &mut party.carol),
        ("Dave", dave),
        ("Alice's new device", &mut laptop),
    ] {
        let outcome = device.sync(&relay);
        assert!(outcome.pull.faults.is_empty(), "{who}: {outcome:?}");
        assert!(
            outcome.push.refused.is_empty() && outcome.push.stopped.is_empty(),
            "{who}: {outcome:?}"
        );
        assert_eq!(
            device.titles(PROJECT),
            titles,
            "{who} rejects what Bob pushed after the restore"
        );
    }
    // Those that read it keep it as rejected: Dave once he verified the
    // cut, the new device as it pulled it.
    let dave = party.dave.as_ref().expect("Dave");
    let cut_rejected = dave
        .store
        .cut_rejected_envelopes(party.stream.as_bytes())
        .expect("rejected");
    assert!(
        cut_rejected.iter().any(|(_, json)| {
            serde_json::from_str::<Envelope>(json)
                .expect("envelope")
                .device
                == bob_device
        }),
        "{cut_rejected:?}"
    );
    let rejected = laptop.store.rejected_records().expect("rejected");
    assert!(
        rejected
            .iter()
            .any(|record| record.reason.contains("does not list it")),
        "{rejected:?}"
    );
}
