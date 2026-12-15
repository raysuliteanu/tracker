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
