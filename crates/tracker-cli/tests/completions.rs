#![allow(clippy::expect_used)]

use std::process::{Command, Stdio};

#[test]
fn generated_completion_scripts_parse_in_each_shell() {
    let temp = tempfile::tempdir().expect("temp directory");
    for shell in ["bash", "zsh", "fish"] {
        let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(["completions", shell])
            .stdin(Stdio::null())
            .output()
            .expect("completion generation should run");
        assert!(output.status.success());
        assert!(!output.stdout.is_empty());
        let script = temp.path().join(format!("tracker.{shell}"));
        std::fs::write(&script, output.stdout).expect("completion script should be written");

        let check = Command::new(shell)
            .arg("-n")
            .arg(&script)
            .output()
            .expect("shell should check completion script");
        assert!(
            check.status.success(),
            "{shell} rejected completion script: {}",
            String::from_utf8_lossy(&check.stderr)
        );
    }
}
