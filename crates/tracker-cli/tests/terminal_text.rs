//! Text that other people or devices wrote reaches the terminal escaped:
//! control characters and bidirectional formatting characters print as
//! `\u{…}`, while `--json` keeps every value exact.

#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_core::{
    AccountId, ActorId, DeviceId, Hlc, Op, OpId, OpKind, OpMeta, SyncAccountId, TaskSet,
};

/// Escape sequences (OSC title, clear screen, C1 CSI), a bell, a backspace
/// and a right-to-left override.
const HOSTILE: &str = "\u{1b}]0;owned\u{7}\u{1b}[2J\u{9b}31m\u{8}x\u{202e}evil";
/// As `HOSTILE` escapes it.
const ESCAPED: &str = r"\u{1b}]0;owned\u{7}\u{1b}[2J\u{9b}31m\u{8}x\u{202e}evil";
const EVE: AccountId = AccountId::from_bytes([30; 16]);

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .env("TRACKER_PAGER", "cat")
        .output()
        .expect("tracker should run")
}

/// Runs a command in text mode, checks that neither stream holds a control
/// character other than a newline or a tab, nor a bidirectional formatting
/// character, and returns stdout.
fn text(home: &std::path::Path, args: &[&str], code: i32) -> String {
    let output = run(home, args);
    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}: {stderr}",
        args.join(" ")
    );
    for (stream, written) in [("stdout", &stdout), ("stderr", &stderr)] {
        let unsafe_character = written.chars().find(|&character| {
            (character.is_control() && !matches!(character, '\n' | '\t'))
                || matches!(
                    character,
                    '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        });
        assert_eq!(
            unsafe_character,
            None,
            "{} wrote a raw character to {stream}: {written:?}",
            args.join(" ")
        );
    }
    stdout + &stderr
}

fn json(home: &std::path::Path, args: &[&str]) -> serde_json::Value {
    let mut with_json = vec!["--json"];
    with_json.extend_from_slice(args);
    let output = run(home, &with_json);
    assert!(
        output.status.success(),
        "{}: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON")
}

fn store(home: &std::path::Path) -> tracker_store::Store {
    tracker_store::Store::open(home.join("tracker.sqlite3")).expect("store should open")
}

/// Ops as another device would write them, after every op in the store.
fn commit(
    home: &std::path::Path,
    build: impl FnOnce(&tracker_core::View, &dyn Fn(AccountId, u64) -> OpMeta, u64) -> Op,
) {
    let mut store = store(home);
    let view = store.load_view().expect("view should load");
    let device = DeviceId::from_bytes([201; 16]);
    let wall_ms = store
        .all_ops()
        .expect("ops")
        .iter()
        .map(|op| op.hlc.wall_ms())
        .max()
        .expect("ops exist")
        + 1;
    let meta = |actor: AccountId, wall_ms: u64| OpMeta {
        id: OpId::from(uuid::Uuid::new_v4()),
        device,
        actor: ActorId::from_bytes(*actor.as_bytes()),
        hlc: Hlc::new(wall_ms, 0, device),
    };
    let op = build(&view, &meta, wall_ms);
    store.commit_local(&op, wall_ms).expect("commit");
}

fn project_id(view: &tracker_core::View, name: &str) -> tracker_core::ProjectId {
    view.projects
        .values()
        .find(|project| project.name == name)
        .expect("project should exist")
        .id
}

/// A project with a hostile name and a person, Eve, with a hostile display
/// name; HOS-1 has a hostile title, notes and label and is Eve's, HOS-2's
/// title has a newline from another device, and HOS-1 is blocked by HOS-2.
fn hostile_store() -> (tempfile::TempDir, String, String) {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    let project = format!("Project {HOSTILE}");
    let person = format!("Eve {HOSTILE}");
    let title = format!("Title {HOSTILE}");
    text(home, &["project", "add", "Project", "--key", "HOS"], 0);
    let (owner, _) = store(home)
        .local_identity()
        .expect("identity")
        .expect("the store has written");
    // Commands refuse control and formatting characters in names, titles and
    // labels (ADR 0018), so these are written by hand, as an older version
    // or a hostile client could.
    commit(home, |view, meta, wall_ms| {
        let meta = meta(owner, wall_ms);
        Op {
            id: meta.id,
            device: meta.device,
            actor: meta.actor,
            hlc: meta.hlc,
            project: project_id(view, "Project"),
            kind: OpKind::ProjectSet,
            kind_ver: 1,
            body: tracker_core::encode_body(&tracker_core::ProjectSet {
                name: Some(project.clone()),
                ..tracker_core::ProjectSet::default()
            })
            .expect("body"),
        }
    });
    commit(home, |view, meta, wall_ms| {
        tracker_core::invite_member(
            view,
            project_id(view, &project),
            EVE,
            SyncAccountId::from_bytes([0x30; 32]),
            meta(owner, wall_ms),
        )
        .expect("invite")
    });
    // Written by hand, as a hostile client could: `set_member_name` refuses
    // control characters.
    commit(home, |view, meta, wall_ms| {
        let meta = meta(EVE, wall_ms);
        Op {
            id: meta.id,
            device: meta.device,
            actor: meta.actor,
            hlc: meta.hlc,
            project: project_id(view, &project),
            kind: OpKind::MemberSet,
            kind_ver: 1,
            body: tracker_core::encode_body(&tracker_core::MemberSet {
                person: EVE,
                name: Some(person.clone()),
                left: None,
            })
            .expect("body"),
        }
    });
    let notes = format!("first\tline {HOSTILE}\nsecond line");
    let label = format!("label{HOSTILE}");
    text(
        home,
        &["add", "Title", "--project", &project, "--notes", &notes],
        0,
    );
    commit(home, |view, meta, wall_ms| {
        let task = view
            .tasks
            .values()
            .find(|task| task.title == "Title")
            .expect("task");
        let mut set = TaskSet::new(task.id);
        set.title = Some(title.clone());
        let meta = meta(owner, wall_ms);
        Op {
            id: meta.id,
            device: meta.device,
            actor: meta.actor,
            hlc: meta.hlc,
            project: task.project,
            kind: OpKind::TaskSet,
            kind_ver: 3,
            body: tracker_core::encode_body(&set).expect("body"),
        }
    });
    commit(home, |view, meta, wall_ms| {
        let task = view
            .tasks
            .values()
            .find(|task| task.title == title)
            .expect("task");
        let meta = meta(owner, wall_ms);
        Op {
            id: meta.id,
            device: meta.device,
            actor: meta.actor,
            hlc: meta.hlc,
            project: task.project,
            kind: OpKind::TaskLabel,
            kind_ver: 1,
            body: tracker_core::encode_body(&tracker_core::TaskLabel {
                task: task.id,
                label: label.clone(),
                change: tracker_core::LabelChange::Add,
            })
            .expect("body"),
        }
    });
    text(home, &["add", "Plain", "--project", &project], 0);
    commit(home, |view, meta, wall_ms| {
        let task = view
            .tasks
            .values()
            .find(|task| task.title == "Plain")
            .expect("task");
        let mut set = TaskSet::new(task.id);
        set.title = Some(format!("two\nlines {HOSTILE}"));
        let meta = meta(EVE, wall_ms);
        Op {
            id: meta.id,
            device: meta.device,
            actor: meta.actor,
            hlc: meta.hlc,
            project: task.project,
            kind: OpKind::TaskSet,
            kind_ver: 3,
            body: tracker_core::encode_body(&set).expect("body"),
        }
    });
    text(home, &["assign", "HOS-1", &person], 0);
    text(home, &["dep", "add", "HOS-1", "HOS-2"], 0);
    (temp, project, title)
}

#[test]
fn text_output_escapes_what_others_wrote() {
    let (temp, project, _) = hostile_store();
    let home = temp.path();
    let person = format!("Eve {HOSTILE}");
    let list = text(home, &["list", "--all-projects"], 0);
    assert!(list.contains(&format!("Title {ESCAPED}")), "{list}");
    assert!(list.contains(&format!("labels=label{ESCAPED}")), "{list}");
    assert!(list.contains(&format!("assigned=Eve {ESCAPED}")), "{list}");
    // A newline in a title stays in its row.
    assert!(list.contains(r"HOS-2 two\u{a}lines"), "{list}");
    assert_eq!(list.lines().count(), 2, "{list}");

    let view = text(home, &["view", "HOS-1"], 0);
    assert!(view.starts_with(&format!("Title {ESCAPED}\n")), "{view}");
    assert!(view.contains(&format!("Project {ESCAPED}")), "{view}");
    // Notes keep their lines and tabs.
    assert!(
        view.contains(&format!("  first\tline {ESCAPED}\n  second line\n")),
        "{view}"
    );
    assert!(view.contains(r"two\u{a}lines"), "{view}");

    // These name the task by its name alone.
    text(home, &["edit", "HOS-1", "--priority", "high"], 0);
    text(home, &["start", "HOS-1"], 0);
    for args in [
        &["next", "--everyone", "--all-projects"][..],
        &["next", "--everyone", "--all-projects", "--explain"],
        &["find", "Title", "--all-projects"],
        &["labels", "--all-projects"],
        &["project", "list"],
        &["dep", "list", "HOS-1"],
        &["view", "HOS-2"],
        &["activity", "--project", &project],
        &["assign", "HOS-1", &person],
        &["dep", "remove", "HOS-1", "HOS-2"],
        &["dep", "add", "HOS-1", "HOS-2"],
        &["project", "ranking", &project, "explicit"],
    ] {
        let output = text(home, args, 0);
        assert!(output.contains(ESCAPED), "{}: {output}", args.join(" "));
    }
    let added = text(
        home,
        &["add", "Another", "--project", &project, "--for", &person],
        0,
    );
    assert!(
        added.contains(&format!("assigned to Eve {ESCAPED}")),
        "{added}"
    );

    // Errors and warnings quote names too.
    let error = text(home, &["assign", "HOS-1", "zed"], 3);
    assert!(error.contains(&format!("Project {ESCAPED}")), "{error}");
    let error = text(
        home,
        &["add", "x", "--project", &format!("Missing {HOSTILE}")],
        3,
    );
    assert!(error.contains(&format!("Missing {ESCAPED}")), "{error}");

    let moved = text(home, &["move", "HOS-2", "--project", "Inbox"], 0);
    assert!(moved.contains(r"two\u{a}lines"), "{moved}");
}

#[test]
fn json_output_keeps_what_others_wrote_exact() {
    let (temp, project, title) = hostile_store();
    let home = temp.path();
    let task = json(home, &["view", "HOS-1"]);
    let data = &task["result"]["data"];
    assert_eq!(data["title"], title.as_str());
    assert_eq!(
        data["notes"],
        format!("first\tline {HOSTILE}\nsecond line").as_str()
    );
    assert_eq!(data["labels"][0], format!("label{HOSTILE}").as_str());
    assert_eq!(data["project_name"], project.as_str());
    assert_eq!(
        json(home, &["view", "HOS-2"])["result"]["data"]["title"],
        format!("two\nlines {HOSTILE}").as_str()
    );
    let projects = json(home, &["project", "list"]);
    assert!(
        projects["result"]["data"]
            .as_array()
            .expect("projects")
            .iter()
            .any(|entry| entry["name"] == project.as_str()),
        "{projects}"
    );
    let activity = json(home, &["activity", "--project", &project]);
    assert!(
        activity["result"]["data"]["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .any(|entry| entry["actor_name"] == format!("Eve {HOSTILE}").as_str()),
        "{activity}"
    );
    let labels = json(home, &["labels", "--all-projects"]);
    assert_eq!(
        labels["result"]["data"][0]["label"],
        format!("label{HOSTILE}").as_str()
    );
}
