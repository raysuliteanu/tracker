//! Local commands that follow sync rules: once enrolled, the Inbox is found by
//! the account's ID and kept unarchived (ADR 0005), and an edit that would lose
//! to an accepted future op is refused (§6.1).

#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_core::ProjectId;
use tracker_store::{Enrollment, EnrollmentState, Store};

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

/// Records an enrollment whose confirmed account Inbox is `inbox`.
fn enroll(home: &std::path::Path, inbox: ProjectId) {
    let store = Store::open(home.join("tracker.sqlite3")).expect("store");
    store
        .begin_enrollment(&Enrollment {
            relay: "https://relay.example".to_owned(),
            account_id: [1; 32],
            account_key: [2; 32],
            keyring_stream: [3; 32],
            device_key: [4; 32],
            certificate: [5; 64],
            secret_backend: "file".to_owned(),
            state: EnrollmentState::Registering,
        })
        .expect("enroll");
    store.complete_enrollment().expect("complete");
    store.set_account_inbox(inbox).expect("inbox");
}

#[test]
fn a_joined_device_waits_for_the_accounts_inbox_instead_of_creating_one() {
    let home = tempfile::tempdir().expect("home");
    enroll(home.path(), ProjectId::from_bytes([9; 16]));

    let output = run(home.path(), &["add", "too early"]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("has not synced"), "{stderr}");
    let store = Store::open(home.path().join("tracker.sqlite3")).expect("store");
    assert!(
        store.load_summary().expect("view").projects.is_empty(),
        "no Inbox was created"
    );
}

#[test]
fn the_inbox_is_found_by_id_and_cannot_be_archived() {
    let home = tempfile::tempdir().expect("home");
    let added: serde_json::Value =
        serde_json::from_str(&success(home.path(), &["--json", "project", "add", "Home"]))
            .expect("JSON");
    let id = added["result"]["data"]["id"]
        .as_str()
        .expect("ID")
        .to_owned();
    let home_project = ProjectId::from(uuid::Uuid::parse_str(&id).expect("UUID"));
    // The local project named Inbox, made by the first command, is not the
    // account's Inbox. A second one cannot be added, as names are unique.
    assert!(
        !run(home.path(), &["project", "add", "inbox"])
            .status
            .success()
    );
    enroll(home.path(), home_project);

    success(home.path(), &["add", "goes to the account Inbox"]);

    let store = Store::open(home.path().join("tracker.sqlite3")).expect("store");
    let view = store.load_summary().expect("view");
    let task = view.tasks.values().next().expect("task");
    assert_eq!(task.project, home_project);
    let output = run(home.path(), &["project", "archive", &id]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("while sync is enabled"));
}

/// An op from a clock far ahead, accepted on this device, retitles the task.
fn accept_future_title(home: &std::path::Path) -> String {
    use tracker_core::{ActorId, DeviceId, Hlc, Op, OpId, OpKind, TaskSet, encode_body};
    use tracker_store::{Pulled, PulledRecord, StreamCursor, StreamKind};

    let mut store = Store::open(home.join("tracker.sqlite3")).expect("store");
    let view = store.load_summary().expect("view");
    let task = view.tasks.values().next().expect("task");
    let device = DeviceId::from_bytes([0xdd; 16]);
    let mut body = TaskSet::new(task.id);
    body.title = Some("from the future".to_owned());
    let op = Op {
        id: OpId::from_bytes([0xee; 16]),
        device,
        actor: ActorId::from_bytes([1; 16]),
        // 2100-01-01: far ahead of any test run.
        hlc: Hlc::new(4_102_444_800_000, 0, device),
        project: task.project,
        kind: OpKind::TaskSet,
        kind_ver: 1,
        body: encode_body(&body).expect("body"),
    };
    let record = PulledRecord {
        seq: 1,
        envelope: "{}".to_owned(),
        content: Pulled::Future(op),
        signer: None,
        digest: None,
    };
    let cursor = StreamCursor {
        stream: [7; 32],
        kind: StreamKind::Project,
        seq: 1,
        op: Some([8; 32]),
    };
    store
        .apply_pulled(&[record], 1, &cursor)
        .expect("quarantine");
    assert_eq!(store.accept_quarantined().expect("accept"), 1);
    task.id.to_string()
}

#[test]
fn a_local_edit_that_would_lose_to_an_accepted_future_op_is_refused() {
    let home = tempfile::tempdir().expect("home");
    success(home.path(), &["add", "task"]);
    let task = accept_future_title(home.path());
    let store = Store::open(home.path().join("tracker.sqlite3")).expect("store");
    let ops = store.all_ops().expect("ops").len();

    let output = run(home.path(), &["edit", &task, "--title", "mine"]);

    assert_eq!(
        output.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("ahead"));
    assert_eq!(
        store.all_ops().expect("ops").len(),
        ops,
        "nothing is stored"
    );
    success(
        home.path(),
        &["edit", &task, "--notes", "another field is fine"],
    );
}

#[cfg(feature = "sync")]
#[test]
fn sync_accept_applies_held_ops_on_this_device() {
    use tracker_core::{ActorId, DeviceId, Hlc, Op, OpId, OpKind, TaskSet, encode_body};
    use tracker_store::{Pulled, PulledRecord, StreamCursor, StreamKind};

    let home = tempfile::tempdir().expect("home");
    success(home.path(), &["add", "task"]);
    let mut store = Store::open(home.path().join("tracker.sqlite3")).expect("store");
    let task = store
        .load_summary()
        .expect("view")
        .tasks
        .into_values()
        .next()
        .expect("task");
    let device = DeviceId::from_bytes([0xdd; 16]);
    let mut body = TaskSet::new(task.id);
    body.title = Some("held".to_owned());
    let op = Op {
        id: OpId::from_bytes([0xef; 16]),
        device,
        actor: ActorId::from_bytes([1; 16]),
        hlc: Hlc::new(4_102_444_800_000, 0, device),
        project: task.project,
        kind: OpKind::TaskSet,
        kind_ver: 1,
        body: encode_body(&body).expect("body"),
    };
    let record = PulledRecord {
        seq: 1,
        envelope: "{}".to_owned(),
        content: Pulled::Future(op),
        signer: None,
        digest: None,
    };
    let cursor = StreamCursor {
        stream: [7; 32],
        kind: StreamKind::Project,
        seq: 1,
        op: Some([8; 32]),
    };
    store
        .apply_pulled(&[record], 1, &cursor)
        .expect("quarantine");

    let accepted = success(home.path(), &["sync", "accept"]);

    assert!(accepted.contains("applied 1"), "{accepted}");
    assert!(success(home.path(), &["list"]).contains("held"));
    assert!(success(home.path(), &["sync", "accept"]).contains("applied 0"));
}
