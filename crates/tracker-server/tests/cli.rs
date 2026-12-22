//! The tracker-server command line: help, and plain errors.

#![allow(clippy::expect_used)]

use std::process::{Command, Output};

/// Runs the server binary with no settings in the environment.
fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker-server"))
        .args(args)
        .env_clear()
        .output()
        .expect("tracker-server should run")
}

#[test]
fn help_prints_the_commands_and_settings_without_any_set() {
    for flag in ["help", "--help", "-h"] {
        let output = run(&[flag]);
        assert!(
            output.status.success(),
            "{flag}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let help = String::from_utf8_lossy(&output.stdout);
        for expected in [
            "Usage: tracker-server [serve | add-invite | help]",
            "TRACKER_SERVER_ORIGIN",
            "TRACKER_SERVER_ADDRESS",
            "TRACKER_SERVER_DATABASE",
            "TRACKER_SERVER_INVITE_REQUIRED",
            "TRACKER_SERVER_MAX_OP_BYTES",
            "TRACKER_SERVER_MAX_PROJECT_BYTES",
            "TRACKER_SERVER_TRUSTED_PROXIES",
        ] {
            assert!(
                help.contains(expected),
                "{flag}: {expected} missing from\n{help}"
            );
        }
    }
}

#[test]
fn errors_are_plain_and_point_to_help() {
    let unknown = run(&["frobnicate"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&unknown.stderr),
        "error: unknown command \"frobnicate\"; run tracker-server help\n"
    );

    let unset = run(&["serve"]);
    assert_eq!(unset.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&unset.stderr);
    assert!(
        stderr.starts_with("error: set TRACKER_SERVER_ORIGIN"),
        "{stderr}"
    );
    assert!(!stderr.contains("\\\""), "not Debug-quoted: {stderr}");
}
