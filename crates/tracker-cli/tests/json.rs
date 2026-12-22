#![allow(clippy::expect_used)]

use std::process::{Command, Output};

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .arg("--json")
        .args(args)
        .env("TRACKER_HOME", home)
        .env("EDITOR", "true")
        .output()
        .expect("tracker should run")
}

fn validate(home: &std::path::Path, args: &[&str]) -> serde_json::Value {
    let schema: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../../docs/json-schema.json"))
            .expect("schema should be valid JSON");
    let validator = jsonschema::validator_for(&schema).expect("schema should compile");
    let output = run(home, args);
    assert!(
        output.status.success(),
        "{} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "JSON stdout must be isolated from warnings"
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{} produced invalid JSON: {error}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stdout)
        )
    });
    let errors: Vec<_> = validator
        .iter_errors(&value)
        .map(|error| error.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "{} failed schema validation: {errors:?}",
        args.join(" ")
    );
    assert_eq!(value["schema_version"], 1);
    value
}

#[test]
fn every_implemented_data_command_matches_the_schema() {
    let temp = tempfile::tempdir().expect("temp directory");
    let added = validate(temp.path(), &["add", "Test task"]);
    let id = added["result"]["data"]["id"]
        .as_str()
        .expect("full task ID")
        .to_owned();
    validate(temp.path(), &["start", &id]);
    validate(temp.path(), &["wait", &id]);
    validate(temp.path(), &["reopen", &id]);
    validate(temp.path(), &["done", &id]);
    validate(temp.path(), &["reopen", &id]);
    validate(
        temp.path(),
        &["edit", &id, "--title", "Changed", "--label", "work"],
    );
    validate(temp.path(), &["next"]);
    validate(temp.path(), &["next", "--explain"]);
    validate(temp.path(), &["list", "--label", "work"]);
    validate(temp.path(), &["find", "Changed", "--project", "Inbox"]);
    let other = validate(temp.path(), &["add", "Other"]);
    let other_id = other["result"]["data"]["id"]
        .as_str()
        .expect("other task ID");
    validate(temp.path(), &["dep", "add", &id, other_id]);
    validate(temp.path(), &["activity", &id]);
    validate(
        temp.path(),
        &["activity", "--project", "Inbox", "--limit", "3"],
    );
    let details = validate(temp.path(), &["view", &id]);
    assert_eq!(details["result"]["kind"], "task_details");
    assert_eq!(details["result"]["data"]["project_name"], "Inbox");
    assert_eq!(details["result"]["data"]["dependencies"][0]["id"], other_id);
    assert_eq!(details["result"]["data"]["blocked_by"][0]["id"], other_id);
    assert_eq!(
        details["result"]["data"]["blocked_by"][0]["assignee"],
        serde_json::Value::Null
    );
    let assigned = validate(temp.path(), &["assign", &id, other_id, "me"]);
    assert_eq!(assigned["result"]["kind"], "tasks");
    let me = assigned["result"]["data"][0]["assignee"].clone();
    assert!(me.is_string(), "{assigned}");
    assert_eq!(assigned["result"]["data"][1]["assignee"], me);
    let details = validate(temp.path(), &["view", &id]);
    assert_eq!(details["result"]["data"]["assignee"], me);
    assert_eq!(details["result"]["data"]["blocked_by"][0]["assignee"], me);
    let next = validate(temp.path(), &["next", "--for", "me"]);
    assert_eq!(next["result"]["data"][1]["blocked_by"][0]["assignee"], me);
    validate(temp.path(), &["next", "--everyone"]);
    validate(temp.path(), &["list", "--for", "me"]);
    validate(temp.path(), &["add", "Assigned", "--for", "me"]);
    let unassigned = validate(temp.path(), &["unassign", other_id]);
    assert_eq!(
        unassigned["result"]["data"][0]["assignee"],
        serde_json::Value::Null
    );
    validate(temp.path(), &["dep", "list", &id]);
    validate(temp.path(), &["dep", "remove", &id, other_id]);
    validate(temp.path(), &["cancel", other_id]);
    validate(temp.path(), &["project", "add", "Work"]);
    validate(temp.path(), &["project", "rename", "Work", "Team"]);
    validate(temp.path(), &["project", "key", "Team", "TM"]);
    validate(temp.path(), &["project", "ranking", "Team", "explicit"]);
    validate(temp.path(), &["move", &id, "--project", "Team"]);
    validate(temp.path(), &["view", &id]);
    validate(temp.path(), &["project", "archive", "Team"]);
    validate(temp.path(), &["admin", "rebuild"]);
    let export = run(temp.path(), &["export"]);
    assert!(export.status.success());
    let export_path = temp.path().join("state.json");
    std::fs::write(&export_path, export.stdout).expect("export should be written");
    validate(
        temp.path(),
        &["import", export_path.to_str().expect("UTF-8 path")],
    );
    validate(temp.path(), &["config", "show"]);
    validate(temp.path(), &["config", "get", "schema_version"]);
    validate(temp.path(), &["config", "set", "schema_version", "1"]);
    validate(temp.path(), &["config", "set", "default_project", "Inbox"]);
    validate(temp.path(), &["config", "get", "default_project"]);
    validate(temp.path(), &["config", "edit"]);
    validate(temp.path(), &["config", "path"]);
}
