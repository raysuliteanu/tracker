//! AC-27: after a full scenario, the relay's database holds no task or project
//! plaintext. The scan reads the raw database files, so it also catches a
//! plaintext column added later.

#![allow(clippy::expect_used)]

mod support;

use support::{BACKEND, InProcess, add_project, add_task, origin, phrase, random, secrets, store};
use tracker_store::Store;
use tracker_sync::{Enroll, SyncEngine, Transport, create_account, join_account};

const SEEDS: [&str; 4] = [
    "Zanzibar project",
    "Quixotic task title",
    "Xylophone notes",
    "flamingo-label",
];

fn sync(home: &std::path::Path, store: &mut Store, relay: &impl Transport) {
    let mut engine = SyncEngine::open(store, relay, &secrets(home)).expect("engine");
    engine.sync_keyring(&mut random()).expect("keyring");
    engine.push(&mut random()).expect("push");
    let report = engine.pull(1_800_000_000_000).expect("pull");
    assert!(report.faults.is_empty());
}

#[test]
fn the_relay_database_holds_no_plaintext() {
    let relay_home = tempfile::tempdir().expect("relay home");
    let database = relay_home.path().join("relay.sqlite3");
    let relay = InProcess::at(&database);
    let phrase = phrase(1);

    let home = tempfile::tempdir().expect("home");
    let mut first = store(home.path());
    add_project(&mut first, [1; 16], "Inbox");
    add_project(&mut first, [2; 16], SEEDS[0]);
    add_task(&mut first, [2; 16], SEEDS[1]);
    support::edit_task(&mut first, SEEDS[2], SEEDS[3]);
    let file = secrets(home.path());
    create_account(
        &mut first,
        &relay,
        &mut random(),
        Enroll {
            relay: origin(),
            phrase: &phrase,
            invite_code: None,
            secrets: &file,
            backend: BACKEND,
        },
    )
    .expect("create");
    sync(home.path(), &mut first, &relay);
    let second_home = tempfile::tempdir().expect("home");
    let mut second = store(second_home.path());
    let second_file = secrets(second_home.path());
    join_account(
        &mut second,
        &relay,
        &mut random(),
        Enroll {
            relay: origin(),
            phrase: &phrase,
            invite_code: None,
            secrets: &second_file,
            backend: BACKEND,
        },
    )
    .expect("join");
    sync(second_home.path(), &mut second, &relay);
    drop(relay);

    let mut dump = Vec::new();
    for entry in std::fs::read_dir(relay_home.path()).expect("relay files") {
        dump.extend(std::fs::read(entry.expect("file").path()).expect("read"));
    }
    assert!(dump.len() > 4096, "the relay wrote its database");
    for seed in SEEDS {
        assert!(
            !dump
                .windows(seed.len())
                .any(|window| window == seed.as_bytes()),
            "the relay database contains {seed:?}"
        );
    }
    assert!(
        second
            .load_summary()
            .expect("view")
            .tasks
            .values()
            .any(|task| task.title == SEEDS[1]),
        "the scenario synced the seeded task"
    );
}

/// The same with a shared project: two accounts, an invitation and its
/// acceptance, and both people writing titles, notes, labels and their
/// display names (sharing design §6.10).
#[cfg(feature = "sharing")]
#[test]
fn the_relay_database_holds_no_plaintext_of_a_shared_project() {
    use support::sharing::{PROJECT, invitee, now};
    use tracker_sync::SenderCheck;

    const SHARED: [&str; 9] = [
        "Zanzibar shared project",
        "Quixotic owner title",
        "Xylophone owner notes",
        "flamingo-owner-label",
        "Bartholomew Owner",
        "Philippa Member",
        "Quixotic member title",
        "Xylophone member notes",
        "flamingo-member-label",
    ];
    let relay_home = tempfile::tempdir().expect("relay home");
    let database = relay_home.path().join("relay.sqlite3");
    let relay = InProcess::at(&database).with_sharing();
    let mut owner = invitee(&relay, 1);
    add_project(&mut owner.store, PROJECT, SHARED[0]);
    add_task(&mut owner.store, PROJECT, SHARED[1]);
    support::edit_task(&mut owner.store, SHARED[2], SHARED[3]);
    owner.sync(&relay);
    let mut member = invitee(&relay, 2);
    owner
        .invite_named(&relay, &member.code(), Some(SHARED[4]))
        .expect("invite");
    member.sync(&relay);
    let invitation = member.invitation(&relay);
    let owner_code = owner.code();
    member
        .engine(&relay)
        .accept(
            &invitation,
            SenderCheck::ShareCode(&owner_code),
            Some(SHARED[5]),
            &mut random(),
            now(),
        )
        .expect("accept");
    add_task(&mut member.store, PROJECT, SHARED[6]);
    support::edit_task(&mut member.store, SHARED[7], SHARED[8]);
    member.sync(&relay);
    owner.sync(&relay);
    member.sync(&relay);
    for device in [&owner, &member] {
        assert_eq!(device.titles(PROJECT), vec![SHARED[6], SHARED[1]]);
        let view = device.store.load_summary().expect("view");
        let names: Vec<_> = view
            .people
            .values()
            .filter_map(|person| person.name.clone())
            .collect();
        assert!(names.contains(&SHARED[4].to_owned()) && names.contains(&SHARED[5].to_owned()));
    }
    drop(relay);

    let mut dump = Vec::new();
    for entry in std::fs::read_dir(relay_home.path()).expect("relay files") {
        dump.extend(std::fs::read(entry.expect("file").path()).expect("read"));
    }
    assert!(dump.len() > 4096, "the relay wrote its database");
    for seed in SHARED {
        assert!(
            !dump
                .windows(seed.len())
                .any(|window| window == seed.as_bytes()),
            "the relay database contains {seed:?}"
        );
    }
}
