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
