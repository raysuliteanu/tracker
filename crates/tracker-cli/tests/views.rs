#![allow(clippy::expect_used)]

use std::process::{Command, Output};

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .output()
        .expect("tracker should run")
}

fn success(home: &std::path::Path, args: &[&str]) -> String {
    let output = run(home, args);
    assert!(
        output.status.success(),
        "{} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("stdout should be UTF-8")
}

#[test]
fn text_view_snapshots() {
    let temp = tempfile::tempdir().expect("temp directory");
    success(
        temp.path(),
        &[
            "add",
            "Needle high",
            "--priority",
            "high",
            "--label",
            "work",
            "--notes",
            "needle notes",
        ],
    );
    success(
        temp.path(),
        &[
            "add",
            "Other",
            "--priority",
            "low",
            "--notes",
            "needle in notes",
        ],
    );

    insta::with_settings!({
        filters => vec![
            (r"(?m)^[0-9a-f]{4,32} ", "[id] "),
            (r"(?m)^  Age: [0-9]+ \(0\)$", "  Age: [created] (0)"),
        ]
    }, {
        insta::assert_snapshot!("next", success(temp.path(), &["next"]));
        insta::assert_snapshot!("next_explain", success(temp.path(), &["next", "--explain"]));
        insta::assert_snapshot!(
            "list_combined",
            success(temp.path(), &["list", "--label", "work", "--status", "pending", "--priority", "high"])
        );
        insta::assert_snapshot!("find", success(temp.path(), &["find", "needle"]));
    });
}
