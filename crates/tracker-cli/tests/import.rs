#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_store::Store;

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

fn view(
    home: &std::path::Path,
) -> (
    std::collections::BTreeMap<tracker_core::ProjectId, tracker_core::Project>,
    std::collections::BTreeMap<tracker_core::TaskId, tracker_core::Task>,
) {
    let store = Store::open(home.join("tracker.sqlite3")).expect("store should open");
    let view = store.load_view().expect("view should load");
    (view.projects, view.tasks)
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
fn log_import_preserves_operations_and_repeats_idempotently() {
    let source = tempfile::tempdir().expect("source directory");
    let destination = tempfile::tempdir().expect("destination directory");
    success(source.path(), &["add", "Test", "--notes", "details"]);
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
