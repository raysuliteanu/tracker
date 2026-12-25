//! `tracker sync repair` with device lists (docs/sync-wire-protocol.md,
//! "Repair with device lists"; docs/sync-encryption.md, "Threat model
//! additions for device removal" and "Tests for device removal"): the
//! account's own list goes back in order with each removal's manifest put
//! first, a relay entry that differs stops the repair, the keyring and the
//! streams follow without what a removal rejected, other accounts' lists go
//! back up to their first removal, and rosters with their device cuts and
//! device cut manifests, in either order of the people involved.
//!
//! The relay in process keeps device lists and its database is a file, so
//! that it can lose data by being restored from a copy (a backup), emptied,
//! or edited directly.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use std::path::{Path, PathBuf};

use support::{InProcess, add_project, add_task, phrase, random, secrets, sharing::*};
use tracker_core::SyncAccountId as CoreAccount;
use tracker_proto::{DeviceId, DeviceState, RosterRecord, SyncAccountId};
use tracker_sync::{
    AccountListOutcome, DeviceListRepairStop, DeviceRemoval, Method, RepairReport, Request,
    Response, Retirement, SharedRepair, SharedRepairOutcome, SyncError, SyncOutcome, Transport,
    TransportError, join_account, sync_once,
};

const LATE: [u8; 16] = [9; 16];

/// The relay, its database a file in a directory of its own.
struct Relay {
    dir: tempfile::TempDir,
    database: PathBuf,
    lists: bool,
    inner: InProcess,
}

impl Relay {
    fn new(lists: bool) -> Self {
        let dir = tempfile::tempdir().expect("relay dir");
        let database = dir.path().join("relay.sqlite3");
        let inner = open(&database, lists);
        Self {
            dir,
            database,
            lists,
            inner,
        }
    }

    fn backup(&self) -> PathBuf {
        self.dir.path().join("backup.sqlite3")
    }

    /// Closes the relay's database, runs `change` on its files, and opens
    /// it again, keeping device lists if `lists`.
    fn reopen(&mut self, lists: bool, change: impl FnOnce(&Self)) {
        self.inner = InProcess::new();
        change(self);
        self.lists = lists;
        self.inner = open(&self.database, lists);
    }

    /// Copies the relay's database, as a backup does.
    fn back_up(&mut self) {
        self.reopen(self.lists, |relay| {
            copy_database(&relay.database, &relay.backup());
        });
    }

    /// Restores the backup over the relay's database.
    fn restore(&mut self) {
        self.reopen(self.lists, |relay| {
            copy_database(&relay.backup(), &relay.database);
        });
    }

    /// Replaces the relay by an empty one at the same origin.
    fn lose_everything(&mut self) {
        self.reopen(self.lists, |relay| {
            for suffix in ["", "-wal", "-shm"] {
                let mut path = relay.database.as_os_str().to_owned();
                path.push(suffix);
                let _ = std::fs::remove_file(PathBuf::from(path));
            }
        });
    }

    /// Edits the relay's database directly, as a relay that loses data.
    fn edit(&self, sql: &str) {
        let connection = rusqlite::Connection::open(&self.database).expect("open");
        connection
            .busy_timeout(std::time::Duration::from_secs(5))
            .expect("timeout");
        connection.execute(sql, []).expect("edit");
    }

    /// Each device's state on the list the relay stores for `account`.
    fn listed(&self, account: SyncAccountId) -> Vec<(DeviceId, DeviceState)> {
        self.inner
            .device_list(account)
            .map(|chain| {
                chain
                    .devices()
                    .iter()
                    .map(|device| (device.device_id, device.state()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn head(&self, account: SyncAccountId) -> u64 {
        self.inner
            .device_list(account)
            .map_or(0, |chain| chain.head().get())
    }
}

impl Transport for Relay {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        self.inner.send(request)
    }
}

fn open(database: &Path, lists: bool) -> InProcess {
    let relay = InProcess::at(database);
    if lists {
        relay.with_device_list()
    } else {
        relay.with_removal()
    }
}

/// Copies a closed relay's SQLite files.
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

fn id(device: &Device) -> DeviceId {
    let (_, id) = device.store.local_identity().expect("read").expect("id");
    DeviceId::from_bytes(*id.as_bytes())
}

fn core_device(device: DeviceId) -> tracker_core::DeviceId {
    tracker_core::DeviceId::from_bytes(*device.as_bytes())
}

fn core(account: SyncAccountId) -> CoreAccount {
    CoreAccount::from_bytes(*account.as_bytes())
}

fn try_sync(device: &mut Device, relay: &Relay) -> Result<SyncOutcome, SyncError> {
    sync_once(
        &mut device.store,
        relay,
        &secrets(device.home.path()),
        &mut random(),
        now(),
        None,
    )
}

fn repair(device: &mut Device, relay: &Relay) -> Result<RepairReport, SyncError> {
    device
        .engine(relay)
        .repair_with_report(None, &mut random(), now())
}

fn repaired(device: &mut Device, relay: &Relay) -> RepairReport {
    let report = repair(device, relay).expect("repair");
    assert!(report.skipped().is_empty(), "{:?}", report.projects);
    report
}

fn shared(report: &RepairReport) -> &SharedRepair {
    report
        .projects
        .iter()
        .find(|repair| repair.project == project())
        .expect("the project's repair")
}

fn remove(by: &mut Device, relay: &Relay, seed: u8, device: DeviceId) {
    let outcome = by
        .engine(relay)
        .remove_device(core_device(device), &phrase(seed), &mut random(), now())
        .expect("remove");
    assert!(
        matches!(outcome, DeviceRemoval::Removed { .. }),
        "{outcome:?}"
    );
}

fn maps(device: &mut Device, project: [u8; 16]) -> bool {
    let relay = InProcess::new();
    device.engine(&relay).latest_epoch(&project).is_some()
}

fn rejoin(device: &mut Device, relay: &Relay, seed: u8) {
    let phrase = phrase(seed);
    let file = secrets(device.home.path());
    join_account(
        &mut device.store,
        relay,
        &mut random(),
        enroll(&phrase, &file),
    )
    .expect("join again");
}

/// Sync stops on the account's list, and says that repair is the remedy.
fn assert_told_to_repair(device: &mut Device, relay: &Relay) {
    let stopped = try_sync(device, relay);
    assert!(
        matches!(&stopped, Err(SyncError::RelayFault(message)) if message.contains("tracker sync repair")),
        "{stopped:?}"
    );
}

/// Two devices of account 1, the second with a task in the Inbox.
fn two_devices(relay: &Relay) -> (Device, Device) {
    let mut first = account(relay, 1);
    let mut second = second_device(relay, 1);
    first.sync(relay);
    add_task(&mut second.store, INBOX, "from the second");
    second.sync(relay);
    first.sync(relay);
    (first, second)
}

#[test]
fn a_lost_removal_goes_back_with_its_manifest_and_the_removed_device_learns_it() {
    let mut relay = Relay::new(true);
    let (mut first, mut second) = two_devices(&relay);
    let account = first.account();
    relay.back_up();
    remove(&mut first, &relay, 1, id(&second));
    relay.restore();
    assert_eq!(relay.head(account), 2, "the backup lost the removal");

    assert_told_to_repair(&mut first, &relay);
    let report = repaired(&mut first, &relay);

    assert_eq!(report.device_list.entries_restored, vec![3]);
    assert_eq!(
        report.device_list.manifests_restored,
        vec![core_device(id(&second))]
    );
    assert_eq!(
        relay.listed(account),
        vec![
            (id(&first), DeviceState::Live),
            (id(&second), DeviceState::Removed)
        ]
    );
    let removed = try_sync(&mut second, &relay);
    assert!(
        matches!(removed, Err(SyncError::DeviceRemoved { .. })),
        "{removed:?}"
    );
    first.sync(&relay);
    assert_eq!(first.titles(INBOX), vec!["from the second"]);
    let mut third = second_device(&relay, 1);
    third.sync(&relay);
    assert_eq!(third.titles(INBOX), vec!["from the second"]);
    assert!(
        third
            .store
            .device_manifest(core(account), core_device(id(&second)))
            .expect("read")
            .is_some(),
        "a device that joins after repair reads the manifest"
    );
}

#[test]
fn the_removed_device_syncs_with_a_relay_that_lost_its_removal_until_a_device_repairs() {
    let mut relay = Relay::new(true);
    let (mut first, mut second) = two_devices(&relay);
    relay.back_up();
    remove(&mut first, &relay, 1, id(&second));
    relay.restore();

    try_sync(&mut second, &relay).expect("the relay serves the removed device again");
    assert_told_to_repair(&mut first, &relay);

    repaired(&mut first, &relay);
    let removed = try_sync(&mut second, &relay);
    assert!(
        matches!(removed, Err(SyncError::DeviceRemoved { .. })),
        "{removed:?}"
    );
}

#[test]
fn a_removal_goes_back_although_the_removed_device_sent_changes_to_the_restored_relay() {
    let mut relay = Relay::new(true);
    let (mut first, mut second) = two_devices(&relay);
    let mut third = second_device(&relay, 1);
    third.sync(&relay);
    let account = first.account();
    relay.back_up();
    remove(&mut first, &relay, 1, id(&second));
    third.sync(&relay);
    relay.restore();
    add_task(&mut second.store, INBOX, "after the removal");
    second.sync(&relay);

    assert_told_to_repair(&mut first, &relay);
    assert_eq!(first.titles(INBOX), vec!["from the second"]);

    let report = repaired(&mut first, &relay);

    assert_eq!(report.device_list.entries_restored, vec![4]);
    assert_eq!(
        relay.listed(account)[1],
        (id(&second), DeviceState::Removed)
    );
    let removed = try_sync(&mut second, &relay);
    assert!(
        matches!(removed, Err(SyncError::DeviceRemoved { .. })),
        "{removed:?}"
    );
    first.sync(&relay);
    third.sync(&relay);
    let mut fourth = second_device(&relay, 1);
    fourth.sync(&relay);
    for device in [&mut first, &mut third, &mut fourth] {
        assert_eq!(
            device.titles(INBOX),
            vec!["from the second"],
            "what the removed device sent after the restore stays rejected"
        );
    }
}

/// A faulty relay that refuses every removal sent back `returned`.
struct RefusesReturnedRemovals<'a>(&'a Relay);

impl Transport for RefusesReturnedRemovals<'_> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let returned = request.method == Method::Post
            && request.path == "/v1/device-list"
            && request.body.as_deref().is_some_and(|body| {
                serde_json::from_slice::<serde_json::Value>(body).expect("JSON")["returned"]
                    == serde_json::json!(true)
            });
        if returned {
            return Ok(Response {
                status: 409,
                body: br#"{"code":"head_changed"}"#.to_vec(),
                retry_after: None,
                request_id: None,
            });
        }
        self.0.send(request)
    }
}

#[test]
fn a_relay_that_refuses_a_returned_removal_with_its_manifest_stored_stops_the_repair() {
    let mut relay = Relay::new(true);
    let (mut first, second) = two_devices(&relay);
    relay.back_up();
    remove(&mut first, &relay, 1, id(&second));
    relay.restore();

    let stopped = first
        .engine(&RefusesReturnedRemovals(&relay))
        .repair_with_report(None, &mut random(), now());
    assert!(
        matches!(
            stopped,
            Err(SyncError::DeviceListRepair(DeviceListRepairStop::Refused {
                index: 3
            }))
        ),
        "{stopped:?}"
    );
}

#[test]
fn a_relay_that_lost_everything_gets_back_the_list_and_only_what_the_manifest_lists() {
    let mut relay = Relay::new(true);
    let mut first = account(&relay, 1);
    let mut second = second_device(&relay, 1);
    let mut third = second_device(&relay, 1);
    add_task(&mut second.store, INBOX, "listed");
    second.sync(&relay);
    first.sync(&relay);
    third.sync(&relay);
    relay.back_up();
    // Applied by the third device, then lost by the relay before the
    // removal, so that the manifest lacks them.
    add_task(&mut second.store, INBOX, "not listed");
    add_project(&mut second.store, LATE, "Late");
    second.sync(&relay);
    third.sync(&relay);
    assert!(maps(&mut third, LATE));
    relay.restore();
    remove(&mut first, &relay, 1, id(&second));
    assert!(
        try_sync(&mut third, &relay).is_err(),
        "the relay lost entries"
    );
    assert_eq!(third.titles(INBOX), vec!["listed"]);
    assert!(!maps(&mut third, LATE));

    relay.lose_everything();
    let report = repaired(&mut third, &relay);

    assert_eq!(report.device_list.entries_restored, vec![1, 2, 3, 4]);
    let mut fourth = second_device(&relay, 1);
    fourth.sync(&relay);
    assert_eq!(fourth.titles(INBOX), vec!["listed"]);
    assert!(maps(&mut fourth, INBOX));
    assert!(
        !maps(&mut fourth, LATE),
        "a keyring record that the manifest lacks does not come back"
    );
    assert_eq!(
        relay.listed(first.account())[1],
        (id(&second), DeviceState::Removed)
    );
}

#[test]
fn a_lost_retirement_goes_back() {
    let mut relay = Relay::new(true);
    let (mut first, mut second) = two_devices(&relay);
    let account = first.account();
    relay.back_up();
    let retired = second
        .engine(&relay)
        .retire_device(&mut random(), now())
        .expect("retire");
    assert!(matches!(retired, Retirement::Retired { .. }), "{retired:?}");
    first.sync(&relay);
    relay.restore();

    assert_told_to_repair(&mut first, &relay);
    let report = repaired(&mut first, &relay);

    assert_eq!(report.device_list.entries_restored, vec![3]);
    assert!(report.device_list.manifests_restored.is_empty());
    assert_eq!(
        relay.listed(account),
        vec![
            (id(&first), DeviceState::Live),
            (id(&second), DeviceState::Retired)
        ]
    );
    first.sync(&relay);
    let mut third = second_device(&relay, 1);
    third.sync(&relay);
    assert_eq!(
        third.titles(INBOX),
        vec!["from the second"],
        "what a retired device signed still counts"
    );
}

#[test]
fn a_device_that_joined_again_after_its_removal_waits_for_another_device_to_repair() {
    let mut relay = Relay::new(true);
    let (mut first, mut second) = two_devices(&relay);
    let account = first.account();
    relay.back_up();
    let old = id(&second);
    remove(&mut first, &relay, 1, old);
    assert!(try_sync(&mut second, &relay).is_err());
    rejoin(&mut second, &relay, 1);
    second.sync(&relay);
    first.sync(&relay);
    let new = id(&second);
    assert_ne!(new, old);
    relay.restore();

    let waits = repair(&mut second, &relay);
    assert!(
        matches!(
            waits,
            Err(SyncError::DeviceListRepair(DeviceListRepairStop::NotListed { index: 3, device }))
                if device == core_device(old)
        ),
        "{waits:?}"
    );

    let report = repaired(&mut first, &relay);
    assert_eq!(report.device_list.entries_restored, vec![3, 4]);
    assert_eq!(
        relay.listed(account),
        vec![
            (id(&first), DeviceState::Live),
            (old, DeviceState::Removed),
            (new, DeviceState::Live)
        ]
    );
    repaired(&mut second, &relay);
    second.sync(&relay);
    assert_eq!(second.titles(INBOX), vec!["from the second"]);
}

#[test]
fn a_new_device_that_joins_a_restored_relay_before_repair_stops_an_existing_devices_repair() {
    let mut relay = Relay::new(true);
    let mut first = account(&relay, 1);
    relay.back_up();
    let _second = second_device(&relay, 1);
    first.sync(&relay);
    relay.restore();
    let _new = second_device(&relay, 1);

    let stopped = repair(&mut first, &relay);
    assert!(
        matches!(
            stopped,
            Err(SyncError::DeviceListRepair(
                DeviceListRepairStop::Conflict { index: 2 }
            ))
        ),
        "{stopped:?}"
    );
}

#[test]
fn a_lost_manifest_goes_back() {
    let relay = Relay::new(true);
    let (mut first, second) = two_devices(&relay);
    remove(&mut first, &relay, 1, id(&second));
    relay.edit("DELETE FROM device_manifests");

    let report = repaired(&mut first, &relay);

    assert!(report.device_list.entries_restored.is_empty());
    assert_eq!(
        report.device_list.manifests_restored,
        vec![core_device(id(&second))]
    );
    let mut third = second_device(&relay, 1);
    third.sync(&relay);
    assert!(
        third
            .store
            .device_manifest(core(first.account()), core_device(id(&second)))
            .expect("read")
            .is_some()
    );
    assert_eq!(third.titles(INBOX), vec!["from the second"]);
}

#[test]
fn an_account_with_no_list_repairs_as_before_with_and_without_device_lists() {
    let mut relay = Relay::new(false);
    let mut first = account(&relay, 1);
    add_task(&mut first.store, INBOX, "before the backup");
    first.sync(&relay);
    relay.back_up();
    add_task(&mut first.store, INBOX, "after the backup");
    first.sync(&relay);
    relay.restore();

    let report = repaired(&mut first, &relay);
    assert_eq!(report.device_list, Default::default());

    relay.reopen(true, |relay| {
        copy_database(&relay.backup(), &relay.database)
    });
    let report = repaired(&mut first, &relay);
    assert_eq!(report.device_list, Default::default());
    assert_eq!(relay.head(first.account()), 0, "repair creates no list");
    let mut second = second_device(&relay, 1);
    second.sync(&relay);
    assert_eq!(
        second.titles(INBOX),
        vec!["after the backup", "before the backup"]
    );
}

#[test]
fn a_relay_that_does_not_keep_device_lists_stops_the_repair_of_an_account_with_one() {
    let mut relay = Relay::new(true);
    let (mut first, _second) = two_devices(&relay);
    relay.reopen(false, |_| {});

    let stopped = repair(&mut first, &relay);
    assert!(
        matches!(stopped, Err(SyncError::DeviceListNotKept)),
        "{stopped:?}"
    );
}

/// Alice owns `PROJECT` and has a second device; Bob accepted, and has a
/// second device too. The relay was backed up then, before either second
/// device wrote a task in the project.
struct Party {
    relay: Relay,
    alice: Device,
    alice2: Device,
    bob: Device,
    bob2: Device,
}

fn party() -> Party {
    let mut relay = Relay::new(true);
    let mut alice = account(&relay, 1);
    let mut alice2 = second_device(&relay, 1);
    let mut bob = invitee(&relay, 2);
    let mut bob2 = second_device(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite Bob");
    bob.accept_from(&relay, &alice.code()).expect("Bob accepts");
    for device in [&mut alice, &mut alice2, &mut bob, &mut bob2] {
        device.sync(&relay);
    }
    alice.sync(&relay);
    relay.back_up();
    add_task(&mut alice2.store, PROJECT, "by Alice's second");
    alice2.sync(&relay);
    add_task(&mut bob2.store, PROJECT, "by Bob's second");
    bob2.sync(&relay);
    for _ in 0..2 {
        alice.sync(&relay);
        bob.sync(&relay);
    }
    Party {
        relay,
        alice,
        alice2,
        bob,
        bob2,
    }
}

impl Party {
    /// Alice removes her second device, and her device writes its device
    /// cut; Bob syncs.
    fn alice_removes_her_second(&mut self) {
        let device = id(&self.alice2);
        remove(&mut self.alice, &self.relay, 1, device);
        self.settle();
        assert!(self.device_cuts().contains(&(self.alice.account(), device)));
    }

    /// Bob removes his second device, and Alice's device writes its device
    /// cut.
    fn bob_removes_his_second(&mut self) {
        let device = id(&self.bob2);
        remove(&mut self.bob, &self.relay, 2, device);
        self.settle();
        assert!(self.device_cuts().contains(&(self.bob.account(), device)));
    }

    fn settle(&mut self) {
        self.alice.sync(&self.relay);
        self.bob.sync(&self.relay);
        self.alice.sync(&self.relay);
    }

    /// The device cuts that the relay's roster holds.
    fn device_cuts(&mut self) -> Vec<(SyncAccountId, DeviceId)> {
        records(&relay_roster(&self.relay, &mut self.alice))
            .into_iter()
            .filter_map(|record| match record {
                RosterRecord::DeviceCut {
                    account_id,
                    device_id,
                    ..
                } => Some((account_id, device_id)),
                _ => None,
            })
            .collect()
    }

    /// Carol accepts an invitation now, and sees the project's tasks.
    fn newcomer_titles(&mut self) -> Vec<String> {
        let mut carol = invitee(&self.relay, 3);
        self.alice
            .invite(&self.relay, &carol.code())
            .expect("invite Carol");
        carol
            .accept_from(&self.relay, &self.alice.code())
            .expect("Carol accepts");
        carol.sync(&self.relay);
        carol.titles(PROJECT)
    }
}

#[test]
fn the_owner_repairs_first_after_losing_her_device_removal_its_device_cut_and_the_envelopes() {
    let mut party = party();
    party.alice_removes_her_second();
    let alice2 = id(&party.alice2);
    party.relay.restore();

    let report = repaired(&mut party.alice, &party.relay);
    assert_eq!(report.device_list.entries_restored, vec![3]);
    let project = shared(&report);
    assert!(matches!(project.outcome, SharedRepairOutcome::Repaired));
    assert_eq!(project.device_cut_manifests_restored.len(), 1);
    assert_eq!(
        (
            project.device_cut_manifests_restored[0].account,
            project.device_cut_manifests_restored[0].device
        ),
        (core(party.alice.account()), core_device(alice2))
    );
    assert!(
        party
            .device_cuts()
            .contains(&(party.alice.account(), alice2))
    );

    let report = repaired(&mut party.bob, &party.relay);
    assert!(matches!(
        shared(&report).outcome,
        SharedRepairOutcome::Repaired
    ));
    party.settle();
    assert_eq!(
        party.newcomer_titles(),
        vec!["by Alice's second", "by Bob's second"]
    );
}

#[test]
fn a_member_who_repairs_first_waits_for_the_owner_then_finishes() {
    let mut party = party();
    party.alice_removes_her_second();
    let alice = party.alice.account();
    party.relay.restore();
    let outcome = try_sync(&mut party.bob, &party.relay).expect("sync");
    assert!(
        outcome
            .sharing
            .device_list_faults
            .iter()
            .any(|(account, error)| *account == core(alice)
                && error.to_string().contains("tracker sync repair")),
        "{:?}",
        outcome.sharing.device_list_faults
    );

    let report = repair(&mut party.bob, &party.relay).expect("repair");
    assert!(
        matches!(shared(&report).outcome, SharedRepairOutcome::WaitsForOwner),
        "{:?}",
        shared(&report).outcome
    );
    let list = report
        .account_lists
        .iter()
        .find(|list| list.account == core(alice))
        .expect("Alice's list");
    assert!(
        matches!(
            list.outcome,
            AccountListOutcome::WaitsForAccount { index: 3 }
        ),
        "{list:?}"
    );

    repaired(&mut party.alice, &party.relay);
    let report = repaired(&mut party.bob, &party.relay);
    let list = report
        .account_lists
        .iter()
        .find(|list| list.account == core(alice))
        .expect("Alice's list");
    assert!(
        matches!(list.outcome, AccountListOutcome::Complete),
        "{list:?}"
    );
    party.settle();
    assert_eq!(
        party.newcomer_titles(),
        vec!["by Alice's second", "by Bob's second"]
    );
}

#[test]
fn lost_manifests_go_back_from_a_member_and_the_owner() {
    let mut party = party();
    party.alice_removes_her_second();
    let alice2 = id(&party.alice2);
    party.relay.edit("DELETE FROM device_cut_manifests");
    party.relay.edit("DELETE FROM device_manifests");

    let report = repaired(&mut party.bob, &party.relay);
    let project = shared(&report);
    assert_eq!(project.device_cut_manifests_restored.len(), 1);
    assert_eq!(
        project.device_cut_manifests_restored[0].device,
        core_device(alice2)
    );
    assert!(report.device_list.manifests_restored.is_empty());

    let report = repaired(&mut party.alice, &party.relay);
    assert_eq!(
        report.device_list.manifests_restored,
        vec![core_device(alice2)]
    );
    assert!(shared(&report).device_cut_manifests_restored.is_empty());
    let mut alice3 = second_device(&party.relay, 1);
    alice3.sync(&party.relay);
    assert!(
        alice3
            .store
            .device_manifest(core(party.alice.account()), core_device(alice2))
            .expect("read")
            .is_some()
    );
    assert_eq!(
        party.newcomer_titles(),
        vec!["by Alice's second", "by Bob's second"]
    );
}

#[test]
fn a_members_device_removal_goes_back_when_the_owner_repairs_first() {
    let mut party = party();
    party.bob_removes_his_second();
    let (bob, bob2) = (party.bob.account(), id(&party.bob2));
    party.relay.restore();

    let report = repaired(&mut party.alice, &party.relay);
    let list = report
        .account_lists
        .iter()
        .find(|list| list.account == core(bob))
        .expect("Bob's list");
    assert!(
        matches!(
            list.outcome,
            AccountListOutcome::WaitsForAccount { index: 3 }
        ),
        "{list:?}"
    );
    assert!(party.device_cuts().contains(&(bob, bob2)));

    let report = repaired(&mut party.bob, &party.relay);
    assert_eq!(report.device_list.entries_restored, vec![3]);
    assert_eq!(party.relay.listed(bob)[1], (bob2, DeviceState::Removed));
    party.settle();
    assert_eq!(
        party.newcomer_titles(),
        vec!["by Alice's second", "by Bob's second"]
    );
}

#[test]
fn a_members_device_removal_goes_back_when_the_member_repairs_first() {
    let mut party = party();
    party.bob_removes_his_second();
    let (bob, bob2) = (party.bob.account(), id(&party.bob2));
    party.relay.restore();

    let report = repair(&mut party.bob, &party.relay).expect("repair");
    assert_eq!(report.device_list.entries_restored, vec![3]);
    assert!(
        matches!(shared(&report).outcome, SharedRepairOutcome::WaitsForOwner),
        "{:?}",
        shared(&report).outcome
    );

    let report = repaired(&mut party.alice, &party.relay);
    let list = report
        .account_lists
        .iter()
        .find(|list| list.account == core(bob))
        .expect("Bob's list");
    assert!(
        matches!(list.outcome, AccountListOutcome::Complete),
        "{list:?}"
    );
    assert!(party.device_cuts().contains(&(bob, bob2)));
    repaired(&mut party.bob, &party.relay);
    party.settle();
    assert_eq!(
        party.newcomer_titles(),
        vec!["by Alice's second", "by Bob's second"]
    );
}

/// The removed device pushes to a relay restored to before its removal,
/// before any device repairs: repair still puts the device cut back, and
/// every remaining device rejects what it pushed, also one that took it from
/// the restored relay.
#[test]
fn a_device_cut_goes_back_although_the_removed_device_pushed_to_the_restored_relay() {
    let mut party = party();
    party.alice_removes_her_second();
    let alice2 = id(&party.alice2);
    party.relay.restore();
    add_task(&mut party.alice2.store, PROJECT, "after the removal");
    party.alice2.sync(&party.relay);
    // A device of Bob's that joins the restored relay knows nothing past
    // it, so it takes what the removed device pushed.
    let mut bob3 = second_device(&party.relay, 2);
    bob3.sync(&party.relay);
    assert!(
        bob3.titles(PROJECT)
            .contains(&"after the removal".to_owned()),
        "{:?}",
        bob3.titles(PROJECT)
    );

    let report = repaired(&mut party.alice, &party.relay);

    assert_eq!(report.device_list.entries_restored, vec![3]);
    assert!(
        matches!(shared(&report).outcome, SharedRepairOutcome::Repaired),
        "{:?}",
        shared(&report).outcome
    );
    assert!(
        party
            .device_cuts()
            .contains(&(party.alice.account(), alice2))
    );
    let removed = try_sync(&mut party.alice2, &party.relay);
    assert!(
        matches!(removed, Err(SyncError::DeviceRemoved { .. })),
        "{removed:?}"
    );
    repaired(&mut party.bob, &party.relay);
    // Bob's second device knew more than the restored relay, so it repairs
    // too.
    repaired(&mut party.bob2, &party.relay);
    party.settle();
    // What the removed device left on the relay stalls no one's stream.
    add_task(&mut bob3.store, PROJECT, "by Bob's third");
    bob3.sync(&party.relay);
    party.settle();
    let titles = vec!["by Alice's second", "by Bob's second", "by Bob's third"];
    for (who, device) in [
        ("Alice", &mut party.alice),
        ("Bob", &mut party.bob),
        ("Bob's second", &mut party.bob2),
        ("Bob's third", &mut bob3),
    ] {
        let outcome = device.sync(&party.relay);
        assert!(outcome.pull.faults.is_empty(), "{who}: {outcome:?}");
        assert!(
            outcome.push.refused.is_empty() && outcome.push.stopped.is_empty(),
            "{who}: {outcome:?}"
        );
        assert_eq!(
            device.titles(PROJECT),
            titles,
            "{who} rejects what the removed device pushed after the restore"
        );
    }
    assert_eq!(party.newcomer_titles(), titles);
    // The device that applied it before the repair keeps it as rejected.
    let stream = party.alice.stream(&party.relay);
    let cut_rejected = bob3
        .store
        .cut_rejected_envelopes(stream.as_bytes())
        .expect("rejected");
    assert!(
        cut_rejected.iter().any(|(_, json)| {
            serde_json::from_str::<tracker_proto::Envelope>(json)
                .expect("envelope")
                .device
                == alice2
        }),
        "{cut_rejected:?}"
    );
}
