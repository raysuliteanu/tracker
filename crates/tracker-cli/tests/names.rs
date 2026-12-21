#![allow(clippy::expect_used)]

use std::{
    path::Path,
    process::{Command, Output},
};

use serde_json::Value;
use tracker_core::{
    ActorId, AddTask, DeviceId, Hlc, Op, OpId, OpMeta, TaskId, add_task, encode_body,
};
use tracker_store::{Origin, Store, StoredOp};

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .output()
        .expect("tracker should run")
}

fn success(home: &Path, args: &[&str]) -> String {
    let output = run(home, args);
    assert!(
        output.status.success(),
        "{} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("stdout should be UTF-8")
}

fn json(home: &Path, args: &[&str]) -> Value {
    let value: Value = serde_json::from_str(&success(home, &[&["--json"], args].concat()))
        .expect("output should be JSON");
    value["result"]["data"].clone()
}

#[test]
fn tasks_are_named_by_project_key_and_number() {
    let home = tempfile::tempdir().expect("home directory");
    let home = home.path();
    assert_eq!(
        success(home, &["project", "add", "YouTube channel", "--key", "yt"]),
        "added YT YouTube channel\n"
    );
    assert_eq!(success(home, &["add", "First"]), "added INBOX-1\n");
    assert_eq!(
        success(home, &["add", "Film", "--project", "YT"]),
        "added YT-1\n"
    );
    assert_eq!(
        success(home, &["add", "Edit", "--project", "yt"]),
        "added YT-2\n"
    );

    assert_eq!(success(home, &["cancel", "yt-2"]), "cancelled YT-2\n");
    assert_eq!(
        success(home, &["add", "Publish", "--project", "YT"]),
        "added YT-3\n",
        "numbers of closed tasks are not reused"
    );
    success(home, &["dep", "add", "YT-3", "YT-1"]);
    let next = success(home, &["next", "--project", "YT"]);
    assert_eq!(next, "YT-1 Film\nYT-3 Publish [blocked by: Film]\n");

    let details = json(home, &["view", "YT-3"]);
    assert_eq!(details["name"], "YT-3");
    assert_eq!(details["dependencies"][0]["name"], "YT-1");
    assert_eq!(details["blocked_by"][0]["name"], "YT-1");
    let id = details["id"].as_str().expect("full ID");
    assert_eq!(json(home, &["view", &id[..8]])["name"], "YT-3");
    let text = success(home, &["view", "YT-3"]);
    assert!(text.contains(&format!(
        "Name:               YT-3\nID:                 {}",
        &id[..4]
    )));

    assert_eq!(run(home, &["view", "YT-99"]).status.code(), Some(3));
}

#[test]
fn a_key_is_derived_when_omitted_and_old_keys_keep_working() {
    let home = tempfile::tempdir().expect("home directory");
    let home = home.path();
    assert_eq!(
        success(home, &["project", "add", "tracker"]),
        "added TRA tracker\n"
    );
    assert_eq!(
        success(home, &["project", "add", "Travel"]),
        "added TRA2 Travel\n"
    );
    success(home, &["add", "Task", "--project", "tracker"]);

    assert_eq!(
        success(home, &["project", "key", "tracker", "trk"]),
        "key TRK tracker\n"
    );
    assert_eq!(json(home, &["view", "TRK-1"])["name"], "TRK-1");
    assert_eq!(json(home, &["view", "TRA-1"])["name"], "TRK-1");

    let code = |args: &[&str]| run(home, args).status.code();
    assert_eq!(code(&["project", "add", "Other", "--key", "TRK"]), Some(4));
    assert_eq!(code(&["project", "add", "Other", "--key", "TRA"]), Some(4));
    assert_eq!(code(&["project", "key", "Travel", "TRK"]), Some(4));
    for invalid in ["", "1A", "A-B", "ELEVENCHARS", "é"] {
        assert_eq!(
            code(&["project", "key", "Travel", invalid]),
            Some(2),
            "{invalid:?}"
        );
    }
    assert_eq!(
        success(home, &["project", "key", "tracker", "TRA"]),
        "key TRA tracker\n",
        "a project can take back its own old key"
    );
}

#[test]
fn numbers_taken_on_two_devices_stay_distinct_and_refuse_the_plain_name() {
    let source = tempfile::tempdir().expect("source directory");
    let home = tempfile::tempdir().expect("home directory");
    success(source.path(), &["add", "Shared"]);
    let mut store =
        Store::open(source.path().join("tracker.sqlite3")).expect("source store should open");
    let base = store.load_view().expect("base view");
    let project = *base.projects.keys().next().expect("Inbox");
    // Later than every op and every creation time: the CLI reads the clock
    // separately for a task's creation time and its op, so either can be later.
    let newest = store
        .all_ops()
        .expect("ops")
        .iter()
        .map(|op| op.hlc.wall_ms())
        .chain(base.tasks.values().map(|task| task.created))
        .max()
        .expect("ops exist");
    let mut ops: Vec<StoredOp> = store.all_stored_ops().expect("stored ops");
    for (device, title) in [(0x5c, "Laptop"), (0xe2, "Desktop")] {
        let device_id = DeviceId::from_bytes([device; 16]);
        let op: Op = add_task(
            &base,
            AddTask {
                project,
                task: TaskId::from_bytes([device; 16]),
                title: title.to_owned(),
                notes: None,
                due: None,
                priority: None,
                labels: Default::default(),
                assignee: None,
                created: newest + 1,
                recurrence: None,
            },
            OpMeta {
                id: OpId::from_bytes([device; 16]),
                device: device_id,
                actor: ActorId::from_bytes([device; 16]),
                hlc: Hlc::new(newest + 1, 0, device_id),
            },
        )
        .expect("offline task");
        ops.push(StoredOp {
            op,
            received_at: newest + 1,
            origin: Origin::Remote,
        });
    }
    drop(store);
    store = Store::open(home.path().join("tracker.sqlite3")).expect("merged store should open");
    store.import_log(&ops).expect("merged log should import");
    drop(store);
    let home = home.path();

    let list = success(home, &["list"]);
    let names: Vec<_> = list
        .lines()
        .map(|line| line.split(' ').next().expect("name"))
        .collect();
    assert_eq!(names, ["INBOX-1", "INBOX-2.5c", "INBOX-2.e2"]);

    let refused = run(home, &["done", "INBOX-2"]);
    assert_eq!(refused.status.code(), Some(4));
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(message.contains("INBOX-2.5c Laptop") && message.contains("INBOX-2.e2 Desktop"));
    assert_eq!(success(home, &["done", "inbox-2.e2"]), "done INBOX-2.e2\n");
    assert_eq!(success(home, &["add", "After"]), "added INBOX-3\n");
}

#[test]
fn unnamed_tasks_are_numbered_in_creation_order_by_the_next_change() {
    let source = tempfile::tempdir().expect("source directory");
    let home = tempfile::tempdir().expect("home directory");
    for title in ["One", "Two", "Three"] {
        success(source.path(), &["add", title]);
    }
    // Rewrite the log as a version without names would have written it.
    let store =
        Store::open(source.path().join("tracker.sqlite3")).expect("source store should open");
    let ops: Vec<_> = store
        .all_stored_ops()
        .expect("stored ops")
        .into_iter()
        .map(|mut stored| {
            let op = &mut stored.op;
            if op.kind == tracker_core::OpKind::ProjectCreate {
                let mut body: tracker_core::ProjectCreate = decode(op);
                body.key = None;
                op.body = encode_body(&body).expect("project body");
            } else {
                let mut body: tracker_core::TaskCreate = decode(op);
                body.number = None;
                op.body = encode_body(&body).expect("task body");
            }
            op.kind_ver = 1;
            stored
        })
        .collect();
    let mut store =
        Store::open(home.path().join("tracker.sqlite3")).expect("destination should open");
    store.import_log(&ops).expect("old log should import");
    drop(store);
    let home = home.path();
    assert!(json(home, &["list"])[0]["name"].is_null());
    let hex = success(home, &["list"]);
    assert_eq!(hex.split(' ').next().expect("ID").len(), 4);

    assert_eq!(success(home, &["add", "Four"]), "added INBOX-4\n");

    let names: Vec<_> = success(home, &["list"])
        .lines()
        .map(|line| line.split(' ').take(2).collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        names,
        [
            "INBOX-1 One",
            "INBOX-2 Two",
            "INBOX-3 Three",
            "INBOX-4 Four"
        ]
    );
}

fn decode<T: serde::de::DeserializeOwned>(op: &Op) -> T {
    // The body encoding is CBOR; go through the core's own decoder types.
    tracker_core::decode_body(op).expect("body should decode")
}
