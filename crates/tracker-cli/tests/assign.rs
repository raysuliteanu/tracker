//! `assign`, `unassign`, `--for` and `--everyone` (sharing design §6.2, §6.7,
//! §6.8; PRD AC-50, AC-51). Sharing is not built yet, so the other people of a
//! project come from member ops committed to the store directly.

#![allow(clippy::expect_used)]

use std::process::{Command, Output};

use tracker_core::{AccountId, ActorId, DeviceId, Hlc, OpId, OpMeta, SyncAccountId};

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

/// Runs a command that must fail with `code`, and returns its error.
fn failure(home: &std::path::Path, args: &[&str], code: i32) -> String {
    let output = run(home, args);
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stderr).expect("stderr should be UTF-8")
}

const DANA: AccountId = AccountId::from_bytes([20; 16]);
const DANA_TOO: AccountId = AccountId::from_bytes([21; 16]);
const LEE: AccountId = AccountId::from_bytes([22; 16]);

fn code(byte: u8) -> SyncAccountId {
    SyncAccountId::from_bytes([byte; 32])
}

/// Puts people into a project as an invitation and, when named, their
/// acceptance would: `member.invite` by the owner, `member.set` by them.
fn add_people(home: &std::path::Path, project: &str, people: &[(AccountId, u8, Option<&str>)]) {
    let mut store =
        tracker_store::Store::open(home.join("tracker.sqlite3")).expect("people store should open");
    let device = DeviceId::from_bytes([201; 16]);
    let (owner, _) = store
        .local_identity()
        .expect("identity")
        .expect("the store has written");
    for &(person, account, name) in people {
        let view = store.load_view().expect("view should load");
        let project = view
            .projects
            .values()
            .find(|candidate| candidate.name == project)
            .expect("project should exist")
            .id;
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
        let invite = tracker_core::invite_member(
            &view,
            project,
            person,
            code(account),
            meta(owner, wall_ms),
        )
        .expect("invite");
        store.commit_local(&invite, wall_ms).expect("commit invite");
        if let Some(name) = name {
            let view = store.load_view().expect("view should load");
            let set = tracker_core::set_member_name(
                &view,
                project,
                name.to_owned(),
                meta(person, wall_ms + 1),
            )
            .expect("member name");
            store.commit_local(&set, wall_ms + 1).expect("commit name");
        }
    }
}

fn assignee(home: &std::path::Path, task: &str) -> serde_json::Value {
    let output = success(home, &["--json", "view", task]);
    let value: serde_json::Value = serde_json::from_str(&output).expect("JSON");
    value["result"]["data"]["assignee"].clone()
}

/// A shared project, Work, with Dana and Lee (invited, no name yet), and its
/// tasks: mine, Dana's, nobody's, and mine blocked by Dana's. Explicit
/// positions put Dana's first. Garden has another Dana.
fn shared() -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    success(home, &["project", "add", "Work", "--key", "WOR"]);
    success(home, &["project", "add", "Garden", "--key", "GAR"]);
    add_people(
        home,
        "Work",
        &[(DANA, 0x00, Some("Dana")), (LEE, 0xff, None)],
    );
    add_people(home, "Garden", &[(DANA_TOO, 0x88, Some("dana"))]);
    for title in ["Mine", "Dana's", "Nobody's", "Blocked mine"] {
        success(home, &["add", title, "--project", "Work"]);
    }
    success(home, &["assign", "WOR-1", "WOR-4", "me"]);
    success(home, &["assign", "WOR-2", "dana"]);
    success(home, &["dep", "add", "WOR-4", "WOR-2"]);
    success(home, &["project", "ranking", "Work", "explicit"]);
    for (task, position) in [
        ("WOR-2", "a"),
        ("WOR-1", "b"),
        ("WOR-3", "c"),
        ("WOR-4", "d"),
    ] {
        success(home, &["edit", task, "--position", position]);
    }
    temp
}

#[test]
fn next_shows_mine_and_unassigned_and_flags_widen_or_narrow_it() {
    let temp = shared();
    let home = temp.path();
    let next = |args: &[&str]| {
        let mut all = vec!["next", "--project", "Work"];
        all.extend_from_slice(args);
        success(home, &all)
    };

    assert_eq!(
        next(&[]),
        "WOR-1 Mine [assigned to me]\n\
         WOR-3 Nobody's\n\
         WOR-4 Blocked mine [assigned to me] [blocked by: Dana's (Dana)]\n"
    );
    assert_eq!(
        next(&["--for", "me"]),
        "WOR-1 Mine [assigned to me]\n\
         WOR-4 Blocked mine [assigned to me] [blocked by: Dana's (Dana)]\n"
    );
    assert_eq!(
        next(&["--for", "DANA"]),
        "WOR-2 Dana's [assigned to Dana]\n"
    );
    assert_eq!(
        next(&["--everyone"]),
        "WOR-2 Dana's [assigned to Dana]\n\
         WOR-1 Mine [assigned to me]\n\
         WOR-3 Nobody's\n\
         WOR-4 Blocked mine [assigned to me] [blocked by: Dana's (Dana)]\n"
    );
    // Dana's task is first in the project's order but not in my list, so it
    // does not move mine: positions count among the tasks shown.
    let explained = next(&["--explain"]);
    assert!(
        explained.contains("ExplicitPosition: b (1/3) (2000)"),
        "{explained}"
    );
}

#[test]
fn list_for_a_person_shows_only_their_tasks() {
    let temp = shared();
    let home = temp.path();
    assert_eq!(
        success(home, &["list", "--project", "Work", "--for", "dana"]),
        "WOR-2 Dana's [pending] due=none priority=none labels= assigned=Dana\n"
    );
    let mine = success(home, &["list", "--project", "Work", "--for", "me"]);
    assert_eq!(mine.lines().count(), 2, "{mine}");
    // Without --for, list shows every task, and who has each.
    let all = success(home, &["list", "--project", "Work"]);
    assert_eq!(all.lines().count(), 4, "{all}");
    assert!(
        all.contains("WOR-3 Nobody's [pending] due=none priority=none labels=\n"),
        "{all}"
    );
}

#[test]
fn view_says_who_a_task_is_assigned_to() {
    let temp = shared();
    let home = temp.path();
    assert!(success(home, &["view", "WOR-2"]).contains("Assigned to:        Dana\n"));
    assert!(success(home, &["view", "WOR-1"]).contains("Assigned to:        me\n"));
    assert!(success(home, &["view", "WOR-3"]).contains("Assigned to:        none\n"));
}

#[test]
fn a_person_is_named_by_share_code_prefix() {
    let temp = shared();
    let home = temp.path();
    let lee = code(0xff).share_code_letters();
    let output = success(home, &["assign", "WOR-3", &lee[..6]]);
    assert_eq!(output, "assigned WOR-3 to tracker-share-1-77777-77777…\n");
    assert_eq!(assignee(home, "WOR-3"), LEE.to_string());
    success(
        home,
        &["assign", "WOR-3", &format!("tracker-share-1-{}", &lee[..4])],
    );
    assert_eq!(assignee(home, "WOR-3"), LEE.to_string());
}

#[test]
fn an_ambiguous_person_is_a_conflict_and_changes_nothing() {
    let temp = shared();
    let home = temp.path();
    add_people(home, "Work", &[(DANA_TOO, 0x88, Some("Dana"))]);
    let mine = assignee(home, "WOR-1");
    let error = failure(home, &["assign", "WOR-3", "WOR-1", "dana"], 4);
    assert!(error.contains("ambiguous"), "{error}");
    assert!(
        error.contains("Dana (tracker-share-1-aaaaa-aaaaa…)"),
        "{error}"
    );
    assert!(error.contains("Dana (tracker-share-1-"), "{error}");
    assert_eq!(assignee(home, "WOR-3"), serde_json::Value::Null);
    assert_eq!(assignee(home, "WOR-1"), mine);

    // Across projects, two people share the name.
    let error = failure(home, &["list", "--all-projects", "--for", "dana"], 4);
    assert!(error.contains("ambiguous"), "{error}");
}

#[test]
fn an_unknown_person_is_not_found_and_changes_nothing() {
    let temp = shared();
    let home = temp.path();
    let error = failure(home, &["assign", "WOR-3", "zed"], 3);
    assert!(
        error.contains("no person \"zed\" in project Work"),
        "{error}"
    );
    // A person of another project is not one of this project's people.
    success(home, &["add", "Weed", "--project", "Garden"]);
    let lee = code(0xff).share_code_letters();
    let error = failure(home, &["assign", "GAR-1", &lee[..6]], 3);
    assert!(error.contains("in project Garden"), "{error}");
    // In Garden, the name means Garden's Dana, who has no tasks yet.
    assert_eq!(
        success(home, &["next", "--project", "Garden", "--for", "Dana"]),
        ""
    );
    // One unknown task or person among several leaves all of them unchanged.
    success(home, &["add", "Personal"]);
    let error = failure(home, &["assign", "WOR-3", "INBOX-1", "dana"], 3);
    assert!(error.contains("Inbox, which is not shared"), "{error}");
    assert_eq!(assignee(home, "WOR-3"), serde_json::Value::Null);
    failure(home, &["assign", "WOR-3", "WOR-99", "dana"], 3);
    assert_eq!(assignee(home, "WOR-3"), serde_json::Value::Null);
}

#[test]
fn several_tasks_are_assigned_and_unassigned_at_once() {
    let temp = shared();
    let home = temp.path();
    assert_eq!(
        success(home, &["assign", "WOR-1", "WOR-3", "Dana"]),
        "assigned WOR-1 to Dana\nassigned WOR-3 to Dana\n"
    );
    assert_eq!(assignee(home, "WOR-3"), DANA.to_string());
    assert_eq!(
        success(home, &["unassign", "WOR-1", "WOR-3"]),
        "unassigned WOR-1\nunassigned WOR-3\n"
    );
    assert_eq!(assignee(home, "WOR-1"), serde_json::Value::Null);
    failure(home, &["assign", "WOR-1"], 2);
    failure(home, &["unassign"], 2);
}

#[test]
fn add_for_a_person_assigns_the_new_task() {
    let temp = shared();
    let home = temp.path();
    assert_eq!(
        success(
            home,
            &[
                "add",
                "Cut the trailer",
                "--project",
                "Work",
                "--for",
                "dana"
            ]
        ),
        "added WOR-5 (assigned to Dana)\n"
    );
    assert_eq!(assignee(home, "WOR-5"), DANA.to_string());
    failure(
        home,
        &["add", "Nobody", "--project", "Work", "--for", "zed"],
        3,
    );
    assert_eq!(
        success(home, &["list", "--project", "Work"])
            .lines()
            .count(),
        5
    );
}

// The commands exist before sharing does: in a personal project the one
// person is me (AC-50), and the next list is unchanged until I assign (AC-51).
#[test]
fn in_a_personal_project_i_can_assign_to_myself() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    success(home, &["add", "First"]);
    success(home, &["add", "Second"]);
    assert_eq!(success(home, &["next"]), "INBOX-1 First\nINBOX-2 Second\n");
    assert_eq!(
        success(home, &["next", "--everyone"]),
        success(home, &["next"])
    );
    assert_eq!(
        success(home, &["assign", "INBOX-2", "me"]),
        "assigned INBOX-2 to me\n"
    );
    assert_eq!(
        success(home, &["next"]),
        "INBOX-1 First\nINBOX-2 Second [assigned to me]\n"
    );
    assert_eq!(
        success(home, &["next", "--for", "me"]),
        "INBOX-2 Second [assigned to me]\n"
    );
    let error = failure(home, &["assign", "INBOX-1", "dana"], 3);
    assert!(error.contains("its only person is me"), "{error}");
    success(home, &["add", "Third", "--for", "ME"]);
    assert_eq!(success(home, &["list", "--for", "me"]).lines().count(), 2);
}

// Adopting an account in the store alone emits no op, so a task assigned to the
// local account before stays mine by the store's set of former IDs. (Sync's
// adoption also reassigns such tasks, for the account's other devices.)
#[test]
fn tasks_assigned_before_adopting_an_account_stay_mine() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    success(home, &["add", "Before"]);
    success(home, &["add", "Theirs"]);
    success(home, &["assign", "INBOX-1", "me"]);
    let former = assignee(home, "INBOX-1");
    let person = AccountId::from_bytes([77; 16]);
    {
        let mut store =
            tracker_store::Store::open(home.join("tracker.sqlite3")).expect("store should open");
        let write = store.begin_write().expect("write");
        write.adopt_account(person).expect("adopt");
        write.commit().expect("commit");
    }
    success(home, &["assign", "INBOX-2", "me"]);
    assert_eq!(assignee(home, "INBOX-1"), former);
    assert_eq!(assignee(home, "INBOX-2"), person.to_string());

    assert_eq!(
        success(home, &["next"]),
        "INBOX-1 Before [assigned to me]\nINBOX-2 Theirs [assigned to me]\n"
    );
    assert_eq!(
        success(home, &["next", "--for", "me"]),
        success(home, &["next"])
    );
    assert_eq!(success(home, &["list", "--for", "me"]).lines().count(), 2);
    assert!(success(home, &["view", "INBOX-1"]).contains("Assigned to:        me\n"));
}
