#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_core::{ActorId, DeviceId, Hlc, OpId, OpMeta, TaskStatus};
use tracker_store::Store;

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .output()
        .expect("tracker should run")
}

fn success(home: &std::path::Path, args: &[&str]) -> String {
    let output = run(home, args);
    assert!(
        output.status.success(),
        "{} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("stdout should be UTF-8")
}

fn add(home: &std::path::Path) -> String {
    success(home, &["add", "Test task"])
        .strip_prefix("added ")
        .expect("add should print an ID")
        .trim()
        .to_owned()
}

fn blocked_task(home: &std::path::Path) -> String {
    success(home, &["add", "Blocked task"]);
    success(home, &["add", "First blocker"]);
    success(home, &["add", "Second blocker"]);
    let mut store = Store::open(home.join("tracker.sqlite3")).expect("store should open");
    let view = store.load_view().expect("view should load");
    let task = view
        .tasks
        .values()
        .find(|task| task.title == "Blocked task")
        .expect("blocked task should exist")
        .id;
    let blockers: Vec<_> = view
        .tasks
        .values()
        .filter(|task| task.title.ends_with("blocker"))
        .map(|task| task.id)
        .collect();
    let wall_ms = store
        .all_ops()
        .expect("ops should load")
        .iter()
        .map(|op| op.hlc.wall_ms())
        .max()
        .expect("fixture should contain ops")
        + 1;
    let device = DeviceId::from_bytes([201; 16]);
    for (index, blocker) in blockers.into_iter().enumerate() {
        let index = u8::try_from(index).expect("two blockers should fit in an op ID");
        let dependency = tracker_core::add_dependency(
            &view,
            task,
            blocker,
            OpMeta {
                id: OpId::from_bytes([20 + index; 16]),
                device,
                actor: ActorId::from_bytes([202; 16]),
                hlc: Hlc::new(wall_ms + u64::from(index), 0, device),
            },
        )
        .expect("fixture dependency should be valid");
        store
            .commit_local(&dependency, wall_ms)
            .expect("fixture dependency should commit");
    }
    task.to_string()
}

fn task(home: &std::path::Path) -> tracker_core::Task {
    Store::open(home.join("tracker.sqlite3"))
        .expect("store should open")
        .load_view()
        .expect("view should load")
        .tasks
        .into_values()
        .next()
        .expect("one task should exist")
}

#[test]
fn add_captures_all_fields_in_the_inbox() {
    let temp = tempfile::tempdir().expect("temp directory");
    success(
        temp.path(),
        &[
            "add",
            "Test task",
            "--due",
            "2026-12-15",
            "--priority",
            "high",
            "--label",
            "work",
            "--label",
            "home",
            "--notes",
            "details",
        ],
    );

    let task = task(temp.path());
    assert_eq!(task.title, "Test task");
    assert_eq!(task.status, TaskStatus::Pending);
    assert_eq!(task.due.expect("due date").to_string(), "2026-12-15");
    assert_eq!(task.priority, Some(tracker_core::Priority::High));
    assert_eq!(task.notes.as_deref(), Some("details"));
    assert!(task.labels.contains("work"));
    assert!(task.labels.contains("home"));
}

#[test]
fn status_commands_apply_transitions_and_completion_time() {
    let temp = tempfile::tempdir().expect("temp directory");
    let id = add(temp.path());
    for (command, expected) in [
        ("start", TaskStatus::Active),
        ("wait", TaskStatus::Waiting),
        ("reopen", TaskStatus::Pending),
        ("cancel", TaskStatus::Cancelled),
        ("reopen", TaskStatus::Pending),
        ("done", TaskStatus::Done),
    ] {
        success(temp.path(), &[command, &id]);
        assert_eq!(task(temp.path()).status, expected, "{command}");
    }
    assert!(task(temp.path()).completed.is_some());

    let error = run(temp.path(), &["start", &id]);
    assert!(!error.status.success());
    assert!(String::from_utf8_lossy(&error.stderr).contains("from done to active"));
}

#[test]
fn completing_a_blocked_task_warns_with_open_blockers() {
    for json in [false, true] {
        let temp = tempfile::tempdir().expect("temp directory");
        let id = blocked_task(temp.path());
        let output = if json {
            run(temp.path(), &["--json", "done", &id])
        } else {
            run(temp.path(), &["done", &id])
        };

        assert!(output.status.success());
        let warning = String::from_utf8(output.stderr).expect("warning should be UTF-8");
        assert!(warning.contains("warning: completed blocked task; open blockers:"));
        assert!(warning.contains("First blocker"));
        assert!(warning.contains("Second blocker"));
        if json {
            let value: serde_json::Value =
                serde_json::from_slice(&output.stdout).expect("JSON stdout should remain valid");
            assert_eq!(value["result"]["data"]["status"], "done");
        } else {
            assert!(String::from_utf8_lossy(&output.stdout).starts_with("done "));
        }
    }
}

#[test]
fn edit_changes_only_named_fields_and_labels() {
    let temp = tempfile::tempdir().expect("temp directory");
    let id = add(temp.path());
    success(
        temp.path(),
        &["edit", &id, "--title", "Changed", "--label", "work"],
    );
    let before = task(temp.path());
    success(
        temp.path(),
        &[
            "edit",
            &id,
            "--priority",
            "high",
            "--unlabel",
            "work",
            "--label",
            "home",
        ],
    );
    let after = task(temp.path());
    assert_eq!(after.title, before.title);
    assert_eq!(after.notes, before.notes);
    assert_eq!(after.priority, Some(tracker_core::Priority::High));
    assert!(!after.labels.contains("work"));
    assert!(after.labels.contains("home"));
}

#[test]
fn editor_is_used_only_when_requested() {
    let temp = tempfile::tempdir().expect("temp directory");
    let editor = temp.path().join("editor.sh");
    std::fs::write(&editor, "#!/bin/sh\nprintf 'from editor' > \"$1\"\n").expect("editor script");
    let mut permissions = std::fs::metadata(&editor)
        .expect("editor metadata")
        .permissions();
    use std::os::unix::fs::PermissionsExt as _;
    permissions.set_mode(0o700);
    std::fs::set_permissions(&editor, permissions).expect("editor permissions");

    let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["add", "Test task", "--edit-notes"])
        .env("TRACKER_HOME", temp.path())
        .env("EDITOR", &editor)
        .output()
        .expect("tracker should run");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(task(temp.path()).notes.as_deref(), Some("from editor"));
}
