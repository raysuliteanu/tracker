//! `tracker doctor`: one line per check, exit code 1 only when a check
//! fails, and nothing written, even when other commands would fail.

#![allow(clippy::expect_used)]

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// The sync line of a store without sync: `skip` in a build without it.
const SYNC_OFF: &str = if cfg!(feature = "sync") { "ok" } else { "skip" };

fn doctor_in(home: &Path, dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .arg("doctor")
        .args(args)
        .current_dir(dir)
        .env("TRACKER_HOME", home)
        // The completions check looks under HOME: never the real one.
        .env("HOME", home)
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env("TRACKER_DAEMON", "off")
        // Only the tests of the project file look for one.
        .env("TRACKER_NO_PROJECT_FILE", "1")
        .output()
        .expect("tracker should run")
}

fn doctor(home: &Path, args: &[&str]) -> Output {
    doctor_in(home, home, args)
}

fn tracker(home: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .env("TRACKER_DAEMON", "off")
        .output()
        .expect("tracker should run");
    assert!(
        output.status.success(),
        "{}: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("UTF-8")
}

/// The JSON document, checked against the schema.
fn json(output: &Output) -> serde_json::Value {
    let schema: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../../docs/json-schema.json"))
            .expect("schema should be valid JSON");
    let validator = jsonschema::validator_for(&schema).expect("schema should compile");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    let errors: Vec<_> = validator
        .iter_errors(&value)
        .map(|error| error.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:?}: {value}");
    value
}

/// The status of the first check in `area`, from JSON output.
fn status<'a>(value: &'a serde_json::Value, area: &str) -> Option<&'a str> {
    checks(value)
        .iter()
        .find(|check| check["area"] == area)
        .map(|check| check["status"].as_str().expect("status"))
}

fn checks(value: &serde_json::Value) -> &Vec<serde_json::Value> {
    value["result"]["data"]["checks"]
        .as_array()
        .expect("checks")
}

/// Every file under `dir` and its bytes, except SQLite's `-wal` and `-shm`
/// files: a read-only connection to a store in WAL mode creates them when
/// they are missing, as the warning that commands print after they run does,
/// and cannot write to them.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![dir.to_owned()];
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(
                std::fs::read_dir(&path)
                    .expect("dir")
                    .map(|entry| entry.expect("entry").path()),
            );
        } else if !path.to_string_lossy().ends_with("-wal")
            && !path.to_string_lossy().ends_with("-shm")
        {
            files.insert(path.clone(), std::fs::read(&path).expect("file"));
        }
    }
    files
}

#[test]
fn a_new_installation_has_no_problems_and_gets_no_store() {
    let home = tempfile::tempdir().expect("home");

    let output = doctor(home.path(), &[]);

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let text = stdout(&output);
    let mut lines = text.lines();
    assert!(
        lines.next().expect("header").starts_with("Tracker "),
        "{text}"
    );
    assert!(text.contains("ok    store           "), "{text}");
    assert!(text.contains("no store yet"), "{text}");
    assert!(text.contains(&format!("{SYNC_OFF:<6}sync")), "{text}");
    assert_eq!(text.lines().last(), Some("No problems found."), "{text}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert!(
        files(home.path()).is_empty(),
        "doctor creates no store: {:?}",
        files(home.path()).keys()
    );
}

#[test]
fn json_has_one_object_per_check_and_the_counts() {
    let home = tempfile::tempdir().expect("home");
    tracker(home.path(), &["add", "a task"]);

    let output = doctor(home.path(), &["--json"]);

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let value = json(&output);
    assert_eq!(value["result"]["kind"], "doctor");
    let data = &value["result"]["data"];
    assert_eq!(data["failed"], 0);
    assert_eq!(data["offline"], false);
    assert_eq!(data["redacted"], false);
    assert!(data["version"].is_string());
    assert_eq!(status(&value, "configuration"), Some("ok"));
    assert_eq!(status(&value, "store"), Some("ok"));
    assert_eq!(status(&value, "project file"), Some("ok"));
    assert_eq!(status(&value, "sync"), Some(SYNC_OFF));
    assert_eq!(status(&value, "completions"), Some("skip"));
    // Without sync there is nothing to check of the relay or daemon.
    for area in ["secrets", "relay", "sign-in", "daemon", "last sync"] {
        assert_eq!(status(&value, area), None, "{value}");
    }
    let ok = &checks(&value)[0];
    assert!(ok["fix"].is_null(), "{ok}");
    assert!(ok["message"].is_string(), "{ok}");
}

#[test]
fn an_unreadable_project_file_fails_and_the_other_checks_still_run() {
    let home = tempfile::tempdir().expect("home");
    tracker(home.path(), &["add", "a task"]);
    let work = tempfile::tempdir().expect("work");
    let nested = work.path().join("src");
    std::fs::create_dir(&nested).expect("mkdir");
    let file = work.path().join(".tracker.toml");
    std::fs::write(&file, "project = \"Inbox\"\n").expect("write");
    set_mode(&file, 0o000);
    if std::fs::read(&file).is_ok() {
        // Running as root, which reads it anyway.
        return;
    }

    let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["--json", "doctor"])
        .current_dir(&nested)
        .env("TRACKER_HOME", home.path())
        .env("HOME", home.path())
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("TRACKER_NO_PROJECT_FILE")
        .output()
        .expect("tracker should run");
    set_mode(&file, 0o600);

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let value = json(&output);
    assert_eq!(status(&value, "project file"), Some("fail"));
    let check = checks(&value)
        .iter()
        .find(|check| check["area"] == "project file")
        .expect("project file");
    assert!(
        check["message"]
            .as_str()
            .expect("message")
            .contains(".tracker.toml"),
        "{check}"
    );
    assert!(check["fix"].is_string(), "{check}");
    assert_eq!(status(&value, "store"), Some("ok"));
    assert_eq!(status(&value, "sync"), Some(SYNC_OFF));
    assert_eq!(value["result"]["data"]["failed"], 1);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("found 1 problem"), "{stderr}");
}

#[test]
fn a_project_file_must_name_a_project_here() {
    let home = tempfile::tempdir().expect("home");
    tracker(home.path(), &["add", "a task"]);
    let work = tempfile::tempdir().expect("work");
    let file = work.path().join(".tracker.toml");
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(["--json", "doctor"])
            .current_dir(work.path())
            .env("TRACKER_HOME", home.path())
            .env("HOME", home.path())
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("TRACKER_NO_PROJECT_FILE")
            .output()
            .expect("tracker should run")
    };

    std::fs::write(&file, "project = \"Secret plans\"\n").expect("write");
    let missing = run();
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert_eq!(status(&json(&missing), "project file"), Some("fail"));
    assert!(
        !stdout(&missing).contains("Secret plans"),
        "project names are not shown"
    );

    std::fs::write(&file, "project = \"Inbox\"\n").expect("write");
    let found = run();
    assert_eq!(found.status.code(), Some(0), "{found:?}");
    assert_eq!(status(&json(&found), "project file"), Some("ok"));

    std::fs::write(&file, "project = \n").expect("write");
    let invalid = run();
    assert_eq!(invalid.status.code(), Some(1), "{invalid:?}");
    assert_eq!(status(&json(&invalid), "project file"), Some("fail"));
}

#[test]
fn an_invalid_configuration_fails_and_the_store_is_still_checked() {
    let home = tempfile::tempdir().expect("home");
    tracker(home.path(), &["add", "a task"]);
    std::fs::write(home.path().join("config.toml"), "date_format = [\n").expect("write");

    let output = doctor(home.path(), &[]);

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = stdout(&output);
    let configuration = text
        .lines()
        .find(|line| line.starts_with("fail  configuration"))
        .expect("configuration line");
    assert!(!configuration.contains("\\n"), "one line: {configuration}");
    assert!(text.contains("ok    store"), "{text}");
    assert_eq!(text.lines().last(), Some("1 problem."), "{text}");
}

#[test]
fn a_store_from_a_newer_version_fails_and_an_older_one_is_not_upgraded() {
    let home = tempfile::tempdir().expect("home");
    tracker(home.path(), &["add", "a task"]);
    let database = home.path().join("tracker.sqlite3");
    let current: u32 = user_version(&database);

    set_user_version(&database, current + 1);
    let newer = doctor(home.path(), &["--json"]);
    assert_eq!(newer.status.code(), Some(1), "{newer:?}");
    let value = json(&newer);
    assert_eq!(status(&value, "store"), Some("fail"));
    assert_eq!(status(&value, "sync"), Some("skip"));

    set_user_version(&database, current - 1);
    let older = doctor(home.path(), &["--json"]);
    assert_eq!(older.status.code(), Some(0), "{older:?}");
    assert_eq!(status(&json(&older), "store"), Some("warn"));
    assert_eq!(
        user_version(&database),
        current - 1,
        "doctor does not upgrade the store"
    );
}

#[test]
fn doctor_writes_nothing() {
    let home = tempfile::tempdir().expect("home");
    tracker(home.path(), &["add", "a task"]);
    tracker(home.path(), &["config", "set", "date_format", "DD-MM-YYYY"]);
    let before = files(home.path());

    for args in [&[][..], &["--json"], &["--offline", "--redact"]] {
        let output = doctor(home.path(), args);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
    }

    assert_eq!(files(home.path()), before);
}

/// The checks in `area`, from JSON output.
fn checks_in<'a>(value: &'a serde_json::Value, area: &str) -> Vec<&'a serde_json::Value> {
    checks(value)
        .iter()
        .filter(|check| check["area"] == area)
        .collect()
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, bytes).expect("write");
}

#[test]
fn completion_files_that_match_this_tracker_are_ok() {
    let home = tempfile::tempdir().expect("home");
    let config = home.path().join("config-home");
    write(
        &home.path().join(".zfunc/_tracker"),
        tracker(home.path(), &["completions", "zsh"]).as_bytes(),
    );
    write(
        &config.join("fish/completions/tracker.fish"),
        tracker(home.path(), &["completions", "fish"]).as_bytes(),
    );

    let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["--json", "doctor"])
        .current_dir(home.path())
        .env("TRACKER_HOME", home.path())
        .env("HOME", home.path())
        .env_remove("XDG_DATA_HOME")
        .env("XDG_CONFIG_HOME", &config)
        .env("TRACKER_DAEMON", "off")
        .env("TRACKER_NO_PROJECT_FILE", "1")
        .output()
        .expect("tracker should run");

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let value = json(&output);
    let found = checks_in(&value, "completions");
    assert_eq!(found.len(), 2, "{value}");
    for check in &found {
        assert_eq!(check["status"], "ok", "{check}");
        assert!(check["fix"].is_null(), "{check}");
    }
    assert!(
        found[0]["message"]
            .as_str()
            .expect("message")
            .contains("~/.zfunc/_tracker"),
        "{value}"
    );
    assert!(
        found[1]["message"]
            .as_str()
            .expect("message")
            .contains("fish/completions/tracker.fish"),
        "{value}"
    );
}

#[test]
fn a_stale_completion_file_warns_with_the_command_to_rewrite_it() {
    let home = tempfile::tempdir().expect("home");
    let zsh = home.path().join(".zsh/completions/_tracker");
    let bash = home
        .path()
        .join(".local/share/bash-completion/completions/tracker");
    write(&zsh, b"#compdef tracker\n# from an older tracker\n");
    write(&bash, b"# from an older tracker\n");
    let before = files(home.path());

    let output = doctor(home.path(), &["--json"]);

    assert_eq!(output.status.code(), Some(0), "a warning: {output:?}");
    let value = json(&output);
    let found = checks_in(&value, "completions");
    assert_eq!(found.len(), 2, "{value}");
    assert!(
        found.iter().all(|check| check["status"] == "warn"),
        "{value}"
    );
    let zsh_fix = found[0]["fix"].as_str().expect("fix");
    assert!(
        zsh_fix.contains("tracker completions zsh > ~/.zsh/completions/_tracker"),
        "{zsh_fix}"
    );
    assert!(zsh_fix.contains("new shell"), "{zsh_fix}");
    assert_eq!(
        found[1]["fix"],
        "tracker completions bash > ~/.local/share/bash-completion/completions/tracker"
    );
    assert_eq!(value["result"]["data"]["warnings"], 2);
    assert_eq!(files(home.path()), before, "doctor rewrites nothing");

    let text = stdout(&doctor(home.path(), &["--offline"]));
    assert!(text.contains("warn  completions"), "{text}");
}

#[test]
fn an_unreadable_completion_file_warns_with_the_reason() {
    let home = tempfile::tempdir().expect("home");
    let file = home.path().join(".zsh/completions/_tracker");
    write(&file, b"#compdef tracker\n");
    set_mode(&file, 0o000);
    if std::fs::read(&file).is_ok() {
        // Running as root, which reads it anyway.
        set_mode(&file, 0o600);
        return;
    }

    let output = doctor(home.path(), &["--json"]);
    set_mode(&file, 0o600);

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let value = json(&output);
    let found = checks_in(&value, "completions");
    assert_eq!(found.len(), 1, "{value}");
    assert_eq!(found[0]["status"], "warn");
    let message = found[0]["message"].as_str().expect("message");
    assert!(message.contains("~/.zsh/completions/_tracker"), "{message}");
    assert!(message.contains("ermission denied"), "{message}");
}

#[test]
fn no_completion_file_is_one_skip() {
    let home = tempfile::tempdir().expect("home");

    let output = doctor(home.path(), &["--json"]);

    let value = json(&output);
    let found = checks_in(&value, "completions");
    assert_eq!(found.len(), 1, "{value}");
    assert_eq!(found[0]["status"], "skip");
    assert!(
        found[0]["message"]
            .as_str()
            .expect("message")
            .contains("usual places"),
        "{value}"
    );
}

fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

fn user_version(database: &Path) -> u32 {
    rusqlite::Connection::open(database)
        .expect("open")
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("user_version")
}

fn set_user_version(database: &Path, version: u32) {
    rusqlite::Connection::open(database)
        .expect("open")
        .pragma_update(None, "user_version", version)
        .expect("set user_version");
}

/// Checks that need sync: the relay, the device keys, the daemon and the
/// sync state, against a relay on a loopback socket.
#[cfg(feature = "sync")]
mod with_sync {
    use std::net::SocketAddr;

    use super::*;

    const ORIGIN: &str = "https://relay.test";

    fn relay() -> (tokio::runtime::Runtime, String) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let config = tracker_server::Config::new(ORIGIN.parse().expect("origin"));
        let address = runtime.block_on(async {
            let storage = tracker_server::SqliteStorage::open(":memory:")
                .await
                .expect("storage");
            let app = tracker_server::router(storage, config)
                .into_make_service_with_connect_info::<SocketAddr>();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind");
            let address = listener.local_addr().expect("address");
            tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
            address
        });
        (runtime, format!("http://{address}"))
    }

    fn run(home: &Path, url: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(args)
            .env("TRACKER_HOME", home)
            .env("TRACKER_RELAY_URL", url)
            .env("HOME", home)
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env("TRACKER_DAEMON", "off")
            .env("TRACKER_NO_PROJECT_FILE", "1")
            .output()
            .expect("tracker should run")
    }

    /// A store with one task, enrolled with the relay at `url`.
    fn enrolled(url: &str) -> tempfile::TempDir {
        let home = tempfile::tempdir().expect("home");
        let add = run(home.path(), url, &["add", "a task"]);
        assert!(add.status.success(), "{add:?}");
        let enable = run(
            home.path(),
            url,
            &[
                "--json",
                "sync",
                "enable",
                "--relay",
                ORIGIN,
                "--secret-store",
                "file",
            ],
        );
        assert!(enable.status.success(), "{enable:?}");
        home
    }

    #[test]
    fn an_enrolled_store_is_checked_against_its_relay() {
        let (_runtime, url) = relay();
        let home = enrolled(&url);

        let output = run(home.path(), &url, &["--json", "doctor"]);

        // The daemon is not running, which is a warning, not a failure.
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let value = json(&output);
        for (area, expected) in [
            ("sync", "ok"),
            ("secrets", "ok"),
            ("relay", "ok"),
            ("sign-in", "ok"),
            ("daemon", "warn"),
            ("last sync", "ok"),
        ] {
            assert_eq!(status(&value, area), Some(expected), "{area}: {value}");
        }
        assert!(value["result"]["data"]["warnings"].as_u64() >= Some(1));
        let text = stdout(&run(home.path(), &url, &["doctor"]));
        assert!(text.contains(ORIGIN), "{text}");
        assert!(
            text.contains("tracker daemon start"),
            "the warning says what to run: {text}"
        );
    }

    #[test]
    fn offline_skips_the_relay() {
        let (runtime, url) = relay();
        let home = enrolled(&url);
        drop(runtime);

        let output = run(home.path(), &url, &["--json", "doctor", "--offline"]);

        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let value = json(&output);
        assert_eq!(value["result"]["data"]["offline"], true);
        assert_eq!(status(&value, "relay"), Some("skip"));
        assert_eq!(status(&value, "sign-in"), None);
        assert_eq!(status(&value, "secrets"), Some("ok"));
    }

    #[test]
    fn a_relay_that_does_not_answer_fails() {
        let (runtime, url) = relay();
        let home = enrolled(&url);
        drop(runtime);

        let output = run(home.path(), &url, &["--json", "doctor"]);

        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let value = json(&output);
        assert_eq!(status(&value, "relay"), Some("fail"));
        assert_eq!(status(&value, "daemon"), Some("warn"));
        assert_eq!(status(&value, "last sync"), Some("ok"));
    }

    #[test]
    fn redact_hides_the_relay_address() {
        let (runtime, url) = relay();
        let home = enrolled(&url);
        drop(runtime);

        for args in [
            &["doctor", "--redact"][..],
            &["--json", "doctor", "--redact"],
        ] {
            let output = run(home.path(), &url, args);
            let text = stdout(&output);
            assert!(!text.contains("relay.test"), "{text}");
            assert!(!text.contains("127.0.0.1"), "{text}");
            assert!(text.contains("<relay>"), "{text}");
        }
    }

    #[test]
    fn missing_device_keys_fail_and_skip_the_sign_in() {
        let (_runtime, url) = relay();
        let home = enrolled(&url);
        let key = home.path().join("secrets/device.key");
        std::fs::rename(&key, home.path().join("moved.key")).expect("move the key");

        let output = run(home.path(), &url, &["--json", "doctor"]);

        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let value = json(&output);
        assert_eq!(status(&value, "secrets"), Some("fail"));
        assert_eq!(status(&value, "relay"), Some("ok"));
        assert_eq!(status(&value, "sign-in"), Some("skip"));
    }

    #[test]
    fn an_enrollment_that_stopped_half_way_fails_with_the_command_to_resume() {
        let (_runtime, url) = relay();
        let home = enrolled(&url);
        rusqlite::Connection::open(home.path().join("tracker.sqlite3"))
            .expect("open")
            .execute("UPDATE sync_enrollment SET state = 'registering'", [])
            .expect("update");

        let output = run(home.path(), &url, &["--json", "doctor"]);

        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let value = json(&output);
        let sync = checks(&value)
            .iter()
            .find(|check| check["area"] == "sync")
            .expect("sync");
        assert_eq!(sync["status"], "fail");
        assert!(
            sync["fix"].as_str().expect("fix").contains("--resume"),
            "{sync}"
        );
    }

    #[test]
    fn doctor_writes_nothing_with_sync() {
        let (_runtime, url) = relay();
        let home = enrolled(&url);
        let before = files(home.path());

        for args in [&["doctor"][..], &["--json", "doctor", "--redact"]] {
            let output = run(home.path(), &url, args);
            assert!(output.status.code().is_some(), "{output:?}");
        }

        assert_eq!(
            files(home.path()).keys().collect::<Vec<_>>(),
            before.keys().collect::<Vec<_>>()
        );
        assert_eq!(files(home.path()), before);
    }
}
