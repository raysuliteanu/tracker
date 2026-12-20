//! The write path the CLI and TUI share: a task added through `Context` gets
//! a name and calls the after-write hook.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};

use tracker_app::{Context, now_ms, set_after_write};
use tracker_core::{AddTask, TaskId, add_task, default_project};
use tracker_store::Store;

static WRITES: AtomicUsize = AtomicUsize::new(0);

fn count_write(_database: &std::path::Path, sync_enabled: bool) {
    assert!(!sync_enabled, "a new store is not enrolled");
    WRITES.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn added_task_is_named_and_wakes_the_hook() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let store = Store::open(dir.path().join("tracker.db")).expect("open store");
    let mut context = Context::with_store(store);
    set_after_write(count_write);

    let view = context.ensure_inbox().expect("create the inbox");
    let inbox = default_project(&view).expect("inbox exists");
    let task = TaskId::from(uuid::Uuid::new_v4());
    context
        .write(|writer| {
            let meta = writer.next_meta()?;
            let op = add_task(
                writer.view(),
                AddTask {
                    project: inbox,
                    task,
                    title: "Write the TUI".to_owned(),
                    notes: None,
                    due: None,
                    priority: None,
                    labels: BTreeSet::new(),
                    assignee: None,
                    created: now_ms()?,
                    recurrence: None,
                },
                meta,
            )?;
            writer.append(&op)
        })
        .expect("add a task");

    assert_eq!(context.display_task(task).expect("name"), "INBOX-1");
    assert_eq!(context.task("INBOX-1").expect("resolve name"), task);
    assert_eq!(WRITES.load(Ordering::SeqCst), 2, "inbox and task writes");
}
