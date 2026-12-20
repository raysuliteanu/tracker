//! A build without the `tui` feature has no TUI command (ADR 0012).

#![cfg(not(feature = "tui"))]
#![allow(clippy::expect_used)]

use std::process::Command;

#[test]
fn tui_command_is_absent() {
    let home = tempfile::tempdir().expect("home");
    let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .arg("tui")
        .env("TRACKER_HOME", home.path())
        .output()
        .expect("tracker should run");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unrecognized subcommand"));
}
