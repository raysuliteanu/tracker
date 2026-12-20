//! `tracker tui` and `tracker-tui` start the TUI, which needs a terminal
//! (M3-B.1). Tests run without one, so they check that refusal and the
//! commands' help; the TUI itself is tested in tracker-tui.

#![cfg(feature = "tui")]
#![allow(clippy::expect_used)]

use std::process::{Command, Output, Stdio};

fn run(binary: &str, args: &[&str]) -> Output {
    let home = tempfile::tempdir().expect("home");
    Command::new(binary)
        .args(args)
        .env("TRACKER_HOME", home.path())
        .stdin(Stdio::null())
        .output()
        .expect("binary should run")
}

#[test]
fn both_commands_refuse_to_run_without_a_terminal() {
    for output in [
        run(env!("CARGO_BIN_EXE_tracker"), &["tui"]),
        run(env!("CARGO_BIN_EXE_tracker-tui"), &[]),
    ] {
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("the TUI needs a terminal"), "{stderr}");
    }
}

#[test]
fn tracker_tui_has_help_and_version_and_no_other_arguments() {
    let help = run(env!("CARGO_BIN_EXE_tracker-tui"), &["--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("same as `tracker tui`"));

    let version = run(env!("CARGO_BIN_EXE_tracker-tui"), &["--version"]);
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).starts_with("tracker-tui "));

    let other = run(env!("CARGO_BIN_EXE_tracker-tui"), &["add", "x"]);
    assert_eq!(other.status.code(), Some(2));
}

#[test]
fn tracker_help_lists_tui() {
    let help = run(env!("CARGO_BIN_EXE_tracker"), &["help"]);
    assert!(String::from_utf8_lossy(&help.stdout).contains("tui"));
}
