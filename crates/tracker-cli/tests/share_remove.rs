//! `tracker share remove` against a relay that enforces removal, on a
//! loopback socket: Ray owns a project shared with Dana and Lee, and removes
//! one of them (sharing phase 2 design §7).

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

use std::{
    net::SocketAddr,
    path::Path,
    process::{Command, Output},
    sync::{Arc, Mutex},
};

use axum::response::IntoResponse as _;

const ORIGIN: &str = "https://relay.test";
const PROJECT: &str = "YouTube channel";

/// What the relay does to some requests, while a test sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    /// Drops the connection of a request with this method whose path ends
    /// with or contains this text, as a relay that goes away does.
    Drop(&'static str, &'static str),
    /// Answers that no key update waits, as when one never arrived.
    NoKeyUpdates,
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

/// A relay with sharing for `ORIGIN`; `removal` sets whether its `Info`
/// reports that it enforces removal, and `max_cut_digests` its limit.
fn relay_with(removal: bool, max_cut_digests: Option<u64>) -> Relay {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let mut config = tracker_server::Config::new(ORIGIN.parse().expect("origin"));
    config.sharing = true;
    config.removal = removal;
    // Four people's devices share one loopback address.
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
                    let fault = *set.lock().expect("fault");
                    let method = request.method().as_str().to_owned();
                    let path = request.uri().path().to_owned();
                    async move {
                        match fault {
                            Fault::Drop(on, part) if method == on && path.contains(part) => {
                                panic!("the relay goes away at {method} {path}")
                            }
                            Fault::NoKeyUpdates if method == "GET" && path == "/v1/key-updates" => {
                                axum::Json(serde_json::json!({"updates": [], "next_after": null}))
                                    .into_response()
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
    relay_with(true, None)
}

/// One person's store.
struct Person {
    home: tempfile::TempDir,
    url: String,
}

impl Person {
    fn new(url: &str) -> Self {
        Self {
            home: tempfile::tempdir().expect("home"),
            url: url.to_owned(),
        }
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(args)
            .env("TRACKER_HOME", self.home())
            .env("TRACKER_RELAY_URL", &self.url)
            .env("HOME", self.home())
            // Tests start no daemon.
            .env("TRACKER_DAEMON", "off")
            .output()
            .expect("tracker should run")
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

    /// Runs `args` with `--json`, checks the output against the schema, and
    /// returns its data.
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

    /// Enables sync, sets the name and publishes the share code.
    fn ready(&self, name: &str) -> String {
        self.ready_with_phrase(name).0
    }

    /// As `ready`, with the account's recovery phrase, for another device.
    fn ready_with_phrase(&self, name: &str) -> (String, String) {
        let enabled: serde_json::Value = serde_json::from_str(&self.ok(&[
            "--json",
            "sync",
            "enable",
            "--relay",
            ORIGIN,
            "--secret-store",
            "file",
        ]))
        .expect("JSON");
        self.ok(&["config", "set", "name", name]);
        let code = self.json(&["share", "id"])["share_code"]
            .as_str()
            .expect("share code")
            .to_owned();
        let phrase = enabled["result"]["data"]["phrase"]
            .as_str()
            .expect("phrase")
            .to_owned();
        (code, phrase)
    }

    /// Another device of the account whose recovery phrase is `phrase`.
    fn join(url: &str, phrase: &str) -> Self {
        use std::io::Write as _;
        let device = Self::new(url);
        let mut child = Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args([
                "sync",
                "enable",
                "--relay",
                ORIGIN,
                "--secret-store",
                "file",
                "--join",
                "--phrase-stdin",
            ])
            .env("TRACKER_HOME", device.home())
            .env("TRACKER_RELAY_URL", url)
            .env("HOME", device.home())
            .env("TRACKER_DAEMON", "off")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("tracker should run");
        writeln!(child.stdin.take().expect("stdin"), "{phrase}").expect("phrase");
        let output = child.wait_with_output().expect("tracker should finish");
        assert!(output.status.success(), "join: {output:?}");
        device
    }

    fn sync(&self) {
        self.ok(&["sync", "now"]);
    }

    /// `doctor --offline`'s text, whether or not it found a problem.
    fn doctor(&self) -> String {
        String::from_utf8(self.run(&["doctor", "--offline"]).stdout).expect("UTF-8")
    }

    /// `doctor --offline`'s text, which must find no problem.
    fn doctor_passes(&self) -> String {
        let output = self.run(&["doctor", "--offline"]);
        let text = String::from_utf8(output.stdout).expect("UTF-8");
        assert!(output.status.success(), "{text}");
        text
    }
}

/// Ray owns `PROJECT` (key YT), shared with Dana and Lee, who accepted; Pat
/// is invited and has not accepted. Everyone has synced.
struct Team {
    ray: Person,
    ray_phrase: String,
    dana: Person,
    lee: Person,
    pat_code: String,
}

fn team(url: &str) -> Team {
    let ray = Person::new(url);
    ray.ok(&["project", "add", PROJECT, "--key", "YT"]);
    ray.ok(&["add", "Write the script", "--project", PROJECT]);
    let (ray_code, ray_phrase) = ray.ready_with_phrase("Ray");
    let dana = Person::new(url);
    let dana_code = dana.ready("Dana");
    let lee = Person::new(url);
    let lee_code = lee.ready("Lee");
    let pat = Person::new(url);
    let pat_code = pat.ready("Pat");
    for code in [&dana_code, &lee_code, &pat_code] {
        ray.ok(&["share", "invite", PROJECT, code]);
    }
    for member in [&dana, &lee] {
        member.ok(&["share", "invites"]);
        member.ok(&["share", "accept", "1", "--from", &ray_code]);
    }
    ray.sync();
    dana.sync();
    lee.sync();
    Team {
        ray,
        ray_phrase,
        dana,
        lee,
        pat_code,
    }
}

/// The people of YT in `person`'s store, as `name state` pairs.
fn members(person: &Person) -> Vec<(String, String)> {
    person.json(&["share", "members", "YT"])["people"]
        .as_array()
        .expect("people")
        .iter()
        .map(|person| {
            (
                person["name"].as_str().unwrap_or("-").to_owned(),
                person["state"].as_str().expect("state").to_owned(),
            )
        })
        .collect()
}

fn pair(name: &str, state: &str) -> (String, String) {
    (name.to_owned(), state.to_owned())
}

#[test]
fn removing_a_member_says_what_happened_and_the_removed_device_is_told_once() {
    let relay = relay();
    let Team { ray, dana, lee, .. } = team(&relay.url);
    ray.ok(&["add", "Cut the trailer", "--project", "YT", "--for", "dana"]);
    ray.ok(&["add", "Film the intro", "--project", "YT", "--for", "dana"]);
    ray.ok(&["add", "Upload", "--project", "YT", "--for", "dana"]);
    ray.ok(&["done", "YT-4"]);
    dana.ok(&["add", "Not sent", "--project", "YT"]);

    let text = ray.ok(&["share", "remove", "YT", "Dana"]);

    assert_eq!(
        text.lines().take(4).collect::<Vec<_>>(),
        [
            "Removed Dana from YouTube channel (YT).",
            "Dana keeps what they already received, and can read nothing written from now on.",
            "2 open tasks that were assigned to Dana are now unassigned.",
            "Sent the project's new key to 2 people.",
        ],
        "{text}"
    );
    assert!(text.contains("pgrade"), "the upgrade reminder: {text}");
    assert_eq!(
        members(&ray),
        [
            pair("Ray", "owner"),
            pair("Dana", "removed"),
            pair("Lee", "accepted"),
            pair("-", "invited"),
        ]
    );
    let listed = ray.ok(&["share", "members", "YT"]);
    assert!(
        listed
            .lines()
            .any(|line| line.starts_with("Dana") && line.ends_with("removed")),
        "{listed}"
    );
    let done = ray.json(&["view", "YT-4"]);
    assert!(done["assignee"].is_string(), "a done task keeps it: {done}");
    let open = ray.json(&["view", "YT-2"]);
    assert!(open["assignee"].is_null(), "{open}");
    let refused = ray.fails(&["assign", "YT-2", "Dana"], 4);
    assert!(refused.contains("was removed from"), "{refused}");

    // Dana's next command after a sync says it once.
    let said = dana.warns(&["sync", "now"]);
    assert!(
        said.contains("warning: you were removed from YouTube channel by Ray; its tasks stay on this device and no longer sync; 1 change made here was never sent and stays here only"),
        "{said}"
    );
    let again = dana.warns(&["list"]);
    assert!(!again.contains("removed"), "once: {again}");
    let projects = dana.ok(&["project", "list"]);
    assert!(
        projects
            .lines()
            .any(|line| line.contains(PROJECT) && line.ends_with("[removed]")),
        "{projects}"
    );
    let all = dana.json(&["project", "list"]);
    let yt = all
        .as_array()
        .expect("projects")
        .iter()
        .find(|project| project["key"] == "YT")
        .expect("YT");
    assert_eq!(yt["removed"], true, "{yt}");
    assert!(!dana.ok(&["list"]).contains("YT-"), "list leaves it out");
    assert!(!dana.ok(&["next"]).contains("YT-"), "next leaves it out");
    assert!(dana.ok(&["list", "--project", "YT"]).contains("YT-1"));
    assert_eq!(members(&dana)[1], pair("Dana", "removed"));

    // Lee, still in, keeps syncing with the new key.
    lee.sync();
    ray.ok(&["add", "After the removal", "--project", "YT"]);
    ray.sync();
    lee.sync();
    assert!(
        lee.ok(&["list", "--project", "YT"])
            .contains("After the removal")
    );
    let activity = lee.ok(&["activity", "--project", "YT"]);
    assert!(
        activity.contains("removed Dana from the project"),
        "{activity}"
    );
}

#[test]
fn removal_as_json_and_withdrawing_an_invitation() {
    let relay = relay();
    let Team { ray, pat_code, .. } = team(&relay.url);

    let removed = ray.json(&["share", "remove", "YT", "Lee"]);

    assert_eq!(removed["project_name"], PROJECT, "{removed}");
    assert_eq!(removed["key"], "YT");
    assert_eq!(removed["name"], "Lee");
    assert_eq!(removed["invitation"], false);
    assert_eq!(removed["complete"], true);
    assert_eq!(removed["unassigned"], 0);
    assert_eq!(removed["key_updates"], 2, "Dana, and Pat, who is invited");
    assert!(
        removed["share_code"]
            .as_str()
            .is_some_and(|code| code.starts_with("tracker-share-1-"))
    );
    assert!(
        removed["warnings"]
            .as_array()
            .is_some_and(|warnings| !warnings.is_empty())
    );

    let text = ray.ok(&["share", "remove", "YT", &pat_code[..30]]);
    assert!(
        text.starts_with("Withdrew the invitation of tracker-share-1-"),
        "{text}"
    );
    assert!(text.contains(" to YouTube channel (YT)."), "{text}");
    assert_eq!(
        members(&ray),
        [
            pair("Ray", "owner"),
            pair("Dana", "accepted"),
            pair("Lee", "removed"),
            pair("-", "removed"),
        ]
    );
}

#[test]
fn each_refusal_has_its_exit_code() {
    let relay = relay();
    let Team { ray, dana, .. } = team(&relay.url);

    let owner = ray.fails(&["share", "remove", "YT", "me"], 4);
    assert!(owner.contains("cannot remove yourself"), "{owner}");
    let member = dana.fails(&["share", "remove", "YT", "Lee"], 4);
    assert!(
        member.contains("shared with you by Ray; only its owner can remove"),
        "{member}"
    );
    let nobody = ray.fails(&["share", "remove", "YT", "Kim"], 3);
    assert!(nobody.contains("Kim"), "{nobody}");
    ray.ok(&["share", "remove", "YT", "Dana"]);
    let twice = ray.ok(&["share", "remove", "YT", "Dana"]);
    assert_eq!(twice, "Dana was already removed from YouTube channel.\n");
    let inbox = ray.fails(&["share", "remove", "Inbox", "Lee"], 3);
    assert!(inbox.contains("Lee"), "{inbox}");
}

#[test]
fn a_relay_that_does_not_enforce_removal_is_named() {
    let relay = relay_with(false, None);
    let Team { ray, .. } = team(&relay.url);

    let refused = ray.fails(&["share", "remove", "YT", "Dana"], 5);

    assert!(
        refused.contains("does not support removing people"),
        "{refused}"
    );
    assert_eq!(members(&ray)[1], pair("Dana", "accepted"));
}

#[test]
fn a_project_too_large_for_the_relay_is_refused() {
    let relay = relay_with(true, Some(2));
    let Team { ray, .. } = team(&relay.url);

    let refused = ray.fails(&["share", "remove", "YT", "Dana"], 4);

    assert!(
        refused.contains("more than the 2 the relay accepts"),
        "{refused}"
    );
    assert!(
        refused.contains("TRACKER_SERVER_MAX_CUT_DIGESTS"),
        "{refused}"
    );
    assert_eq!(members(&ray)[1], pair("Dana", "accepted"));
}

#[test]
fn an_interrupted_removal_is_reported_and_finished_by_the_next_sync() {
    let relay = relay();
    let Team { ray, lee, .. } = team(&relay.url);
    relay.set(Fault::Drop("POST", "/roster"));

    let text = ray.ok(&["share", "remove", "YT", "Dana"]);

    assert!(
        text.starts_with("Removing Dana from YouTube channel (YT) is not finished: the relay could not be reached."),
        "{text}"
    );
    assert!(
        text.contains("Until it is, Dana can still read the project."),
        "{text}"
    );
    assert!(text.contains("tracker sync now"), "{text}");
    let doctor = ray.doctor();
    assert!(
        doctor.contains("removing Dana from YouTube channel is not finished on this device"),
        "{doctor}"
    );
    let busy = ray.fails(&["share", "remove", "YT", "Lee"], 4);
    assert!(busy.contains("is not finished yet"), "{busy}");
    let warning = ray.warns(&["list"]);
    assert!(
        warning.contains("removing Dana from YouTube channel is not finished"),
        "{warning}"
    );

    relay.set(Fault::None);
    ray.sync();

    assert_eq!(members(&ray)[1], pair("Dana", "removed"));
    assert!(!ray.doctor().contains("not finished"));
    assert!(!ray.warns(&["list"]).contains("not finished"));
    lee.sync();
    assert_eq!(members(&lee)[1], pair("Dana", "removed"));
}

#[test]
fn a_member_whose_owner_has_not_finished_a_removal_is_told_by_doctor() {
    let relay = relay();
    let Team { ray, lee, .. } = team(&relay.url);
    // Sent before the removal, and not yet on Lee's device, which needs the
    // cut to apply it.
    ray.ok(&["add", "Before the removal", "--project", "YT"]);
    // The removal reaches the people list, not the list of what stays.
    relay.set(Fault::Drop("PUT", "/cuts/"));
    let text = ray.ok(&["share", "remove", "YT", "Dana"]);
    assert!(text.contains("is not finished"), "{text}");
    assert!(!text.contains("can still read"), "{text}");
    relay.set(Fault::None);

    let warning = lee.warns(&["sync", "now"]);

    // A wait is not a failure.
    assert!(
        warning
            .contains("warning: YouTube channel: its owner's removal of a person is not finished"),
        "{warning}"
    );
    assert!(!warning.contains("failing"), "{warning}");
    let doctor = lee.doctor_passes();
    assert!(
        doctor.contains("YouTube channel: its owner's removal of a person is not finished"),
        "{doctor}"
    );
    // Naming Dana again finishes it, and says they were removed.
    let again = ray.ok(&["share", "remove", "YT", "Dana"]);
    assert_eq!(again, "Dana was already removed from YouTube channel.\n");
    assert!(!ray.doctor().contains("not finished"), "finished");
    lee.sync();
    assert!(!lee.doctor().contains("removal of a person"));
}

#[test]
fn a_member_waiting_for_the_new_key_is_told_by_doctor_and_the_warning() {
    let relay = relay();
    let Team { ray, lee, .. } = team(&relay.url);
    ray.ok(&["share", "remove", "YT", "Dana"]);
    relay.set(Fault::NoKeyUpdates);

    let warning = lee.warns(&["sync", "now"]);

    assert!(
        warning.contains("warning: YouTube channel waits for the new key from its owner"),
        "{warning}"
    );
    assert!(
        warning.contains("the owner can run tracker sync repair to send the key again"),
        "{warning}"
    );
    assert!(!warning.contains("failing"), "{warning}");
    let status = lee.ok(&["sync", "status"]);
    assert!(
        status.contains("waiting: YouTube channel waits for the new key"),
        "{status}"
    );
    assert!(!status.contains("last error"), "{status}");
    let json = lee.json(&["sync", "status"]);
    assert!(json["last_error"].is_null(), "{json}");
    assert!(
        json["waiting"]
            .as_str()
            .is_some_and(|waiting| waiting.contains("waits for the new key")),
        "{json}"
    );
    let doctor = lee.doctor_passes();
    assert!(
        doctor.contains("YouTube channel waits for the new key from its owner"),
        "{doctor}"
    );
    relay.set(Fault::None);
    lee.sync();
    assert!(!lee.doctor().contains("new key"));
    assert!(!lee.warns(&["list"]).contains("new key"));
}

#[test]
fn a_removal_begun_on_another_device_refuses_removing_anyone_else_until_a_sync() {
    let relay = relay();
    let Team {
        ray,
        ray_phrase,
        lee,
        ..
    } = team(&relay.url);
    let laptop = Person::join(&relay.url, &ray_phrase);
    // The laptop begins removing Dana and stops before the people list
    // changes on the relay.
    relay.set(Fault::Drop("POST", "/roster"));
    let text = laptop.ok(&["share", "remove", "YT", "Dana"]);
    assert!(text.contains("is not finished"), "{text}");
    relay.set(Fault::None);

    let refused = ray.fails(&["share", "remove", "YT", "Lee"], 4);

    assert!(
        refused.contains("the removal of Dana from YouTube channel was begun and is not finished"),
        "{refused}"
    );
    assert!(refused.contains("tracker sync now"), "{refused}");
    assert_eq!(
        members(&ray)[1],
        pair("Dana", "accepted"),
        "nothing changed"
    );
    assert_eq!(members(&ray)[2], pair("Lee", "accepted"), "nothing changed");

    ray.sync();
    assert_eq!(members(&ray)[1], pair("Dana", "removed"));
    let text = ray.ok(&["share", "remove", "YT", "Lee"]);
    assert!(
        text.starts_with("Removed Lee from YouTube channel (YT)."),
        "{text}"
    );
    laptop.sync();
    assert_eq!(members(&laptop)[1], pair("Dana", "removed"));
    assert_eq!(members(&laptop)[2], pair("Lee", "removed"));
    assert!(!laptop.doctor().contains("not finished"));
    lee.sync();
    assert_eq!(members(&lee)[2], pair("Lee", "removed"));
}

#[test]
fn naming_the_person_whose_removal_another_device_began_finishes_it() {
    let relay = relay();
    let Team {
        ray, ray_phrase, ..
    } = team(&relay.url);
    let laptop = Person::join(&relay.url, &ray_phrase);
    relay.set(Fault::Drop("POST", "/roster"));
    laptop.ok(&["share", "remove", "YT", "Dana"]);
    relay.set(Fault::None);

    let text = ray.ok(&["share", "remove", "YT", "Dana"]);

    assert_eq!(text, "Dana was already removed from YouTube channel.\n");
    assert_eq!(members(&ray)[1], pair("Dana", "removed"));
    assert!(!ray.doctor().contains("not finished"));
    let activity = ray.ok(&["activity", "--project", "YT"]);
    assert!(
        activity.contains("removed Dana from the project"),
        "{activity}"
    );
}
