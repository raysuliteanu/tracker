#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_store::Store;

type SnapshotView = (
    std::collections::BTreeMap<tracker_core::ProjectId, tracker_core::Project>,
    std::collections::BTreeMap<tracker_core::TaskId, tracker_core::Task>,
    std::collections::BTreeSet<(tracker_core::TaskId, tracker_core::TaskId, bool)>,
);

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .output()
        .expect("tracker should run")
}

fn success(home: &std::path::Path, args: &[&str]) -> Vec<u8> {
    let output = run(home, args);
    assert!(
        output.status.success(),
        "{} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn view(home: &std::path::Path) -> SnapshotView {
    let store = Store::open(home.join("tracker.sqlite3")).expect("store should open");
    let view = store.load_view().expect("view should load");
    let dependencies = view
        .dependencies
        .iter()
        .filter(|(_, register)| register.is_present() || register.is_dropped())
        .map(|((task, blocker), register)| (*task, *blocker, register.is_dropped()))
        .collect();
    (view.projects, view.tasks, dependencies)
}

#[test]
fn state_import_round_trips_and_repeats_idempotently() {
    let source = tempfile::tempdir().expect("source directory");
    let destination = tempfile::tempdir().expect("destination directory");
    success(
        source.path(),
        &["add", "Test", "--priority", "high", "--label", "work"],
    );
    success(source.path(), &["project", "add", "Work"]);
    let export = success(source.path(), &["export"]);
    let path = source.path().join("state.json");
    std::fs::write(&path, export).expect("state export should be written");

    let first = success(
        destination.path(),
        &["import", path.to_str().expect("UTF-8 path")],
    );
    assert!(String::from_utf8_lossy(&first).contains("imported 3 operations"));
    assert_eq!(view(source.path()), view(destination.path()));
    let count = Store::open(destination.path().join("tracker.sqlite3"))
        .expect("store should open")
        .all_ops()
        .expect("ops should load")
        .len();
    success(
        destination.path(),
        &["import", path.to_str().expect("UTF-8 path")],
    );
    let after = Store::open(destination.path().join("tracker.sqlite3"))
        .expect("store should open")
        .all_ops()
        .expect("ops should load")
        .len();
    assert_eq!(count, after);
}

#[test]
fn state_round_trip_preserves_dependencies_and_recurrence_links() {
    let source = tempfile::tempdir().expect("source directory");
    let destination = tempfile::tempdir().expect("destination directory");
    success(
        source.path(),
        &["--json", "add", "Recurring", "--recur", "daily"],
    );
    success(source.path(), &["--json", "add", "Dependent"]);
    success(source.path(), &["--json", "add", "Blocker"]);
    let (dependent, blocker, recurring) = {
        let store = Store::open(source.path().join("tracker.sqlite3")).expect("store should open");
        let view = store.load_view().expect("view should load");
        let id = |title| {
            view.tasks
                .values()
                .find(|task| task.title == title)
                .expect("fixture task")
                .id
        };
        (id("Dependent"), id("Blocker"), id("Recurring"))
    };
    success(
        source.path(),
        &["dep", "add", &dependent.to_string(), &blocker.to_string()],
    );
    let mut store = Store::open(source.path().join("tracker.sqlite3")).expect("store should open");
    let wall_ms = store
        .all_ops()
        .expect("ops should load")
        .iter()
        .map(|op| op.hlc.wall_ms())
        .max()
        .expect("fixture ops")
        + 1;
    let device = tracker_core::DeviceId::from(uuid::Uuid::new_v4());
    let dropped = tracker_core::Op {
        id: tracker_core::OpId::from(uuid::Uuid::new_v4()),
        device,
        actor: tracker_core::ActorId::from(uuid::Uuid::new_v4()),
        hlc: tracker_core::Hlc::new(wall_ms, 0, device),
        project: store.load_view().expect("view").tasks[&dependent].project,
        kind: tracker_core::OpKind::DepAdd,
        kind_ver: 1,
        body: tracker_core::encode_body(&tracker_core::Dependency {
            task: blocker,
            blocker: dependent,
        })
        .expect("dependency should encode"),
    };
    store
        .commit_local(&dropped, wall_ms)
        .expect("dropped dependency should commit");
    drop(store);
    success(source.path(), &["done", &recurring.to_string()]);
    let path = source.path().join("state.json");
    std::fs::write(&path, success(source.path(), &["export"])).expect("state should be written");

    success(
        destination.path(),
        &["import", path.to_str().expect("UTF-8 path")],
    );
    assert_eq!(view(source.path()), view(destination.path()));
    let list = success(destination.path(), &["dep", "list", &blocker.to_string()]);
    assert!(String::from_utf8_lossy(&list).contains("dropped to resolve a cycle"));
    let count = Store::open(destination.path().join("tracker.sqlite3"))
        .expect("store should open")
        .all_ops()
        .expect("ops should load")
        .len();
    success(
        destination.path(),
        &["import", path.to_str().expect("UTF-8 path")],
    );
    let after = Store::open(destination.path().join("tracker.sqlite3"))
        .expect("store should open")
        .all_ops()
        .expect("ops should load")
        .len();
    assert_eq!(count, after);
}

#[test]
fn log_import_preserves_operations_and_repeats_idempotently() {
    let source = tempfile::tempdir().expect("source directory");
    let destination = tempfile::tempdir().expect("destination directory");
    success(source.path(), &["add", "Test", "--notes", "details"]);
    success(source.path(), &["add", "Recurring", "--recur", "daily"]);
    success(source.path(), &["add", "Dependent"]);
    success(source.path(), &["add", "Blocker"]);
    let (dependent, blocker, recurring) = {
        let store = Store::open(source.path().join("tracker.sqlite3")).expect("store should open");
        let view = store.load_view().expect("view should load");
        let id = |title| {
            view.tasks
                .values()
                .find(|task| task.title == title)
                .expect("fixture task")
                .id
        };
        (id("Dependent"), id("Blocker"), id("Recurring"))
    };
    success(
        source.path(),
        &["dep", "add", &dependent.to_string(), &blocker.to_string()],
    );
    success(source.path(), &["done", &recurring.to_string()]);
    let export = success(source.path(), &["export", "--format", "log"]);
    let path = source.path().join("log.json");
    std::fs::write(&path, export).expect("log export should be written");

    success(
        destination.path(),
        &["import", path.to_str().expect("UTF-8 path")],
    );
    assert_eq!(view(source.path()), view(destination.path()));
    let original = Store::open(source.path().join("tracker.sqlite3"))
        .expect("source store")
        .all_stored_ops()
        .expect("source ops");
    let imported = Store::open(destination.path().join("tracker.sqlite3"))
        .expect("destination store")
        .all_stored_ops()
        .expect("destination ops");
    assert_eq!(original, imported);

    let before = imported.len();
    success(
        destination.path(),
        &["import", path.to_str().expect("UTF-8 path")],
    );
    let after = Store::open(destination.path().join("tracker.sqlite3"))
        .expect("destination store")
        .all_stored_ops()
        .expect("destination ops")
        .len();
    assert_eq!(before, after);
}

#[test]
fn import_rejects_a_different_nonempty_store() {
    let source = tempfile::tempdir().expect("source directory");
    success(source.path(), &["add", "One"]);
    let path = source.path().join("state.json");
    std::fs::write(&path, success(source.path(), &["export"])).expect("export should be written");
    let other = tempfile::tempdir().expect("other directory");
    success(other.path(), &["add", "Other"]);

    let output = run(
        other.path(),
        &["import", path.to_str().expect("UTF-8 path")],
    );
    assert_eq!(output.status.code(), Some(4));
}

#[test]
fn edits_apply_after_importing_a_log_from_a_faster_clock() {
    let source = tempfile::tempdir().expect("source directory");
    let destination = tempfile::tempdir().expect("destination directory");
    success(source.path(), &["add", "Original"]);
    let mut log: serde_json::Value =
        serde_json::from_slice(&success(source.path(), &["export", "--format", "log"]))
            .expect("log export should parse");
    for op in log["ops"].as_array_mut().expect("ops array") {
        let wall_ms = op["hlc"]["wall_ms"].as_u64().expect("wall time");
        op["hlc"]["wall_ms"] = (wall_ms + 2 * 60 * 60 * 1_000).into();
    }
    let path = source.path().join("log.json");
    std::fs::write(&path, log.to_string()).expect("log should be written");
    success(
        destination.path(),
        &["import", path.to_str().expect("UTF-8 path")],
    );
    let id = view(destination.path())
        .1
        .keys()
        .next()
        .expect("imported task")
        .to_string();

    success(destination.path(), &["edit", &id, "--title", "Edited"]);
    success(destination.path(), &["done", &id]);

    let tasks = view(destination.path()).1;
    let task = tasks.values().next().expect("imported task");
    assert_eq!(task.title, "Edited");
    assert_eq!(task.status, tracker_core::TaskStatus::Done);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis();
    assert!(
        u128::from(task.completed.expect("completion time")) <= now,
        "completion time must be real time, not the absorbed logical clock"
    );
}

#[test]
fn an_undecodable_op_is_reported_and_does_not_block_later_commands() {
    let source = tempfile::tempdir().expect("source directory");
    let destination = tempfile::tempdir().expect("destination directory");
    success(source.path(), &["add", "Original"]);
    let mut log: serde_json::Value =
        serde_json::from_slice(&success(source.path(), &["export", "--format", "log"]))
            .expect("log export should parse");
    let ops = log["ops"].as_array_mut().expect("ops array");
    let mut bad = ops.last().expect("task create").clone();
    bad["id"] = uuid::Uuid::new_v4().to_string().into();
    bad["kind"] = "task.set".into();
    bad["body"] = serde_json::json!([255]);
    ops.push(bad);
    let path = source.path().join("log.json");
    std::fs::write(&path, log.to_string()).expect("log should be written");

    for args in [
        &["import", path.to_str().expect("UTF-8 path")][..],
        &["admin", "rebuild"][..],
    ] {
        let output = run(destination.path(), args);
        assert!(output.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("skipped 1 operation"),
            "{args:?} did not report the skipped operation"
        );
    }
    let id = view(destination.path())
        .1
        .keys()
        .next()
        .expect("imported task")
        .to_string();
    success(destination.path(), &["edit", &id, "--title", "Edited"]);
    assert_eq!(
        view(destination.path())
            .1
            .values()
            .next()
            .expect("task")
            .title,
        "Edited"
    );
}

#[test]
fn a_failed_state_import_changes_nothing_and_can_be_retried() {
    let source = tempfile::tempdir().expect("source directory");
    let destination = tempfile::tempdir().expect("destination directory");
    success(source.path(), &["add", "One"]);
    success(source.path(), &["add", "Two"]);
    let export = success(source.path(), &["export"]);
    let mut broken: serde_json::Value =
        serde_json::from_slice(&export).expect("state export should parse");
    // SQLite cannot store this value, so the import fails after earlier operations.
    broken["tasks"][1]["created"] = u64::MAX.into();
    let path = source.path().join("state.json");
    std::fs::write(&path, broken.to_string()).expect("broken export should be written");
    let path_arg = path.to_str().expect("UTF-8 path");

    assert!(
        !run(destination.path(), &["import", path_arg])
            .status
            .success()
    );
    assert!(view(destination.path()).0.is_empty());

    std::fs::write(&path, export).expect("export should be written");
    success(destination.path(), &["import", path_arg]);
    assert_eq!(view(source.path()), view(destination.path()));
}

#[test]
fn state_import_preserves_explicit_ranking_and_archived_projects() {
    let source = tempfile::tempdir().expect("source directory");
    let destination = tempfile::tempdir().expect("destination directory");
    let explicit: serde_json::Value = serde_json::from_slice(&success(
        source.path(),
        &["--json", "project", "add", "Focus"],
    ))
    .expect("project add JSON");
    let explicit_id = explicit["result"]["data"]["id"]
        .as_str()
        .expect("explicit project ID");
    success(
        source.path(),
        &["project", "ranking", explicit_id, "explicit"],
    );
    let archived: serde_json::Value = serde_json::from_slice(&success(
        source.path(),
        &["--json", "project", "add", "Old"],
    ))
    .expect("project add JSON");
    let archived_id = archived["result"]["data"]["id"]
        .as_str()
        .expect("archived project ID");
    success(source.path(), &["project", "archive", archived_id]);

    let path = source.path().join("state.json");
    std::fs::write(&path, success(source.path(), &["export"])).expect("state export should write");
    success(
        destination.path(),
        &["import", path.to_str().expect("UTF-8 path")],
    );

    assert_eq!(view(source.path()), view(destination.path()));
}

// TRK-187: a new account takes its person ID from the store's local account,
// so after an import that must be the person who owns the projects, or
// enabling sync ("starting over") leaves them owned by someone else.
#[test]
fn import_continues_as_the_person_who_owns_the_projects() {
    let source = tempfile::tempdir().expect("source");
    success(source.path(), &["add", "Owned"]);
    success(source.path(), &["project", "add", "Work"]);
    let (owner, _) = Store::open(source.path().join("tracker.sqlite3"))
        .expect("store should open")
        .local_identity()
        .expect("identity should load")
        .expect("source should have an identity");

    for format in ["log", "state"] {
        let export = source.path().join(format!("{format}.json"));
        std::fs::write(
            &export,
            success(source.path(), &["export", "--format", format]),
        )
        .expect("write export");
        let target = tempfile::tempdir().expect("target");
        success(
            target.path(),
            &["import", export.to_str().expect("UTF-8 path")],
        );
        success(target.path(), &["project", "add", "After import"]);

        let store = Store::open(target.path().join("tracker.sqlite3")).expect("store should open");
        let (account, _) = store
            .local_identity()
            .expect("identity should load")
            .expect("target should have an identity");
        assert_eq!(account, owner, "{format} import");
        let view = store.load_view().expect("view should load");
        assert!(
            view.projects.values().all(|project| project.owner == owner),
            "{format} import: {:?}",
            view.projects
                .values()
                .map(|p| (&p.name, p.owner))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn state_import_normalizes_names_titles_and_labels() {
    let source = tempfile::tempdir().expect("source directory");
    let destination = tempfile::tempdir().expect("destination directory");
    success(source.path(), &["add", "Task", "--label", "x"]);
    success(source.path(), &["project", "add", "Work"]);
    let export = success(source.path(), &["export"]);
    let mut document: serde_json::Value =
        serde_json::from_slice(&export).expect("state export should parse");
    let work = document["projects"]
        .as_array()
        .expect("projects")
        .iter()
        .position(|project| project["name"] == "Work")
        .expect("Work");
    document["projects"][work]["name"] = "  Cafe\u{301} ".into();
    document["tasks"][0]["title"] = " Buy\u{a0}milk\u{3000}".into();
    document["tasks"][0]["labels"] = serde_json::json!([" x ", "x", "Cafe\u{301}"]);
    let path = source.path().join("state.json");
    std::fs::write(&path, document.to_string()).expect("export should be written");
    let path_arg = path.to_str().expect("UTF-8 path");

    success(destination.path(), &["import", path_arg]);
    let (projects, tasks, _) = view(destination.path());
    assert!(projects.values().any(|project| project.name == "Caf\u{e9}"));
    let task = tasks.values().next().expect("the task");
    assert_eq!(task.title, "Buy\u{a0}milk");
    assert_eq!(
        task.labels,
        std::collections::BTreeSet::from(["x".to_owned(), "Caf\u{e9}".to_owned()])
    );
    let output = success(destination.path(), &["import", path_arg]);
    assert!(
        String::from_utf8_lossy(&output).contains("imported 0 operations"),
        "importing the same document again imports nothing"
    );
}

#[test]
fn state_import_refuses_what_commands_refuse_and_changes_nothing() {
    let source = tempfile::tempdir().expect("source directory");
    let destination = tempfile::tempdir().expect("destination directory");
    success(source.path(), &["add", "Task"]);
    let export = success(source.path(), &["export"]);
    let mut document: serde_json::Value =
        serde_json::from_slice(&export).expect("state export should parse");
    document["tasks"][0]["title"] = "zero\u{200b}width".into();
    let path = source.path().join("state.json");
    std::fs::write(&path, document.to_string()).expect("export should be written");

    let output = run(
        destination.path(),
        &["import", path.to_str().expect("UTF-8 path")],
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("U+200B"), "{stderr}");
    assert!(view(destination.path()).0.is_empty());
}
