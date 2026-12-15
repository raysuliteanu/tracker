#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_core::{ActorId, DeviceId, Hlc, OpId, OpMeta};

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

fn add_dependency(home: &std::path::Path, task_title: &str, blocker_title: &str) {
    let mut store = tracker_store::Store::open(home.join("tracker.sqlite3"))
        .expect("dependency store should open");
    let view = store.load_view().expect("dependency view should load");
    let find = |title: &str| {
        view.tasks
            .values()
            .find(|task| task.title == title)
            .map(|task| task.id)
            .expect("dependency fixture task should exist")
    };
    let ops = store.all_ops().expect("fixture ops should load");
    let wall_ms = ops
        .iter()
        .map(|op| op.hlc.wall_ms())
        .max()
        .expect("fixture should contain ops")
        + 1;
    let device = DeviceId::from_bytes([201; 16]);
    let dependency = tracker_core::add_dependency(
        &view,
        find(task_title),
        find(blocker_title),
        OpMeta {
            id: OpId::from(uuid::Uuid::new_v4()),
            device,
            actor: ActorId::from_bytes([202; 16]),
            hlc: Hlc::new(wall_ms, 0, device),
        },
    )
    .expect("fixture dependency should be valid");
    store
        .commit_local(&dependency, wall_ms)
        .expect("fixture dependency should commit");
}

#[test]
fn text_view_snapshots() {
    let temp = tempfile::tempdir().expect("temp directory");
    success(
        temp.path(),
        &[
            "add",
            "Needle high",
            "--priority",
            "high",
            "--label",
            "work",
            "--notes",
            "needle notes",
        ],
    );
    success(
        temp.path(),
        &[
            "add",
            "Other",
            "--priority",
            "low",
            "--notes",
            "needle in notes",
        ],
    );

    insta::with_settings!({
        filters => vec![
            (r"(?m)^[0-9a-f]{4,32} ", "[id] "),
            (r"(?m)^  Age: [0-9]+ \(0\)$", "  Age: [created] (0)"),
        ]
    }, {
        insta::assert_snapshot!("next", success(temp.path(), &["next"]));
        insta::assert_snapshot!("next_explain", success(temp.path(), &["next", "--explain"]));
        insta::assert_snapshot!(
            "list_combined",
            success(temp.path(), &["list", "--label", "work", "--status", "pending", "--priority", "high"])
        );
        insta::assert_snapshot!("find", success(temp.path(), &["find", "needle"]));
    });
}

#[test]
fn view_shows_full_task_details() {
    let temp = tempfile::tempdir().expect("temp directory");
    success(temp.path(), &["project", "add", "Work"]);
    success(temp.path(), &["add", "Open blocker", "--project", "Work"]);
    let id = success(
        temp.path(),
        &[
            "add",
            "Detailed task",
            "--project",
            "Work",
            "--due",
            "2026-12-31",
            "--priority",
            "high",
            "--label",
            "work",
            "--notes",
            "first line\nsecond line",
            "--recur",
            "weekly:mon,wed",
        ],
    )
    .strip_prefix("added ")
    .expect("task ID")
    .trim()
    .to_owned();
    success(temp.path(), &["start", &id]);
    add_dependency(temp.path(), "Detailed task", "Open blocker");

    insta::with_settings!({
        filters => vec![
            (r"(?m)^ID: [0-9a-f]{4,32}$", "ID: [id]"),
            (r"(?m)^  [0-9a-f]{4,32} ", "  [id] "),
            (r"(?m)^(Created|Started|Completed): [0-9]{4}-.*$", "$1: [timestamp]"),
        ]
    }, {
        insta::assert_snapshot!("view", success(temp.path(), &["view", &id]));
    });
}

#[test]
fn next_marks_blocked_tasks_and_names_open_blockers() {
    let temp = tempfile::tempdir().expect("temp directory");
    success(temp.path(), &["add", "Blocked task", "--priority", "high"]);
    success(temp.path(), &["add", "Unblocked task"]);
    success(temp.path(), &["add", "Open blocker"]);
    add_dependency(temp.path(), "Blocked task", "Open blocker");

    insta::with_settings!({
        filters => vec![(r"(?m)^[0-9a-f]{4,32} ", "[id] ")]
    }, {
        insta::assert_snapshot!("next_blocked", success(temp.path(), &["next"]));
    });

    let output = run(temp.path(), &["--json", "next"]);
    assert!(output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("next JSON should parse");
    let tasks = value["result"]["data"]
        .as_array()
        .expect("next JSON should contain tasks");
    let blocker_id = tasks
        .iter()
        .find(|task| task["title"] == "Open blocker")
        .and_then(|task| task["id"].as_str())
        .expect("open blocker ID");
    let blocked = tasks
        .iter()
        .find(|task| task["title"] == "Blocked task")
        .expect("blocked task JSON");
    assert_eq!(blocked["blocked_by"][0]["id"], blocker_id);
    assert_eq!(blocked["blocked_by"][0]["title"], "Open blocker");
    assert_eq!(tasks.last().expect("blocked task should be last"), blocked);
}
