#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_core::{ActorId, DeviceId, Hlc, OpId, OpMeta, TaskPatch};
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

/// The `data` of a JSON result, checked against the schema.
fn json(home: &std::path::Path, args: &[&str]) -> serde_json::Value {
    let schema: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../../docs/json-schema.json"))
            .expect("schema should be valid JSON");
    let validator = jsonschema::validator_for(&schema).expect("schema should compile");
    let mut all = vec!["--json"];
    all.extend(args);
    let value: serde_json::Value =
        serde_json::from_str(&success(home, &all)).expect("output should be JSON");
    let errors: Vec<_> = validator
        .iter_errors(&value)
        .map(|error| error.to_string())
        .collect();
    assert!(errors.is_empty(), "schema validation failed: {errors:?}");
    assert_eq!(value["result"]["kind"], "activity");
    value["result"]["data"].clone()
}

/// Times are local and change every run.
fn times() -> Vec<(&'static str, &'static str)> {
    vec![(
        r"[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} [+-][0-9]{2}:[0-9]{2}",
        "[time]",
    )]
}

/// Commits a `task.set` of `title` from another device of mine, made from
/// the view as it was before either device's edit, as offline devices do.
fn edit_title_offline(
    store: &mut Store,
    view: &tracker_core::View,
    task: tracker_core::TaskId,
    title: &str,
    device: u8,
    wall_ms: u64,
) -> OpId {
    let (me, _) = store
        .local_identity()
        .expect("identity should load")
        .expect("the store has written");
    let device = DeviceId::from_bytes([device; 16]);
    let meta = OpMeta {
        id: OpId::from(uuid::Uuid::new_v4()),
        device,
        actor: ActorId::from(me.into_uuid()),
        hlc: Hlc::new(wall_ms, 0, device),
    };
    let op = tracker_core::set_task_fields(
        view,
        task,
        TaskPatch {
            title: Some(title.to_owned()),
            notes: None,
            due: None,
            priority: None,
            assignee: None,
            explicit_position: None,
            recurrence: None,
        },
        meta,
    )
    .expect("the edit should be valid");
    store
        .commit_local(&op, wall_ms)
        .expect("the edit should commit");
    op.id
}

#[test]
fn a_task_s_whole_life_and_its_project_s_log() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    success(home, &["project", "add", "Work", "--key", "WRK"]);
    success(home, &["project", "add", "Home", "--key", "HOM"]);
    success(
        home,
        &[
            "add",
            "Write docs",
            "--project",
            "Work",
            "--priority",
            "high",
            "--label",
            "docs",
        ],
    );
    success(home, &["add", "Review", "--project", "Work"]);
    success(
        home,
        &[
            "edit",
            "WRK-1",
            "--title",
            "Write the docs",
            "--due",
            "2026-12-30",
            "--clear-priority",
            "--unlabel",
            "docs",
        ],
    );
    success(home, &["dep", "add", "WRK-1", "WRK-2"]);
    success(home, &["start", "WRK-1"]);
    success(home, &["dep", "remove", "WRK-1", "WRK-2"]);
    success(home, &["move", "WRK-2", "--project", "Home"]);
    success(home, &["done", "WRK-1"]);

    insta::with_settings!({ filters => times() }, {
        insta::assert_snapshot!("task", success(home, &["activity", "WRK-1"]));
        insta::assert_snapshot!("project", success(home, &["activity", "--project", "Work"]));
        insta::assert_snapshot!("moved_copy", success(home, &["activity", "HOM-1"]));
    });

    let task = json(home, &["activity", "WRK-1"]);
    assert_eq!(task["task_name"], "WRK-1");
    assert_eq!(task["project_name"], "Work");
    let first = &task["entries"][0];
    assert_eq!(first["op_kind"], "task.create");
    assert_eq!(first["actor_name"], "me");
    assert_eq!(first["changes"][0]["change"], "task_created");
    assert_eq!(first["changes"][0]["title"], "Write docs");
    let edit = &task["entries"][1]["changes"][0];
    assert_eq!(edit["change"], "task_field");
    assert_eq!(edit["field"], "title");
    assert_eq!(edit["from"], "Write docs");
    assert_eq!(edit["to"], "Write the docs");
    // The creation's title was replaced by the edit, on the same device.
    assert_eq!(
        first["changes"][0]["replaced_by"]["op"],
        task["entries"][1]["op"]
    );

    let limited = json(home, &["activity", "--project", "Work", "--limit", "2"]);
    let entries = limited["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[1]["description"],
        "WRK-1: changed status from active to done"
    );
    let text = success(home, &["activity", "--project", "Work", "--limit", "1"]);
    assert_eq!(text.lines().count(), 1);
    assert!(text.ends_with("me  WRK-1: changed status from active to done\n"));
}

#[test]
fn a_same_field_conflict_shows_the_losing_and_the_winning_value() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    success(home, &["add", "conflict check"]);
    let mut store = Store::open(home.join("tracker.sqlite3")).expect("store should open");
    let view = store.load_view().expect("view should load");
    let task = *view.tasks.keys().next().expect("the task");
    let wall_ms = store
        .all_ops()
        .expect("ops should load")
        .iter()
        .map(|op| op.hlc.wall_ms())
        .max()
        .expect("the store has ops")
        + 1;
    let loser = edit_title_offline(&mut store, &view, task, "loses: laptop", 0xc1, wall_ms);
    let winner = edit_title_offline(&mut store, &view, task, "wins: desktop", 0xc2, wall_ms + 1);
    drop(store);

    insta::with_settings!({ filters => times() }, {
        insta::assert_snapshot!("conflict", success(home, &["activity", "INBOX-1"]));
    });

    let data = json(home, &["activity", "INBOX-1"]);
    let entries = data["entries"].as_array().expect("entries");
    let lost = entries
        .iter()
        .find(|entry| entry["op"] == loser.to_string())
        .expect("the losing edit is in the log");
    assert_eq!(lost["changes"][0]["to"], "loses: laptop");
    assert_eq!(lost["changes"][0]["replaced_by"]["op"], winner.to_string());
    assert_eq!(
        lost["changes"][0]["replaced_by"]["device"],
        DeviceId::from_bytes([0xc2; 16]).to_string()
    );
    let won = entries
        .iter()
        .find(|entry| entry["op"] == winner.to_string())
        .expect("the winning edit is in the log");
    assert_eq!(won["changes"][0]["from"], "loses: laptop");
    assert_eq!(won["changes"][0]["to"], "wins: desktop");
    assert!(won["changes"][0]["replaced_by"].is_null());
}

/// Commits a `task.create` in the Inbox, as the second task, with whatever
/// title and notes it is given.
fn create_task_by_hand(home: &std::path::Path, title: &str, notes: &str) {
    let mut store = Store::open(home.join("tracker.sqlite3")).expect("store should open");
    let view = store.load_view().expect("view should load");
    let inbox = tracker_core::default_project(&view).expect("the Inbox");
    let (me, device) = store
        .local_identity()
        .expect("identity should load")
        .expect("the store has written");
    let wall_ms = store
        .all_ops()
        .expect("ops should load")
        .iter()
        .map(|op| op.hlc.wall_ms())
        .max()
        .expect("the store has ops")
        + 1;
    let op = tracker_core::Op {
        id: OpId::from(uuid::Uuid::new_v4()),
        device,
        actor: ActorId::from(me.into_uuid()),
        hlc: Hlc::new(wall_ms, 0, device),
        project: inbox,
        kind: tracker_core::OpKind::TaskCreate,
        kind_ver: 2,
        body: tracker_core::encode_body(&tracker_core::TaskCreate {
            task: tracker_core::TaskId::from(uuid::Uuid::new_v4()),
            title: title.to_owned(),
            notes: Some(notes.to_owned()),
            status: tracker_core::TaskStatus::Pending,
            due: None,
            priority: None,
            labels: std::collections::BTreeSet::new(),
            assignee: None,
            created: wall_ms,
            started: None,
            completed: None,
            explicit_position: None,
            recurrence: None,
            number: Some(2),
        })
        .expect("body"),
    };
    store
        .commit_local(&op, wall_ms)
        .expect("the op should commit");
}

#[test]
fn values_from_others_are_escaped_and_long_ones_shortened_in_text_only() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    let hostile = "\u{1b}]0;owned\u{7}\u{1b}[2J\u{202e}evil";
    let notes = format!("{hostile}\n{}", "n".repeat(200));
    // Commands refuse such a title (ADR 0018), so it comes in an op written
    // by hand, as an older version or a hostile client could write it.
    success(home, &["add", "First"]);
    create_task_by_hand(home, hostile, &notes);

    let text = success(home, &["activity", "INBOX-2"]);
    assert!(!text.contains('\u{1b}') && !text.contains('\u{7}') && !text.contains('\u{202e}'));
    assert!(
        text.contains(r"\u{1b}]0;owned\u{7}\u{1b}[2J\u{202e}evil"),
        "{text}"
    );
    let shortened = format!("… ({} characters)", notes.chars().count());
    assert!(text.contains(&shortened), "{text}");
    assert_eq!(text.lines().count(), 1, "{text}");

    let data = json(home, &["activity", "INBOX-2"]);
    let created = &data["entries"][0]["changes"];
    assert_eq!(created[0]["title"], hostile);
    assert_eq!(created[1]["field"], "notes");
    assert_eq!(created[1]["to"], notes.as_str());
}

#[test]
fn unknown_tasks_and_projects_fail_as_elsewhere_and_a_new_project_has_one_entry() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    success(home, &["project", "add", "Empty", "--key", "EMP"]);
    let output = run(home, &["activity", "EMP-9"]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(
        run(home, &["activity", "--project", "Nope"]).status.code(),
        Some(3)
    );
    assert_eq!(
        run(home, &["activity", "--limit", "0"]).status.code(),
        Some(2)
    );

    insta::with_settings!({ filters => times() }, {
        insta::assert_snapshot!("empty_project", success(home, &["activity", "--project", "Empty"]));
    });
    let data = json(home, &["activity", "--project", "Empty"]);
    assert_eq!(data["entries"].as_array().map(Vec::len), Some(1));
    assert!(data["task"].is_null());
}
