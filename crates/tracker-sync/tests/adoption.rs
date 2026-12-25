//! A joining device adopts the account's person ID and Inbox, and names the
//! person as the actor of the ops it holds (ADR 0022, AC-35).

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
    let (relay, (first_home, mut first), (second_home, mut second)) = joined(own);
    sync(second_home.path(), &mut second, &relay);
    sync(first_home.path(), &mut first, &relay);
    (relay, (first_home, first), (second_home, second))
}

/// As `scenario_with`, up to the second device's join: it has not synced.
fn joined(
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

const WORK: [u8; 16] = [8; 16];

/// Appends the op `make` builds from the view, as this store's own account.
fn write_own(
    store: &mut Store,
    make: impl FnOnce(
        &tracker_core::View,
        tracker_core::OpMeta,
    ) -> Result<tracker_core::Op, tracker_core::Error>,
) {
    use tracker_core::{ActorId, HlcClock, OpId, OpMeta};

    let mut write = store.begin_write().expect("write");
    let (account, device) = support::store_identity(&write);
    let mut clock = HlcClock::resume(device, write.last_hlc().expect("clock").expect("ops"));
    let meta = OpMeta {
        id: OpId::from(uuid::Uuid::now_v7()),
        device,
        actor: ActorId::from_bytes(*account.as_bytes()),
        hlc: clock.tick(1_700_000_000_000).expect("tick"),
    };
    let op = make(write.view(), meta).expect("op");
    write.append(&op, 1_700_000_000_000).expect("append");
    write.commit().expect("commit");
}

fn task_id(store: &Store, title: &str) -> tracker_core::TaskId {
    store
        .load_summary()
        .expect("view")
        .tasks
        .values()
        .find(|task| task.title == title)
        .expect("task")
        .id
}

/// Tasks in its own Inbox and a second project, a label, a dependency and an
/// assignment to itself.
fn own_work(store: &mut Store) {
    use tracker_core::{LabelChange, add_dependency, set_label};

    add_task(store, OWN_INBOX, "inbox task");
    add_project(store, WORK, "Work");
    add_task(store, WORK, "blocker");
    add_task(store, WORK, "blocked");
    let (blocker, blocked) = (task_id(store, "blocker"), task_id(store, "blocked"));
    write_own(store, |view, meta| {
        set_label(view, blocked, "home".to_owned(), LabelChange::Add, meta)
    });
    write_own(store, |view, meta| {
        add_dependency(view, blocked, blocker, meta)
    });
    assign(store, "blocker", None);
}

fn person_of(store: &Store) -> tracker_core::ActorId {
    let (person, _) = store.local_identity().expect("read").expect("identity");
    tracker_core::ActorId::from_bytes(*person.as_bytes())
}

/// Opens the engine and adopts, as the first sync after joining does,
/// without pushing.
fn adopt(home: &std::path::Path, store: &mut Store, relay: &impl Transport) {
    let mut engine = SyncEngine::open(store, relay, &secrets(home)).expect("engine");
    engine.sync_keyring(&mut random()).expect("keyring");
}

#[test]
fn a_joining_store_names_the_person_as_actor_of_every_op_it_holds() {
    let (relay, (first_home, mut first), (second_home, mut second)) = joined(own_work);
    let person = person_of(&first);
    let before = second.all_stored_ops().expect("ops");
    let former = before[0].op.actor;
    assert_ne!(former, person);

    adopt(second_home.path(), &mut second, &relay);

    let after = second.all_stored_ops().expect("ops");
    assert!(
        after.iter().all(|stored| stored.op.actor == person),
        "every op names the person"
    );
    let restamped: Vec<_> = before
        .iter()
        .map(|earlier| {
            after
                .iter()
                .find(|stored| stored.op.id == earlier.op.id)
                .expect("the op is kept")
                .clone()
        })
        .collect();
    for (earlier, now) in before.iter().zip(&restamped) {
        let mut expected = earlier.clone();
        expected.op.actor = person;
        assert_eq!(now, &expected, "only the actor changes");
    }
    let ops = |stored: &[tracker_store::StoredOp]| -> Vec<tracker_core::Op> {
        stored.iter().map(|stored| stored.op.clone()).collect()
    };
    let mut restamped_view = tracker_core::fold(&ops(&restamped)).expect("fold");
    let mut earlier_view = tracker_core::fold(&ops(&before)).expect("fold");
    assert!(!restamped_view.creators.is_empty(), "the store had tasks");
    assert!(
        restamped_view
            .creators
            .values()
            .all(|creator| creator.into_uuid() == person.into_uuid()),
        "the person created every task"
    );
    restamped_view.creators.clear();
    earlier_view.creators.clear();
    assert_eq!(
        restamped_view, earlier_view,
        "the restamp changes nothing else in the view"
    );
    assert_eq!(
        second.load_view().expect("view"),
        tracker_core::fold(&second.all_ops().expect("ops")).expect("fold"),
        "the stored view agrees with the log"
    );

    sync(second_home.path(), &mut second, &relay);
    sync(first_home.path(), &mut first, &relay);
    let titles: Vec<String> = first
        .load_summary()
        .expect("view")
        .tasks
        .values()
        .map(|task| task.title.clone())
        .collect();
    for title in ["inbox task", "blocker", "blocked"] {
        assert!(titles.contains(&title.to_owned()), "{title}: {titles:?}");
    }
    assert!(
        first
            .all_ops()
            .expect("ops")
            .iter()
            .all(|op| op.actor == person),
        "the first device never sees the former ID as an actor"
    );
    assert!(
        first
            .activity(ProjectId::from_bytes(WORK))
            .expect("activity")
            .iter()
            .all(|record| record.op.actor == person)
    );
    assert_eq!(assignee(&first, "blocker"), Some(person_account(&first)));
}

fn person_account(store: &Store) -> AccountId {
    store.local_identity().expect("read").expect("identity").0
}

#[test]
fn a_store_that_creates_an_account_keeps_its_ops_as_they_were() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let home = tempfile::tempdir().expect("home");
    let mut first = store(home.path());
    add_project(&mut first, OWN_INBOX, INBOX_NAME);
    own_work(&mut first);
    let before = first.all_stored_ops().expect("ops");
    let file = secrets(home.path());

    create_account(&mut first, &relay, &mut random(), enroll(&phrase, &file)).expect("create");
    sync(home.path(), &mut first, &relay);

    let after = first.all_stored_ops().expect("ops");
    assert!(before.iter().all(|op| after.contains(op)));
}

#[test]
fn a_join_stopped_in_the_adoption_leaves_the_store_as_it_was() {
    let (relay, (_first_home, _first), (second_home, mut second)) = joined(own_work);
    let before = second.all_stored_ops().expect("ops");
    let view = second.load_view().expect("view");
    let identity = second.local_identity().expect("read");
    // The adoption's own ops go to the outbox after the restamp.
    second
        .connection()
        .execute_batch(
            "CREATE TRIGGER fail_adoption BEFORE INSERT ON outbox
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .expect("trigger");

    let mut engine =
        SyncEngine::open(&mut second, &relay, &secrets(second_home.path())).expect("engine");
    assert!(engine.sync_keyring(&mut random()).is_err());
    drop(engine);

    assert_eq!(second.all_stored_ops().expect("ops"), before);
    assert_eq!(second.load_view().expect("view"), view);
    assert_eq!(second.local_identity().expect("read"), identity);
    second
        .connection()
        .execute_batch("DROP TRIGGER fail_adoption")
        .expect("drop");
    sync(second_home.path(), &mut second, &relay);
    let person = person_of(&second);
    assert!(
        second
            .all_ops()
            .expect("ops")
            .iter()
            .all(|op| op.actor == person)
    );
}

#[test]
fn a_join_stopped_after_the_adoption_restamps_nothing_again() {
    let (relay, (first_home, mut first), (second_home, mut second)) = joined(own_work);
    adopt(second_home.path(), &mut second, &relay);
    let adopted = second.all_stored_ops().expect("ops");

    adopt(second_home.path(), &mut second, &relay);
    assert_eq!(second.all_stored_ops().expect("ops"), adopted);
    sync(second_home.path(), &mut second, &relay);
    sync(first_home.path(), &mut first, &relay);

    let after = second.all_stored_ops().expect("ops");
    assert!(
        adopted.iter().all(|op| after.contains(op)),
        "nothing is rewritten"
    );
    assert_eq!(
        first.load_view().expect("view"),
        second.load_view().expect("view")
    );
    assert!(
        second.outbox().expect("outbox").is_empty(),
        "nothing is left"
    );
}

#[test]
fn an_op_of_somebody_else_is_left_alone() {
    use tracker_core::{ActorId, TaskPatch, set_task_fields};

    let (relay, (_first_home, _first), (second_home, mut second)) = joined(own_work);
    let blocker = task_id(&second, "blocker");
    // As a log import can bring: an actor that is neither the former ID nor
    // the person.
    let stranger = ActorId::from_bytes(*OTHER.as_bytes());
    write_own(&mut second, |view, mut meta| {
        meta.actor = stranger;
        let patch = TaskPatch {
            notes: Some(Some("from an import".to_owned())),
            ..TaskPatch::default()
        };
        set_task_fields(view, blocker, patch, meta)
    });
    let theirs = second
        .all_stored_ops()
        .expect("ops")
        .into_iter()
        .find(|stored| stored.op.actor == stranger)
        .expect("the op");

    adopt(second_home.path(), &mut second, &relay);

    let after = second.all_stored_ops().expect("ops");
    assert_eq!(
        after.iter().find(|stored| stored.op.id == theirs.op.id),
        Some(&theirs)
    );
    let person = person_of(&second);
    assert!(
        after
            .iter()
            .all(|stored| stored.op.actor == person || stored.op.id == theirs.op.id)
    );
}

#[test]
fn a_join_refuses_to_restamp_an_op_that_already_left_the_outbox() {
    let (relay, (_first_home, _first), (second_home, mut second)) = joined(own_work);
    let sent = second.all_ops().expect("ops")[0].id;
    // As if pushed and acknowledged, which a join never does.
    second.acknowledge(&[sent]).expect("acknowledge");
    let before = second.all_stored_ops().expect("ops");

    let mut engine =
        SyncEngine::open(&mut second, &relay, &secrets(second_home.path())).expect("engine");
    let error = engine.sync_keyring(&mut random()).expect_err("refused");
    drop(engine);

    assert!(
        matches!(
            error,
            tracker_sync::SyncError::Store(tracker_store::Error::ActorAlreadySent(op)) if op == sent
        ),
        "{error}"
    );
    assert_eq!(second.all_stored_ops().expect("ops"), before);
}

/// A joining device that proposes its own identity and loses the race to the
/// first device adopts the winner's in the same sync, before it pushes.
#[test]
fn a_device_that_loses_the_identity_race_restamps_before_its_first_push() {
    use std::sync::{Arc, Mutex};

    let relay = Arc::new(InProcess::new());
    let phrase = phrase(1);
    let first_home = tempfile::tempdir().expect("home");
    let mut first = store(first_home.path());
    add_project(&mut first, ACCOUNT_INBOX, INBOX_NAME);
    add_task(&mut first, ACCOUNT_INBOX, "account task");
    let file = secrets(first_home.path());
    create_account(
        &mut first,
        relay.as_ref(),
        &mut random(),
        enroll(&phrase, &file),
    )
    .expect("create");
    let second_home = tempfile::tempdir().expect("home");
    let mut second = store(second_home.path());
    add_project(&mut second, OWN_INBOX, INBOX_NAME);
    own_work(&mut second);
    let second_file = secrets(second_home.path());
    join_account(
        &mut second,
        relay.as_ref(),
        &mut random(),
        enroll(&phrase, &second_file),
    )
    .expect("join");
    let first = Arc::new(Mutex::new(first));
    let racing = support::BeforeFirstPush {
        inner: Arc::clone(&relay),
        hook: Mutex::new(Some(Box::new({
            let (relay, first, home) = (
                Arc::clone(&relay),
                Arc::clone(&first),
                first_home.path().to_owned(),
            );
            move || {
                let mut store = first.lock().expect("store");
                let mut engine =
                    SyncEngine::open(&mut store, relay.as_ref(), &secrets(&home)).expect("engine");
                engine
                    .sync_keyring(&mut random())
                    .expect("the first device wins the race");
            }
        }))),
    };

    sync(second_home.path(), &mut second, &racing);

    let mut first = first.lock().expect("store");
    sync(first_home.path(), &mut first, relay.as_ref());
    let person = person_of(&first);
    assert_eq!(person_of(&second), person, "the winner's person ID");
    assert!(
        first
            .all_ops()
            .expect("ops")
            .iter()
            .all(|op| op.actor == person),
        "nothing was pushed under the former ID"
    );
    sync(second_home.path(), &mut second, relay.as_ref());
}
