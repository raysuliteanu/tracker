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
fn add_preserves_notes_starting_with_a_hyphen() {
    let temp = tempfile::tempdir().expect("temp directory");
    let notes = "- first item\n- second item";
    success(
        temp.path(),
        &["add", "Example", "--notes", notes, "--priority", "high"],
    );

    let task = task(temp.path());
    assert_eq!(task.notes.as_deref(), Some(notes));
    assert_eq!(task.priority, Some(tracker_core::Priority::High));
}

#[test]
fn edit_preserves_notes_starting_with_a_hyphen() {
    let temp = tempfile::tempdir().expect("temp directory");
    let id = add(temp.path());
    let notes = "- revised item";
    success(temp.path(), &["edit", &id, "--notes", notes]);

    assert_eq!(task(temp.path()).notes.as_deref(), Some(notes));
}

#[test]
fn add_sets_project_due_priority_and_label_in_one_command() {
    let temp = tempfile::tempdir().expect("temp directory");
    success(temp.path(), &["project", "add", "Work"]);
    let output = success(
        temp.path(),
        &[
            "--json",
            "add",
            "Offline capture",
            "--project",
            "Work",
            "--due",
            "2030-01-01",
            "--priority",
            "high",
            "--label",
            "test",
        ],
    );
    let result: serde_json::Value = serde_json::from_str(&output).expect("capture JSON");
    let store = Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
    let view = store.load_summary().expect("view should load");
    let task = view.tasks.values().next().expect("captured task");
    assert_eq!(result["result"]["data"]["id"], task.id.to_string());
    assert_eq!(view.projects[&task.project].name, "Work");
    assert_eq!(task.status, TaskStatus::Pending);
    assert_eq!(task.due.expect("due date").to_string(), "2030-01-01");
    assert_eq!(task.priority, Some(tracker_core::Priority::High));
    assert!(task.labels.contains("test"));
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
fn recurrence_options_parse_edit_and_clear() {
    let temp = tempfile::tempdir().expect("temp directory");
    for (rule, kind) in [
        ("daily", "daily"),
        ("weekly:mon,wed,fri", "weekly"),
        ("monthly:31", "monthly"),
        ("every:3", "every_n_days"),
    ] {
        let output = run(
            temp.path(),
            &["--json", "add", "Recurring", "--recur", rule],
        );
        assert!(output.status.success(), "{rule}");
        let value: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("add JSON should parse");
        assert_eq!(value["result"]["data"]["recurrence"]["kind"], kind);
    }

    let added = run(
        temp.path(),
        &["--json", "add", "Editable", "--recur", "every:3"],
    );
    let id = serde_json::from_slice::<serde_json::Value>(&added.stdout)
        .expect("add JSON should parse")["result"]["data"]["id"]
        .as_str()
        .expect("task ID")
        .to_owned();
    let edited = run(
        temp.path(),
        &["--json", "edit", &id, "--recur", "weekly:mon,wed"],
    );
    assert!(edited.status.success());
    let edited = serde_json::from_slice::<serde_json::Value>(&edited.stdout)
        .expect("edit JSON should parse");
    assert_eq!(edited["result"]["data"]["recurrence"]["kind"], "weekly");
    assert_eq!(
        edited["result"]["data"]["recurrence"]["weekdays"],
        serde_json::json!(["monday", "wednesday"])
    );
    let cleared = run(temp.path(), &["--json", "edit", &id, "--clear-recur"]);
    assert!(cleared.status.success());
    let cleared = serde_json::from_slice::<serde_json::Value>(&cleared.stdout)
        .expect("clear JSON should parse");
    assert!(cleared["result"]["data"]["recurrence"].is_null());

    for invalid in [
        "weekly:",
        "monthly:0",
        "monthly:32",
        "monthly:abc",
        "every:0",
        "every:abc",
        "sometimes",
    ] {
        assert_eq!(
            run(temp.path(), &["add", "Invalid", "--recur", invalid])
                .status
                .code(),
            Some(2),
            "{invalid}"
        );
    }
}

#[test]
fn completing_daily_recurrence_through_cli_creates_pending_successor() {
    let temp = tempfile::tempdir().expect("temp directory");
    let added = run(temp.path(), &["--json", "add", "Daily", "--recur", "daily"]);
    let id = serde_json::from_slice::<serde_json::Value>(&added.stdout)
        .expect("add JSON should parse")["result"]["data"]["id"]
        .as_str()
        .expect("task ID")
        .to_owned();
    let before = jiff::ZonedDateTime::now().date();
    let done = run(temp.path(), &["done", &id]);
    let after = jiff::ZonedDateTime::now().date();
    assert!(done.status.success());

    let view = Store::open(temp.path().join("tracker.sqlite3"))
        .expect("store should open")
        .load_view()
        .expect("view should load");
    let recurring: Vec<_> = view
        .tasks
        .values()
        .filter(|task| task.title == "Daily")
        .collect();
    assert_eq!(recurring.len(), 2);
    assert!(recurring.iter().any(|task| task.status == TaskStatus::Done));
    let next = recurring
        .iter()
        .find(|task| task.status == TaskStatus::Pending)
        .expect("pending successor");
    assert!(
        [before, after].into_iter().any(|completion| {
            tracker_core::next_due_date(&tracker_core::RecurrenceRule::Daily, completion).ok()
                == next.due
        }),
        "successor should be due the day after completion"
    );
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

#[test]
fn editor_failures_report_missing_or_failing_editor() {
    let temp = tempfile::tempdir().expect("temp directory");
    let missing = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["add", "Test task", "--edit-notes"])
        .env("TRACKER_HOME", temp.path())
        .env_remove("EDITOR")
        .output()
        .expect("tracker should run");
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("EDITOR must be set"));

    let editor = temp.path().join("fail-editor.sh");
    std::fs::write(
        &editor,
        "#!/bin/sh
exit 1
",
    )
    .expect("failing editor script");
    let mut permissions = std::fs::metadata(&editor)
        .expect("editor metadata")
        .permissions();
    use std::os::unix::fs::PermissionsExt as _;
    permissions.set_mode(0o700);
    std::fs::set_permissions(&editor, permissions).expect("editor permissions");

    let failed = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["add", "Test task", "--edit-notes"])
        .env("TRACKER_HOME", temp.path())
        .env("EDITOR", &editor)
        .output()
        .expect("tracker should run");
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("EDITOR exited with"));
}

// TRK-185: clears were written like unchanged fields and lost, even after a
// rebuild, while the command reported success.
#[test]
fn reopen_and_clear_options_clear_the_field_and_survive_a_rebuild() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    let task = add(home);
    success(home, &["start", &task]);
    success(home, &["done", &task]);
    success(home, &["reopen", &task]);
    let other = add(home);
    success(
        home,
        &["edit", &other, "--due", "2026-12-30", "--priority", "high"],
    );
    success(home, &["edit", &other, "--clear-due", "--clear-priority"]);

    let view = |id: &str| -> serde_json::Value {
        let data: serde_json::Value =
            serde_json::from_str(&success(home, &["--json", "view", id])).expect("view JSON");
        data["result"]["data"].clone()
    };
    for _ in 0..2 {
        let reopened = view(&task);
        assert_eq!(reopened["status"], "pending");
        assert!(reopened["started"].is_null(), "{reopened}");
        assert!(reopened["completed"].is_null(), "{reopened}");
        let cleared = view(&other);
        assert!(cleared["due"].is_null(), "{cleared}");
        assert!(cleared["priority"].is_null(), "{cleared}");
        success(home, &["admin", "rebuild"]);
    }
}
