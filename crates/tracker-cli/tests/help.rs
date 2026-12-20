#![allow(clippy::expect_used)]

use std::process::{Command, Output};

fn help(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .output()
        .expect("tracker help should run")
}

#[test]
fn assert_cmd_runs_the_binary() {
    let mut command =
        assert_cmd::Command::cargo_bin("tracker").expect("tracker binary should exist");
    command.arg("--help").assert().success();
}

#[test]
fn bare_tracker_matches_help_subcommand() {
    let bare = help(&[]);
    let help = help(&["help"]);

    assert!(bare.status.success());
    assert!(help.status.success());
    assert_eq!(bare.stdout, help.stdout);
    assert_eq!(bare.stderr, help.stderr);
}

#[test]
fn version_subcommand_prints_package_version_and_commit() {
    let output = help(&["version"]);
    assert!(
        output.status.success(),
        "version failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("version should be UTF-8");
    let prefix = format!("tracker {} (", env!("CARGO_PKG_VERSION"));
    let sha = stdout
        .strip_suffix('\n')
        .and_then(|line| line.strip_prefix(&prefix))
        .and_then(|line| line.strip_suffix(')'))
        .expect("version output should include a commit SHA");
    assert_eq!(sha.len(), 7);
    assert!(sha.bytes().all(|byte| byte.is_ascii_hexdigit()));
}

#[test]
fn top_level_and_per_command_help_work() {
    for args in [
        &["help"][..],
        &["help", "add"][..],
        &["add", "--help"][..],
        &["done", "--help"][..],
        &["dep", "add", "--help"][..],
        &["dep", "list", "--help"][..],
        &["move", "--help"][..],
        &["next", "--help"][..],
        &["list", "--help"][..],
        &["project", "add", "--help"][..],
        &["config", "set", "--help"][..],
        &["completions", "--help"][..],
        &["export", "--help"][..],
    ] {
        let output = help(args);
        assert!(
            output.status.success(),
            "{} failed: {:?}",
            args.join(" "),
            output
        );
        let stdout = String::from_utf8(output.stdout).expect("help should be UTF-8");
        assert!(stdout.contains("Usage:"), "{} lacked usage", args.join(" "));
    }
}

#[test]
fn a_command_that_does_not_use_the_store_leaves_an_older_one_unchanged() {
    let home = tempfile::tempdir().expect("home");
    let database = home.path().join("tracker.sqlite3");
    // A store that an older release can open, made the way the store's own
    // migration test makes one, so a migration would succeed if attempted.
    let store = tracker_store::Store::open(&database).expect("store");
    store
        .connection()
        .execute_batch(
            "DROP TABLE op_entities;
             DROP TABLE sync_enrollment;
             DROP TABLE sync_streams;
             DROP TABLE sync_keyring;
             DROP TABLE sync_rejected;
             DROP TABLE sync_quarantine;
             DROP TABLE accepted_future;
             DROP TABLE sync_status;
             CREATE TABLE sync_state (stream TEXT PRIMARY KEY);
             CREATE TABLE outbox_old AS SELECT op_id, created_at FROM outbox;
             DROP TABLE outbox;
             ALTER TABLE outbox_old RENAME TO outbox;
             PRAGMA user_version = 11;",
        )
        .expect("store should look like version 11");
    drop(store);

    let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .arg("version")
        .env("TRACKER_HOME", home.path())
        .output()
        .expect("tracker should run");

    assert!(output.status.success());
    let connection = rusqlite::Connection::open(&database).expect("open");
    let version: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("version");
    assert_eq!(
        version, 11,
        "a command that does not use the store must not migrate it"
    );
}

/// The names in a help page's "Commands:" section, in order, without clap's
/// own `help`.
fn command_names(args: &[&str]) -> Vec<String> {
    let output = help(args);
    let stdout = String::from_utf8(output.stdout).expect("help should be UTF-8");
    stdout
        .lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| *name != "help")
        .map(str::to_owned)
        .collect()
}

/// TRK-173: commands are listed alphabetically, at every level.
#[test]
fn help_lists_commands_alphabetically() {
    let mut groups = vec![
        vec!["--help"],
        vec!["project", "--help"],
        vec!["dep", "--help"],
    ];
    groups.extend([vec!["config", "--help"], vec!["admin", "--help"]]);
    #[cfg(feature = "sync")]
    groups.extend([vec!["sync", "--help"], vec!["daemon", "--help"]]);
    for args in groups {
        let names = command_names(&args);
        assert!(!names.is_empty(), "{args:?}: {names:?}");
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted, "{args:?}");
    }
}
