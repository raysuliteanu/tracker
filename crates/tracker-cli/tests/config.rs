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
