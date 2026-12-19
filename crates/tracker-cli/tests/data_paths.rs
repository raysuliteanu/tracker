//! Config and data in separate directories (TRK-126), found without
//! `TRACKER_HOME`, which `.cargo/config.toml` sets for every other test.

#![allow(clippy::expect_used)]

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// Runs tracker with `home` as the user's home directory and only `vars`
/// from the XDG variables.
fn run(home: &Path, vars: &[(&str, &Path)], args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tracker"));
    command
        .args(args)
        .env("HOME", home)
        .env_remove("TRACKER_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME");
    for (name, value) in vars {
        command.env(name, value);
    }
    command.output().expect("tracker should run")
}

fn paths(home: &Path, vars: &[(&str, &Path)]) -> (PathBuf, PathBuf) {
    let output = run(home, vars, &["--json", "config", "path"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    let data = &json["result"]["data"];
    (
        PathBuf::from(data["config"].as_str().expect("config")),
        PathBuf::from(data["database"].as_str().expect("database")),
    )
}

/// The platform's default data directory under `home`.
fn default_data(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/tracker")
    } else {
        home.join(".local/share/tracker")
    }
}

#[test]
fn config_and_data_are_found_in_their_own_directories() {
    let temp = tempfile::tempdir().expect("home");
    let home = temp.path();
    let (config, database) = paths(home, &[]);
    assert_eq!(database, default_data(home).join("tracker.sqlite3"));
    if cfg!(target_os = "macos") {
        assert_eq!(config, default_data(home).join("config.toml"));
    } else {
        assert_eq!(config, home.join(".config/tracker/config.toml"));
    }

    // A config in ~/.config is used on every platform, and can move the data.
    let shared = home.join(".config/tracker/config.toml");
    std::fs::create_dir_all(shared.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &shared,
        "schema_version = 1\ndata_dir = \"~/tracker-data\"\n",
    )
    .expect("write");
    assert_eq!(
        paths(home, &[]),
        (shared, home.join("tracker-data/tracker.sqlite3"))
    );

    let added = run(home, &[], &["add", "a task"]);
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    assert!(home.join("tracker-data/tracker.sqlite3").exists());
    assert!(!default_data(home).join("tracker.sqlite3").exists());
}

#[test]
fn a_config_kept_with_the_data_by_older_versions_moves_to_the_config_directory() {
    let temp = tempfile::tempdir().expect("home");
    let home = temp.path();
    let config_home = home.join("cfg");
    let legacy = default_data(home).join("config.toml");
    std::fs::create_dir_all(legacy.parent().expect("parent")).expect("mkdir");
    std::fs::write(&legacy, "schema_version = 1\nsync_poll_seconds = 60\n").expect("write");

    let output = run(
        home,
        &[("XDG_CONFIG_HOME", &config_home)],
        &["config", "get", "sync_poll_seconds"],
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "60\n");
    assert!(!legacy.exists());
    assert!(config_home.join("tracker/config.toml").exists());
}

#[test]
fn data_dir_is_edited_in_the_file_not_set() {
    let temp = tempfile::tempdir().expect("home");
    let output = run(
        temp.path(),
        &[],
        &["config", "set", "data_dir", "/elsewhere"],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("config.toml"));
}
