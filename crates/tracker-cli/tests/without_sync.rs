//! A build without the `sync` feature is local-only (M2-F.9), and has no
//! `share` commands either, since sharing implies sync.

#![cfg(not(feature = "sync"))]
#![allow(clippy::expect_used)]

use std::process::Command;

#[test]
fn sync_daemon_and_share_commands_are_absent() {
    let home = tempfile::tempdir().expect("home");
    for command in ["sync", "daemon", "share"] {
        let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
            .arg(command)
            .env("TRACKER_HOME", home.path())
            .output()
            .expect("tracker should run");
        assert_eq!(output.status.code(), Some(2), "{command}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("unrecognized subcommand"));
    }
    let help = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .arg("help")
        .output()
        .expect("tracker should run");
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(!help.contains("sync") && !help.contains("daemon"), "{help}");
}
