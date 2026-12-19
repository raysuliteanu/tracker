#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_core::RankingMode;
use tracker_store::Store;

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

#[test]
fn find_filters_results_by_project() {
    let temp = tempfile::tempdir().expect("temp directory");
    success(temp.path(), &["project", "add", "Work"]);
    success(temp.path(), &["add", "Inbox needle", "--project", "Inbox"]);
    success(temp.path(), &["add", "Work needle", "--project", "Work"]);

    let all = success(temp.path(), &["find", "needle"]);
    assert!(all.contains("Inbox needle"));
    assert!(all.contains("Work needle"));

    let work = success(temp.path(), &["find", "needle", "--project", "Work"]);
    assert!(!work.contains("Inbox needle"));
    assert!(work.contains("Work needle"));
}

#[test]
fn project_lifecycle_and_ranking_mode_work_through_cli() {
    let temp = tempfile::tempdir().expect("temp directory");
    let added: serde_json::Value =
        serde_json::from_str(&success(temp.path(), &["--json", "project", "add", "Work"]))
            .expect("project JSON");
    assert_eq!(added["result"]["data"]["key"], "WOR");
    let project = added["result"]["data"]["id"]
        .as_str()
        .expect("project ID")
        .to_owned();
    let high = success(
        temp.path(),
        &["add", "High", "--project", "Work", "--priority", "high"],
    )
    .strip_prefix("added ")
    .expect("task ID")
    .trim()
    .to_owned();
    let low = success(
        temp.path(),
        &["add", "Low", "--project", "Work", "--priority", "low"],
    )
    .strip_prefix("added ")
    .expect("task ID")
    .trim()
    .to_owned();
    success(temp.path(), &["edit", &high, "--position", "a1"]);
    success(temp.path(), &["edit", &low, "--position", "a0"]);

    let store = Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
    let view = store.load_view().expect("view should load");
    let project_id =
        tracker_core::ProjectId::from(uuid::Uuid::parse_str(&project).expect("project UUID"));
    assert_eq!(view.projects[&project_id].ranking, RankingMode::Computed);
    drop(view);
    drop(store);

    let computed = success(temp.path(), &["next", "--project", "Work"]);
    assert!(computed.find("High").expect("high task") < computed.find("Low").expect("low task"));

    success(temp.path(), &["project", "ranking", "Work", "explicit"]);
    let explicit = success(temp.path(), &["next", "--project", "Work"]);
    assert!(explicit.find("Low").expect("low task") < explicit.find("High").expect("high task"));

    success(temp.path(), &["project", "rename", "Work", "Team"]);
    assert!(success(temp.path(), &["next", "--project", "Team"]).contains("Low"));

    success(temp.path(), &["project", "archive", "Team"]);
    assert!(success(temp.path(), &["next", "--project", "Team"]).is_empty());
}

#[test]
fn find_filters_by_label_together_with_project() {
    let temp = tempfile::tempdir().expect("temp directory");
    success(temp.path(), &["project", "add", "Work"]);
    success(temp.path(), &["add", "needle one", "--label", "urgent"]);
    success(temp.path(), &["add", "needle two"]);
    success(
        temp.path(),
        &[
            "add",
            "needle three",
            "--label",
            "urgent",
            "--project",
            "Work",
        ],
    );

    let urgent = success(temp.path(), &["find", "needle", "--label", "urgent"]);
    assert!(
        urgent.contains("needle one") && urgent.contains("needle three"),
        "{urgent}"
    );
    assert!(!urgent.contains("needle two"), "{urgent}");

    let both = success(
        temp.path(),
        &["find", "needle", "--label", "urgent", "--project", "Work"],
    );
    assert_eq!(both.lines().count(), 1, "{both}");
    assert!(both.contains("needle three"));

    let none = success(temp.path(), &["find", "needle", "--label", "missing"]);
    assert!(none.is_empty(), "{none}");
}

#[test]
fn labels_lists_each_label_with_its_task_count() {
    let temp = tempfile::tempdir().expect("temp directory");
    assert_eq!(success(temp.path(), &["labels"]), "", "no labels yet");
    success(temp.path(), &["project", "add", "Work"]);
    success(
        temp.path(),
        &["add", "one", "--label", "urgent", "--label", "home"],
    );
    success(temp.path(), &["add", "two", "--label", "urgent"]);
    success(
        temp.path(),
        &[
            "add",
            "three",
            "--label",
            "urgent",
            "--label",
            "deep",
            "--project",
            "Work",
        ],
    );
    success(temp.path(), &["done", "INBOX-2"]);

    assert_eq!(
        success(temp.path(), &["labels"]),
        "deep 1\nhome 1\nurgent 3\n"
    );
    assert_eq!(
        success(temp.path(), &["labels", "--project", "Work"]),
        "deep 1\nurgent 1\n"
    );
    let json: serde_json::Value =
        serde_json::from_str(&success(temp.path(), &["--json", "labels"])).expect("JSON");
    assert_eq!(json["result"]["kind"], "labels");
    assert_eq!(
        json["result"]["data"][2],
        serde_json::json!({"label": "urgent", "tasks": 3})
    );
}

#[test]
fn project_list_shows_keys_names_and_open_tasks() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    success(home, &["project", "add", "Work", "--key", "WRK"]);
    success(home, &["project", "add", "Old Stuff"]);
    success(home, &["add", "one", "--project", "Work"]);
    success(home, &["add", "two", "--project", "Work"]);
    success(home, &["done", "WRK-2"]);
    success(home, &["add", "inbox task"]);
    success(home, &["project", "archive", "Old Stuff"]);
    success(home, &["config", "set", "default_project", "Work"]);

    assert_eq!(
        success(home, &["project", "list"]),
        "INBOX Inbox 1 open\nWRK   Work  1 open (default)\n"
    );
    assert_eq!(
        success(home, &["project", "list", "--all"]),
        "INBOX Inbox     1 open\nOS    Old Stuff 0 open [archived]\nWRK   Work      1 open (default)\n"
    );

    let json: serde_json::Value =
        serde_json::from_str(&success(home, &["--json", "project", "list", "--all"]))
            .expect("json");
    assert_eq!(json["result"]["kind"], "projects");
    let projects = json["result"]["data"].as_array().expect("array");
    assert_eq!(projects.len(), 3);
    let work = &projects[2];
    assert_eq!(work["key"], "WRK");
    assert_eq!(work["name"], "Work");
    assert_eq!(work["ranking"], "computed");
    assert_eq!(work["archived"], false);
    assert_eq!(work["default"], true);
    assert_eq!(work["open_tasks"], 1);
    assert_eq!(work["tasks"], 2);
    assert!(work["id"].as_str().is_some_and(|id| id.len() == 36));
    assert_eq!(projects[1]["archived"], true);
}

#[test]
fn read_commands_use_the_configured_default_project() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    success(home, &["project", "add", "Work", "--key", "WRK"]);
    success(home, &["add", "inbox task", "--label", "home"]);
    success(
        home,
        &["add", "work task", "--project", "Work", "--label", "job"],
    );
    let lines = |args: &[&str]| success(home, args).lines().count();

    // Without a configured default, every project.
    for args in [&["next"][..], &["list"], &["find", "task"], &["labels"]] {
        assert_eq!(lines(args), 2, "{args:?} without a default");
    }

    success(home, &["config", "set", "default_project", "Work"]);
    for args in [&["next"][..], &["list"], &["find", "task"], &["labels"]] {
        let output = success(home, args);
        assert_eq!(
            output.lines().count(),
            1,
            "{args:?} with a default: {output}"
        );
        assert!(
            output.contains("work task") || output.contains("job"),
            "{args:?}: {output}"
        );
        let all = [args, &["--all-projects"]].concat();
        assert_eq!(lines(&all), 2, "{all:?}");
        let inbox = [args, &["--project", "Inbox"]].concat();
        let output = success(home, &inbox);
        assert!(
            output.contains("inbox task") || output.contains("home"),
            "{inbox:?}: {output}"
        );
    }
    let both = run(home, &["list", "--project", "Work", "--all-projects"]);
    assert_eq!(both.status.code(), Some(2), "the two options conflict");

    // A default that no longer exists is reported, not ignored.
    // As when the config is edited by hand or copied from another machine.
    std::fs::write(
        home.join("config.toml"),
        "schema_version = 1\ndefault_project = \"Gone\"\n",
    )
    .expect("write config");
    let missing = run(home, &["next"]);
    assert_eq!(missing.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Gone"));
    assert_eq!(lines(&["next", "--all-projects"]), 2);
}
