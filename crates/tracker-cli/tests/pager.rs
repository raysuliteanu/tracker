//! Long human-readable results go through a pager when stdout is a terminal
//! (TRK-69). `script` gives the command a terminal.

#![allow(clippy::expect_used)]

use std::{os::unix::fs::PermissionsExt as _, process::Command};

/// Runs tracker with a terminal as stdout, and returns what the terminal got.
fn in_terminal(home: &std::path::Path, pager: &str, args: &[&str]) -> String {
    let tracker = env!("CARGO_BIN_EXE_tracker");
    let mut command = Command::new("script");
    if cfg!(target_os = "macos") {
        command.args(["-q", "/dev/null", tracker]).args(args);
    } else {
        let line = std::iter::once(tracker)
            .chain(args.iter().copied())
            .collect::<Vec<_>>()
            .join(" ");
        command.args(["-qec", &line, "/dev/null"]);
    }
    let output = command
        .env("TRACKER_HOME", home)
        .env("TRACKER_PAGER", pager)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("script should run");
    String::from_utf8_lossy(&output.stdout).replace('\r', "")
}

fn fake_pager(dir: &std::path::Path) -> String {
    let path = dir.join("pager.sh");
    std::fs::write(&path, "#!/bin/sh\necho PAGER-START\ncat\necho PAGER-END\n")
        .expect("write pager");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path.display().to_string()
}

#[test]
fn results_on_a_terminal_go_through_the_pager_and_nothing_else_does() {
    let home = tempfile::tempdir().expect("home");
    for n in 0..3 {
        let added = Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(["add", &format!("task {n}")])
            .env("TRACKER_HOME", home.path())
            .output()
            .expect("add");
        assert!(added.status.success());
    }
    let pager = fake_pager(home.path());

    for args in [&["list"][..], &["next"][..], &["find", "task"][..]] {
        let shown = in_terminal(home.path(), &pager, args);
        let start = shown
            .find("PAGER-START")
            .unwrap_or_else(|| panic!("{args:?} was not paged: {shown}"));
        assert!(
            shown[start..].contains("task 1") && shown.contains("PAGER-END"),
            "{args:?}: {shown}"
        );
    }
    for args in [
        &["--no-pager", "list"][..],
        &["--json", "list"][..],
        &["view", "INBOX-1"][..],
    ] {
        let shown = in_terminal(home.path(), &pager, args);
        assert!(
            !shown.contains("PAGER-START"),
            "{args:?} was paged: {shown}"
        );
        assert!(shown.contains("task"), "{args:?}: {shown}");
    }
    // Not a terminal: piped output is never paged.
    let piped = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .arg("list")
        .env("TRACKER_HOME", home.path())
        .env("TRACKER_PAGER", &pager)
        .output()
        .expect("list");
    assert!(!String::from_utf8_lossy(&piped.stdout).contains("PAGER-START"));
    // A pager the reader quits at once is not an error.
    let quit = in_terminal(home.path(), "true", &["list"]);
    assert!(
        !quit.contains("error") && !quit.contains("panicked"),
        "{quit}"
    );
}
