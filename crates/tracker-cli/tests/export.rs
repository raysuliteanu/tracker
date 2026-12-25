#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_core::{
    AccountId, ActorId, DeviceId, Hlc, Op, OpId, OpKind, ProjectCreate, ProjectId, TaskCreate,
    TaskId, TaskStatus, encode_body,
};
use tracker_store::Store;

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .output()
        .expect("tracker should run")
}

fn fixture(home: &std::path::Path) {
    let mut store = Store::open(home.join("tracker.sqlite3")).expect("store should open");
    let project = ProjectId::from_bytes([1; 16]);
    let device = DeviceId::from_bytes([2; 16]);
    for (id, kind, body) in [
        (
            3,
            OpKind::ProjectCreate,
            encode_body(&ProjectCreate {
                key: None,
                name: "Inbox".to_owned(),
                owner: AccountId::from_bytes([4; 16]),
            })
            .expect("project body"),
        ),
        (
            4,
            OpKind::TaskCreate,
            encode_body(&TaskCreate {
                number: None,
                task: TaskId::from_bytes([5; 16]),
                title: "Exported".to_owned(),
                notes: Some("Notes".to_owned()),
                status: TaskStatus::Pending,
                due: Some(tracker_core::parse_due_date("2026-12-15").expect("date")),
                priority: Some(tracker_core::Priority::High),
                labels: ["work".to_owned()].into_iter().collect(),
                assignee: None,
                created: 100,
                started: None,
                completed: None,
                explicit_position: None,
                recurrence: None,
            })
            .expect("task body"),
        ),
    ] {
        let op = Op {
            id: OpId::from_bytes([id; 16]),
            device,
            actor: ActorId::from_bytes([4; 16]),
            hlc: Hlc::new(100, id.into(), device),
            project,
            kind,
            kind_ver: 1,
            body,
        };
        store.commit_local(&op, 100).expect("fixture should commit");
    }
}

#[test]
fn state_and_log_export_snapshots() {
    let temp = tempfile::tempdir().expect("temp directory");
    fixture(temp.path());
    let schema: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../../docs/export-schema.json"))
            .expect("export schema should parse");
    let validator = jsonschema::validator_for(&schema).expect("export schema should compile");

    for (name, args) in [
        ("state", &["export"][..]),
        ("log", &["export", "--format", "log"][..]),
    ] {
        let output = run(temp.path(), args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("export should be JSON");
        assert!(
            validator.is_valid(&value),
            "{name} export did not match schema"
        );
        insta::assert_snapshot!(
            name,
            String::from_utf8(output.stdout).expect("export should be UTF-8")
        );
    }
}

#[test]
fn the_export_schema_describes_every_item() {
    let temp = tempfile::tempdir().expect("temp directory");
    for args in [
        &["add", "blocker"][..],
        &[
            "add",
            "full",
            "--notes",
            "n",
            "--due",
            "2027-01-02",
            "--priority",
            "high",
            "--label",
            "a",
            "--recur",
            "weekly:mon",
        ][..],
        &["add", "monthly", "--recur", "monthly:31"][..],
        &["add", "every", "--recur", "every:3"][..],
        &["start", "INBOX-2"][..],
        &["dep", "add", "INBOX-2", "INBOX-1"][..],
        &["edit", "INBOX-2", "--position", "m"][..],
        &["done", "INBOX-1"][..],
        &["cancel", "INBOX-3"][..],
        &["project", "key", "INBOX", "IB"][..],
    ] {
        let output = run(temp.path(), args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let schema: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../../docs/export-schema.json")).expect("schema");
    let validator = jsonschema::validator_for(&schema).expect("schema compiles");

    for format in ["state", "log"] {
        let output = run(temp.path(), &["export", "--format", format]);
        let mut document: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
        assert!(
            validator.is_valid(&document),
            "{format}: {:?}",
            validator
                .iter_errors(&document)
                .map(|error| error.to_string())
                .collect::<Vec<_>>()
        );

        // A misspelled field in an item is caught, so the items are described.
        let items = if format == "state" { "tasks" } else { "ops" };
        let item = document[items][0].as_object_mut().expect("item");
        let (name, value) = item
            .iter()
            .next()
            .map(|(name, value)| (name.clone(), value.clone()))
            .expect("field");
        item.remove(&name);
        item.insert(format!("{name}x"), value);
        assert!(
            !validator.is_valid(&document),
            "{format}: a misspelled field was accepted"
        );
    }
}
