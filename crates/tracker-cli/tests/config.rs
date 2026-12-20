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
fn sync_poll_takes_a_duration_and_shows_its_largest_whole_unit() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    let get =
        || String::from_utf8(run(home, &["config", "get", "sync_poll"]).stdout).expect("UTF-8");
    assert_eq!(get(), "5m\n", "300 seconds by default");

    for (value, shown) in [
        ("15s", "15s"),
        ("90s", "90s"),
        ("120s", "2m"),
        ("10m", "10m"),
        ("60m", "1h"),
        ("2h", "2h"),
        ("1d", "1d"),
        ("24h", "1d"),
    ] {
        let set = run(home, &["config", "set", "sync_poll", value]);
        assert!(
            set.status.success(),
            "{value}: {}",
            String::from_utf8_lossy(&set.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&set.stdout),
            format!("{shown}\n"),
            "{value}"
        );
        assert_eq!(get(), format!("{shown}\n"), "{value}");
    }
    for bad in ["14s", "2d", "86401s", "300", "5", "1h30m", "5 m", "soon"] {
        let set = run(home, &["config", "set", "sync_poll", bad]);
        assert_eq!(set.status.code(), Some(2), "{bad}");
        assert!(
            String::from_utf8_lossy(&set.stderr).contains("5m"),
            "{bad}: shows an example"
        );
    }
    // The old key is a usage error that names the new one.
    let old = run(home, &["config", "set", "sync_poll_seconds", "600"]);
    assert_eq!(old.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&old.stderr).contains("sync_poll"));

    std::fs::write(
        home.join("config.toml"),
        "schema_version = 1\nsync_poll = \"5\"\n",
    )
    .expect("write config");
    assert!(
        !run(home, &["config", "show"]).status.success(),
        "a bad file is refused"
    );
}

#[test]
fn an_old_sync_poll_seconds_setting_is_read_then_rewritten_on_save() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path();
    let config = home.join("config.toml");
    std::fs::write(&config, "schema_version = 1\nsync_poll_seconds = 600\n").expect("write");

    let get = run(home, &["config", "get", "sync_poll"]);
    assert_eq!(String::from_utf8_lossy(&get.stdout), "10m\n");
    assert!(
        std::fs::read_to_string(&config)
            .expect("read")
            .contains("sync_poll_seconds"),
        "reading does not rewrite the file"
    );

    let set = run(home, &["config", "set", "date_format", "DD-MM-YYYY"]);
    assert!(
        set.status.success(),
        "{}",
        String::from_utf8_lossy(&set.stderr)
    );
    let text = std::fs::read_to_string(&config).expect("read");
    assert!(text.contains("sync_poll = \"10m\""), "{text}");
    assert!(!text.contains("sync_poll_seconds"), "{text}");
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

/// TRK-178: the TUI's colour settings.
#[test]
fn tui_theme_and_colors_are_set_and_checked() {
    let temp = tempfile::tempdir().expect("temp directory");
    let get = |key: &str| {
        String::from_utf8(run(temp.path(), &["config", "get", key]).stdout)
            .expect("UTF-8")
            .trim()
            .to_owned()
    };
    assert_eq!(get("tui_theme"), "auto");
    assert_eq!(get("tui_colors"), "");

    assert!(
        run(temp.path(), &["config", "set", "tui_theme", "light"])
            .status
            .success()
    );
    assert_eq!(get("tui_theme"), "light");
    let bad = run(temp.path(), &["config", "set", "tui_theme", "blue"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("auto, dark or light"));

    let set = run(
        temp.path(),
        &["config", "set", "tui_colors", "focus=#00AA00, active=Cyan"],
    );
    assert!(set.status.success());
    assert_eq!(get("tui_colors"), "active=cyan,focus=#00aa00");
    let bad = run(temp.path(), &["config", "set", "tui_colors", "active=puce"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(
        run(temp.path(), &["config", "set", "tui_colors", ""])
            .status
            .success()
    );
    assert_eq!(get("tui_colors"), "");
}
