#![allow(clippy::expect_used)]

use std::{fs, path::Path, process::Command};

use serde_json::Value;
use tracker_store::Store;

const M0_LOG: &str = include_str!("fixtures/replay/m0.log.json");
const M0_STATE: &str = include_str!("fixtures/replay/m0.state.json");
const M1_LOG: &str = include_str!("fixtures/replay/m1.log.json");
const M1_STATE: &str = include_str!("fixtures/replay/m1.state.json");

fn tracker(home: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .env("TRACKER_HOME", home)
        .args(args)
        .output()
        .expect("tracker should run");
    assert!(
        output.status.success(),
        "{} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn assert_replay(home: &Path, log: &str, state: &str) {
    let expected_log: Value = serde_json::from_str(log).expect("fixture log should parse");
    let expected_state: Value = serde_json::from_str(state).expect("fixture state should parse");
    let export = |args: &[&str]| {
        serde_json::from_slice::<Value>(&tracker(home, args)).expect("export should parse")
    };
    assert_eq!(export(&["export", "--format", "log"]), expected_log);
    assert_eq!(export(&["export"]), expected_state);

    let load_view = || {
        Store::open(home.join("tracker.sqlite3"))
            .expect("replay store should open")
            .load_view()
            .expect("full replay view should load")
    };
    let before = load_view();
    tracker(home, &["admin", "rebuild"]);
    assert_eq!(load_view(), before);
    assert_eq!(export(&["export"]), expected_state);
    assert_eq!(export(&["export", "--format", "log"]), expected_log);
}

#[test]
fn historical_logs_replay_and_rebuild() {
    for (log, state) in [(M0_LOG, M0_STATE), (M1_LOG, M1_STATE)] {
        let home = tempfile::tempdir().expect("replay home");
        let path = home.path().join("log.json");
        fs::write(&path, log).expect("fixture log should be written");
        tracker(home.path(), &["import", path.to_str().expect("UTF-8 path")]);
        assert_replay(home.path(), log, state);
    }
}

#[test]
fn m0_database_migrates_and_rebuilds() {
    let home = tempfile::tempdir().expect("migration home");
    fs::write(
        home.path().join("tracker.sqlite3"),
        include_bytes!("fixtures/replay/m0.sqlite3"),
    )
    .expect("fixture database should be written");
    let results = tracker(home.path(), &["find", "Synthetic note"]);
    assert!(String::from_utf8_lossy(&results).contains("M0 revised capture"));
    assert_replay(home.path(), M0_LOG, M0_STATE);
}
