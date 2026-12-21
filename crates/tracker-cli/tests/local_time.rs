//! Human-readable timestamps are in the local time zone, with the offset;
//! storage and JSON stay UTC (TRK-103).

#![allow(clippy::expect_used)]

use std::process::{Command, Output};

fn run(home: &std::path::Path, zone: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .env("TZ", zone)
        .output()
        .expect("tracker should run")
}

fn line<'a>(text: &'a str, label: &str) -> &'a str {
    text.lines()
        .find(|line| line.starts_with(label))
        .expect("line")
}

#[test]
fn view_and_warnings_show_local_time_with_its_offset() {
    let home = tempfile::tempdir().expect("home");
    run(home.path(), "UTC", &["add", "task"]);
    run(home.path(), "UTC", &["start", "INBOX-1"]);
    let pattern = |offset: &str| {
        regex_lite::Regex::new(&format!(r"^\d{{4}}-\d\d-\d\d \d\d:\d\d:\d\d \{offset}$"))
            .expect("regex")
    };

    for (zone, offset) in [("Asia/Kolkata", "+05:30"), ("UTC", "+00:00")] {
        let view =
            String::from_utf8(run(home.path(), zone, &["view", "INBOX-1"]).stdout).expect("UTF-8");
        for label in ["Created:", "Started:"] {
            let value = line(&view, label).trim_start_matches(label).trim_start();
            assert!(pattern(offset).is_match(value), "{zone} {label}{value}");
        }
        let warning =
            String::from_utf8(run(home.path(), zone, &["start", "INBOX-1"]).stderr).expect("UTF-8");
        assert!(warning.contains(offset), "{zone}: {warning}");
    }

    let json: serde_json::Value = serde_json::from_slice(
        &run(home.path(), "Asia/Kolkata", &["--json", "view", "INBOX-1"]).stdout,
    )
    .expect("JSON");
    assert!(
        json["result"]["data"]["created"].is_u64(),
        "JSON keeps UTC milliseconds"
    );
}
