//! A joining device adopts the account's person ID and Inbox (ADR 0005, AC-35).

#![allow(clippy::expect_used)]

mod support;

use support::{BACKEND, InProcess, add_project, add_task, origin, phrase, random, secrets, store};
use tracker_core::{AccountId, Assignees, INBOX_NAME, ProjectId};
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
    scenario_with(|second| {
        for n in 0..tasks {
            add_task(second, OWN_INBOX, &format!("own task {n}"));
        }
    })
}

/// As `scenario`, with `own` making the second device's own tasks.
fn scenario_with(
    own: impl FnOnce(&mut Store),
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
    own(&mut second);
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

const OTHER: AccountId = AccountId::from_bytes([9; 16]);

/// Assigns the task titled `title` to `person`, or to this store's own
/// account, as the CLI would.
fn assign(store: &mut Store, title: &str, person: Option<AccountId>) {
    use tracker_core::{ActorId, HlcClock, OpId, OpMeta, TaskPatch, set_task_fields};

    let mut write = store.begin_write().expect("write");
    let (account, device) = support::store_identity(&write);
    let mut clock = HlcClock::resume(device, write.last_hlc().expect("clock").expect("ops"));
    let task = write
        .view()
        .tasks
        .values()
        .find(|task| task.title == title)
        .expect("task")
        .id;
    let op = set_task_fields(
        write.view(),
        task,
        TaskPatch {
            assignee: Some(Some(person.unwrap_or(account))),
            ..TaskPatch::default()
        },
        OpMeta {
            id: OpId::from(uuid::Uuid::now_v7()),
            device,
            actor: ActorId::from_bytes(*account.as_bytes()),
            hlc: clock.tick(1_700_000_000_000).expect("tick"),
        },
    )
    .expect("assign");
    write.append(&op, 1_700_000_000_000).expect("append");
    write.commit().expect("commit");
}

fn assignee(store: &Store, title: &str) -> Option<AccountId> {
    let view = store.load_summary().expect("view");
    view.tasks
        .values()
        .find(|task| task.title == title)
        .expect("task")
        .assignee
}

/// Whether plain `next` would show the task: `Assignees::Me` as the CLI
/// builds it from the store's own IDs.
fn mine(store: &Store, title: &str) -> bool {
    let view = store.load_summary().expect("view");
    let task = view
        .tasks
        .values()
        .find(|task| task.title == title)
        .expect("task");
    Assignees::Me(store.accounts().expect("accounts")).includes(task)
}

/// The first device creates the account. Device A, whose own Inbox holds a
/// task assigned to itself before sync, one assigned to someone else and one
/// assigned to nobody, joins; then device B joins with nothing of its own.
#[test]
fn tasks_assigned_to_me_before_joining_are_mine_on_every_device() {
    let (relay, (first_home, mut first), (a_home, mut a)) = scenario_with(|a| {
        for title in ["mine", "theirs", "nobody's"] {
            add_task(a, OWN_INBOX, title);
        }
        assign(a, "mine", None);
        assign(a, "theirs", Some(OTHER));
    });
    let b_home = tempfile::tempdir().expect("home");
    let mut b = store(b_home.path());
    let b_file = secrets(b_home.path());
    join_account(&mut b, &relay, &mut random(), enroll(&phrase(1), &b_file)).expect("join");
    sync(b_home.path(), &mut b, &relay);
    sync(first_home.path(), &mut first, &relay);

    let (person, _) = first.local_identity().expect("read").expect("identity");
    for store in [&first, &a, &b] {
        assert_eq!(assignee(store, "mine"), Some(person));
        assert!(mine(store, "mine"));
        assert_eq!(assignee(store, "theirs"), Some(OTHER), "left alone");
        assert!(!mine(store, "theirs"));
        assert_eq!(assignee(store, "nobody's"), None, "left alone");
    }
    assert_eq!(a.load_view().expect("view"), b.load_view().expect("view"));

    // Syncing again changes nothing.
    let ops = a.all_ops().expect("ops").len();
    sync(a_home.path(), &mut a, &relay);
    assert_eq!(a.all_ops().expect("ops").len(), ops);
}

/// A store that adopted the account before adoption reassigned tasks still
/// has tasks assigned to its former ID: its next sync reassigns them, once.
#[test]
fn a_store_that_adopted_earlier_reassigns_its_former_tasks_on_the_next_sync() {
    let (relay, (first_home, mut first), (a_home, mut a)) = scenario_with(|a| {
        add_task(a, OWN_INBOX, "earlier");
    });
    let (person, _) = first.local_identity().expect("read").expect("identity");
    let former = a
        .accounts()
        .expect("accounts")
        .into_iter()
        .find(|id| *id != person)
        .expect("a former ID");
    assign(&mut a, "earlier", Some(former));

    sync(a_home.path(), &mut a, &relay);
    sync(first_home.path(), &mut first, &relay);
    assert_eq!(assignee(&first, "earlier"), Some(person));
    assert!(mine(&first, "earlier"));
    let ops = a.all_ops().expect("ops").len();
    sync(a_home.path(), &mut a, &relay);
    assert_eq!(a.all_ops().expect("ops").len(), ops);
}
