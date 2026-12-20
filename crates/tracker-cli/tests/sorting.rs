//! find and list order tasks by name by default (TRK-152).
#![allow(clippy::expect_used)]

use std::process::{Command, Output};

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .output()
        .expect("tracker should run")
}

fn names(output: &Output) -> Vec<String> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.split_whitespace().next().expect("name").to_owned())
        .collect()
}

/// Ten Inbox tasks, then one in project AAA: oldest first is INBOX-1 to
/// INBOX-10, then AAA-1; by name, AAA-1 comes first and INBOX-10 after INBOX-9.
fn store() -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("temp directory");
    for n in 1..=10 {
        assert!(
            run(temp.path(), &["add", &format!("item {n}")])
                .status
                .success()
        );
    }
    assert!(
        run(temp.path(), &["project", "add", "alpha", "--key", "AAA"])
            .status
            .success()
    );
    assert!(
        run(temp.path(), &["add", "item a", "--project", "AAA"])
            .status
            .success()
    );
    temp
}

fn by_name() -> Vec<String> {
    let mut expected = vec!["AAA-1".to_owned()];
    expected.extend((1..=10).map(|n| format!("INBOX-{n}")));
    expected
}

#[test]
fn find_and_list_sort_by_name_by_default() {
    let temp = store();
    assert_eq!(names(&run(temp.path(), &["find", "item"])), by_name());
    assert_eq!(names(&run(temp.path(), &["list"])), by_name());

    let json: serde_json::Value =
        serde_json::from_slice(&run(temp.path(), &["--json", "find", "item"]).stdout)
            .expect("JSON");
    let json_names: Vec<_> = json["result"]["data"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|task| task["name"].as_str().expect("name").to_owned())
        .collect();
    assert_eq!(json_names, by_name());
}

#[test]
fn sort_and_reverse_still_choose_the_order() {
    let temp = store();
    let mut oldest_first: Vec<_> = (1..=10).map(|n| format!("INBOX-{n}")).collect();
    oldest_first.push("AAA-1".to_owned());
    assert_eq!(
        names(&run(temp.path(), &["list", "--sort", "created"])),
        oldest_first
    );
    assert_eq!(
        names(&run(temp.path(), &["find", "item", "--sort", "created"])),
        oldest_first
    );
    let mut reversed = by_name();
    reversed.reverse();
    assert_eq!(
        names(&run(temp.path(), &["find", "item", "--reverse"])),
        reversed
    );
    assert_eq!(
        names(&run(temp.path(), &["list", "--sort", "name", "--reverse"])),
        reversed
    );
}
