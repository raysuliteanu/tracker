//! `tracker sync devices`, `remove` and `retire` against a relay that keeps
//! device lists, on a loopback socket (encryption specification, "Removing a
//! device", Stage 1).

#![cfg(feature = "sync")]
#![allow(clippy::expect_used)]

use std::{
    io::Write as _,
    net::SocketAddr,
    path::Path,
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
};

use axum::response::IntoResponse as _;

const ORIGIN: &str = "https://relay.test";

/// What the relay does to some requests, while a test sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    /// `Info` says that the relay keeps no device lists, as before them.
    HideDeviceLists,
    /// Drops the connection of a request with this method whose path is
    /// this, as a relay that goes away does.
    Drop(&'static str, &'static str),
}

struct Relay {
    _runtime: tokio::runtime::Runtime,
    url: String,
    fault: Arc<Mutex<Fault>>,
}

impl Relay {
    fn set(&self, fault: Fault) {
        *self.fault.lock().expect("fault") = fault;
    }
}

fn relay_with(max_manifest: Option<u64>) -> Relay {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let mut config = tracker_server::Config::new(ORIGIN.parse().expect("origin"));
    config.device_list = true;
    config.rate_limits.requests_per_minute = 100_000;
    config.rate_limits.challenges_per_minute = 10_000;
    if let Some(limit) = max_manifest {
        config.sharing_limits.max_cut_digests = limit;
    }
    let fault = Arc::new(Mutex::new(Fault::None));
    let set = fault.clone();
    let address = runtime.block_on(async {
        let storage = tracker_server::SqliteStorage::open(":memory:")
            .await
            .expect("storage");
        let app = tracker_server::router(storage, config)
            .layer(axum::middleware::from_fn(
                move |request: axum::extract::Request, next: axum::middleware::Next| {
                    let fault = *set.lock().expect("fault");
                    let method = request.method().as_str().to_owned();
                    let path = request.uri().path().to_owned();
                    async move {
                        match fault {
                            Fault::Drop(on, at) if method == on && path == at => {
                                panic!("the relay goes away at {method} {path}")
                            }
                            Fault::HideDeviceLists if path == "/v1/info" => {
                                let response = next.run(request).await;
                                let body = axum::body::to_bytes(response.into_body(), 1 << 20)
                                    .await
                                    .expect("info body");
                                let mut info: serde_json::Value =
                                    serde_json::from_slice(&body).expect("info");
                                let fields = info.as_object_mut().expect("info object");
                                fields.remove("device_list");
                                fields.remove("max_cut_digests");
                                axum::Json(info).into_response()
                            }
                            _ => next.run(request).await,
                        }
                    }
                },
            ))
            .into_make_service_with_connect_info::<SocketAddr>();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
        address
    });
    Relay {
        _runtime: runtime,
        url: format!("http://{address}"),
        fault,
    }
}

fn relay() -> Relay {
    relay_with(None)
}

/// One device's store.
struct Device {
    home: tempfile::TempDir,
    url: String,
}

impl Device {
    fn new(url: &str) -> Self {
        Self {
            home: tempfile::tempdir().expect("home"),
            url: url.to_owned(),
        }
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    /// Runs tracker with `stdin` as its standard input, which is never a
    /// terminal here.
    fn run_with(&self, args: &[&str], stdin: Option<&str>) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(args)
            .env("TRACKER_HOME", self.home())
            .env("TRACKER_RELAY_URL", &self.url)
            .env("HOME", self.home())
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

    fn run(&self, args: &[&str]) -> Output {
        self.run_with(args, None)
    }

    /// Runs tracker with the local time zone `zone`; returns its stdout and
    /// stderr, whether or not it succeeded.
    fn run_in(&self, zone: &str, args: &[&str]) -> (String, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(args)
            .env("TRACKER_HOME", self.home())
            .env("TRACKER_RELAY_URL", &self.url)
            .env("HOME", self.home())
            .env("TRACKER_DAEMON", "off")
            .env("TZ", zone)
            .output()
            .expect("tracker should run");
        (
            String::from_utf8(output.stdout).expect("UTF-8"),
            String::from_utf8(output.stderr).expect("UTF-8"),
        )
    }

    /// Runs the daemon until it has synced and found this device removed,
    /// as a daemon that runs in the background does, then stops it.
    fn daemon_finds_removal(&self) {
        let mut daemon = Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(["daemon", "run"])
            .env("TRACKER_HOME", self.home())
            .env("TRACKER_RELAY_URL", &self.url)
            .env("HOME", self.home())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the daemon should run");
        let database = self.home().join("tracker.sqlite3");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        // Read directly: any tracker command would show the warning.
        let found = || {
            let Some(store) = tracker_store::Store::peek(&database).ok().flatten() else {
                return false;
            };
            let off = store.enrollment().ok().flatten().is_some_and(|enrollment| {
                enrollment.state == tracker_store::EnrollmentState::Disabled
            });
            off && matches!(
                store.own_device_state(),
                Ok(Some(tracker_store::OwnDeviceState::Removed { .. }))
            )
        };
        while !found() {
            assert!(
                std::time::Instant::now() < deadline,
                "the daemon did not find the removal"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        daemon.kill().ok();
        daemon.wait().expect("the daemon should stop");
    }

    /// Runs a command that must succeed; returns its stdout and stderr.
    fn ok_with(&self, args: &[&str], stdin: Option<&str>) -> (String, String) {
        let output = self.run_with(args, stdin);
        let stderr = String::from_utf8(output.stderr).expect("UTF-8");
        assert!(output.status.success(), "{}: {stderr}", args.join(" "));
        (String::from_utf8(output.stdout).expect("UTF-8"), stderr)
    }

    fn ok(&self, args: &[&str]) -> String {
        self.ok_with(args, None).0
    }

    /// Runs a command that must fail with `code`; returns its stderr.
    fn fails_with(&self, args: &[&str], stdin: Option<&str>, code: i32) -> String {
        let output = self.run_with(args, stdin);
        let stderr = String::from_utf8(output.stderr).expect("UTF-8");
        assert_eq!(
            output.status.code(),
            Some(code),
            "{}: {stderr}",
            args.join(" ")
        );
        stderr
    }

    fn fails(&self, args: &[&str], code: i32) -> String {
        self.fails_with(args, None, code)
    }

    /// Runs `args` with `--json`, checks the output against the schema, and
    /// returns its data.
    fn json_with(&self, args: &[&str], stdin: Option<&str>) -> serde_json::Value {
        let schema: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../../docs/json-schema.json"))
                .expect("schema should be valid JSON");
        let validator = jsonschema::validator_for(&schema).expect("schema should compile");
        let output = self.run_with(&[&["--json"], args].concat(), stdin);
        assert!(
            output.status.success(),
            "{} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
        let errors: Vec<_> = validator
            .iter_errors(&value)
            .map(|error| error.to_string())
            .collect();
        assert!(errors.is_empty(), "{}: {errors:?}: {value}", args.join(" "));
        value["result"]["data"].clone()
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        self.json_with(args, None)
    }

    /// Creates the account; returns its recovery phrase.
    fn create(&self) -> String {
        let enabled = self.json(&[
            "sync",
            "enable",
            "--relay",
            ORIGIN,
            "--secret-store",
            "file",
        ]);
        enabled["phrase"].as_str().expect("phrase").to_owned()
    }

    /// Joins the account of `phrase`; returns the command's stdout.
    fn join(&self, phrase: &str) -> String {
        self.ok_with(&JOIN, Some(&format!("{phrase}\n"))).0
    }

    fn sync(&self) {
        self.ok(&["sync", "now"]);
    }

    /// The listed devices, as `sync devices --json` gives them.
    fn devices(&self) -> Vec<serde_json::Value> {
        self.json(&["sync", "devices"])["devices"]
            .as_array()
            .expect("devices")
            .clone()
    }

    /// This device's full ID.
    fn id(&self) -> String {
        self.devices()
            .into_iter()
            .find(|device| device["current"] == true)
            .expect("this device")["id"]
            .as_str()
            .expect("id")
            .to_owned()
    }

    /// `doctor --offline`'s text, whether or not it found a problem.
    fn doctor(&self) -> String {
        String::from_utf8(self.run(&["doctor", "--offline"]).stdout).expect("UTF-8")
    }
}

const JOIN: [&str; 8] = [
    "sync",
    "enable",
    "--relay",
    ORIGIN,
    "--secret-store",
    "file",
    "--join",
    "--phrase-stdin",
];

/// The start of a device ID as text output shows it.
fn short(id: &str) -> String {
    id.replace('-', "")[..8].to_owned()
}

/// Three devices of one account, each synced once more after all joined, so
/// that every device has every name.
fn account(url: &str) -> (String, Device, Device, Device) {
    let first = Device::new(url);
    let phrase = first.create();
    let second = Device::new(url);
    second.join(&phrase);
    let third = Device::new(url);
    third.join(&phrase);
    for device in [&first, &second, &third, &first] {
        device.sync();
    }
    (phrase, first, second, third)
}

fn state_of(devices: &[serde_json::Value], id: &str) -> String {
    devices
        .iter()
        .find(|device| device["id"] == id)
        .expect("listed")["state"]
        .as_str()
        .expect("state")
        .to_owned()
}

#[test]
fn devices_lists_each_device_with_its_state_and_marks_this_one() {
    let relay = relay();
    let (_, first, second, third) = account(&relay.url);

    let devices = first.devices();
    assert_eq!(devices.len(), 3, "{devices:?}");
    for device in &devices {
        assert_eq!(device["state"], "live", "{device}");
        assert!(device["added"].is_string(), "{device}");
        assert_eq!(device["removal_waiting"], false, "{device}");
    }
    assert_eq!(
        first.json(&["sync", "devices"])["device_list"],
        true,
        "the account has a list"
    );

    let text = first.ok(&["sync", "devices"]);
    assert_eq!(text.lines().count(), 3, "{text}");
    assert_eq!(text.matches("(this device)").count(), 1, "{text}");
    assert_eq!(text.matches("live since ").count(), 3, "{text}");
    for device in [&first, &second, &third] {
        assert!(text.contains(&short(&device.id())), "{text}");
    }
}

#[test]
fn removing_a_device_says_what_it_does_and_the_removed_device_is_told() {
    let relay = relay();
    let (phrase, first, second, third) = account(&relay.url);
    third.ok(&["add", "Written on the lost laptop"]);
    third.sync();
    let target = third.id();

    let (stdout, stderr) = first.ok_with(
        &[
            "sync",
            "devices",
            "remove",
            &short(&target),
            "--phrase-stdin",
        ],
        Some(&format!("{phrase}\n")),
    );
    // Said before the phrase is read.
    assert!(
        stderr.contains(
            "Every other device of your account must run this version of Tracker or later"
        ),
        "{stderr}"
    );
    assert!(stderr.contains("can no longer sync"), "{stderr}");
    assert!(!stderr.contains(&phrase) && !stdout.contains(&phrase));
    assert!(stdout.starts_with("Removed "), "{stdout}");
    assert!(stdout.contains(&short(&target)), "{stdout}");
    assert!(stdout.contains("It can no longer sync."), "{stdout}");
    assert!(stdout.contains("does not change your keys"), "{stdout}");
    assert!(
        stdout.contains("Changes it had not sent are lost."),
        "{stdout}"
    );

    assert_eq!(state_of(&first.devices(), &target), "removed");
    second.sync();
    assert_eq!(state_of(&second.devices(), &target), "removed");
    let text = second.ok(&["sync", "devices"]);
    assert!(text.contains("removed "), "{text}");

    // The removed device learns it at its next sync, and keeps its tasks.
    let told = third.fails(&["sync", "now"], 5);
    assert!(
        told.contains("this device was removed from your account on"),
        "{told}"
    );
    assert!(told.contains("tracker sync enable --relay"), "{told}");
    assert!(third.ok(&["list"]).contains("Written on the lost laptop"));
    let status = third.ok(&["sync", "status"]);
    assert!(status.contains("sync: disabled"), "{status}");
    assert!(
        status.contains("this device: removed from your account on"),
        "{status}"
    );
    let status = third.json(&["sync", "status"]);
    assert_eq!(status["device_state"], "removed");
    assert!(third.doctor().contains("was removed from your account"));
    let again = third.fails(&["sync", "now"], 5);
    assert!(again.contains("was removed from your account"), "{again}");

    // Enabling again without the phrase cannot work, and says how to join.
    let refused = third.fails(
        &[
            "sync",
            "enable",
            "--relay",
            ORIGIN,
            "--secret-store",
            "file",
        ],
        4,
    );
    assert!(refused.contains("join the account again"), "{refused}");
    assert!(refused.contains("--join"), "{refused}");

    // Joining again with the phrase makes it a new device.
    let joined = third.join(&phrase);
    assert!(joined.contains("as a new device"), "{joined}");
    let new_id = third.id();
    assert_ne!(new_id, target);
    third.sync();
    first.sync();
    let devices = first.devices();
    assert_eq!(state_of(&devices, &target), "removed");
    assert_eq!(state_of(&devices, &new_id), "live");
    assert!(first.ok(&["list"]).contains("Written on the lost laptop"));
}

#[test]
fn a_removal_the_daemon_finds_is_said_once_by_the_next_command_in_local_time() {
    let relay = relay();
    let (phrase, first, _second, third) = account(&relay.url);
    let target = third.id();
    first.ok_with(
        &[
            "sync",
            "devices",
            "remove",
            &short(&target),
            "--phrase-stdin",
        ],
        Some(&format!("{phrase}\n")),
    );
    let removed_at: jiff::Timestamp = first
        .devices()
        .iter()
        .find(|device| device["id"] == target.as_str())
        .expect("listed")["state_since"]
        .as_str()
        .expect("removal time")
        .parse()
        .expect("RFC 3339");
    // A zone 12 hours behind or 14 ahead, whichever puts the removal on
    // another day than in UTC, as near midnight UTC.
    let utc = removed_at.to_zoned_datetime(jiff::tz::TimeZone::UTC);
    let zone = if utc.hour() < 12 {
        "Etc/GMT+12"
    } else {
        "Pacific/Kiritimati"
    };
    let local = removed_at
        .to_zoned_datetime(jiff::tz::TimeZone::get(zone).expect("zone"))
        .date()
        .to_string();
    let utc_date = utc.date().to_string();
    assert_ne!(local, utc_date);

    third.daemon_finds_removal();

    let (_, said) = third.run_in(zone, &["list"]);
    assert!(
        said.contains(&format!(
            "warning: this device was removed from your account on {local}; its tasks stay here and no longer sync"
        )),
        "{said}"
    );
    assert!(said.contains("--join"), "it says how to sync again: {said}");
    assert!(!said.contains(&utc_date), "{said}");
    let (_, again) = third.run_in(zone, &["list"]);
    assert!(!again.contains("removed"), "once: {again}");
    // The commands that report state go on saying it.
    let (status, status_err) = third.run_in(zone, &["sync", "status"]);
    assert!(
        status.contains(&format!(
            "this device: removed from your account on {local}"
        )),
        "{status}"
    );
    assert!(!status_err.contains("warning"), "{status_err}");
    let (_, devices) = third.run_in(zone, &["sync", "devices"]);
    assert_eq!(
        devices
            .matches(&format!(
                "this device was removed from your account on {local}"
            ))
            .count(),
        1,
        "{devices}"
    );
    let (doctor, _) = third.run_in(zone, &["doctor", "--offline"]);
    assert!(
        doctor.contains(&format!("was removed from your account on {local}")),
        "{doctor}"
    );
    let (_, now) = third.run_in(zone, &["sync", "now"]);
    assert_eq!(
        now.matches("was removed from your account").count(),
        1,
        "said by the error alone: {now}"
    );
}

/// Both ways of opening the terminal UI say it once, as `tracker` does
/// after every command: here they refuse, with no terminal, and say it then.
#[cfg(feature = "tui")]
#[test]
fn the_terminal_ui_says_a_removal_once_too() {
    let relay = relay();
    let (phrase, first, _second, third) = account(&relay.url);
    let target = third.id();
    first.ok_with(
        &["sync", "devices", "remove", &target, "--phrase-stdin"],
        Some(&format!("{phrase}\n")),
    );
    third.daemon_finds_removal();
    let tui = |binary: &str, args: &[&str]| {
        let output = Command::new(binary)
            .args(args)
            .env("TRACKER_HOME", third.home())
            .env("HOME", third.home())
            .env("TRACKER_DAEMON", "off")
            .stdin(Stdio::null())
            .output()
            .expect("the TUI should run");
        String::from_utf8(output.stderr).expect("UTF-8")
    };

    let said = tui(env!("CARGO_BIN_EXE_tracker-tui"), &[]);
    assert_eq!(
        said.matches("warning: this device was removed from your account on")
            .count(),
        1,
        "{said}"
    );
    let again = tui(env!("CARGO_BIN_EXE_tracker"), &["tui"]);
    assert!(!again.contains("removed"), "once: {again}");
}

#[test]
fn a_removal_a_command_finds_is_not_said_twice() {
    let relay = relay();
    let (phrase, first, _second, third) = account(&relay.url);
    let target = third.id();
    first.ok_with(
        &["sync", "devices", "remove", &target, "--phrase-stdin"],
        Some(&format!("{phrase}\n")),
    );

    let told = third.fails(&["sync", "now"], 5);

    assert_eq!(
        told.matches("was removed from your account").count(),
        1,
        "the error says it, and the warning line does not repeat it: {told}"
    );
    let (_, later) = third.run_in("UTC", &["list"]);
    assert!(!later.contains("removed"), "said already: {later}");
}

#[test]
fn repair_with_a_relay_that_keeps_no_device_lists_says_it_must_be_upgraded() {
    let relay = relay();
    let (_phrase, first, _second, _third) = account(&relay.url);
    relay.set(Fault::HideDeviceLists);

    let refused = first.fails(&["sync", "repair"], 5);

    assert!(
        refused.contains(
            "error: repair failed: the relay does not keep device lists, and this account has one, so repair cannot return it; whoever runs the relay must upgrade it, then run tracker sync repair again"
        ),
        "{refused}"
    );
}

/// Sharing and repair commands sync too, and so may be the ones that find
/// the removal.
#[cfg(feature = "sharing")]
#[test]
fn a_removal_a_sharing_or_repair_command_finds_is_not_said_twice() {
    let relay = relay();
    let (phrase, first, second, third) = account(&relay.url);
    for device in [&second, &third] {
        first.ok_with(
            &["sync", "devices", "remove", &device.id(), "--phrase-stdin"],
            Some(&format!("{phrase}\n")),
        );
    }

    for (device, args) in [
        (&third, &["share", "invites"][..]),
        (&second, &["sync", "repair"][..]),
    ] {
        let told = device.fails(args, 5);
        assert_eq!(
            told.matches("was removed from your account").count(),
            1,
            "{}: the error says it, and the warning line does not repeat it: {told}",
            args.join(" ")
        );
        assert!(told.contains("--join"), "it says how to sync again: {told}");
        let (_, later) = device.run_in("UTC", &["list"]);
        assert!(!later.contains("removed"), "said already: {later}");
    }
}

#[test]
fn removal_as_json_and_a_device_already_removed() {
    let relay = relay();
    let (phrase, first, second, third) = account(&relay.url);
    let target = third.id();
    let removed = first.json_with(
        &["sync", "devices", "remove", &target, "--phrase-stdin"],
        Some(&format!("{phrase}\n")),
    );
    assert_eq!(removed["device"], target.as_str());
    assert_eq!(removed["outcome"], "removed");
    assert!(removed["changes"].is_u64(), "{removed}");
    assert!(
        removed["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning.as_str().is_some_and(|text| text.contains("keys"))),
        "{removed}"
    );

    // Asked again, from another device: nothing to do, and no phrase needed.
    second.sync();
    let (stdout, _) = second.ok_with(&["sync", "devices", "remove", &short(&target)], None);
    assert!(stdout.contains("was already removed on"), "{stdout}");
    let again = second.json(&["sync", "devices", "remove", &short(&target)]);
    assert_eq!(again["outcome"], "already_removed");
}

#[test]
fn each_refusal_of_a_removal_has_its_exit_code() {
    let relay = relay_with(None);
    let (phrase, first, _second, third) = account(&relay.url);
    let line = format!("{phrase}\n");
    let target = short(&third.id());

    let own = first.fails(&["sync", "devices", "remove", &short(&first.id())], 4);
    assert!(own.contains("tracker sync devices retire"), "{own}");

    let unknown = first.fails(&["sync", "devices", "remove", "ffffffff"], 3);
    assert!(unknown.contains("tracker sync devices"), "{unknown}");

    let bad = first.fails(&["sync", "devices", "remove", ""], 2);
    assert!(bad.contains("device"), "{bad}");

    // Every test device has the same host name, so it names all three.
    if let Some(name) = first.devices()[0]["name"].as_str() {
        let ambiguous = first.fails(&["sync", "devices", "remove", name], 4);
        assert!(ambiguous.contains("ambiguous"), "{ambiguous}");
        assert!(ambiguous.contains(&target), "{ambiguous}");
    }

    let no_terminal = first.fails(&["sync", "devices", "remove", &target], 2);
    assert!(no_terminal.contains("--phrase-stdin"), "{no_terminal}");
    assert!(!no_terminal.contains("Removing "), "{no_terminal}");

    let other = Device::new(&relay.url);
    let other_phrase = other.create();
    let wrong = first.fails_with(
        &["sync", "devices", "remove", &target, "--phrase-stdin"],
        Some(&format!("{other_phrase}\n")),
        2,
    );
    assert!(wrong.contains("another account"), "{wrong}");
    assert!(wrong.contains("nothing was removed"), "{wrong}");

    let malformed = first.fails_with(
        &["sync", "devices", "remove", &target, "--phrase-stdin"],
        Some("not a phrase\n"),
        2,
    );
    assert!(!malformed.is_empty());

    relay.set(Fault::HideDeviceLists);
    let old_relay = first.fails_with(
        &["sync", "devices", "remove", &target, "--phrase-stdin"],
        Some(&line),
        5,
    );
    assert!(
        old_relay.contains("does not keep device lists"),
        "{old_relay}"
    );
    relay.set(Fault::None);

    // Nothing was removed by any of them.
    assert_eq!(state_of(&first.devices(), &third.id()), "live");
}

#[test]
fn a_device_with_more_changes_than_the_relay_takes_is_not_removed() {
    let relay = relay_with(Some(0));
    let (phrase, first, _second, third) = account(&relay.url);
    let refused = first.fails_with(
        &[
            "sync",
            "devices",
            "remove",
            &short(&third.id()),
            "--phrase-stdin",
        ],
        Some(&format!("{phrase}\n")),
        4,
    );
    assert!(refused.contains("nothing was removed"), "{refused}");
    assert!(
        refused.contains("TRACKER_SERVER_MAX_CUT_DIGESTS"),
        "{refused}"
    );
    assert_eq!(state_of(&first.devices(), &third.id()), "live");
}

#[test]
fn an_interrupted_removal_is_listed_and_the_next_sync_finishes_it() {
    let relay = relay();
    let (phrase, first, _second, third) = account(&relay.url);
    let target = third.id();
    relay.set(Fault::Drop("POST", "/v1/device-list"));
    let (stdout, _) = first.ok_with(
        &[
            "sync",
            "devices",
            "remove",
            &short(&target),
            "--phrase-stdin",
        ],
        Some(&format!("{phrase}\n")),
    );
    assert!(stdout.contains("is not finished"), "{stdout}");
    relay.set(Fault::None);

    let devices = first.devices();
    let listed = devices
        .iter()
        .find(|device| device["id"] == target.as_str())
        .expect("listed");
    assert_eq!(listed["removal_waiting"], true, "{listed}");
    let text = first.ok(&["sync", "devices"]);
    assert!(text.contains("is not finished"), "{text}");
    assert!(first.doctor().contains("is not finished"));
    let status = first.json(&["sync", "status"]);
    assert_eq!(status["device_removals_waiting"][0], target.as_str());

    let synced = first.ok(&["sync", "now"]);
    assert!(synced.contains("finished removing"), "{synced}");
    assert_eq!(state_of(&first.devices(), &target), "removed");
    assert!(!first.doctor().contains("is not finished"));
}

#[test]
fn retiring_a_device_turns_its_sync_off_and_other_devices_see_it() {
    let relay = relay();
    let (_, first, second, _third) = account(&relay.url);
    second.ok(&["add", "Sent before retiring"]);
    let id = second.id();

    let refused = second.fails(&["sync", "devices", "retire"], 2);
    assert!(refused.contains("--yes"), "{refused}");

    let (stdout, _) = second.ok_with(&["sync", "devices", "retire", "--yes"], None);
    assert!(
        stdout.contains("This device retired from your account"),
        "{stdout}"
    );
    assert!(stdout.contains("its tasks stay here"), "{stdout}");

    let told = second.fails(&["sync", "now"], 5);
    assert!(
        told.contains("this device retired from your account on"),
        "{told}"
    );
    assert!(second.ok(&["list"]).contains("Sent before retiring"));
    assert_eq!(second.json(&["sync", "status"])["device_state"], "retired");

    first.sync();
    assert_eq!(state_of(&first.devices(), &id), "retired");
    assert!(first.ok(&["list"]).contains("Sent before retiring"));
    let text = first.ok(&["sync", "devices"]);
    assert!(text.contains("retired "), "{text}");
}

#[test]
fn retiring_as_json() {
    let relay = relay();
    let (_, _first, second, _third) = account(&relay.url);
    let retired = second.json(&["sync", "devices", "retire", "--yes"]);
    assert_eq!(retired["outcome"], "retired");
    assert_eq!(retired["unsent"], 0);
}

#[test]
fn without_a_device_list_retiring_says_how_to_create_one() {
    let relay = relay();
    relay.set(Fault::HideDeviceLists);
    let first = Device::new(&relay.url);
    let phrase = first.create();
    let second = Device::new(&relay.url);
    second.join(&phrase);
    relay.set(Fault::None);
    second.sync();

    let json = second.json(&["sync", "devices"]);
    assert_eq!(json["device_list"], false);
    for device in json["devices"].as_array().expect("devices") {
        assert!(device["state"].is_null(), "{device}");
    }
    let text = second.ok(&["sync", "devices"]);
    assert_eq!(text.lines().count(), 2, "{text}");
    assert!(!text.contains("live"), "{text}");

    let refused = second.fails(&["sync", "devices", "retire", "--yes"], 4);
    assert!(refused.contains("no device list yet"), "{refused}");
    assert!(
        refused.contains("tracker sync enable --relay https://relay.test --join"),
        "{refused}"
    );

    // As it says: joining again on this device creates the list.
    let (created, _) = second.ok_with(&JOIN, Some(&format!("{phrase}\n")));
    assert!(created.contains("device list"), "{created}");
    assert_eq!(second.json(&["sync", "devices"])["device_list"], true);
    second.ok(&["sync", "devices", "retire", "--yes"]);
}

#[test]
fn a_device_whose_join_stopped_before_the_list_is_told_to_join_again() {
    let relay = relay();
    let first = Device::new(&relay.url);
    let phrase = first.create();
    first.sync();
    let second = Device::new(&relay.url);
    relay.set(Fault::Drop("POST", "/v1/device-list"));
    second.fails_with(&JOIN, Some(&format!("{phrase}\n")), 1);
    relay.set(Fault::None);

    let told = second.fails(&["sync", "now"], 5);
    assert!(told.contains("not on the account's device list"), "{told}");
    assert!(told.contains("--join"), "{told}");
    assert_eq!(
        second.json(&["sync", "status"])["device_state"],
        "not_listed"
    );
    assert!(second.doctor().contains("not on the account's device list"));
    let id = second.id();
    assert_eq!(state_of(&first.devices(), &id), "not_listed");

    let (finished, _) = second.ok_with(&JOIN, Some(&format!("{phrase}\n")));
    assert!(finished.contains("device list"), "{finished}");
    assert_eq!(second.id(), id, "the same device");
    second.sync();
    assert_eq!(state_of(&first.devices(), &id), "live");
}
