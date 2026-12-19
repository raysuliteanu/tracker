#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_core::{ActorId, DeviceId, Hlc, Op, OpId, OpKind, ProjectId};
use tracker_store::{Origin, Store};

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .output()
        .expect("tracker should run")
}

#[test]
fn exit_code_table_matches_the_contract() {
    let temp = tempfile::tempdir().expect("temp directory");
    assert_eq!(run(temp.path(), &["config", "path"]).status.code(), Some(0));
    assert_eq!(run(temp.path(), &["add"]).status.code(), Some(2));
    assert_eq!(
        run(temp.path(), &["add", "Bad", "--due", "tomorrow"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(run(temp.path(), &["done", "ffff"]).status.code(), Some(3));
    assert_eq!(run(temp.path(), &["view"]).status.code(), Some(2));
    assert_eq!(run(temp.path(), &["view", "ffff"]).status.code(), Some(3));

    let added = run(temp.path(), &["add", "Test"]);
    assert!(added.status.success());
    let id = String::from_utf8(added.stdout)
        .expect("added output")
        .strip_prefix("added ")
        .expect("task prefix")
        .trim()
        .to_owned();
    assert_eq!(run(temp.path(), &["done", &id]).status.code(), Some(0));
    assert_eq!(run(temp.path(), &["start", &id]).status.code(), Some(4));

    let file_home = temp.path().join("not-a-directory");
    std::fs::write(&file_home, "file").expect("home fixture");
    assert_eq!(run(&file_home, &["config", "path"]).status.code(), Some(0));
    assert_eq!(run(&file_home, &["add", "Other"]).status.code(), Some(1));
}

#[test]
fn json_stdout_stays_valid_when_a_warning_is_written() {
    let temp = tempfile::tempdir().expect("temp directory");
    let store = Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
    let device = DeviceId::from_bytes([1; 16]);
    let op = Op {
        id: OpId::from_bytes([2; 16]),
        device,
        actor: ActorId::from_bytes([3; 16]),
        hlc: Hlc::new(1, 0, device),
        project: ProjectId::from_bytes([4; 16]),
        kind: OpKind::Unknown("future.kind".to_owned()),
        kind_ver: 1,
        body: Vec::new(),
    };
    store
        .append_op(&op, Origin::Local, 1)
        .expect("unknown op should append");

    let output = run(temp.path(), &["--json", "admin", "rebuild"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("warning:"));
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout should remain JSON");
    assert_eq!(value["schema_version"], 1);
}

#[test]
fn invalid_input_prints_the_error_and_the_commands_usage_like_clap() {
    let temp = tempfile::tempdir().expect("temp directory");

    let output = run(temp.path(), &["view", "bogus"]);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "error: expected a task name such as TRK-12 or a hexadecimal ID prefix\n\n\
         Usage: tracker view [OPTIONS] <ID>\n\n\
         For more information, try '--help'.\n"
    );
}

#[test]
fn a_nested_commands_usage_is_its_own() {
    let temp = tempfile::tempdir().expect("temp directory");

    let output = run(temp.path(), &["dep", "add", "bogus", "other"]);

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with("error: expected a task name"),
        "{stderr}"
    );
    assert!(
        stderr.contains("\n\nUsage: tracker dep add [OPTIONS] <TASK> <BLOCKER>\n"),
        "{stderr}"
    );
}

#[test]
fn errors_that_are_not_about_usage_print_only_the_message() {
    let temp = tempfile::tempdir().expect("temp directory");
    run(temp.path(), &["add", "something"]);

    let output = run(temp.path(), &["view", "abcdef"]);

    assert_eq!(output.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert!(
        !stderr.contains("run tracker command") && !stderr.contains("Usage:"),
        "{stderr}"
    );
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
}

#[test]
fn starting_an_active_task_warns_and_changes_nothing() {
    let temp = tempfile::tempdir().expect("temp directory");
    run(temp.path(), &["add", "busy"]);
    let first = run(temp.path(), &["start", "INBOX-1"]);
    assert!(first.status.success());
    assert!(first.stderr.is_empty());
    let ops = Store::open(temp.path().join("tracker.sqlite3"))
        .expect("store")
        .all_ops()
        .expect("ops")
        .len();

    let second = run(temp.path(), &["start", "INBOX-1"]);

    assert_eq!(second.status.code(), Some(0));
    assert_eq!(second.stdout, first.stdout, "stdout is unchanged");
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        stderr.starts_with("warning: INBOX-1 is already active, since "),
        "{stderr}"
    );
    let after = Store::open(temp.path().join("tracker.sqlite3"))
        .expect("store")
        .all_ops()
        .expect("ops")
        .len();
    assert_eq!(after, ops, "nothing is stored");
    let json = run(temp.path(), &["--json", "start", "INBOX-1"]);
    serde_json::from_slice::<serde_json::Value>(&json.stdout).expect("JSON stdout stays valid");
}

#[test]
fn conflicts_name_tasks_and_projects_instead_of_ids() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    for args in [
        &["add", "open task"][..],
        &["add", "finished task"],
        &["project", "add", "Work", "--key", "WRK"],
        &["add", "work task", "--project", "Work"],
        &["project", "add", "Old Stuff", "--key", "OLD"],
        &["project", "archive", "Old Stuff"],
        &["done", "INBOX-2"],
    ] {
        assert!(run(home, args).status.success(), "{args:?}");
    }
    let uuid = regex_lite::Regex::new("[0-9a-f]{8}-[0-9a-f]{4}-").expect("regex");
    for (args, expected) in [
        (
            &["add", "x", "--project", "Old Stuff"][..],
            "project OLD Old Stuff is archived",
        ),
        (
            &["move", "INBOX-1", "--project", "Old Stuff"],
            "project OLD Old Stuff is archived",
        ),
        (
            &["move", "INBOX-2", "--project", "Work"],
            "INBOX-2 finished task is done",
        ),
        (
            &["dep", "add", "INBOX-1", "WRK-1"],
            "INBOX-1 open task and WRK-1 work task belong to different projects",
        ),
        (
            &["dep", "add", "INBOX-1", "INBOX-1"],
            "a cycle: INBOX-1 -> INBOX-1",
        ),
    ] {
        let output = run(home, args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(4), "{args:?}: {stderr}");
        assert!(stderr.contains(expected), "{args:?}: {stderr}");
        assert!(!uuid.is_match(&stderr), "{args:?} printed an ID: {stderr}");
    }
}
