#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_core::TaskStatus;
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
