#![allow(clippy::expect_used)]

use std::{
    path::Path,
    process::{Command, Output},
};

use serde_json::Value;

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .output()
        .expect("tracker should run")
}

fn json(home: &Path, args: &[&str]) -> Value {
    let output = run(home, &[&["--json"], args].concat());
    assert!(
        output.status.success(),
        "{} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("output should be JSON");
    value["result"]["data"].clone()
}

fn add(home: &Path, title: &str) -> String {
    json(home, &["add", title])["id"]
        .as_str()
        .expect("task ID")
        .to_owned()
}

#[test]
fn move_prints_the_new_id_and_links_the_original_to_it() {
    let home = tempfile::tempdir().expect("home directory");
    let task = add(home.path(), "Misfiled");
    json(home.path(), &["project", "add", "Work"]);

    let output = run(home.path(), &["move", &task, "--project", "Work"]);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());

    let work = json(home.path(), &["list", "--project", "Work"]);
    let copy = work[0]["id"].as_str().expect("copy ID");
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 output");
    assert_eq!(
        stdout,
        format!("moved {} to {} Misfiled\n", prefix(&task), prefix(copy))
    );
    let original = json(home.path(), &["view", &task]);
    assert_eq!(original["status"], "cancelled");
    assert_eq!(original["moved_to"], serde_json::json!([copy]));
    let text = run(home.path(), &["view", &task]).stdout;
    assert!(String::from_utf8_lossy(&text).contains(&format!("Moved to: {} (Work)", prefix(copy))));
}

/// Four characters are unique for the handful of tasks in these tests, except
/// with negligible probability.
fn prefix(id: &str) -> &str {
    &id[..4]
}

#[test]
fn move_warns_about_dependencies_that_stay_behind() {
    let home = tempfile::tempdir().expect("home directory");
    let task = add(home.path(), "Edit video");
    let blocker = add(home.path(), "Record video");
    json(home.path(), &["dep", "add", &task, &blocker]);
    json(home.path(), &["project", "add", "Work"]);

    let output = run(
        home.path(),
        &["--json", "move", &blocker, "--project", "Work"],
    );

    assert!(output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("warning: \"Edit video\" no longer depends on \"Record video\"")
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("stdout should stay JSON");
    assert_eq!(value["result"]["kind"], "moved");
    assert_eq!(value["result"]["data"][0]["from"], blocker.as_str());
}

#[test]
fn move_all_moves_open_tasks_and_their_dependencies() {
    let home = tempfile::tempdir().expect("home directory");
    let task = add(home.path(), "Second");
    let blocker = add(home.path(), "First");
    let finished = add(home.path(), "Finished");
    json(home.path(), &["done", &finished]);
    json(home.path(), &["dep", "add", &task, &blocker]);
    json(home.path(), &["project", "add", "Work"]);

    let output = run(
        home.path(),
        &["move", "--all-from", "Inbox", "--project", "Work"],
    );
    assert!(output.status.success());
    assert!(output.stderr.is_empty());

    let next = json(home.path(), &["next"]);
    let tasks = next.as_array().expect("next tasks");
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0]["title"], "First");
    assert_eq!(tasks[1]["title"], "Second");
    assert_eq!(tasks[1]["blocked_by"][0]["id"], tasks[0]["id"]);
    assert_eq!(json(home.path(), &["view", &finished])["status"], "done");

    let again = run(
        home.path(),
        &["move", "--all-from", "Inbox", "--project", "Work"],
    );
    assert!(
        again.status.success(),
        "nothing left to move is not an error"
    );
}

#[test]
fn move_usage_and_conflicts_have_documented_exit_codes() {
    let home = tempfile::tempdir().expect("home directory");
    let task = add(home.path(), "Task");
    json(home.path(), &["project", "add", "Work"]);
    let code = |args: &[&str]| run(home.path(), args).status.code();

    assert_eq!(code(&["move", "--project", "Work"]), Some(2));
    assert_eq!(code(&["move", &task]), Some(2));
    assert_eq!(
        code(&["move", &task, "--all-from", "Inbox", "--project", "Work"]),
        Some(2)
    );
    assert_eq!(code(&["move", &task, "--project", "Inbox"]), Some(2));
    assert_eq!(code(&["move", "ffff", "--project", "Work"]), Some(3));
    assert_eq!(code(&["move", &task, "--project", "Nowhere"]), Some(3));
    assert_eq!(code(&["done", &task]), Some(0));
    assert_eq!(code(&["move", &task, "--project", "Work"]), Some(4));
}
