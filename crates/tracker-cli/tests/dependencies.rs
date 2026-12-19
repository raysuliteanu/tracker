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
    insta::assert_snapshot!("dep_list", success(temp.path(), &["dep", "list", &task]));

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
    // Named, not by ID (TRK-130): Task is INBOX-1 and Blocker INBOX-2.
    assert!(
        cycle_error.contains("dependency would create a cycle: INBOX-2 -> INBOX-1 -> INBOX-2"),
        "{cycle_error}"
    );
    assert!(!cycle_error.contains(&task) && !cycle_error.contains(&blocker));

    success(temp.path(), &["project", "add", "Work"]);
    let other = add(temp.path(), "Other", Some("Work"));
    let cross_project = run(temp.path(), &["dep", "add", &task, &other]);
    assert_eq!(cross_project.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&cross_project.stderr).contains("different projects"));
}

#[test]
fn add_with_deps_creates_the_task_and_its_dependencies_or_nothing() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    for title in ["first", "second", "third"] {
        assert!(run(home, &["add", title]).status.success());
    }
    assert!(run(home, &["project", "add", "Work"]).status.success());
    assert!(
        run(home, &["add", "elsewhere", "--project", "Work"])
            .status
            .success()
    );

    let added = run(
        home,
        &[
            "add",
            "blocked",
            "--deps",
            "INBOX-1,INBOX-2",
            "--deps",
            "INBOX-3",
        ],
    );
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&added.stdout),
        "added INBOX-4 (blocked by INBOX-1, INBOX-2, INBOX-3)\n"
    );
    let listed =
        String::from_utf8_lossy(&run(home, &["dep", "list", "INBOX-4"]).stdout).into_owned();
    assert_eq!(listed.lines().count(), 3, "{listed}");

    let tasks_before = String::from_utf8_lossy(&run(home, &["list"]).stdout)
        .lines()
        .count();
    let unknown = run(home, &["add", "nope", "--deps", "INBOX-1,INBOX-99"]);
    assert_eq!(unknown.status.code(), Some(3));
    let other_project = run(home, &["add", "nope", "--deps", "WOR-1"]);
    assert_eq!(other_project.status.code(), Some(4));
    let tasks_after = String::from_utf8_lossy(&run(home, &["list"]).stdout)
        .lines()
        .count();
    assert_eq!(
        tasks_after, tasks_before,
        "a rejected dependency stores no task"
    );
}
