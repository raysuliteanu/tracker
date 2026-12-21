//! Relative due dates and the date_format setting (TRK-131, TRK-132).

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
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8")
}

fn tomorrow() -> jiff::civil::Date {
    jiff::ZonedDateTime::now()
        .date()
        .tomorrow()
        .expect("tomorrow exists")
}

#[test]
fn relative_dates_are_resolved_and_shown_in_the_configured_format() {
    let temp = tempfile::tempdir().expect("home");
    let home = temp.path();
    let iso = tomorrow().to_string();

    assert_eq!(
        success(home, &["add", "soon", "--due", "tomorrow"]),
        format!("added INBOX-1 (due {iso})\n")
    );
    assert!(success(home, &["list"]).contains(&format!("due={iso}")));

    success(home, &["config", "set", "date_format", "DD-MM-YYYY"]);
    assert_eq!(
        success(home, &["config", "get", "date_format"]),
        "DD-MM-YYYY\n"
    );
    assert_eq!(
        success(home, &["add", "christmas", "--due", "25-12-2026"]),
        "added INBOX-2 (due 25-12-2026)\n"
    );
    assert_eq!(
        success(home, &["edit", "INBOX-2", "--due", "2026-12-24"]),
        "edited INBOX-2 (due 24-12-2026)\n"
    );
    assert!(success(home, &["list"]).contains("due=24-12-2026"));
    let view = success(home, &["view", "INBOX-2"]);
    assert!(view.contains("Due:                24-12-2026"), "{view}");
    let created =
        regex_lite::Regex::new(r"Created: +\d{2}-\d{2}-\d{4} \d{2}:\d{2}:\d{2}").expect("regex");
    assert!(
        created.is_match(&view),
        "timestamps use the format too: {view}"
    );
    let explain = success(home, &["next", "--explain"]);
    assert!(explain.contains("Due: 24-12-2026"), "{explain}");

    // JSON and storage stay ISO.
    let json: serde_json::Value =
        serde_json::from_str(&success(home, &["--json", "view", "INBOX-2"])).expect("json");
    assert_eq!(json["result"]["data"]["due"], "2026-12-24");
}

#[test]
fn bad_dates_and_formats_are_refused_plainly() {
    let temp = tempfile::tempdir().expect("home");
    let home = temp.path();
    for value in ["2026-12-31T10:00", "3x", "someday"] {
        let output = run(home, &["add", "x", "--due", value]);
        assert_eq!(output.status.code(), Some(2), "{value}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.starts_with(&format!(
                "error: invalid due date: \"{value}\" is not a date; use YYYY-MM-DD"
            )),
            "{stderr}"
        );
        assert!(
            !stderr.contains("parse due date"),
            "no internal label: {stderr}"
        );
    }
    let output = run(home, &["config", "set", "date_format", "DD/MM/YYYY"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("DD-MM-YYYY"));
}
