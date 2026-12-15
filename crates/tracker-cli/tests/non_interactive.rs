#![allow(clippy::expect_used)]

use std::process::{Command, Stdio};

#[test]
fn every_command_runs_with_stdin_closed() {
    let temp = tempfile::tempdir().expect("temp directory");
    let added = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["add", "Test"])
        .env("TRACKER_HOME", temp.path())
        .stdin(Stdio::null())
        .output()
        .expect("add should run");
    assert!(added.status.success());
    let id = String::from_utf8(added.stdout)
        .expect("added output")
        .strip_prefix("added ")
        .expect("task ID")
        .trim()
        .to_owned();
    let project = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["project", "add", "Work"])
        .env("TRACKER_HOME", temp.path())
        .stdin(Stdio::null())
        .output()
        .expect("project add should run");
    assert!(project.status.success());
    let project_id = String::from_utf8(project.stdout)
        .expect("project output")
        .strip_prefix("added ")
        .expect("project output prefix")
        .split(' ')
        .next()
        .expect("project key")
        .to_owned();

    let commands = vec![
        vec!["add".to_owned(), "Other".to_owned()],
        vec!["start".to_owned(), id.clone()],
        vec!["wait".to_owned(), id.clone()],
        vec!["reopen".to_owned(), id.clone()],
        vec!["done".to_owned(), id.clone()],
        vec!["reopen".to_owned(), id.clone()],
        vec!["cancel".to_owned(), id.clone()],
        vec![
            "edit".to_owned(),
            id.clone(),
            "--title".to_owned(),
            "Changed".to_owned(),
        ],
        vec!["next".to_owned()],
        vec!["next".to_owned(), "--explain".to_owned()],
        vec!["list".to_owned()],
        vec!["find".to_owned(), "Changed".to_owned()],
        vec!["view".to_owned(), id.clone()],
        vec!["dep".to_owned(), "list".to_owned(), id.clone()],
        vec!["project".to_owned(), "add".to_owned(), "Another".to_owned()],
        vec![
            "project".to_owned(),
            "rename".to_owned(),
            project_id.clone(),
            "Team".to_owned(),
        ],
        vec![
            "project".to_owned(),
            "ranking".to_owned(),
            project_id.clone(),
            "explicit".to_owned(),
        ],
        vec![
            "move".to_owned(),
            "--all-from".to_owned(),
            "Inbox".to_owned(),
            "--project".to_owned(),
            project_id.clone(),
        ],
        vec![
            "project".to_owned(),
            "key".to_owned(),
            project_id.clone(),
            "TM".to_owned(),
        ],
        vec!["project".to_owned(), "archive".to_owned(), project_id],
        vec!["admin".to_owned(), "rebuild".to_owned()],
        vec!["config".to_owned(), "show".to_owned()],
        vec![
            "config".to_owned(),
            "get".to_owned(),
            "schema_version".to_owned(),
        ],
        vec![
            "config".to_owned(),
            "set".to_owned(),
            "schema_version".to_owned(),
            "1".to_owned(),
        ],
        vec!["config".to_owned(), "edit".to_owned()],
        vec!["config".to_owned(), "path".to_owned()],
        vec!["version".to_owned()],
        vec!["completions".to_owned(), "bash".to_owned()],
        vec!["completions".to_owned(), "zsh".to_owned()],
        vec!["completions".to_owned(), "fish".to_owned()],
        vec!["export".to_owned()],
        vec!["export".to_owned(), "--format".to_owned(), "log".to_owned()],
        vec![
            "import".to_owned(),
            temp.path().join("missing.json").display().to_string(),
        ],
    ];
    for args in commands {
        let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(&args)
            .env("TRACKER_HOME", temp.path())
            .env("EDITOR", "true")
            .stdin(Stdio::null())
            .output()
            .expect("command should terminate with closed stdin");
        assert!(
            output.status.success() || !output.stderr.is_empty(),
            "{} neither succeeded nor reported an error",
            args.join(" ")
        );
    }
}
