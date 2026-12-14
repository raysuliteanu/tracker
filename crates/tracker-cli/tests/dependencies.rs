#![allow(clippy::expect_used)]

use std::process::{Command, Output};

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

fn add(home: &std::path::Path, title: &str, project: Option<&str>) -> String {
    let mut args = vec!["--json", "add", title];
    if let Some(project) = project {
        args.extend(["--project", project]);
    }
    let output = run(home, &args);
    assert!(output.status.success());
    serde_json::from_slice::<serde_json::Value>(&output.stdout)
        .expect("add JSON should parse")["result"]["data"]["id"]
        .as_str()
        .expect("full task ID")
        .to_owned()
}

#[test]
fn dependency_add_list_and_remove_work_through_cli() {
    let temp = tempfile::tempdir().expect("temp directory");
    let task = add(temp.path(), "Task", None);
    let blocker = add(temp.path(), "Blocker", None);

    let added = success(temp.path(), &["dep", "add", &task, &blocker]);
    assert!(added.contains("blocked by"));
    insta::with_settings!({
        filters => vec![(r"(?m)^[0-9a-f]{4,32} ", "[id] ")]
    }, {
        insta::assert_snapshot!("dep_list", success(temp.path(), &["dep", "list", &task]));
    });

    let removed = success(temp.path(), &["dep", "remove", &task, &blocker]);
    assert!(removed.contains("removed"));
    assert!(success(temp.path(), &["dep", "list", &task]).is_empty());
}

#[test]
fn dependency_conflicts_use_exit_code_four_and_name_the_problem() {
    let temp = tempfile::tempdir().expect("temp directory");
    let task = add(temp.path(), "Task", None);
    let blocker = add(temp.path(), "Blocker", None);
    success(temp.path(), &["dep", "add", &task, &blocker]);

    let cycle = run(temp.path(), &["dep", "add", &blocker, &task]);
    assert_eq!(cycle.status.code(), Some(4));
    let cycle_error = String::from_utf8_lossy(&cycle.stderr);
    assert!(cycle_error.contains("dependency would create a cycle"));
    assert!(cycle_error.contains(&task));
    assert!(cycle_error.contains(&blocker));

    success(temp.path(), &["project", "add", "Work"]);
    let other = add(temp.path(), "Other", Some("Work"));
    let cross_project = run(temp.path(), &["dep", "add", &task, &other]);
    assert_eq!(cross_project.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&cross_project.stderr).contains("different projects"));
}
