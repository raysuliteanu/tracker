//! A reader that stops early, as `tracker list | head` does, ends the command
//! quietly, as it ends `cat` (TRK-102).

#![allow(clippy::expect_used)]

use std::process::{Command, Stdio};

fn with_closed_stdout(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("tracker should run");
    // Close the reading end before tracker writes anything.
    drop(child.stdout.take());
    child.wait_with_output().expect("tracker should finish")
}

#[test]
fn a_closed_pipe_ends_every_kind_of_output_quietly() {
    let home = tempfile::tempdir().expect("home");
    for n in 0..50 {
        let added = Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(["add", &format!("task {n}")])
            .env("TRACKER_HOME", home.path())
            .output()
            .expect("add");
        assert!(added.status.success());
    }

    for args in [
        &["list"][..],
        &["--json", "list"][..],
        &["completions", "zsh"][..],
        &["view", "INBOX-1"][..],
    ] {
        let output = with_closed_stdout(home.path(), args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
        assert!(stderr.is_empty(), "{args:?} printed: {stderr}");
        assert_eq!(output.status.code(), Some(141), "{args:?}");
    }
}
