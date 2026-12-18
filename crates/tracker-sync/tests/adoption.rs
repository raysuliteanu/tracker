//! A joining device adopts the account's person ID and Inbox (ADR 0005, AC-35).

#![allow(clippy::expect_used)]

mod support;

use support::{BACKEND, InProcess, add_project, add_task, origin, phrase, random, secrets, store};
use tracker_core::{INBOX_NAME, ProjectId};
use tracker_crypto::RecoveryPhrase;
use tracker_store::Store;
use tracker_sync::{Enroll, SyncEngine, Transport, create_account, join_account};

const ACCOUNT_INBOX: [u8; 16] = [1; 16];
const OWN_INBOX: [u8; 16] = [7; 16];

fn enroll<'a>(phrase: &'a RecoveryPhrase, file: &'a tracker_sync::FileSecretStore) -> Enroll<'a> {
    Enroll {
        relay: origin(),
        phrase,
        invite_code: None,
        secrets: file,
        backend: BACKEND,
    }
}

fn sync(home: &std::path::Path, store: &mut Store, relay: &impl Transport) {
    let mut engine = SyncEngine::open(store, relay, &secrets(home)).expect("engine");
    engine.sync_keyring(&mut random()).expect("keyring");
    engine.push(&mut random()).expect("push");
    let report = engine.pull(1_800_000_000_000).expect("pull");
    assert!(
        report.faults.is_empty() && report.rejected == 0,
        "{report:?}"
    );
}

fn inboxes(store: &Store) -> Vec<ProjectId> {
    let view = store.load_summary().expect("view");
    view.projects
        .values()
        .filter(|project| !project.archived && project.name == INBOX_NAME)
        .map(|project| project.id)
        .collect()
}

/// A first device that created the account, and a second device whose own
/// Inbox holds `tasks` tasks, joined and synced, then the first synced again.
fn scenario(
    tasks: usize,
) -> (
    InProcess,
    (tempfile::TempDir, Store),
    (tempfile::TempDir, Store),
) {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let first_home = tempfile::tempdir().expect("home");
    let mut first = store(first_home.path());
    add_project(&mut first, ACCOUNT_INBOX, INBOX_NAME);
    add_task(&mut first, ACCOUNT_INBOX, "account task");
    let file = secrets(first_home.path());
    create_account(&mut first, &relay, &mut random(), enroll(&phrase, &file)).expect("create");
    sync(first_home.path(), &mut first, &relay);

    let second_home = tempfile::tempdir().expect("home");
    let mut second = store(second_home.path());
    add_project(&mut second, OWN_INBOX, INBOX_NAME);
    for n in 0..tasks {
        add_task(&mut second, OWN_INBOX, &format!("own task {n}"));
    }
    let second_file = secrets(second_home.path());
    join_account(
        &mut second,
        &relay,
        &mut random(),
        enroll(&phrase, &second_file),
    )
    .expect("join");
    sync(second_home.path(), &mut second, &relay);
    sync(first_home.path(), &mut first, &relay);
    (relay, (first_home, first), (second_home, second))
}

#[test]
fn a_used_inbox_becomes_an_ordinary_project_and_keeps_its_tasks() {
    let (_relay, (_first_home, first), (_second_home, second)) = scenario(2);

    let (person, _) = first.local_identity().expect("read").expect("identity");
    assert_eq!(
        second.local_identity().expect("read").expect("identity").0,
        person
    );
    for store in [&first, &second] {
        assert_eq!(
            inboxes(store),
            vec![ProjectId::from_bytes(ACCOUNT_INBOX)],
            "one Inbox"
        );
        assert_eq!(
            store.account_inbox().expect("read"),
            Some(ProjectId::from_bytes(ACCOUNT_INBOX)),
            "recorded on both devices"
        );
        let view = store.load_summary().expect("view");
        let own = &view.projects[&ProjectId::from_bytes(OWN_INBOX)];
        assert_eq!(own.name, "Inbox (0707)");
        assert_eq!(view.tasks.len(), 3, "no task is lost");
        let own_tasks = view
            .tasks
            .values()
            .filter(|task| task.project == own.id)
            .count();
        assert_eq!(own_tasks, 2, "no task changes project");
        assert!(
            view.projects
                .values()
                .all(|project| project.owner == person)
        );
    }
    assert_eq!(
        first.load_view().expect("view"),
        second.load_view().expect("view")
    );
}

#[test]
fn an_unused_inbox_is_archived() {
    let (_relay, (_first_home, first), (_second_home, second)) = scenario(0);

    for store in [&first, &second] {
        assert_eq!(inboxes(store), vec![ProjectId::from_bytes(ACCOUNT_INBOX)]);
        let view = store.load_summary().expect("view");
        assert!(view.projects[&ProjectId::from_bytes(OWN_INBOX)].archived);
    }
}

#[test]
fn ops_after_adoption_use_the_person_id() {
    let (relay, (_first_home, first), (second_home, mut second)) = scenario(1);
    let (person, _) = first.local_identity().expect("read").expect("identity");

    add_task(&mut second, ACCOUNT_INBOX, "after adoption");
    sync(second_home.path(), &mut second, &relay);

    let last = second
        .all_ops()
        .expect("ops")
        .into_iter()
        .max_by_key(|op| op.hlc)
        .expect("op");
    assert_eq!(last.actor.as_bytes(), person.as_bytes());
}
