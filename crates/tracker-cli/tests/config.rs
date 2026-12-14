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
