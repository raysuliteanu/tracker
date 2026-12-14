use std::process::Command;

#[test]
fn config_path_prints_config_and_database_paths() {
    let temp = tempfile::tempdir().expect("temp directory");
    let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["config", "path"])
        .env("TRACKER_HOME", temp.path())
        .output()
        .expect("tracker binary should run");
    let stdout = String::from_utf8(output.stdout).expect("output should be UTF-8");

    assert!(output.status.success());
    assert!(stdout.contains(&format!("config: {}/config.toml", temp.path().display())));
    assert!(stdout.contains(&format!(
        "database: {}/tracker.sqlite3",
        temp.path().display()
    )));
}
