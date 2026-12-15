#![allow(clippy::expect_used)]

use std::process::{Child, Command, Stdio};

use tracker_store::Store;

fn spawn(home: &std::path::Path, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("tracker should start")
}

#[test]
fn concurrent_first_commands_share_one_inbox_and_keep_every_task() {
    for _ in 0..10 {
        let home = tempfile::tempdir().expect("home directory");
        let children: Vec<_> = ["a", "b", "c", "d", "e", "f"]
            .iter()
            .map(|title| spawn(home.path(), &["add", title]))
            .collect();
        for child in children {
            let output = child.wait_with_output().expect("tracker should finish");
            assert!(
                output.status.success(),
                "add failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        let store = Store::open(home.path().join("tracker.sqlite3")).expect("store should open");
        let view = store.load_view().expect("view should load");
        assert_eq!(view.projects.len(), 1, "duplicate Inbox");
        assert_eq!(view.tasks.len(), 6);
        for table in ["account", "device"] {
            let count: i64 = store
                .connection()
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("identity table should be readable");
            assert_eq!(count, 1, "duplicate {table}");
        }
    }
}

#[test]
fn concurrent_completions_of_one_task_succeed_once() {
    for _ in 0..10 {
        let home = tempfile::tempdir().expect("home directory");
        let added = spawn(home.path(), &["add", "Habit", "--recur", "daily"])
            .wait_with_output()
            .expect("add should finish");
        let id = String::from_utf8(added.stdout).expect("UTF-8 output");
        let id = id
            .trim()
            .strip_prefix("added ")
            .expect("task ID")
            .to_owned();

        let children: Vec<_> = (0..4).map(|_| spawn(home.path(), &["done", &id])).collect();
        let mut codes: Vec<_> = children
            .into_iter()
            .map(|child| {
                child
                    .wait_with_output()
                    .expect("done should finish")
                    .status
                    .code()
            })
            .collect();
        codes.sort_unstable();

        assert_eq!(codes, [Some(0), Some(4), Some(4), Some(4)]);
    }
}
