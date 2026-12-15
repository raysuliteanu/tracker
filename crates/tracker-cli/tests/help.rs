#![allow(clippy::expect_used)]

use std::process::{Command, Output};

fn help(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .output()
        .expect("tracker help should run")
}

#[test]
fn assert_cmd_runs_the_binary() {
    let mut command =
        assert_cmd::Command::cargo_bin("tracker").expect("tracker binary should exist");
    command.arg("--help").assert().success();
}

#[test]
fn bare_tracker_matches_help_subcommand() {
    let bare = help(&[]);
    let help = help(&["help"]);

    assert!(bare.status.success());
    assert!(help.status.success());
    assert_eq!(bare.stdout, help.stdout);
    assert_eq!(bare.stderr, help.stderr);
}

#[test]
fn version_subcommand_prints_package_version_and_commit() {
    let output = help(&["version"]);
    assert!(
        output.status.success(),
        "version failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("version should be UTF-8");
    let prefix = format!("tracker {} (", env!("CARGO_PKG_VERSION"));
    let sha = stdout
        .strip_suffix('\n')
        .and_then(|line| line.strip_prefix(&prefix))
        .and_then(|line| line.strip_suffix(')'))
        .expect("version output should include a commit SHA");
    assert_eq!(sha.len(), 7);
    assert!(sha.bytes().all(|byte| byte.is_ascii_hexdigit()));
}

#[test]
fn top_level_and_per_command_help_work() {
    for args in [
        &["help"][..],
        &["help", "add"][..],
        &["add", "--help"][..],
        &["done", "--help"][..],
        &["dep", "add", "--help"][..],
        &["dep", "list", "--help"][..],
        &["move", "--help"][..],
        &["next", "--help"][..],
        &["list", "--help"][..],
        &["project", "add", "--help"][..],
        &["config", "set", "--help"][..],
        &["completions", "--help"][..],
        &["export", "--help"][..],
    ] {
        let output = help(args);
        assert!(
            output.status.success(),
            "{} failed: {:?}",
            args.join(" "),
            output
        );
        let stdout = String::from_utf8(output.stdout).expect("help should be UTF-8");
        assert!(stdout.contains("Usage:"), "{} lacked usage", args.join(" "));
    }
}
