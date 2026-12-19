#![allow(clippy::expect_used)]

use std::process::{Command, Output};

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .output()
        .expect("tracker should run")
}

#[test]
fn config_show_get_set_and_validation_work() {
    let temp = tempfile::tempdir().expect("temp directory");
    let show = run(temp.path(), &["config", "show"]);
    assert!(show.status.success());
    assert!(String::from_utf8_lossy(&show.stdout).contains("schema_version = 1"));

    let set = run(temp.path(), &["config", "set", "schema_version", "1"]);
    assert!(set.status.success());
    assert_eq!(
        run(temp.path(), &["config", "get", "schema_version"])
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        run(temp.path(), &["config", "get", "unknown"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run(temp.path(), &["config", "set", "unknown", "x"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run(temp.path(), &["config", "set", "schema_version", "2"])
            .status
            .code(),
        Some(2)
    );

    let file = temp.path().join("config.toml");
    let text = std::fs::read_to_string(file).expect("config should exist");
    assert!(text.contains("schema_version = 1"));
}

#[test]
fn default_project_controls_where_add_captures_tasks() {
    let temp = tempfile::tempdir().expect("temp directory");
    let created = run(temp.path(), &["project", "add", "contextus"]);
    assert!(created.status.success());
    let configured = run(
        temp.path(),
        &["config", "set", "default_project", "contextus"],
    );
    assert!(
        configured.status.success(),
        "{}",
        String::from_utf8_lossy(&configured.stderr)
    );

    let added = run(temp.path(), &["add", "Uses the configured project"]);
    assert!(added.status.success());
    let state: serde_json::Value = serde_json::from_slice(&run(temp.path(), &["export"]).stdout)
        .expect("state should be JSON");
    let contextus = state["projects"]
        .as_array()
        .expect("projects")
        .iter()
        .find(|project| project["name"] == "contextus")
        .expect("contextus project");
    assert_eq!(state["tasks"][0]["project"], contextus["id"]);
    assert_eq!(
        run(temp.path(), &["config", "get", "default_project"]).stdout,
        b"contextus\n"
    );

    let configured_by_uuid = run(
        temp.path(),
        &[
            "config",
            "set",
            "default_project",
            contextus["id"].as_str().expect("project ID"),
        ],
    );
    assert!(configured_by_uuid.status.success());
    assert_eq!(
        run(temp.path(), &["config", "get", "default_project"]).stdout,
        b"contextus\n"
    );

    let config_path = temp.path().join("config.toml");
    let legacy = format!(
        "schema_version = 1\ndefault_project = \"{}\"\n",
        contextus["id"].as_str().expect("project ID")
    );
    std::fs::write(&config_path, legacy).expect("write legacy UUID config");
    assert_eq!(
        run(temp.path(), &["config", "get", "default_project"]).stdout,
        b"contextus\n"
    );
    assert!(
        std::fs::read_to_string(config_path)
            .expect("read migrated config")
            .contains("default_project = \"contextus\"")
    );
}

#[test]
fn invalid_editor_changes_are_rejected_and_rolled_back() {
    let temp = tempfile::tempdir().expect("temp directory");
    let editor = temp.path().join("editor.sh");
    std::fs::write(
        &editor,
        "#!/bin/sh\nprintf 'schema_version = 2\\n' > \"$1\"\n",
    )
    .expect("editor script");
    use std::os::unix::fs::PermissionsExt as _;
    let mut permissions = std::fs::metadata(&editor)
        .expect("editor metadata")
        .permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(&editor, permissions).expect("editor permissions");

    let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["config", "edit"])
        .env("TRACKER_HOME", temp.path())
        .env("EDITOR", &editor)
        .output()
        .expect("config edit should run");
    assert_eq!(output.status.code(), Some(2));
    assert!(!temp.path().join("config.toml").exists());
    let show = run(temp.path(), &["config", "show"]);
    assert!(show.status.success());
    assert!(String::from_utf8_lossy(&show.stdout).contains("schema_version = 1"));
}

#[test]
fn sync_poll_seconds_defaults_to_300_and_is_bounded() {
    let temp = tempfile::tempdir().expect("temp directory");
    let get = |home: &std::path::Path| {
        String::from_utf8(run(home, &["config", "get", "sync_poll_seconds"]).stdout).expect("UTF-8")
    };
    assert_eq!(get(temp.path()).trim(), "300");

    assert!(
        run(temp.path(), &["config", "set", "sync_poll_seconds", "15"])
            .status
            .success()
    );
    assert_eq!(get(temp.path()).trim(), "15");
    for bad in ["14", "86401", "soon"] {
        let set = run(temp.path(), &["config", "set", "sync_poll_seconds", bad]);
        assert_eq!(set.status.code(), Some(2), "{bad}");
    }
    assert!(
        run(
            temp.path(),
            &["config", "set", "sync_poll_seconds", "86400"]
        )
        .status
        .success()
    );

    std::fs::write(
        temp.path().join("config.toml"),
        "schema_version = 1\nsync_poll_seconds = 5\n",
    )
    .expect("write config");
    assert!(
        !run(temp.path(), &["config", "show"]).status.success(),
        "a bad file is refused"
    );
}

#[test]
fn a_default_project_that_no_longer_exists_can_still_be_seen_and_changed() {
    let temp = tempfile::tempdir().expect("temp directory");
    assert!(run(temp.path(), &["add", "first"]).status.success());
    std::fs::write(
        temp.path().join("config.toml"),
        "schema_version = 1\ndefault_project = \"gone\"\n",
    )
    .expect("write config");

    let show = run(temp.path(), &["config", "show"]);
    assert!(
        show.status.success(),
        "{}",
        String::from_utf8_lossy(&show.stderr)
    );
    assert!(String::from_utf8_lossy(&show.stdout).contains("default_project = gone"));
    let get = run(temp.path(), &["config", "get", "default_project"]);
    assert_eq!(String::from_utf8_lossy(&get.stdout).trim(), "gone");

    let add = run(temp.path(), &["add", "where does it go"]);
    assert_eq!(add.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&add.stderr);
    assert!(
        stderr.contains("default project") && stderr.contains("tracker config set default_project"),
        "{stderr}"
    );

    let set = run(temp.path(), &["config", "set", "default_project", "Inbox"]);
    assert!(
        set.status.success(),
        "{}",
        String::from_utf8_lossy(&set.stderr)
    );
    assert!(
        run(temp.path(), &["add", "goes to the Inbox"])
            .status
            .success()
    );
}

#[test]
fn the_inbox_can_be_the_default_project_on_a_new_store() {
    let temp = tempfile::tempdir().expect("temp directory");
    let set = run(temp.path(), &["config", "set", "default_project", "Inbox"]);
    assert!(
        set.status.success(),
        "{}",
        String::from_utf8_lossy(&set.stderr)
    );
    let get = run(temp.path(), &["config", "get", "default_project"]);
    assert_eq!(String::from_utf8_lossy(&get.stdout), "Inbox\n");
    let added = run(temp.path(), &["add", "first"]);
    assert_eq!(String::from_utf8_lossy(&added.stdout), "added INBOX-1\n");
}
