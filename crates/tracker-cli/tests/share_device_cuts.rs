//! A device removed from a person's account, in a project someone else
//! owns, against a relay with sharing and device lists on a loopback socket:
//! Ray owns a project shared with Dana and Lee, and Dana removes one of her
//! two devices (encryption specification, "Device cuts in shared projects"
//! and "The removed device"). Until Ray's device has synced, what the
//! removed device signs still counts in the project.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

use axum::response::IntoResponse as _;
use std::{
    io::Write as _,
    net::SocketAddr,
    path::Path,
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
};

const ORIGIN: &str = "https://relay.test";
const PROJECT: &str = "YouTube channel";

/// What the relay does to some requests, while a test sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    /// Answers that it holds no manifest for any device cut, as a relay at
    /// fault does.
    HideDeviceCuts,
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

fn relay_with(max_cut_digests: Option<u64>) -> Relay {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let mut config = tracker_server::Config::new(ORIGIN.parse().expect("origin"));
    config.sharing = true;
    config.removal = true;
    config.device_list = true;
    // Several people's devices share one loopback address.
    config.rate_limits.requests_per_minute = 100_000;
    config.rate_limits.challenges_per_minute = 10_000;
    if let Some(limit) = max_cut_digests {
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
                    let hide = *set.lock().expect("fault") == Fault::HideDeviceCuts
                        && request.method() == "GET"
                        && request.uri().path().contains("/device-cuts/");
                    async move {
                        if hide {
                            // The relay's answer for a manifest it does not hold.
                            return (
                                axum::http::StatusCode::NOT_FOUND,
                                axum::Json(serde_json::json!({ "code": "not_found" })),
                            )
                                .into_response();
                        }
                        next.run(request).await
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

    fn run_with(&self, args: &[&str], stdin: Option<&str>) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(args)
            .env("TRACKER_HOME", self.home())
            .env("TRACKER_RELAY_URL", &self.url)
            .env("HOME", self.home())
            // Tests start no daemon.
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

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("UTF-8")
    }

    /// Runs a command that must succeed, and returns its stderr.
    fn warns(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{}: {output:?}", args.join(" "));
        String::from_utf8(output.stderr).expect("UTF-8")
    }

    /// Runs a command that must fail with `code`, and returns its stderr.
    fn fails(&self, args: &[&str], code: i32) -> String {
        let output = self.run(args);
        let stderr = String::from_utf8(output.stderr).expect("UTF-8");
        assert_eq!(
            output.status.code(),
            Some(code),
            "{}: {stderr}",
            args.join(" ")
        );
        stderr
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        let schema: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../../docs/json-schema.json"))
                .expect("schema should be valid JSON");
        let validator = jsonschema::validator_for(&schema).expect("schema should compile");
        let output = self.run(&[&["--json"], args].concat());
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

    /// Enables sync, sets the name and publishes the share code; returns the
    /// code and the recovery phrase.
    fn ready(&self, name: &str) -> (String, String) {
        let enabled = self.json(&[
            "sync",
            "enable",
            "--relay",
            ORIGIN,
            "--secret-store",
            "file",
        ]);
        self.ok(&["config", "set", "name", name]);
        let code = self.json(&["share", "id"])["share_code"]
            .as_str()
            .expect("share code")
            .to_owned();
        (code, enabled["phrase"].as_str().expect("phrase").to_owned())
    }

    /// Another device of the account whose recovery phrase is `phrase`.
    fn join(url: &str, phrase: &str) -> Self {
        let device = Self::new(url);
        let output = device.run_with(
            &[
                "sync",
                "enable",
                "--relay",
                ORIGIN,
                "--secret-store",
                "file",
                "--join",
                "--phrase-stdin",
            ],
            Some(&format!("{phrase}\n")),
        );
        assert!(output.status.success(), "join: {output:?}");
        device
    }

    fn sync(&self) {
        self.ok(&["sync", "now"]);
    }

    /// This device's ID and its start, as `sync devices` shows it.
    fn id(&self) -> (String, String) {
        let devices = self.json(&["sync", "devices"]);
        let this = devices["devices"]
            .as_array()
            .expect("devices")
            .iter()
            .find(|device| device["current"] == true)
            .expect("this device")
            .clone();
        (
            this["id"].as_str().expect("id").to_owned(),
            this["short_id"].as_str().expect("short ID").to_owned(),
        )
    }

    /// Removes the device `id` of this account with `phrase`.
    fn remove(&self, id: &str, phrase: &str) {
        let output = self.run_with(
            &["sync", "devices", "remove", id, "--phrase-stdin"],
            Some(&format!("{phrase}\n")),
        );
        assert!(output.status.success(), "remove: {output:?}");
    }

    /// `doctor --offline`'s text, whether or not it found a problem.
    fn doctor(&self) -> String {
        String::from_utf8(self.run(&["doctor", "--offline"]).stdout).expect("UTF-8")
    }
}

/// Ray owns `PROJECT` (key YT), shared with Dana and Lee, who accepted.
/// Dana has a second device, her old laptop, which wrote a task in YT.
/// Everyone has synced but Lee, who has not seen that task.
struct Team {
    ray: Device,
    dana: Device,
    dana_phrase: String,
    laptop: Device,
    lee: Device,
}

fn team(url: &str, tasks: usize) -> Team {
    let ray = Device::new(url);
    ray.ok(&["project", "add", PROJECT, "--key", "YT"]);
    ray.ok(&["add", "Write the script", "--project", PROJECT]);
    let (ray_code, _) = ray.ready("Ray");
    let dana = Device::new(url);
    let (dana_code, dana_phrase) = dana.ready("Dana");
    let lee = Device::new(url);
    let (lee_code, _) = lee.ready("Lee");
    for code in [&dana_code, &lee_code] {
        ray.ok(&["share", "invite", PROJECT, code]);
    }
    for member in [&dana, &lee] {
        member.ok(&["share", "invites"]);
        member.ok(&["share", "accept", "1", "--from", &ray_code]);
    }
    ray.sync();
    lee.sync();
    let laptop = Device::join(url, &dana_phrase);
    dana.sync();
    for n in 0..tasks {
        laptop.ok(&[
            "add",
            &format!("From the old laptop {n}"),
            "--project",
            "YT",
        ]);
    }
    laptop.sync();
    dana.sync();
    Team {
        ray,
        dana,
        dana_phrase,
        laptop,
        lee,
    }
}

#[test]
fn the_person_s_other_devices_say_the_project_waits_for_its_owner_s_device() {
    let relay = relay_with(None);
    let Team {
        ray,
        dana,
        dana_phrase,
        laptop,
        lee,
    } = team(&relay.url, 1);
    let (laptop_id, laptop_short) = laptop.id();
    dana.remove(&laptop_id, &dana_phrase);

    let warning = dana.warns(&["sync", "now"]);

    // A wait, not a failure, that names the project and the device.
    assert!(
        warning
            .contains("warning: YouTube channel waits for its owner's device, after you removed "),
        "{warning}"
    );
    assert!(warning.contains(&format!("({laptop_short})")), "{warning}");
    assert!(
        warning.contains(
            "until the owner's device has synced, it still accepts changes signed by that device"
        ),
        "{warning}"
    );
    assert!(!warning.contains("failing"), "{warning}");
    let status = dana.ok(&["sync", "status"]);
    assert!(
        status.contains("waiting: YouTube channel waits for its owner's device"),
        "{status}"
    );
    assert!(!status.contains("last error"), "{status}");
    let json = dana.json(&["sync", "status"]);
    assert!(json["last_error"].is_null(), "{json}");
    assert!(
        json["waiting"]
            .as_str()
            .is_some_and(|waiting| waiting.contains(&laptop_short)),
        "{json}"
    );
    let doctor = dana.doctor();
    assert!(
        doctor.contains("YouTube channel waits for its owner's device, after you removed"),
        "{doctor}"
    );
    assert!(
        doctor.contains("ask the owner to run tracker sync now"),
        "{doctor}"
    );

    // Once Ray's device has synced, nothing waits.
    ray.sync();
    dana.sync();
    assert!(!dana.warns(&["list"]).contains("waits"));
    assert!(!dana.doctor().contains("owner's device"));
    lee.sync();
    assert!(
        lee.ok(&["list", "--project", "YT"])
            .contains("From the old laptop 0"),
        "what the device sent before its removal still counts"
    );
}

#[test]
fn a_removed_device_with_more_changes_than_the_relay_takes_is_named_to_the_owner() {
    let relay = relay_with(Some(3));
    let Team {
        ray,
        dana,
        dana_phrase,
        laptop,
        ..
    } = team(&relay.url, 4);
    let (laptop_id, laptop_short) = laptop.id();
    dana.remove(&laptop_id, &dana_phrase);

    let warning = ray.warns(&["sync", "now"]);

    assert!(warning.contains("warning: sync is failing: "), "{warning}");
    // The engine's error does not name the device; doctor does.
    assert!(
        warning.contains("a device removed from a person's account signed 4 changes in YouTube channel, more than the 3 the relay accepts"),
        "{warning}"
    );
    assert!(
        warning.contains("TRACKER_SERVER_MAX_CUT_DIGESTS"),
        "{warning}"
    );
    let doctor = ray.doctor();
    assert!(doctor.contains(&laptop_short), "{doctor}");
    assert!(doctor.contains("tracker sync now"), "{doctor}");
}

/// After the relay lost everything, the owner's repair returns his own
/// device list and the list of the old laptop's changes that count in the
/// project; Dana's device list waits for her repair, since the relay lost
/// her account, and her repair returns it.
#[test]
fn repair_says_what_it_returned_of_the_device_lists() {
    let relay = relay_with(None);
    let Team {
        mut ray,
        mut dana,
        dana_phrase,
        laptop,
        ..
    } = team(&relay.url, 1);
    let (laptop_id, laptop_short) = laptop.id();
    dana.remove(&laptop_id, &dana_phrase);
    ray.sync();
    dana.sync();
    let wiped = relay_with(None);
    ray.url.clone_from(&wiped.url);
    dana.url.clone_from(&wiped.url);

    let text = ray.ok(&["sync", "repair"]);

    assert!(
        text.contains("restored 1 entry of your account's device list\n"),
        "{text}"
    );
    assert!(
        text.contains(
            "the relay refuses entry 1 of Dana's device list; it waits for their repair or the project owner's\n"
        ),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "  restored the list of changes that count from Dana's removed device {}\n",
            &laptop_short[..8]
        )),
        "{text}"
    );
    let dana_list = |repaired: &serde_json::Value| {
        repaired["account_lists"]
            .as_array()
            .expect("account lists")
            .iter()
            .find(|list| list["name"] == "Dana")
            .expect("Dana's list")
            .clone()
    };
    let list = dana_list(&ray.json(&["sync", "repair"]));
    assert_eq!(list["outcome"], "refused", "{list}");
    assert_eq!(list["index"], 1, "{list}");

    let (code, text) = {
        let output = dana.run(&["sync", "repair"]);
        (
            output.status.code(),
            String::from_utf8(output.stdout).expect("UTF-8"),
        )
    };
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("restored 3 entries of your account's device list\n"),
        "{text}"
    );
    assert!(
        text.contains("restored the list of changes that count from your removed device ")
            && text.contains(&format!("{laptop_short})\n")),
        "{text}"
    );
    let repaired = dana.json(&["sync", "repair"]);
    assert_eq!(
        repaired["device_list"],
        serde_json::json!({ "entries_restored": [], "manifests_restored": [] }),
        "returned already"
    );
    let list = dana_list(&ray.json(&["sync", "repair"]));
    assert_eq!(list["outcome"], "complete", "{list}");
    assert_eq!(list["entries_restored"], serde_json::json!([]), "{list}");
}

#[test]
fn a_relay_that_does_not_serve_a_removed_device_s_list_stops_the_project() {
    let relay = relay_with(None);
    let Team {
        ray,
        dana,
        dana_phrase,
        laptop,
        ..
    } = team(&relay.url, 1);
    let (laptop_id, _) = laptop.id();
    dana.remove(&laptop_id, &dana_phrase);
    ray.sync();
    // Pat joins after the removal counts, so Pat's device judges the old
    // laptop's change by the roster's record of it, which needs its list.
    let pat = Device::new(&relay.url);
    let (pat_code, _) = pat.ready("Pat");
    let ray_code = ray.json(&["share", "id"])["share_code"]
        .as_str()
        .expect("share code")
        .to_owned();
    ray.ok(&["share", "invite", PROJECT, &pat_code]);
    pat.ok(&["share", "invites"]);
    relay.set(Fault::HideDeviceCuts);
    pat.ok(&["share", "accept", "1", "--from", &ray_code]);

    let failed = pat.fails(&["sync", "now"], 5);

    assert!(
        failed.contains("error: sync failed for YouTube channel: "),
        "{failed}"
    );
    assert!(
        failed.contains(
            "the relay does not serve the list of which changes of a removed device count"
        ),
        "{failed}"
    );
    assert!(failed.contains("tell whoever runs it"), "{failed}");
    assert!(!failed.contains("device cut"), "plain words: {failed}");
    assert!(
        !pat.ok(&["list", "--project", "YT"])
            .contains("From the old laptop 0"),
        "the change waits"
    );
    relay.set(Fault::None);
    pat.sync();
    assert!(
        pat.ok(&["list", "--project", "YT"])
            .contains("From the old laptop 0")
    );
}
