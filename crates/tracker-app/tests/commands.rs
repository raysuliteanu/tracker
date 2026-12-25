//! Task and project commands return what the CLI used to print as warnings.

#![allow(clippy::expect_used)]

use tracker_app::{
    AppError, Context,
    export::ExportDocument,
    import,
    projects::{self, ProjectChange},
    tasks::{self, NewTask, TaskEdit},
};
use tracker_core::{RankingMode, TaskStatus};
use tracker_store::Store;

fn context() -> (tempfile::TempDir, Context) {
    let dir = tempfile::tempdir().expect("temporary directory");
    let store = Store::open(dir.path().join("tracker.db")).expect("open store");
    let mut context = Context::with_store(store);
    context.ensure_inbox().expect("create the inbox");
    (dir, context)
}

fn add(context: &mut Context, title: &str, deps: &[&str]) -> String {
    tasks::add_task(
        context,
        NewTask {
            project: Some("Inbox".to_owned()),
            title: title.to_owned(),
            deps: deps.iter().map(|dep| (*dep).to_owned()).collect(),
            ..NewTask::default()
        },
    )
    .expect("add task")
    .name
}

#[test]
fn finishing_a_blocked_task_and_restarting_an_active_one_warn() {
    let (_dir, mut context) = context();
    let blocker = add(&mut context, "Blocker", &[]);
    let task = add(&mut context, "Blocked", &[&blocker]);

    let done = tasks::set_status(&mut context, &task, TaskStatus::Done).expect("done");
    assert_eq!(
        done.warnings,
        ["completed blocked task; open blockers: Blocker"]
    );

    tasks::set_status(&mut context, &blocker, TaskStatus::Active).expect("start");
    let again = tasks::set_status(&mut context, &blocker, TaskStatus::Active).expect("start");
    assert_eq!(again.warnings.len(), 1);
    assert!(again.warnings[0].starts_with(&format!("{blocker} is already active, since ")));
}

#[test]
fn an_edit_with_no_fields_is_a_usage_error() {
    let (_dir, mut context) = context();
    let name = add(&mut context, "Task", &[]);
    let task = context.task(&name).expect("resolve");
    let error = tasks::edit_task(&mut context, task, TaskEdit::default()).expect_err("empty");
    assert!(matches!(
        error.downcast_ref::<AppError>(),
        Some(AppError::Usage(_))
    ));
}

#[test]
fn moving_a_task_reports_the_dependency_it_loses() {
    let (_dir, mut context) = context();
    projects::change_project(
        &mut context,
        ProjectChange::Add {
            name: "Work".to_owned(),
            key: Some("WK".to_owned()),
        },
    )
    .expect("add project");
    let blocker = add(&mut context, "Blocker", &[]);
    let task = add(&mut context, "Blocked", &[&blocker]);

    let moved = tasks::move_tasks(&mut context, "Work", Some(&task), None).expect("move");
    assert_eq!(moved.moved.len(), 1);
    assert_eq!(
        moved.warnings,
        [r#""Blocked" no longer depends on "Blocker""#]
    );
}

#[test]
fn project_summaries_follow_changes() {
    let (_dir, mut context) = context();
    let (_, action) = projects::change_project(
        &mut context,
        ProjectChange::Add {
            name: "Work".to_owned(),
            key: Some("WK".to_owned()),
        },
    )
    .expect("add project");
    assert_eq!(action, "added");
    let (_, action) = projects::change_project(
        &mut context,
        ProjectChange::Ranking {
            project: "WK".to_owned(),
            mode: RankingMode::Explicit,
        },
    )
    .expect("ranking");
    assert_eq!(action, "ranking explicit");

    let keys: Vec<_> = projects::project_summaries(&context, false)
        .expect("summaries")
        .into_iter()
        .map(|summary| summary.project.key.expect("named"))
        .collect();
    assert_eq!(keys, ["INBOX", "WK"]);
}

#[test]
fn state_imports_only_into_an_empty_store() {
    let (_dir, mut source) = context();
    add(&mut source, "Carried over", &[]);
    let document = ExportDocument::state(&source.store).expect("export");

    let dir = tempfile::tempdir().expect("temporary directory");
    let mut target =
        Context::with_store(Store::open(dir.path().join("tracker.db")).expect("open store"));
    assert!(import::is_empty(&target).expect("empty"));
    let imported = import::import(&mut target, document.clone()).expect("import");
    assert!(imported.operations > 0);
    assert!(!import::is_empty(&target).expect("not empty"));

    let (_dir, mut other) = context();
    let error = import::import(&mut other, document).expect_err("store has data");
    assert!(matches!(
        error.downcast_ref::<AppError>(),
        Some(AppError::Conflict(_))
    ));
}

// TRK-212: the next list's "me" is the account that new ops are written as.
#[test]
fn me_is_the_account_that_writes_ops() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let store = Store::open(dir.path().join("tracker.db")).expect("open store");
    let mut context = Context::with_store(store);
    assert_eq!(context.me().expect("read identity"), None);

    let actor = context
        .write(|writer| Ok(writer.next_meta()?.actor))
        .expect("write");
    let me = context
        .me()
        .expect("read identity")
        .expect("identity after a write");
    assert_eq!(me.into_uuid(), actor.into_uuid());
}
