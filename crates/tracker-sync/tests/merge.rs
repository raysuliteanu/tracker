//! Offline edits on two devices merge per field (AC-25), and the losing value
//! of a same-field edit stays in the activity log (S-5).

#![allow(clippy::expect_used)]

mod support;

use support::{
    BACKEND, InProcess, add_project, add_task, origin, patch_task, phrase, random, secrets, store,
};
use tracker_core::{FieldValue, Priority, TaskPatch};
use tracker_store::Store;
use tracker_sync::{Enroll, SyncEngine, Transport, create_account, join_account};

const INBOX: [u8; 16] = [1; 16];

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

#[test]
fn offline_edits_to_one_task_merge_on_both_devices() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let first_home = tempfile::tempdir().expect("home");
    let mut first = store(first_home.path());
    add_project(&mut first, INBOX, "Inbox");
    add_task(&mut first, INBOX, "original");
    let file = secrets(first_home.path());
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
    sync(first_home.path(), &mut first, &relay);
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

    // Offline: different fields, and one field on both, where the second
    // device's edit is newer.
    patch_task(
        &mut first,
        1_700_000_100_000,
        TaskPatch {
            title: Some("first's title".to_owned()),
            priority: Some(Some(Priority::Low)),
            ..TaskPatch::default()
        },
    );
    patch_task(
        &mut second,
        1_700_000_200_000,
        TaskPatch {
            notes: Some(Some("second's notes".to_owned())),
            priority: Some(Some(Priority::High)),
            ..TaskPatch::default()
        },
    );
    sync(first_home.path(), &mut first, &relay);
    sync(second_home.path(), &mut second, &relay);
    sync(first_home.path(), &mut first, &relay);

    for store in [&first, &second] {
        let view = store.load_summary().expect("view");
        let task = view.tasks.values().next().expect("task");
        assert_eq!(task.title, "first's title");
        assert_eq!(task.notes.as_deref(), Some("second's notes"));
        assert_eq!(task.priority, Some(Priority::High), "the newer edit wins");
        let activity = store
            .activity(tracker_core::ProjectId::from_bytes(INBOX))
            .expect("activity");
        let lost = activity
            .iter()
            .flat_map(|record| &record.changes)
            .any(|change| {
                change.field == "priority"
                    && change.value == FieldValue::Priority(Priority::Low)
                    && change.superseded
            });
        assert!(lost, "the losing priority stays in the activity log");
    }
    assert_eq!(
        first.load_view().expect("view"),
        second.load_view().expect("view")
    );
}
