//! Once enrolled, the CLI finds the Inbox by the account's ID, never by name,
//! and keeps it unarchived (ADR 0005).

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
    // A local project named Inbox is not the account's Inbox.
    success(home.path(), &["project", "add", "Inbox"]);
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
