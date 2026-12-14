use std::process::{Command, Output};

fn run_with_log_level(level: Option<&str>) -> std::io::Result<Output> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tracker"));
    command.env_remove("TRACKER_LOG");
    if let Some(level) = level {
        command.env("TRACKER_LOG", level);
    }
    command.output()
}

#[test]
fn logging_is_quiet_by_default() {
    let output = run_with_log_level(None).expect("tracker binary should run");

    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .expect("help should be UTF-8")
            .contains("Usage:")
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn debug_logging_requires_debug_setting() {
    let output = run_with_log_level(Some("debug")).expect("tracker binary should run");
    let stderr = String::from_utf8(output.stderr).expect("log output should be UTF-8");

    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .expect("help should be UTF-8")
            .contains("Usage:")
    );
    assert!(stderr.contains("DEBUG"));
    assert!(stderr.contains("tracker logging initialized"));
}
