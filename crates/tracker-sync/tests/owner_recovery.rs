//! Recovering a shared project when every device of its owner is lost, and
//! when the relay is lost with them (USER_GUIDE.md, "If something is lost";
//! docs/sync-encryption.md, "Threat model additions for removal";
//! docs/self-hosting.md, "What a lost relay costs").
//!
//! Alice owns `PROJECT` from one device; Bob, Carol and Dave accepted
//! invitations and each wrote a task at epoch 1. A lost device is dropped
//! with its store and its secrets: no removal intent, no saved key update
//! and no unsent change of it survives, and it never comes back. A new
//! device of Alice's has only her recovery phrase and the relay's address.
//!
//! `removal.rs` finishes an interrupted removal on a new device while the
//! interrupted one still exists and syncs afterwards; here it is gone.
//!
//! When the relay is lost too, nothing returns the owner's keyring: it was
//! on the relay and on the lost devices, and the phrase only derives keys.
//! The tests of that case pin down what is lost.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use std::path::PathBuf;

use support::{InProcess, add_task, random, secrets, sharing::*, store};
use tracker_core::{AccountId, OpKind};
use tracker_crypto::KeyEpoch;
use tracker_proto::{RosterRecord, SyncAccountId};
use tracker_sync::{
    Method, RemovalStep, RepairReport, SharedRepair, SharedRepairOutcome, SyncEngine, SyncError,
    Transport, create_account, join_account,
};

fn core(account: SyncAccountId) -> tracker_core::SyncAccountId {
    tracker_core::SyncAccountId::from_bytes(*account.as_bytes())
}

struct Party {
    _dir: tempfile::TempDir,
    database: PathBuf,
    relay: InProcess,
    /// `None` once it is lost.
    alice: Option<Device>,
    bob: Device,
    carol: Device,
    dave: Device,
}

fn party() -> Party {
    let dir = tempfile::tempdir().expect("relay dir");
    let database = dir.path().join("relay.sqlite3");
    let relay = InProcess::at(&database).with_removal();
    let mut alice = account(&relay, 1);
    add_task(&mut alice.store, PROJECT, "Alice's");
    add_task(&mut alice.store, INBOX, "Alice's own");
    alice.sync(&relay);
    let mut members = Vec::new();
    for (seed, title) in [(2, "Bob's"), (3, "Carol's"), (4, "Dave's")] {
        let mut member = invitee(&relay, seed);
        alice.invite(&relay, &member.code()).expect("invite");
        member.accept_from(&relay, &alice.code()).expect("accepts");
        add_task(&mut member.store, PROJECT, title);
        member.sync(&relay);
        members.push(member);
    }
    let [bob, carol, dave] = <[Device; 3]>::try_from(members)
        .ok()
        .expect("three members");
    let mut party = Party {
        _dir: dir,
        database,
        relay,
        alice: Some(alice),
        bob,
        carol,
        dave,
    };
    party.settle();
    party
}

impl Party {
    fn settle(&mut self) {
        let relay = self.relay.clone();
        for _ in 0..2 {
            for device in self.alice.iter_mut() {
                device.sync(&relay);
            }
            for device in [&mut self.bob, &mut self.carol, &mut self.dave] {
                device.sync(&relay);
            }
        }
    }

    fn relay_database(&self) -> rusqlite::Connection {
        let connection = rusqlite::Connection::open(&self.database).expect("open");
        connection
            .busy_timeout(std::time::Duration::from_secs(5))
            .expect("timeout");
        connection
    }

    /// How many key updates the relay holds, for anyone.
    fn relay_key_updates(&self) -> usize {
        let count: i64 = self
            .relay_database()
            .query_row("SELECT COUNT(*) FROM key_updates", [], |row| row.get(0))
            .expect("count");
        usize::try_from(count).expect("a count")
    }

    /// Deletes the key updates the relay holds for `to`, as a relay that
    /// loses them.
    fn lose_key_updates_to(&self, to: &Device) {
        self.relay_database()
            .execute(
                "DELETE FROM key_updates WHERE recipient_id = ?1",
                [to.account().as_bytes()],
            )
            .expect("delete");
    }
}

fn held_key(device: &mut Device, relay: &InProcess, epoch: u32) -> Option<[u8; 32]> {
    let engine = device.engine(relay);
    engine
        .project_key(&PROJECT, KeyEpoch::new(epoch).expect("epoch"))
        .map(|(_, key)| *key.expose())
}

fn shown_removed(device: &Device, person: AccountId) -> bool {
    device
        .store
        .load_summary()
        .expect("view")
        .people
        .get(&(project(), person))
        .is_some_and(|said| said.removed)
}

/// As the caller of a sync does once it has shown each removal.
fn mark_reported(device: &mut Device, outcome: &tracker_sync::SyncOutcome) {
    for (removed, _) in &outcome.sharing.removed_from {
        device
            .store
            .mark_removal_reported(removed.owner, &removed.stream, removed.index)
            .expect("mark");
    }
}

fn roster(relay: &InProcess, owner: &mut Device) -> Vec<RosterRecord> {
    records(&relay_roster(relay, owner))
}

fn fault_reasons(outcome: &tracker_sync::SyncOutcome) -> Vec<String> {
    outcome
        .pull
        .faults
        .iter()
        .map(|(_, error)| error.to_string())
        .collect()
}

fn repair(device: &mut Device, relay: &(impl Transport + ?Sized)) -> RepairReport {
    let file = secrets(device.home.path());
    let mut engine = SyncEngine::open(&mut device.store, relay, &file).expect("engine");
    engine
        .repair_with_report(None, &mut random(), now())
        .expect("repair")
}

/// As `tracker sync repair` runs it: an error while a project is skipped.
fn repair_strict(device: &mut Device, relay: &(impl Transport + ?Sized)) -> Result<(), SyncError> {
    let file = secrets(device.home.path());
    let mut engine = SyncEngine::open(&mut device.store, relay, &file).expect("engine");
    engine.repair(None, &mut random(), now())
}

fn shared(report: &RepairReport) -> &SharedRepair {
    report
        .projects
        .iter()
        .find(|repaired| repaired.project == project())
        .expect("the shared project is in the report")
}

// Every device of the owner lost in the middle of a removal; the relay stays.

/// Where Alice's only device stops before it is lost: the request that
/// fails, after letting `skip` such requests through, and whether the relay
/// committed it.
struct Interruption {
    what: &'static str,
    method: Method,
    path: &'static str,
    skip: usize,
    after_sending: bool,
    step: RemovalStep,
    /// Key updates the relay holds when the device is lost.
    key_updates: usize,
    /// The last roster record the relay holds then.
    last: fn(&RosterRecord) -> bool,
}

fn interruptions() -> [Interruption; 4] {
    [
        // The keyring holds type `08` and the key of epoch 2; Bob's key
        // update, the first, never reaches the relay.
        Interruption {
            what: "after the removal begun and the new key",
            method: Method::Post,
            path: "/key-updates",
            skip: 0,
            after_sending: false,
            step: RemovalStep::Intended,
            key_updates: 0,
            last: |record| matches!(record, RosterRecord::Member { .. }),
        },
        Interruption {
            what: "after the key updates",
            method: Method::Post,
            path: "/roster",
            skip: 0,
            after_sending: false,
            step: RemovalStep::KeyUpdatesPosted,
            key_updates: 2,
            last: |record| matches!(record, RosterRecord::Member { .. }),
        },
        Interruption {
            what: "after the removal record, before the cut",
            method: Method::Put,
            path: "/cuts/",
            skip: 0,
            after_sending: false,
            step: RemovalStep::RemovalAppended,
            key_updates: 2,
            last: |record| matches!(record, RosterRecord::Remove { new_epoch: 2, .. }),
        },
        // The relay stores the cut; the device never hears of it, so it
        // writes no `member.remove`.
        Interruption {
            what: "after the cut, before member.remove",
            method: Method::Post,
            path: "/roster",
            skip: 1,
            after_sending: true,
            step: RemovalStep::RemovalAppended,
            key_updates: 2,
            last: |record| matches!(record, RosterRecord::Cut { epoch: 1, .. }),
        },
    ]
}

/// Alice begins removing Carol and is interrupted; then her only device is
/// lost, with a change it never sent.
fn interrupted(interruption: &Interruption) -> Party {
    let mut party = party();
    let relay = party.relay.clone();
    let failing = fail_once(
        &relay,
        interruption.method,
        interruption.path,
        interruption.skip,
        interruption.after_sending,
    );
    let carol = party.carol.account();
    let what = interruption.what;
    let mut alice = party.alice.take().expect("Alice's device");
    let outcome = alice
        .engine(&failing)
        .remove_member(project(), core(carol), &mut random(), now())
        .expect(what);
    assert_eq!(outcome.waiting, Some(interruption.step), "{what}");
    assert!(
        alice.keyring_types().contains(&8),
        "{what}: the removal begun"
    );
    assert!(
        held_key(&mut alice, &relay, 2).is_some(),
        "{what}: the new key"
    );
    assert_eq!(
        party.relay_key_updates(),
        interruption.key_updates,
        "{what}"
    );
    let last = roster(&relay, &mut alice).pop().expect("a record");
    assert!((interruption.last)(&last), "{what}: {last:?}");
    assert_eq!(alice.count_ops(OpKind::MemberRemove), 0, "{what}");
    add_task(&mut alice.store, PROJECT, "Lost with the device");
    drop(alice);
    party
}

#[test]
fn an_interrupted_removal_is_finished_by_a_new_device_after_every_device_of_the_owner_is_lost() {
    for interruption in interruptions() {
        let what = interruption.what;
        let mut party = interrupted(&interruption);
        let relay = party.relay.clone();
        let carol_person = party.carol.person();
        // During the outage Bob writes and syncs; Dave stays offline, so he
        // fetches no key update before the new device exists.
        add_task(&mut party.bob.store, PROJECT, "Bob's during the outage");
        let outcome = party.bob.sync(&relay);
        assert!(
            outcome.pull.faults.is_empty(),
            "{what}: {:?}",
            fault_reasons(&outcome)
        );

        let mut alice = second_device(&relay, 1);

        assert!(shown_removed(&alice, carol_person), "{what}");
        assert_eq!(alice.count_ops(OpKind::MemberRemove), 1, "{what}");
        assert!(
            alice.store.outgoing_removals().expect("intents").is_empty(),
            "{what}"
        );
        assert!(
            matches!(
                roster(&relay, &mut alice)[..],
                [
                    ..,
                    RosterRecord::Remove { new_epoch: 2, .. },
                    RosterRecord::Cut { epoch: 1, .. }
                ]
            ),
            "{what}"
        );
        let key = held_key(&mut alice, &relay, 2).expect("the new device holds epoch 2");
        for member in [&mut party.bob, &mut party.dave] {
            let outcome = member.sync(&relay);
            assert!(
                outcome.pull.faults.is_empty(),
                "{what}: {:?}",
                fault_reasons(&outcome)
            );
            assert_eq!(held_key(member, &relay, 2), Some(key), "{what}");
            assert!(shown_removed(member, carol_person), "{what}");
        }
        add_task(&mut party.dave.store, PROJECT, "Dave's at epoch 2");
        party.dave.sync(&relay);
        add_task(&mut party.bob.store, PROJECT, "Bob's at epoch 2");
        party.bob.sync(&relay);
        // Whether Carol's device verifies the removal is the ignored test
        // below; here only what she can and cannot read.
        party.carol.sync(&relay);
        assert_eq!(held_key(&mut party.carol, &relay, 2), None, "{what}");
        for _ in 0..2 {
            for device in [&mut alice, &mut party.bob, &mut party.dave] {
                let outcome = device.sync(&relay);
                assert!(
                    outcome.pull.faults.is_empty(),
                    "{what}: {:?}",
                    fault_reasons(&outcome)
                );
            }
        }

        let titles = alice.titles(PROJECT);
        for title in [
            "Alice's",
            "Bob's",
            "Carol's",
            "Dave's",
            "Bob's during the outage",
            "Bob's at epoch 2",
            "Dave's at epoch 2",
        ] {
            assert!(
                titles.contains(&title.to_owned()),
                "{what}: {title} in {titles:?}"
            );
        }
        assert!(
            !titles.contains(&"Lost with the device".to_owned()),
            "{what}"
        );
        assert_eq!(party.bob.titles(PROJECT), titles, "{what}");
        assert_eq!(party.dave.titles(PROJECT), titles, "{what}");
        let carols = party.carol.titles(PROJECT);
        assert!(
            carols.iter().all(|title| titles.contains(title)),
            "{what}: {carols:?}"
        );
        for title in ["Bob's at epoch 2", "Dave's at epoch 2"] {
            assert!(!carols.contains(&title.to_owned()), "{what}: {title}");
        }
        assert_eq!(
            alice.count_ops(OpKind::MemberRemove),
            1,
            "{what}: no second one"
        );
    }
}

#[test]
fn the_removed_member_sees_a_removal_that_a_new_owner_device_signed() {
    // Up to the removal record, the new device signs the entries Carol must
    // verify, and she never stored its record; from the cut on, the lost
    // device signed them.
    for interruption in &interruptions() {
        let what = interruption.what;
        let mut party = interrupted(interruption);
        let relay = party.relay.clone();
        second_device(&relay, 1);

        let outcome = party.carol.sync(&relay);

        assert!(
            outcome.pull.faults.is_empty(),
            "{what}: {:?}",
            fault_reasons(&outcome)
        );
        assert!(outcome.sharing.faults.is_empty(), "{what}");
        assert_eq!(outcome.sharing.removed_from.len(), 1, "{what}");
        mark_reported(&mut party.carol, &outcome);

        // Reported once; the project is not synced again, and no fault.
        add_task(&mut party.carol.store, PROJECT, "Carol's after her removal");
        let again = party.carol.sync(&relay);
        assert!(
            again.pull.faults.is_empty(),
            "{what}: {:?}",
            fault_reasons(&again)
        );
        assert!(again.sharing.faults.is_empty(), "{what}");
        assert!(again.sharing.removed_from.is_empty(), "{what}");
        assert_eq!(again.push.pushed, 0, "{what}");
    }
}

/// An ordinary second device of the owner, one that never signed anything
/// the members stored, removes Carol: with no loss at all.
#[test]
fn the_removed_member_sees_a_removal_by_an_owner_device_it_never_saw() {
    let mut party = party();
    let relay = party.relay.clone();
    let mut second = second_device(&relay, 1);
    second
        .engine(&relay)
        .remove_member(project(), core(party.carol.account()), &mut random(), now())
        .expect("removed");

    let outcome = party.carol.sync(&relay);

    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    assert_eq!(outcome.sharing.removed_from.len(), 1);
    mark_reported(&mut party.carol, &outcome);
    let again = party.carol.sync(&relay);
    assert!(again.pull.faults.is_empty(), "{:?}", fault_reasons(&again));
    assert!(again.sharing.removed_from.is_empty());
}

/// A current member meets roster entries signed by an owner device it
/// never stored: the owner's new device invites Erin, then removes Carol.
#[test]
fn a_member_verifies_roster_entries_signed_by_an_owner_device_it_never_saw() {
    let mut party = party();
    let relay = party.relay.clone();
    let mut second = second_device(&relay, 1);
    let mut erin = invitee(&relay, 5);
    second.invite(&relay, &erin.code()).expect("invite");
    erin.accept_from(&relay, &second.code()).expect("accepts");
    second.sync(&relay);
    second
        .engine(&relay)
        .remove_member(project(), core(party.carol.account()), &mut random(), now())
        .expect("removed");
    let carol_person = party.carol.person();

    for member in [&mut party.bob, &mut party.dave] {
        let outcome = member.sync(&relay);
        assert!(
            outcome.pull.faults.is_empty(),
            "{:?}",
            fault_reasons(&outcome)
        );
        assert!(outcome.sharing.faults.is_empty());
        assert!(shown_removed(member, carol_person));
        assert_eq!(
            held_key(member, &relay, 2),
            held_key(&mut second, &relay, 2)
        );
    }
    let outcome = erin.sync(&relay);
    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    assert_eq!(
        held_key(&mut erin, &relay, 2),
        held_key(&mut second, &relay, 2)
    );
}

#[test]
fn before_the_removal_record_a_new_owner_device_seals_a_key_update_the_relay_lost() {
    let interruption = &interruptions()[1];
    let mut party = interrupted(interruption);
    party.lose_key_updates_to(&party.dave);
    assert_eq!(party.relay_key_updates(), 1, "Bob's");
    let relay = party.relay.clone();

    let mut alice = second_device(&relay, 1);

    assert_eq!(party.relay_key_updates(), 2, "Dave's, sealed again");
    let outcome = party.dave.sync(&relay);
    assert_eq!(outcome.sharing.key_updates_applied, 1);
    assert_eq!(
        held_key(&mut party.dave, &relay, 2),
        held_key(&mut alice, &relay, 2)
    );
}

#[test]
fn after_the_removal_record_a_new_owner_device_seals_a_key_update_the_relay_lost() {
    for interruption in &interruptions()[2..] {
        let what = interruption.what;
        let mut party = interrupted(interruption);
        party.lose_key_updates_to(&party.dave);
        let relay = party.relay.clone();
        let mut alice = second_device(&relay, 1);
        let report = repair(&mut alice, &relay);
        assert!(
            matches!(shared(&report).outcome, SharedRepairOutcome::Repaired),
            "{what}"
        );

        let outcome = party.dave.sync(&relay);

        assert_eq!(outcome.sharing.waiting_for_keys, Vec::new(), "{what}");
        assert_eq!(
            held_key(&mut party.dave, &relay, 2),
            held_key(&mut alice, &relay, 2),
            "{what}"
        );
    }
}

/// What the relay holds of key updates to `to`, by epoch.
fn relay_key_update_epochs(party: &Party, to: &Device) -> Vec<u32> {
    let connection = party.relay_database();
    let mut statement = connection
        .prepare("SELECT epoch FROM key_updates WHERE recipient_id = ?1 ORDER BY epoch")
        .expect("prepare");
    statement
        .query_map([to.account().as_bytes()], |row| row.get(0))
        .expect("query")
        .map(|epoch| epoch.expect("epoch"))
        .collect()
}

#[test]
fn the_owners_repair_seals_no_key_update_to_a_removed_member_or_to_one_who_wrote_at_the_epoch() {
    let mut party = interrupted(&interruptions()[3]);
    let relay = party.relay.clone();
    // Bob applies his key update, which he then deletes, and writes at
    // epoch 2; the relay loses Dave's.
    party.bob.sync(&relay);
    assert!(held_key(&mut party.bob, &relay, 2).is_some());
    add_task(&mut party.bob.store, PROJECT, "Bob's at epoch 2");
    party.bob.sync(&relay);
    party.lose_key_updates_to(&party.dave);
    assert_eq!(party.relay_key_updates(), 0);
    let mut alice = second_device(&relay, 1);

    let report = repair(&mut alice, &relay);

    let repaired = shared(&report);
    assert!(matches!(repaired.outcome, SharedRepairOutcome::Repaired));
    assert_eq!(repaired.key_updates_reposted, [core(party.dave.account())]);
    assert!(repaired.waiting.is_empty(), "{:?}", repaired.waiting);
    assert_eq!(relay_key_update_epochs(&party, &party.dave), [2]);
    assert_eq!(
        relay_key_update_epochs(&party, &party.bob),
        Vec::<u32>::new()
    );
    assert_eq!(
        relay_key_update_epochs(&party, &party.carol),
        Vec::<u32>::new()
    );
    // Running it again sends the same one again, and nothing else.
    repair(&mut alice, &relay);
    assert_eq!(party.relay_key_updates(), 1);
    party.dave.sync(&relay);
    assert_eq!(
        held_key(&mut party.dave, &relay, 2),
        held_key(&mut alice, &relay, 2)
    );
}

#[test]
fn at_the_relays_limit_the_owners_repair_stops_and_a_second_one_goes_on() {
    let mut party = interrupted(&interruptions()[3]);
    party.lose_key_updates_to(&party.bob);
    party.lose_key_updates_to(&party.dave);
    let relay = party.relay.clone();
    let mut alice = second_device(&relay, 1);
    // A relay that holds one key update of each sender at most.
    let limited = relay.clone().with_max_key_updates(1);

    let report = repair(&mut alice, &limited);

    let repaired = shared(&report);
    assert!(matches!(repaired.outcome, SharedRepairOutcome::Repaired));
    assert_eq!(repaired.key_updates_reposted.len(), 1);
    let waiting: usize = repaired
        .waiting
        .iter()
        .map(|account| account.key_updates)
        .sum();
    assert_eq!(waiting, 1, "{:?}", repaired.waiting);
    assert_eq!(party.relay_key_updates(), 1);
    // A sync of the owner's is not failed by the limit.
    let outcome = alice.sync(&limited);
    assert!(outcome.sharing.faults.is_empty());
    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );

    // The member who got it applies and deletes it, which makes room, and
    // writes at the new epoch, which shows the owner that they hold its key.
    for member in [&mut party.bob, &mut party.dave] {
        member.sync(&limited);
        if held_key(member, &limited, 2).is_some() {
            add_task(&mut member.store, PROJECT, "At epoch 2");
            member.sync(&limited);
        }
    }
    assert_eq!(party.relay_key_updates(), 0);
    // The owner's sync verifies that envelope, after it posted their key
    // update again, which their next sync deletes.
    alice.sync(&limited);
    for member in [&mut party.bob, &mut party.dave] {
        member.sync(&limited);
    }
    assert_eq!(party.relay_key_updates(), 0);
    let report = repair(&mut alice, &limited);
    let repaired = shared(&report);
    assert_eq!(repaired.key_updates_reposted.len(), 1);
    assert!(repaired.waiting.is_empty(), "{:?}", repaired.waiting);
    let key = held_key(&mut alice, &limited, 2);
    for member in [&mut party.bob, &mut party.dave] {
        member.sync(&limited);
        assert_eq!(held_key(member, &limited, 2), key);
        assert!(member.sync(&limited).sharing.waiting_for_keys.is_empty());
    }
}

// The relay lost with every device of the owner.

/// The relay is replaced by an empty one and Alice's only device is lost,
/// after a removal of Carol if `removal`. Alice then has her phrase alone.
fn lose_relay_and_owner(party: &mut Party, removal: bool) -> (AccountId, SyncAccountId) {
    let relay = party.relay.clone();
    let mut alice = party.alice.take().expect("Alice's device");
    if removal {
        let outcome = alice
            .engine(&relay)
            .remove_member(project(), core(party.carol.account()), &mut random(), now())
            .expect("removed");
        assert_eq!(outcome.waiting, None);
        party.settle();
    }
    let lost = (alice.person(), alice.account());
    drop(alice);
    party.relay = InProcess::new().with_removal();
    lost
}

#[test]
fn with_the_relay_and_every_owner_device_lost_the_phrase_recovers_nothing_of_the_project() {
    for removal in [false, true] {
        let what = if removal {
            "with a removal"
        } else {
            "no removal"
        };
        let mut party = party();
        let titles = party.bob.titles(PROJECT);
        let (person, account) = lose_relay_and_owner(&mut party, removal);
        let relay = party.relay.clone();

        // Joining with the phrase finds no account.
        let home = tempfile::tempdir().expect("home");
        let mut store = store(home.path());
        let phrase = support::phrase(1);
        let file = secrets(home.path());
        let joined = join_account(&mut store, &relay, &mut random(), enroll(&phrase, &file));
        assert!(
            matches!(joined, Err(SyncError::Rejected { status: 404, .. })),
            "{what}: {joined:?}"
        );
        // Creating it again gives the same account: the phrase derives its
        // ID and key. Its keyring starts empty: a new person, none of the
        // owner's projects, no key and no roster of the shared one.
        create_account(&mut store, &relay, &mut random(), enroll(&phrase, &file))
            .expect("the account created again");
        let mut alice = Device { home, store };
        let outcome = alice.sync(&relay);
        assert!(outcome.pull.faults.is_empty(), "{what}");
        assert_eq!(alice.account(), account, "{what}");
        assert_ne!(alice.person(), person, "{what}");
        let view = alice.store.load_summary().expect("view");
        assert!(!view.projects.contains_key(&project()), "{what}");
        assert!(
            !view.tasks.values().any(|task| task.title == "Alice's own"),
            "{what}: the owner's own projects are gone too"
        );
        let report = repair(&mut alice, &relay);
        assert!(report.projects.is_empty(), "{what}: nothing to repair");

        // Bob's repair cannot return the roster: it was signed by the lost
        // device, which the relay does not know and lets no member register
        // under an account that has no roster.
        let error = repair_strict(&mut party.bob, &relay).expect_err("the project waits");
        assert!(
            matches!(&error, SyncError::RepairIncomplete { projects } if *projects == [project()]),
            "{what}: {error}"
        );
        let report = repair(&mut party.bob, &relay);
        let repaired = shared(&report);
        assert!(
            matches!(repaired.outcome, SharedRepairOutcome::WaitsForOwner),
            "{what}: {:?}",
            repaired.outcome
        );
        assert!(repaired.roster_entries_restored.is_empty(), "{what}");
        assert!(repaired.devices_registered.is_empty(), "{what}");
        assert!(repaired.envelopes_uploaded.is_empty(), "{what}");

        // The owner's sync and repair change nothing for it, so Bob's
        // project waits for good: his sync stops at the lost roster and
        // pushes nothing, and his changes stay on his device.
        alice.sync(&relay);
        repair(&mut alice, &relay);
        let report = repair(&mut party.bob, &relay);
        assert!(
            matches!(shared(&report).outcome, SharedRepairOutcome::WaitsForOwner),
            "{what}"
        );
        add_task(&mut party.bob.store, PROJECT, "Bob's after the loss");
        let outcome = party.bob.sync(&relay);
        assert_eq!(outcome.push.pushed, 0, "{what}");
        assert_eq!(outcome.pull.faults.len(), 1, "{what}");
        assert!(
            fault_reasons(&outcome)[0].contains("lost a roster"),
            "{what}: {:?}",
            fault_reasons(&outcome)
        );
        assert_eq!(outcome.sharing.faults.len(), 1, "{what}");
        let mut kept = titles.clone();
        kept.push("Bob's after the loss".to_owned());
        kept.sort();
        assert_eq!(party.bob.titles(PROJECT), kept, "{what}");

        // Dave is in the same place.
        let report = repair(&mut party.dave, &relay);
        assert!(
            matches!(shared(&report).outcome, SharedRepairOutcome::WaitsForOwner),
            "{what}"
        );
        assert_eq!(party.dave.titles(PROJECT), titles, "{what}");

        // Carol's repair restores nothing either way.
        let report = repair(&mut party.carol, &relay);
        let outcome = &shared(&report).outcome;
        if removal {
            assert!(
                matches!(outcome, SharedRepairOutcome::Removed),
                "{what}: {outcome:?}"
            );
        } else {
            assert!(
                matches!(outcome, SharedRepairOutcome::WaitsForOwner),
                "{what}: {outcome:?}"
            );
        }
        assert!(alice.titles(PROJECT).is_empty(), "{what}");
    }
}

/// After the relay and every owner device are lost, the removed member's
/// repair has nothing to restore, so its sync does not ask for one: a
/// project it was removed from is not checked against the relay's roster.
#[test]
fn with_the_relay_lost_a_removed_member_is_not_told_to_repair() {
    let mut party = party();
    lose_relay_and_owner(&mut party, true);
    let relay = party.relay.clone();
    // Her repair creates her account again on the new relay.
    let report = repair(&mut party.carol, &relay);
    assert!(matches!(
        shared(&report).outcome,
        SharedRepairOutcome::Removed
    ));

    for _ in 0..2 {
        let outcome = party.carol.sync(&relay);
        assert!(
            outcome.pull.faults.is_empty(),
            "{:?}",
            fault_reasons(&outcome)
        );
        assert!(
            outcome.sharing.faults.is_empty(),
            "{:?}",
            outcome.sharing.faults
        );
        assert!(outcome.sharing.waiting_for_keys.is_empty());
    }
    // A current member still is told.
    repair(&mut party.bob, &relay);
    let outcome = party.bob.sync(&relay);
    assert!(fault_reasons(&outcome)[0].contains("lost a roster"));
}
