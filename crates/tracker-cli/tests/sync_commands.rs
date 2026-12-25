//! `tracker sync` commands against a relay on a loopback socket (M2-F).

#![cfg(feature = "sync")]
#![allow(clippy::expect_used)]

use std::{
    io::Write as _,
    net::SocketAddr,
    process::{Command, Output, Stdio},
};

const ORIGIN: &str = "https://relay.test";

/// Serves a relay whose origin is `ORIGIN` on 127.0.0.1 until the runtime drops.
fn relay() -> (tokio::runtime::Runtime, String) {
    relay_with(tracker_server::Config::new(ORIGIN.parse().expect("origin")))
}

fn relay_with(config: tracker_server::Config) -> (tokio::runtime::Runtime, String) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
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

fn tracker(home: &std::path::Path, url: &str, args: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .env("TRACKER_RELAY_URL", url)
        // Tests start daemons only on purpose; see on_demand below.
        .env("TRACKER_DAEMON", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("tracker should run");
    let mut input = child.stdin.take().expect("stdin");
    if let Some(text) = stdin {
        input.write_all(text.as_bytes()).expect("write stdin");
    }
    drop(input);
    child.wait_with_output().expect("tracker should finish")
}

fn success(home: &std::path::Path, url: &str, args: &[&str], stdin: Option<&str>) -> String {
    let output = tracker(home, url, args, stdin);
    assert!(
        output.status.success(),
        "{} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8")
}

const ENABLE: [&str; 6] = [
    "sync",
    "enable",
    "--relay",
    ORIGIN,
    "--secret-store",
    "file",
];

fn new_account(home: &std::path::Path, url: &str) -> String {
    let json: serde_json::Value = serde_json::from_str(&success(
        home,
        url,
        &[&["--json"][..], &ENABLE].concat(),
        None,
    ))
    .expect("JSON");
    json["result"]["data"]["phrase"]
        .as_str()
        .expect("phrase")
        .to_owned()
}

/// Every file under `home`, as bytes.
fn files(home: &std::path::Path) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut pending = vec![home.to_owned()];
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(
                std::fs::read_dir(&path)
                    .expect("dir")
                    .map(|entry| entry.expect("entry").path()),
            );
        } else {
            bytes.extend(std::fs::read(&path).expect("file"));
        }
    }
    bytes
}

#[test]
fn a_new_account_shows_the_phrase_once_with_the_loss_warning() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    success(home.path(), &url, &["add", "before sync"], None);

    let text = success(home.path(), &url, &ENABLE, None);

    assert!(text.contains("tracker-v1 "), "{text}");
    assert!(
        text.contains("cannot be recovered"),
        "the loss warning: {text}"
    );
    let phrase = text
        .lines()
        .find(|line| line.trim_start().starts_with("tracker-v1 "))
        .expect("phrase line")
        .trim();
    assert_eq!(phrase.split_whitespace().count(), 25);
    let stored = files(home.path());
    assert!(
        !stored
            .windows(phrase.len())
            .any(|window| window == phrase.as_bytes()),
        "the phrase is not on disk"
    );
    let again = tracker(home.path(), &url, &ENABLE, None);
    assert!(!again.status.success(), "a second enable is refused");
}

#[test]
fn a_device_joins_with_the_phrase_on_stdin_and_gets_the_history() {
    let (_runtime, url) = relay();
    let first = tempfile::tempdir().expect("home");
    success(first.path(), &url, &["add", "from the first device"], None);
    let phrase = new_account(first.path(), &url);

    let second = tempfile::tempdir().expect("home");
    success(
        second.path(),
        &url,
        &["add", "kept on the second device"],
        None,
    );
    let join = [&ENABLE[..], &["--join", "--phrase-stdin"]].concat();
    let text = success(second.path(), &url, &join, Some(&format!("{phrase}\n")));

    assert!(text.contains("Inbox ("), "names the renamed Inbox: {text}");
    assert!(
        text.contains("tracker move --all-from"),
        "shows how to empty it: {text}"
    );
    let list = success(second.path(), &url, &["list"], None);
    assert!(list.contains("from the first device"), "{list}");
    assert!(list.contains("kept on the second device"), "{list}");
    let stored = files(second.path());
    assert!(
        !stored
            .windows(phrase.len())
            .any(|window| window == phrase.as_bytes())
    );
}

/// What a device did before it joined is the account's person's work on
/// every device, not an unknown person's.
#[test]
fn the_activity_of_a_joining_device_names_the_person() {
    let (_runtime, url) = relay();
    let first = tempfile::tempdir().expect("home");
    let phrase = new_account(first.path(), &url);
    let second = tempfile::tempdir().expect("home");
    success(second.path(), &url, &["project", "add", "Work"], None);
    success(
        second.path(),
        &url,
        &["add", "made before joining", "--project", "Work"],
        None,
    );
    let join = [&ENABLE[..], &["--join", "--phrase-stdin"]].concat();
    success(second.path(), &url, &join, Some(&format!("{phrase}\n")));

    success(first.path(), &url, &["sync", "now"], None);
    let activity = success(first.path(), &url, &["activity", "--project", "Work"], None);

    assert!(!activity.contains("unknown person"), "{activity}");
    assert!(
        activity.contains("me  WOR-1: created the task \"made before joining\""),
        "{activity}"
    );
}

#[test]
fn joining_without_a_terminal_needs_phrase_stdin() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");

    let output = tracker(
        home.path(),
        &url,
        &[&ENABLE[..], &["--join"]].concat(),
        None,
    );

    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("--phrase-stdin"));
}

#[test]
fn a_wrong_phrase_does_not_enroll_or_create_an_inbox() {
    let (_runtime, url) = relay();
    let first = tempfile::tempdir().expect("home");
    new_account(first.path(), &url);
    let other = tempfile::tempdir().expect("home");
    let unrelated = new_account(other.path(), &url);
    let _ = unrelated;

    let home = tempfile::tempdir().expect("home");
    let join = [&ENABLE[..], &["--join", "--phrase-stdin"]].concat();
    let output = tracker(
        home.path(),
        &url,
        &join,
        Some("tracker-v1 not a real phrase\n"),
    );

    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let list = tracker(home.path(), &url, &["project", "list"], None);
    assert!(!String::from_utf8_lossy(&list.stdout).contains("Inbox"));
}

#[test]
fn sync_now_pushes_and_pulls_and_reports_failure_and_disabled_states() {
    let (_runtime, url) = relay();
    let first = tempfile::tempdir().expect("home");
    let phrase = new_account(first.path(), &url);
    let second = tempfile::tempdir().expect("home");
    let join = [&ENABLE[..], &["--join", "--phrase-stdin"]].concat();
    success(second.path(), &url, &join, Some(&format!("{phrase}\n")));

    success(first.path(), &url, &["add", "synced now"], None);
    let pushed: serde_json::Value = serde_json::from_str(&success(
        first.path(),
        &url,
        &["--json", "sync", "now"],
        None,
    ))
    .expect("JSON");
    assert_eq!(pushed["result"]["kind"], "synced");
    assert_eq!(pushed["result"]["data"]["pushed"], 1);
    let pulled = success(second.path(), &url, &["sync", "now"], None);
    assert!(pulled.contains("pulled 1"), "{pulled}");
    assert!(success(second.path(), &url, &["list"], None).contains("synced now"));

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("address")
        .port();
    let offline = tracker(
        first.path(),
        &format!("http://127.0.0.1:{port}"),
        &["sync", "now"],
        None,
    );
    assert_eq!(
        offline.status.code(),
        Some(5),
        "{}",
        String::from_utf8_lossy(&offline.stderr)
    );
    assert!(String::from_utf8_lossy(&offline.stderr).contains("cannot be reached"));

    let never = tempfile::tempdir().expect("home");
    let disabled = tracker(never.path(), &url, &["sync", "now"], None);
    assert_eq!(disabled.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&disabled.stderr).contains("tracker sync enable"));
}

#[test]
fn a_disabled_store_contacts_nothing_and_re_enabling_syncs_pending_changes() {
    let (_runtime, url) = relay();
    let first = tempfile::tempdir().expect("home");
    let phrase = new_account(first.path(), &url);
    let second = tempfile::tempdir().expect("home");
    let join = [&ENABLE[..], &["--join", "--phrase-stdin"]].concat();
    success(second.path(), &url, &join, Some(&format!("{phrase}\n")));

    success(first.path(), &url, &["sync", "disable"], None);
    success(first.path(), &url, &["add", "made while disabled"], None);
    // Every command that could sync points at a socket that records connections.
    let watcher = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    watcher.set_nonblocking(true).expect("nonblocking");
    let watched = format!("http://{}", watcher.local_addr().expect("address"));
    let now = tracker(first.path(), &watched, &["sync", "now"], None);
    assert_eq!(
        now.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&now.stderr)
    );
    success(first.path(), &watched, &["list"], None);
    assert!(watcher.accept().is_err(), "no connection while disabled");

    let moved = tracker(
        first.path(),
        &url,
        &[
            "sync",
            "enable",
            "--relay",
            "https://other.test",
            "--secret-store",
            "file",
        ],
        None,
    );
    assert_eq!(
        moved.status.code(),
        Some(4),
        "another relay is refused: {}",
        String::from_utf8_lossy(&moved.stderr)
    );
    let again = success(first.path(), &url, &ENABLE, None);
    assert!(again.contains("re-enabled"), "{again}");
    assert!(!again.contains("tracker-v1"), "no new phrase");
    success(second.path(), &url, &["sync", "now"], None);
    assert!(success(second.path(), &url, &["list"], None).contains("made while disabled"));
}

#[test]
fn sync_devices_lists_every_device_and_marks_this_one() {
    let (_runtime, url) = relay();
    let first = tempfile::tempdir().expect("home");
    let phrase = new_account(first.path(), &url);
    let second = tempfile::tempdir().expect("home");
    let join = [&ENABLE[..], &["--join", "--phrase-stdin"]].concat();
    success(second.path(), &url, &join, Some(&format!("{phrase}\n")));

    let json: serde_json::Value = serde_json::from_str(&success(
        first.path(),
        &url,
        &["--json", "sync", "devices"],
        None,
    ))
    .expect("JSON");
    let devices = json["result"]["data"]["devices"]
        .as_array()
        .expect("devices");
    assert_eq!(json["result"]["kind"], "devices");
    assert_eq!(devices.len(), 2);
    assert_eq!(
        devices
            .iter()
            .filter(|device| device["current"] == true)
            .count(),
        1
    );

    let text = success(second.path(), &url, &["sync", "devices"], None);
    assert_eq!(text.lines().count(), 2, "{text}");
    assert_eq!(text.matches("(this device)").count(), 1, "{text}");
}

#[test]
fn sync_status_reports_state_last_success_pending_and_errors() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    let status = |url: &str| -> serde_json::Value {
        let json: serde_json::Value = serde_json::from_str(&success(
            home.path(),
            url,
            &["--json", "sync", "status"],
            None,
        ))
        .expect("JSON");
        assert_eq!(json["result"]["kind"], "sync_status");
        json["result"]["data"].clone()
    };
    assert_eq!(status(&url)["state"], "never_enabled");

    new_account(home.path(), &url);
    let enabled = status(&url);
    assert_eq!(enabled["state"], "enabled");
    assert_eq!(enabled["relay"], ORIGIN);
    assert!(enabled["last_success"].is_string(), "{enabled}");
    assert_eq!(
        (
            enabled["pending"].as_u64(),
            enabled["quarantined"].as_u64(),
            enabled["rejected"].as_u64()
        ),
        (Some(0), Some(0), Some(0))
    );
    assert!(enabled["last_error"].is_null());

    success(home.path(), &url, &["add", "waiting"], None);
    assert_eq!(status(&url)["pending"], 1);
    // A relay that is up but refuses everything is a failure, and is shown.
    let (refusing_url, server) = refuse_once();
    assert_eq!(
        tracker(home.path(), &refusing_url, &["sync", "now"], None)
            .status
            .code(),
        Some(5)
    );
    server.join().expect("server");
    let failing = status(&url);
    assert!(
        failing["last_error"]
            .as_str()
            .is_some_and(|error| error.contains("503")),
        "{failing}"
    );
    let text = success(home.path(), &url, &["sync", "status"], None);
    assert!(text.contains("pending: 1"), "{text}");
    assert!(text.contains("last error:"), "{text}");

    success(home.path(), &url, &["sync", "disable"], None);
    assert_eq!(status(&url)["state"], "disabled");
}

/// A relay that answers every request with 503 unavailable, once.
fn refuse_once() -> (String, std::thread::JoinHandle<()>) {
    let refusing = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", refusing.local_addr().expect("address"));
    let server = std::thread::spawn(move || {
        use std::io::{Read as _, Write as _};
        let (mut socket, _) = refusing.accept().expect("accept");
        // Read the whole request first: closing with unread bytes resets the
        // connection, which the client rightly takes for being offline.
        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        while let Ok(read @ 1..) = socket.read(&mut buffer) {
            request.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&request);
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                if body.len() >= length {
                    break;
                }
            }
        }
        let body = r#"{"code":"unavailable"}"#;
        let _ = write!(
            socket,
            "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    });
    (url, server)
}

#[test]
fn every_command_warns_while_sync_fails_until_a_sync_succeeds() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    let quiet = tracker(home.path(), &url, &["list"], None);
    assert!(
        String::from_utf8_lossy(&quiet.stderr).is_empty(),
        "no warning while healthy"
    );

    let (refusing, server) = refuse_once();
    assert_eq!(
        tracker(home.path(), &refusing, &["sync", "now"], None)
            .status
            .code(),
        Some(5)
    );
    server.join().expect("server");

    for args in [&["list"][..], &["--json", "add", "still works"][..]] {
        let output = tracker(home.path(), &url, args, None);
        assert!(output.status.success(), "local commands still succeed");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(
            stderr.contains("sync is failing") && stderr.contains("503"),
            "{stderr}"
        );
    }
    success(home.path(), &url, &["sync", "now"], None);
    let healed = tracker(home.path(), &url, &["list"], None);
    assert!(
        String::from_utf8_lossy(&healed.stderr).is_empty(),
        "{}",
        String::from_utf8_lossy(&healed.stderr)
    );
}

#[test]
fn being_offline_warns_only_after_seven_days_with_changes_pending() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    success(home.path(), &url, &["add", "pending"], None);
    let store = tracker_store::Store::open(home.path().join("tracker.sqlite3")).expect("store");
    let day = 24 * 60 * 60 * 1000;
    let now = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_millis(),
    )
    .expect("ms");

    store.record_sync_success(now - 6 * day).expect("record");
    assert!(
        String::from_utf8_lossy(&tracker(home.path(), &url, &["list"], None).stderr).is_empty()
    );
    store.record_sync_success(now - 8 * day).expect("record");
    let stderr =
        String::from_utf8_lossy(&tracker(home.path(), &url, &["list"], None).stderr).into_owned();
    assert!(
        stderr.contains("8 days") && stderr.contains("1 change"),
        "{stderr}"
    );
}

#[test]
fn a_command_never_waits_on_the_network() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    // A relay address that accepts connections and never answers.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    silent.set_nonblocking(true).expect("nonblocking");
    let silent_url = format!("http://{}", silent.local_addr().expect("address"));

    let started = std::time::Instant::now();
    for args in [&["add", "fast"][..], &["list"][..], &["sync", "status"][..]] {
        assert!(
            tracker(home.path(), &silent_url, args, None)
                .status
                .success()
        );
    }

    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(silent.accept().is_err(), "no command connected");
}

/// The same with the daemon on: a write starts it, it then hangs on a relay
/// that never answers, and commands still finish at once (M2 exit criteria).
#[test]
fn a_command_never_waits_on_the_network_with_the_daemon_running() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let silent_url = format!("http://{}", silent.local_addr().expect("address"));
    let _guard = StopDaemon(home.path(), silent_url.clone());

    let timed = |label: &str| {
        let started = std::time::Instant::now();
        for args in [&["add", "fast"][..], &["list"][..], &["sync", "status"][..]] {
            let output = on_demand(home.path(), &silent_url, args);
            assert!(output.status.success(), "{label} {args:?}");
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{label}: {:?}",
            started.elapsed()
        );
    };
    timed("while the daemon starts");
    wait_until("the daemon", || {
        daemon_status(home.path(), &silent_url)["running"] == true
    });
    timed("while the daemon waits on the relay");
}

/// AC-24: with sync never enabled, or disabled, no command contacts the
/// network.
#[test]
fn no_command_contacts_the_network_unless_sync_is_enabled() {
    let (_runtime, url) = relay();
    let watcher = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    watcher.set_nonblocking(true).expect("nonblocking");
    let watched = format!("http://{}", watcher.local_addr().expect("address"));
    let commands: [&[&str]; 9] = [
        &["add", "task", "--label", "x"],
        &["list"],
        &["next"],
        &["find", "task"],
        &["project", "add", "Work"],
        &["export"],
        &["sync", "status"],
        &["sync", "accept"],
        &["config", "show"],
    ];

    let never = tempfile::tempdir().expect("home");
    for args in commands {
        assert!(
            tracker(never.path(), &watched, args, None).status.success(),
            "{args:?}"
        );
    }
    for args in [
        &["sync", "now"][..],
        &["sync", "devices"][..],
        &["sync", "disable"][..],
    ] {
        assert_eq!(
            tracker(never.path(), &watched, args, None).status.code(),
            Some(2),
            "{args:?}"
        );
    }

    let disabled = tempfile::tempdir().expect("home");
    new_account(disabled.path(), &url);
    success(disabled.path(), &url, &["sync", "disable"], None);
    for args in commands {
        assert!(
            tracker(disabled.path(), &watched, args, None)
                .status
                .success(),
            "{args:?}"
        );
    }
    for args in [&["sync", "now"][..], &["sync", "devices"][..]] {
        assert_eq!(
            tracker(disabled.path(), &watched, args, None).status.code(),
            Some(2),
            "{args:?}"
        );
    }

    assert!(watcher.accept().is_err(), "no command connected");
}

/// Stops the test's daemon even if the test fails.
struct StopDaemon<'a>(&'a std::path::Path, String);

impl Drop for StopDaemon<'_> {
    fn drop(&mut self) {
        let _ = tracker(self.0, &self.1, &["daemon", "stop"], None);
    }
}

fn daemon_status(home: &std::path::Path, url: &str) -> serde_json::Value {
    let json: serde_json::Value =
        serde_json::from_str(&success(home, url, &["--json", "daemon", "status"], None))
            .expect("JSON");
    assert_eq!(json["result"]["kind"], "daemon_status");
    json["result"]["data"].clone()
}

#[test]
fn the_daemon_starts_once_stops_and_restarts() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    let refused = tracker(home.path(), &url, &["daemon", "start"], None);
    assert_eq!(refused.status.code(), Some(2), "sync is not enabled");
    assert_eq!(daemon_status(home.path(), &url)["running"], false);

    new_account(home.path(), &url);
    let _guard = StopDaemon(home.path(), url.clone());
    let started = success(home.path(), &url, &["daemon", "start"], None);
    assert!(started.contains("started"), "{started}");
    let running = daemon_status(home.path(), &url);
    assert_eq!(running["running"], true);
    let pid = running["pid"].as_u64().expect("pid");
    // Its version is this build's, as tracker version shows it.
    let own = success(home.path(), &url, &["version"], None);
    let own = own.trim().strip_prefix("tracker ").expect("version line");
    let version = running["version"].as_str().expect("version");
    assert!(
        own.starts_with(version.split('+').next().expect("number")),
        "{own} vs {version}"
    );
    let text = success(home.path(), &url, &["daemon", "status"], None);
    assert_eq!(
        text,
        format!("the daemon is running (pid {pid}, version {own})\n")
    );

    let second = tracker(home.path(), &url, &["daemon", "start"], None);
    assert_eq!(
        second.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(String::from_utf8_lossy(&second.stderr).contains("already running"));

    success(home.path(), &url, &["daemon", "restart"], None);
    let restarted = daemon_status(home.path(), &url);
    assert_eq!(restarted["running"], true);
    assert_ne!(restarted["pid"].as_u64(), Some(pid), "a new process");

    let socket = home.path().join("tracker.sqlite3.daemon.sock");
    assert!(socket.exists(), "the daemon listens for wake-ups");
    success(home.path(), &url, &["daemon", "stop"], None);
    assert_eq!(daemon_status(home.path(), &url)["running"], false);
    assert!(!socket.exists(), "and removes its socket when it stops");
    assert!(success(home.path(), &url, &["daemon", "stop"], None).contains("not running"));
}

#[test]
fn the_daemon_syncs_a_change_without_a_command() {
    let (_runtime, url) = relay();
    let first = tempfile::tempdir().expect("home");
    let phrase = new_account(first.path(), &url);
    let second = tempfile::tempdir().expect("home");
    let join = [&ENABLE[..], &["--join", "--phrase-stdin"]].concat();
    success(second.path(), &url, &join, Some(&format!("{phrase}\n")));
    let _guard = StopDaemon(second.path(), url.clone());
    success(second.path(), &url, &["daemon", "start"], None);

    success(first.path(), &url, &["add", "arrives by itself"], None);
    success(first.path(), &url, &["sync", "now"], None);
    // A local change wakes the daemon, which pulls as part of the sync.
    success(second.path(), &url, &["add", "nudge"], None);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !success(second.path(), &url, &["list"], None).contains("arrives by itself") {
        assert!(
            std::time::Instant::now() < deadline,
            "the daemon did not sync"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[test]
fn daemon_install_writes_a_user_service_that_runs_the_daemon() {
    let home = tempfile::tempdir().expect("home");
    let user = tempfile::tempdir().expect("user home");
    let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["daemon", "install"])
        .env("TRACKER_HOME", home.path())
        .env("HOME", user.path())
        .env("XDG_CONFIG_HOME", user.path().join(".config"))
        .output()
        .expect("tracker should run");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    let (path, loader) = if cfg!(target_os = "macos") {
        (
            user.path()
                .join("Library/LaunchAgents/dev.tracker.daemon.plist"),
            "launchctl bootstrap",
        )
    } else {
        (
            user.path()
                .join(".config/systemd/user/tracker-daemon.service"),
            "systemctl --user enable --now",
        )
    };
    let service = std::fs::read_to_string(&path).expect("service file");
    assert!(service.contains(env!("CARGO_BIN_EXE_tracker")), "{service}");
    assert!(
        service.contains("daemon") && service.contains("run"),
        "{service}"
    );
    assert!(
        service.contains(&home.path().display().to_string()),
        "keeps TRACKER_HOME: {service}"
    );
    assert!(stdout.contains(loader), "shows how to load it: {stdout}");
    if cfg!(target_os = "macos") {
        let lint = Command::new("plutil")
            .arg("-lint")
            .arg(&path)
            .output()
            .expect("plutil");
        assert!(
            lint.status.success(),
            "{}",
            String::from_utf8_lossy(&lint.stdout)
        );
    }
}

/// Runs tracker with daemons started on demand, as users get by default.
fn on_demand(home: &std::path::Path, url: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(args)
        .env("TRACKER_HOME", home)
        .env("TRACKER_RELAY_URL", url)
        .env_remove("TRACKER_DAEMON")
        .output()
        .expect("tracker should run")
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !done() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[test]
fn a_write_starts_the_daemon_when_sync_is_enabled() {
    let (_runtime, url) = relay();
    let off = tempfile::tempdir().expect("home");
    assert!(
        on_demand(off.path(), &url, &["add", "no sync here"])
            .status
            .success()
    );
    assert_eq!(
        daemon_status(off.path(), &url)["running"],
        false,
        "not without sync"
    );

    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    let _guard = StopDaemon(home.path(), url.clone());
    assert_eq!(daemon_status(home.path(), &url)["running"], false);

    let added = on_demand(home.path(), &url, &["add", "starts it"]);

    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    wait_until("the daemon", || {
        daemon_status(home.path(), &url)["running"] == true
    });
    wait_until("the push", || {
        let status = serde_json::from_str::<serde_json::Value>(&success(
            home.path(),
            &url,
            &["--json", "sync", "status"],
            None,
        ))
        .expect("JSON");
        status["result"]["data"]["pending"] == 0
    });
}

#[test]
fn without_a_usable_socket_a_short_lived_worker_still_syncs() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    let _guard = StopDaemon(home.path(), url.clone());
    // Something else occupies the socket's path, so the daemon cannot listen.
    std::fs::create_dir(home.path().join("tracker.sqlite3.daemon.sock")).expect("block the socket");

    let added = on_demand(home.path(), &url, &["add", "synced by the worker"]);

    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    wait_until("the fallback sync", || {
        let status = serde_json::from_str::<serde_json::Value>(&success(
            home.path(),
            &url,
            &["--json", "sync", "status"],
            None,
        ))
        .expect("JSON");
        status["result"]["data"]["pending"] == 0
    });
    wait_until("the worker to exit", || {
        daemon_status(home.path(), &url)["running"] == false
    });
}

#[test]
fn sync_now_waits_for_a_running_daemon_instead_of_failing() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    let _guard = StopDaemon(home.path(), url.clone());
    success(home.path(), &url, &["daemon", "start"], None);
    for n in 0..5 {
        success(home.path(), &url, &["add", &format!("task {n}")], None);
        success(home.path(), &url, &["sync", "now"], None);
    }
}

/// A relay for another origin, on another loopback port.
fn other_relay(origin: &str) -> (tokio::runtime::Runtime, String) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let address = runtime.block_on(async {
        let storage = tracker_server::SqliteStorage::open(":memory:")
            .await
            .expect("storage");
        let config = tracker_server::Config::new(origin.parse().expect("origin"));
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

#[test]
fn sync_repair_restores_a_relay_and_moves_to_another() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    let phrase = new_account(home.path(), &url);
    success(home.path(), &url, &["add", "kept by this device"], None);
    success(home.path(), &url, &["sync", "now"], None);

    let repaired = success(home.path(), &url, &["sync", "repair"], None);
    assert!(repaired.contains("repaired"), "{repaired}");

    const OTHER: &str = "https://other.test";
    let (_other_runtime, other_url) = other_relay(OTHER);
    let moved = success(
        home.path(),
        &other_url,
        &["sync", "repair", "--relay", OTHER],
        None,
    );
    assert!(moved.contains("moved"), "{moved}");
    let status: serde_json::Value = serde_json::from_str(&success(
        home.path(),
        &other_url,
        &["--json", "sync", "status"],
        None,
    ))
    .expect("JSON");
    assert_eq!(status["result"]["data"]["relay"], OTHER);

    let fresh = tempfile::tempdir().expect("home");
    let join = [
        "sync",
        "enable",
        "--relay",
        OTHER,
        "--secret-store",
        "file",
        "--join",
        "--phrase-stdin",
    ];
    success(
        fresh.path(),
        &other_url,
        &join,
        Some(&format!("{phrase}\n")),
    );
    assert!(success(fresh.path(), &other_url, &["list"], None).contains("kept by this device"));

    let never = tempfile::tempdir().expect("home");
    assert_eq!(
        tracker(never.path(), &url, &["sync", "repair"], None)
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn a_new_phrase_is_shown_before_the_relay_is_contacted() {
    let home = tempfile::tempdir().expect("home");
    // Nothing listens here, so registration fails.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("address")
        .port();
    let unreachable = format!("http://127.0.0.1:{port}");

    let output = tracker(home.path(), &unreachable, &ENABLE, None);

    assert!(!output.status.success(), "registration failed");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("cannot be recovered"),
        "with the warning: {stdout}"
    );
    let phrase = stdout
        .lines()
        .find(|line| line.trim_start().starts_with("tracker-v1 "))
        .expect("the phrase was shown before the relay was contacted")
        .trim()
        .to_owned();

    // Running enable again would make another account; it points to --resume.
    let again = tracker(home.path(), &unreachable, &ENABLE, None);
    assert_eq!(again.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&again.stderr).contains("--resume"));
    assert!(
        !String::from_utf8_lossy(&again.stdout).contains("tracker-v1"),
        "no second phrase"
    );

    let (_runtime, url) = relay();
    let resume = [&ENABLE[..], &["--resume", "--phrase-stdin"]].concat();
    success(home.path(), &url, &resume, Some(&format!("{phrase}\n")));
    let status: serde_json::Value = serde_json::from_str(&success(
        home.path(),
        &url,
        &["--json", "sync", "status"],
        None,
    ))
    .expect("JSON");
    assert_eq!(status["result"]["data"]["state"], "enabled");
}

#[test]
fn a_new_phrase_is_in_the_json_before_the_relay_is_contacted() {
    let home = tempfile::tempdir().expect("home");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("address")
        .port();
    let output = tracker(
        home.path(),
        &format!("http://127.0.0.1:{port}"),
        &[&["--json"][..], &ENABLE].concat(),
        None,
    );

    assert!(!output.status.success());
    let json: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("one JSON document");
    assert!(
        json["result"]["data"]["phrase"]
            .as_str()
            .is_some_and(|phrase| phrase.starts_with("tracker-v1 "))
    );
}

/// About one code in 64 that `tracker-server add-invite` prints starts with
/// "-"; it must work as `--invite CODE`, the documented form (TRK-233).
const HYPHEN_INVITE: &str = "-Pj4-Pj4-Pj4-Pj4-Pj4-Pj4-Pj4-Pj4-Pj4-Pj4-Pg";

#[test]
fn sync_enable_takes_an_invite_code_that_starts_with_a_hyphen() {
    let (_runtime, url) = relay_with(tracker_server::Config {
        invite_required: true,
        ..tracker_server::Config::new(ORIGIN.parse().expect("origin"))
    });
    let home = tempfile::tempdir().expect("home");
    let args = [
        "sync",
        "enable",
        "--relay",
        ORIGIN,
        "--invite",
        HYPHEN_INVITE,
        "--secret-store",
        "file",
    ];
    let output = tracker(home.path(), &url, &args, None);
    let stderr = String::from_utf8_lossy(&output.stderr);
    // The relay never issued this code, so it refuses it: the code got there.
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("relay request"), "{stderr}");
    assert!(!stderr.contains("unexpected argument"), "{stderr}");

    // A flag after --invite is still not taken as the code.
    let output = tracker(
        home.path(),
        &url,
        &["sync", "enable", "--relay", ORIGIN, "--invite", "--join"],
        None,
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--invite"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn sync_repair_takes_an_invite_code_that_starts_with_a_hyphen() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    let repaired = success(
        home.path(),
        &url,
        &["sync", "repair", "--invite", HYPHEN_INVITE],
        None,
    );
    assert!(repaired.contains("repaired"), "{repaired}");
}

#[test]
fn sync_now_names_tasks_too_large_for_the_relay() {
    let (_runtime, url) = relay_with(tracker_server::Config {
        // Keyring records fit; task ops, which are larger, do not.
        max_ciphertext_bytes: 130,
        ..tracker_server::Config::new(ORIGIN.parse().expect("origin"))
    });
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    success(home.path(), &url, &["add", "a task"], None);

    let output = tracker(home.path(), &url, &["sync", "now"], None);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("not sent, too large for the relay (130 bytes): INBOX-1 a task"),
        "{stdout}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("TRACKER_SERVER_MAX_OP_BYTES"), "{stderr}");

    let json: serde_json::Value = serde_json::from_str(&success(
        home.path(),
        &url,
        &["--json", "sync", "now"],
        None,
    ))
    .expect("JSON");
    assert!(
        json["result"]["data"]["too_large"]
            .as_u64()
            .is_some_and(|n| n >= 1),
        "{json}"
    );
}

/// A refusal names the relay's request ID, so the user can give the
/// operator one ID to find in the relay's log (TRK-138).
#[test]
fn a_relay_refusal_names_its_request_id() {
    let (_runtime, url) = relay_with(tracker_server::Config {
        invite_required: true,
        ..tracker_server::Config::new(ORIGIN.parse().expect("origin"))
    });
    let home = tempfile::tempdir().expect("home");
    let output = tracker(home.path(), &url, &ENABLE, None);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let id = regex_lite::Regex::new(r"\(relay request [0-9a-f]{16}\)").expect("regex");
    assert!(id.is_match(&stderr), "{stderr}");
}

/// A relay that lost this device refuses its sign-in exactly as it refuses a
/// bad proof; the enrolled device names the repair (TRK-234).
#[test]
fn a_device_the_relay_lost_is_told_to_run_repair() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    // The same origin, now with nothing stored.
    let (_restored, restored) = relay();

    let output = tracker(home.path(), &restored, &["sync", "now"], None);
    assert_eq!(output.status.code(), Some(5));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("run tracker sync repair"), "{stderr}");
    let status: serde_json::Value = serde_json::from_str(&success(
        home.path(),
        &restored,
        &["--json", "sync", "status"],
        None,
    ))
    .expect("JSON");
    let last_error = status["result"]["data"]["last_error"]
        .as_str()
        .expect("a failure");
    assert!(
        last_error.contains("run tracker sync repair"),
        "{last_error}"
    );

    success(home.path(), &restored, &["sync", "repair"], None);
    success(home.path(), &restored, &["sync", "now"], None);
}

#[test]
fn daemon_start_returns_only_once_the_daemon_answers() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    let _guard = StopDaemon(home.path(), url.clone());
    // A slow start (TRK-151): the daemon holds its lock well before it
    // listens. Debug builds read this delay; it widens what a slow CI
    // machine showed.
    let started = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["daemon", "start"])
        .env("TRACKER_HOME", home.path())
        .env("TRACKER_RELAY_URL", &url)
        .env("TRACKER_DAEMON_TEST_DELAY_MS", "700")
        .output()
        .expect("tracker should run");
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let status = daemon_status(home.path(), &url);
    assert_eq!(status["running"], true);
    assert!(status["version"].is_string(), "{status}");
}

// TRK-186: ops from a newer version are kept and skipped; say so, as the
// architecture promises (§5.2), until an upgrade applies them.
#[test]
fn changes_from_a_newer_version_warn_until_upgrade() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);
    let quiet = tracker(home.path(), &url, &["list"], None);
    assert!(String::from_utf8_lossy(&quiet.stderr).is_empty());

    let store = tracker_store::Store::open(home.path().join("tracker.sqlite3")).expect("store");
    let device = tracker_core::DeviceId::from_bytes([7; 16]);
    let newer = tracker_core::Op {
        id: tracker_core::OpId::from_bytes([7; 16]),
        device,
        actor: tracker_core::ActorId::from_bytes([7; 16]),
        hlc: tracker_core::Hlc::new(1, 0, device),
        project: tracker_core::ProjectId::from_bytes([7; 16]),
        kind: tracker_core::OpKind::TaskSet,
        kind_ver: 999,
        body: Vec::new(),
    };
    store
        .append_op(&newer, tracker_store::Origin::Remote, 1)
        .expect("append");

    let stderr =
        String::from_utf8_lossy(&tracker(home.path(), &url, &["list"], None).stderr).into_owned();
    assert!(
        stderr.contains("warning: 1 change from a newer version of Tracker is kept but not applied; upgrade tracker"),
        "{stderr}"
    );
}

#[test]
fn the_first_device_knows_the_account_inbox_right_after_enabling() {
    let (_runtime, url) = relay();
    let home = tempfile::tempdir().expect("home");
    new_account(home.path(), &url);

    let projects: serde_json::Value = serde_json::from_str(&success(
        home.path(),
        &url,
        &["--json", "project", "list"],
        None,
    ))
    .expect("JSON");
    let inbox = projects["result"]["data"][0]["id"]
        .as_str()
        .expect("the Inbox")
        .to_owned();
    let store = tracker_store::Store::open(home.path().join("tracker.sqlite3")).expect("store");
    assert_eq!(
        store
            .account_inbox()
            .expect("read")
            .map(|id| id.to_string()),
        Some(inbox),
        "before any other sync"
    );
    drop(store);
    let archived = tracker(home.path(), &url, &["project", "archive", "Inbox"], None);
    assert_eq!(
        archived.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&archived.stderr)
    );
}
