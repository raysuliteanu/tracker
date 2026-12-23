//! `tracker share` against a relay with sharing on a loopback socket, with
//! two accounts: Ray owns a project and invites Dana (sharing design §6.2;
//! PRD AC-44 to AC-46, AC-50 to AC-52).

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

use axum::response::IntoResponse as _;
use std::{
    net::SocketAddr,
    path::Path,
    process::{Command, Output},
};

const ORIGIN: &str = "https://relay.test";
const PROJECT: &str = "YouTube channel";

/// Serves a relay whose origin is `ORIGIN` on 127.0.0.1 until the runtime
/// drops; `sharing` sets whether its `Info` reports sharing.
fn relay_with(origin: &str, sharing: bool) -> (tokio::runtime::Runtime, String) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let mut config = tracker_server::Config::new(origin.parse().expect("origin"));
    config.sharing = sharing;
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

fn relay() -> (tokio::runtime::Runtime, String) {
    relay_with(ORIGIN, true)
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
        validate(self, args)
    }

    fn enable(&self) {
        self.ok(&[
            "--json",
            "sync",
            "enable",
            "--relay",
            ORIGIN,
            "--secret-store",
            "file",
        ]);
    }

    /// Enables sync, sets the name and publishes the share code.
    fn ready(&self, name: &str) -> String {
        self.enable();
        self.ok(&["config", "set", "name", name]);
        self.json(&["share", "id"])["result"]["data"]["share_code"]
            .as_str()
            .expect("share code")
            .to_owned()
    }

    fn sync(&self) {
        self.ok(&["sync", "now"]);
    }
}

/// Runs `args` with `--json`, checks the output against the schema and
/// that stderr is empty, and returns it.
fn validate(person: &Person, args: &[&str]) -> serde_json::Value {
    let schema: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../../docs/json-schema.json"))
            .expect("schema should be valid JSON");
    let validator = jsonschema::validator_for(&schema).expect("schema should compile");
    let output = person.run(&[&["--json"], args].concat());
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
    value
}

/// Ray owns `PROJECT` (key YT) with one task; Dana is ready to be invited.
fn ray_and_dana(url: &str) -> (Person, String, Person, String) {
    let ray = Person::new(url);
    ray.ok(&["project", "add", PROJECT, "--key", "YT"]);
    ray.ok(&["add", "Write the script", "--project", PROJECT]);
    let ray_code = ray.ready("Ray");
    let dana = Person::new(url);
    let dana_code = dana.ready("Dana");
    (ray, ray_code, dana, dana_code)
}

/// As `ray_and_dana`, with Dana invited and the invitation seen.
fn invited(url: &str) -> (Person, String, Person, String) {
    let (ray, ray_code, dana, dana_code) = ray_and_dana(url);
    ray.ok(&["share", "invite", PROJECT, &dana_code]);
    dana.ok(&["share", "invites"]);
    (ray, ray_code, dana, dana_code)
}

/// Replaces share codes, which are random, with a placeholder.
fn codes() -> Vec<(&'static str, &'static str)> {
    vec![(r"tracker-share-1-[a-z2-7-]+…?", "[CODE]")]
}

#[test]
fn share_id_prints_the_code_with_the_upgrade_notice() {
    let (_runtime, url) = relay();
    let dana = Person::new(&url);
    dana.enable();
    dana.ok(&["config", "set", "name", "Dana"]);

    let text = dana.ok(&["share", "id"]);

    let code = text
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("tracker-share-1-"))
        .expect("the full code on its own line");
    assert!(
        text.contains("public; send it to the person inviting you"),
        "{text}"
    );
    assert!(text.contains("pgrade"), "the upgrade notice: {text}");
    let json = dana.json(&["share", "id"]);
    assert_eq!(json["result"]["kind"], "share_id");
    assert_eq!(json["result"]["data"]["share_code"], code);
    assert!(
        !json["result"]["data"]["warnings"]
            .as_array()
            .expect("warnings")
            .is_empty()
    );
}

#[test]
fn share_id_needs_sync_and_a_name_and_says_what_to_run() {
    let (_runtime, url) = relay();
    let dana = Person::new(&url);
    dana.ok(&["config", "set", "name", "Dana"]);
    let error = dana.fails(&["share", "id"], 2);
    assert!(error.contains("tracker sync enable"), "{error}");

    let ray = Person::new(&url);
    ray.enable();
    let error = ray.fails(&["share", "id"], 2);
    assert!(error.contains("tracker config set name"), "{error}");
    let error = ray.fails(&["share", "invite", "Inbox", "tracker-share-1-x"], 2);
    assert!(error.contains("tracker config set name"), "{error}");
}

#[test]
fn a_relay_without_sharing_is_named_and_must_be_upgraded() {
    let (_runtime, url) = relay_with(ORIGIN, false);
    let dana = Person::new(&url);
    dana.enable();
    dana.ok(&["config", "set", "name", "Dana"]);

    let error = dana.fails(&["share", "id"], 5);

    assert!(error.contains("does not support sharing"), "{error}");
    assert!(error.contains("upgrade"), "{error}");
}

#[test]
fn the_name_setting_is_validated_and_shown() {
    let (_runtime, url) = relay();
    let dana = Person::new(&url);
    assert_eq!(dana.ok(&["config", "get", "name"]), "\n");
    dana.fails(&["config", "set", "name", "Da\tna"], 2);
    dana.fails(&["config", "set", "name", ""], 2);
    dana.fails(&["config", "set", "name", &"x".repeat(51)], 2);
    dana.fails(&["config", "set", "name", "Da\u{200b}na"], 2);
    dana.ok(&["config", "set", "name", " Dane\u{301} "]);
    assert_eq!(
        dana.ok(&["config", "get", "name"]),
        "Dan\u{e9}\n",
        "the name is stored normalized"
    );
    dana.ok(&["config", "set", "name", "Dana"]);
    assert_eq!(dana.ok(&["config", "get", "name"]), "Dana\n");
    assert!(dana.ok(&["config", "show"]).contains("name = Dana"));
}

#[test]
fn ray_shares_a_project_with_dana_and_both_work_in_it() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, dana_code) = ray_and_dana(&url);

    let invite = ray.ok(&["share", "invite", PROJECT, &dana_code]);
    assert!(invite.contains("Invited tracker-share-1-"), "{invite}");
    assert!(invite.contains("to YouTube channel (YT)"), "{invite}");
    assert!(
        invite.contains("read the whole project, including its history"),
        "{invite}"
    );
    assert!(
        invite.contains("tracker share remove withdraws"),
        "{invite}"
    );

    let invites = dana.ok(&["share", "invites"]);
    assert!(invites.contains("YouTube channel"), "{invites}");
    assert!(invites.contains("Ray"), "{invites}");
    assert!(
        invites.contains(&ray_code),
        "the full sender code: {invites}"
    );

    let joined = dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    assert!(joined.contains("Joined YouTube channel as YT"), "{joined}");
    assert!(joined.contains("1 task"), "{joined}");
    assert!(
        dana.ok(&["share", "invites"]).contains("no invitations"),
        "answered"
    );

    dana.ok(&["add", "Record the voice-over", "--project", "YT"]);
    dana.sync();
    ray.sync();
    let list = ray.ok(&["list", "--project", "YT"]);
    assert!(list.contains("Record the voice-over"), "{list}");

    let members = ray.ok(&["share", "members", "YT"]);
    assert!(members.contains("Ray (me, owner)"), "{members}");
    assert!(members.contains("Dana"), "{members}");
    assert!(members.contains("accepted"), "{members}");

    // Each assigns to the other, by name.
    ray.ok(&["assign", "YT-1", "dana"]);
    ray.ok(&["add", "Cut the trailer", "--project", "YT", "--for", "me"]);
    ray.sync();
    dana.sync();
    dana.ok(&["assign", "YT-2", "ray"]);
    dana.sync();
    ray.sync();

    let dana_next = dana.ok(&["next"]);
    assert!(dana_next.contains("Write the script"), "{dana_next}");
    assert!(!dana_next.contains("Cut the trailer"), "Ray's: {dana_next}");
    assert!(!dana_next.contains("Record the voice-over"), "{dana_next}");
    let ray_next = ray.ok(&["next"]);
    assert!(ray_next.contains("Cut the trailer"), "{ray_next}");
    assert!(ray_next.contains("Record the voice-over"), "{ray_next}");
    assert!(!ray_next.contains("Write the script"), "Dana's: {ray_next}");
    assert!(
        dana.ok(&["next", "--everyone"]).contains("Cut the trailer"),
        "everyone"
    );

    // Leaving hides the project's tasks until Dana rejoins.
    let left = dana.ok(&["share", "leave", "YT"]);
    assert!(left.contains("Left YouTube channel"), "{left}");
    assert!(left.contains("--project"), "says how to see them: {left}");
    assert!(left.contains("tracker share rejoin"), "{left}");
    assert!(!dana.ok(&["next"]).contains("Write the script"));
    assert!(!dana.ok(&["list"]).contains("Write the script"));
    assert!(
        dana.ok(&["list", "--project", "YT"])
            .contains("Write the script")
    );
    let projects = dana.ok(&["project", "list"]);
    assert!(projects.contains("[left]"), "{projects}");
    ray.sync();
    let members = ray.ok(&["share", "members", "YT"]);
    assert!(members.contains("left"), "{members}");

    let rejoined = dana.ok(&["share", "rejoin", "YT"]);
    assert!(rejoined.contains("Rejoined YouTube channel"), "{rejoined}");
    assert!(dana.ok(&["next"]).contains("Write the script"));
}

#[test]
fn a_declined_invitation_stays_pending_for_its_sender() {
    let (_runtime, url) = relay();
    let (ray, _, dana, _) = invited(&url);

    let declined = dana.ok(&["share", "decline", "1"]);

    assert!(declined.contains("declined"), "{declined}");
    assert!(dana.ok(&["share", "invites"]).contains("no invitations"));
    let sent = ray.ok(&["share", "invites"]);
    assert!(sent.contains("YouTube channel (YT)"), "{sent}");
    assert!(sent.contains("not accepted"), "{sent}");
    dana.fails(&["share", "accept", "1"], 3);
}

#[test]
fn accepting_needs_the_senders_code_or_an_explicit_unverified_sender() {
    let (_runtime, url) = relay();
    let (_ray, ray_code, dana, dana_code) = invited(&url);

    let error = dana.fails(&["share", "accept", "1"], 2);
    assert!(error.contains(&ray_code), "the full sender code: {error}");
    assert!(error.contains("--from"), "{error}");
    assert!(error.contains("--unverified"), "{error}");

    let error = dana.fails(&["share", "accept", "1", "--from", &dana_code], 4);
    assert!(error.contains(&ray_code), "{error}");
    dana.fails(&["share", "accept", "1", "--from", "tracker-share-1-x"], 2);
    dana.fails(&["share", "accept", "7", "--from", &ray_code], 3);

    let joined = dana.ok(&["share", "accept", "1", "--unverified"]);
    assert!(joined.contains("Joined YouTube channel"), "{joined}");
}

#[test]
fn accept_and_decline_look_for_new_invitations_first() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, dana_code) = ray_and_dana(&url);
    ray.ok(&["project", "add", "Podcast", "--key", "PC"]);
    ray.ok(&["share", "invite", PROJECT, &dana_code]);

    // Dana has not run `share invites` since the invitation arrived.
    let joined = dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    assert!(joined.contains("Joined YouTube channel"), "{joined}");

    ray.ok(&["share", "invite", "Podcast", &dana_code]);
    let declined = dana.ok(&["share", "decline", "1"]);
    assert!(declined.contains("to Podcast"), "{declined}");
}

#[test]
fn an_unknown_invitation_number_offline_says_what_to_run() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, dana_code) = ray_and_dana(&url);
    ray.ok(&["share", "invite", PROJECT, &dana_code]);
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("address");
    let offline = Person {
        home: dana.home,
        url: format!("http://{closed}"),
    };

    for args in [
        &["share", "accept", "1", "--from", &ray_code][..],
        &["share", "decline", "1"],
    ] {
        let error = offline.fails(args, 5);
        assert!(error.contains("no invitation 1"), "{error}");
        assert!(error.contains("cannot be reached"), "{error}");
        assert!(error.contains("tracker share invites"), "{error}");
    }
}

#[test]
fn invite_refuses_the_inbox_own_codes_unknown_accounts_and_projects_of_others() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, dana_code) = ray_and_dana(&url);

    let error = ray.fails(&["share", "invite", "Inbox", &dana_code], 4);
    assert!(error.contains("Inbox"), "{error}");
    ray.fails(&["share", "invite", PROJECT, &ray_code], 2);
    ray.fails(&["share", "invite", PROJECT, "tracker-share-1-x"], 2);
    ray.fails(&["share", "invite", "Nothing", &dana_code], 3);
    // A person whose account is on another relay.
    let (_elsewhere, other_url) = relay();
    let stranger = Person::new(&other_url);
    let unknown = stranger.ready("Lee");
    let error = ray.fails(&["share", "invite", PROJECT, &unknown], 3);
    assert!(error.contains("tracker share id"), "{error}");

    ray.ok(&["share", "invite", PROJECT, &dana_code]);
    dana.ok(&["share", "invites"]);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    let error = dana.fails(&["share", "invite", "YT", &ray_code], 4);
    assert!(error.contains("only its owner"), "{error}");
    let error = ray.fails(&["share", "leave", "YT"], 4);
    assert!(error.contains("own"), "{error}");
    dana.fails(&["share", "leave", "Inbox"], 4);

    // An archived project may be shared.
    ray.ok(&["project", "add", "Old"]);
    ray.ok(&["project", "archive", "Old"]);
    ray.ok(&["share", "invite", "Old", &dana_code]);
}

#[test]
fn moving_to_another_relay_is_refused_while_a_project_is_shared() {
    let (_runtime, url) = relay();
    let (ray, _, _dana, _) = invited(&url);

    let error = ray.fails(&["sync", "repair", "--relay", "https://other.test"], 4);

    assert!(error.contains("YouTube channel"), "{error}");
    let status = ray.json(&["sync", "status"]);
    assert_eq!(status["result"]["data"]["relay"], ORIGIN);
}

#[test]
fn every_command_warns_of_a_waiting_invitation_until_it_is_answered() {
    let (_runtime, url) = relay();
    let (_ray, ray_code, dana, _) = invited(&url);

    let output = dana.run(&["list"]);
    let warning = String::from_utf8_lossy(&output.stderr);
    assert_eq!(warning.lines().count(), 1, "{warning}");
    assert!(warning.starts_with("warning: "), "{warning}");
    assert!(warning.contains("tracker share invites"), "{warning}");

    dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    let output = dana.run(&["list"]);
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn doctor_names_what_sharing_needs() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, _) = invited(&url);
    let status = |value: &serde_json::Value, area: &str| {
        value["result"]["data"]["checks"]
            .as_array()
            .expect("checks")
            .iter()
            .filter(|check| check["area"] == area)
            .map(|check| check["status"].as_str().expect("status").to_owned())
            .collect::<Vec<_>>()
    };

    let waiting = dana.json(&["doctor"]);
    assert_eq!(status(&waiting, "invitations"), ["warn"], "{waiting}");
    assert_eq!(status(&waiting, "relay"), ["ok"], "{waiting}");
    let text = dana.ok(&["doctor", "--redact"]);
    assert!(text.contains("tracker share invites"), "{text}");
    assert!(!text.contains("tracker-share-"), "{text}");

    dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    let joined = dana.json(&["doctor"]);
    assert_eq!(status(&joined, "invitations"), Vec::<String>::new());
    assert_eq!(status(&joined, "sharing"), ["ok"], "{joined}");
    assert_eq!(status(&joined, "display name"), ["ok"], "{joined}");
    // "set" alone reads as an instruction, so the line says who has what.
    let text = dana.ok(&["doctor"]);
    assert!(
        text.contains("display name    you have one; tracker config get name shows it"),
        "{text}"
    );

    // Without a name, the people of the shared project see none.
    std::fs::write(ray.home().join("config.toml"), "schema_version = 1\n").expect("write");
    let unnamed = ray.json(&["doctor"]);
    assert_eq!(status(&unnamed, "display name"), ["warn"], "{unnamed}");
    assert!(
        !serde_json::to_string(&unnamed)
            .expect("JSON")
            .contains("Write the script"),
        "no task content: {unnamed}"
    );
}

/// Commits an op of `kind` in project `key` from `person`'s device, as an
/// older version or another client could write it: commands refuse control
/// and formatting characters in names (ADR 0018), and the fold does not.
fn commit_by_hand(
    person: &Person,
    key: &str,
    kind: tracker_core::OpKind,
    body: &impl serde::Serialize,
) {
    let mut store =
        tracker_store::Store::open(person.home().join("tracker.sqlite3")).expect("store");
    let view = store.load_view().expect("view");
    let project = view
        .projects
        .values()
        .find(|project| project.key.as_deref() == Some(key))
        .expect("the project")
        .id;
    let (account, device) = store
        .local_identity()
        .expect("identity")
        .expect("the store has written");
    let wall_ms = store
        .all_ops()
        .expect("ops")
        .iter()
        .map(|op| op.hlc.wall_ms())
        .max()
        .expect("ops exist")
        + 1;
    let op = tracker_core::Op {
        id: tracker_core::OpId::from(uuid::Uuid::new_v4()),
        device,
        actor: tracker_core::ActorId::from(account.into_uuid()),
        hlc: tracker_core::Hlc::new(wall_ms, 0, device),
        project,
        kind,
        kind_ver: 1,
        body: tracker_core::encode_body(body).expect("body"),
    };
    store.commit_local(&op, wall_ms).expect("commit");
}

/// Renames project `key` to `name` by hand, as `commit_by_hand` says.
fn rename_by_hand(person: &Person, key: &str, name: &str) {
    commit_by_hand(
        person,
        key,
        tracker_core::OpKind::ProjectSet,
        &tracker_core::ProjectSet {
            name: Some(name.to_owned()),
            ..tracker_core::ProjectSet::default()
        },
    );
}

#[test]
fn names_from_another_account_are_escaped() {
    let (_runtime, url) = relay();
    let ray = Person::new(&url);
    ray.ok(&["project", "add", "Evil name", "--key", "EV"]);
    rename_by_hand(&ray, "EV", "Evil\u{202e}name");
    ray.ready("Ray");
    let dana = Person::new(&url);
    let dana_code = dana.ready("Dana");
    ray.ok(&["share", "invite", "EV", &dana_code]);

    let invites = dana.ok(&["share", "invites"]);

    assert!(!invites.contains('\u{202e}'), "{invites}");
    assert!(invites.contains("Evil\\u{202e}name"), "{invites}");
    let json = dana.json(&["share", "invites"]);
    assert_eq!(
        json["result"]["data"]["received"][0]["project_name"], "Evil\u{202e}name",
        "JSON is exact"
    );
}

#[test]
fn every_share_command_matches_the_schema() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, dana_code) = ray_and_dana(&url);

    let invited = ray.json(&["share", "invite", PROJECT, &dana_code]);
    assert_eq!(invited["result"]["kind"], "invited");
    assert_eq!(invited["result"]["data"]["share_code"], dana_code);
    assert_eq!(
        invited["result"]["data"]["warnings"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );
    let sent = ray.json(&["share", "invites"]);
    assert_eq!(sent["result"]["kind"], "invitations");
    assert_eq!(sent["result"]["data"]["sent"][0]["step"], "posted");
    assert_eq!(sent["result"]["data"]["sent"][0]["share_code"], dana_code);
    let received = dana.json(&["share", "invites"]);
    let first = &received["result"]["data"]["received"][0];
    assert_eq!(first["number"], 1);
    assert_eq!(first["sender_code"], ray_code);
    assert_eq!(first["project_name"], PROJECT);
    assert_eq!(first["owner_name"], "Ray");
    assert_eq!(first["verified"], false);
    let joined = dana.json(&["share", "accept", "1", "--from", &ray_code]);
    assert_eq!(joined["result"]["kind"], "joined");
    assert_eq!(joined["result"]["data"]["key"], "YT");
    assert_eq!(joined["result"]["data"]["tasks"], 1);
    ray.sync();
    let members = ray.json(&["share", "members", "YT"]);
    assert_eq!(members["result"]["kind"], "members");
    let people = members["result"]["data"]["people"]
        .as_array()
        .expect("people");
    assert_eq!(people.len(), 2);
    assert_eq!(people[0]["owner"], true);
    assert_eq!(people[0]["me"], true);
    assert_eq!(people[1]["name"], "Dana");
    assert_eq!(people[1]["state"], "accepted");
    let left = dana.json(&["share", "leave", "YT"]);
    assert_eq!(left["result"]["kind"], "left");
    let rejoined = dana.json(&["share", "rejoin", "YT"]);
    assert_eq!(rejoined["result"]["kind"], "rejoined");
    let projects = dana.json(&["project", "list"]);
    assert!(
        projects["result"]["data"]
            .as_array()
            .expect("projects")
            .iter()
            .all(|project| project.get("left").is_none()),
        "unchanged unless left: {projects}"
    );
    ray.ok(&["project", "add", "Other"]);
    ray.ok(&["share", "invite", "Other", &dana_code]);
    dana.json(&["share", "invites"]);
    dana.json(&["share", "decline", "1"]);
}

#[test]
fn the_listings_as_text() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, dana_code) = invited(&url);
    let third = Person::new(&url);
    let third_code = third.ready("Lee");
    ray.ok(&["share", "invite", PROJECT, &third_code]);

    insta::with_settings!({ filters => codes() }, {
        insta::assert_snapshot!("invites_received", dana.ok(&["share", "invites"]));
        insta::assert_snapshot!("invites_sent", ray.ok(&["share", "invites"]));
        dana.ok(&["share", "accept", "1", "--from", &ray_code]);
        ray.sync();
        insta::assert_snapshot!("members", ray.ok(&["share", "members", "YT"]));
    });
    let _ = dana_code;
}

/// A relay with sharing for `ORIGIN` that refuses to delete from a mailbox
/// while `refusing` is set, as when an acceptance is interrupted after its
/// keyring record and before it says the person's name.
fn relay_refusing_mailbox_deletes(
    refusing: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> (tokio::runtime::Runtime, String) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let mut config = tracker_server::Config::new(ORIGIN.parse().expect("origin"));
    config.sharing = true;
    let address = runtime.block_on(async {
        let storage = tracker_server::SqliteStorage::open(":memory:")
            .await
            .expect("storage");
        let app = tracker_server::router(storage, config)
            .layer(axum::middleware::from_fn(
                move |request: axum::extract::Request, next: axum::middleware::Next| {
                    let refuse = refusing.load(std::sync::atomic::Ordering::SeqCst)
                        && request.method() == axum::http::Method::DELETE
                        && request.uri().path().starts_with("/v1/mailbox/");
                    async move {
                        if refuse {
                            axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response()
                        } else {
                            next.run(request).await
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
    (runtime, format!("http://{address}"))
}

#[test]
fn an_acceptance_interrupted_before_the_name_is_said_says_it_at_the_next_sync() {
    let refusing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (_runtime, url) = relay_refusing_mailbox_deletes(refusing.clone());
    let (ray, ray_code, dana, _) = invited(&url);
    refusing.store(true, std::sync::atomic::Ordering::SeqCst);
    let interrupted = dana.run(&["share", "accept", "1", "--from", &ray_code]);
    assert!(!interrupted.status.success(), "{interrupted:?}");
    refusing.store(false, std::sync::atomic::Ordering::SeqCst);

    // One plain sync finishes the acceptance and says the name, with no
    // other command run.
    dana.sync();
    ray.sync();

    let members = ray.ok(&["share", "members", "YT"]);
    assert!(members.contains("Dana"), "{members}");
    assert!(members.contains("accepted"), "{members}");
    let output = dana.run(&["list"]);
    assert!(output.stderr.is_empty(), "no warning left: {output:?}");
}

#[test]
fn a_new_name_reaches_the_people_of_shared_projects() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, _) = invited(&url);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);

    dana.ok(&["config", "set", "name", "Dana B"]);
    dana.sync();
    ray.sync();

    let members = ray.ok(&["share", "members", "YT"]);
    assert!(members.contains("Dana B"), "{members}");
    ray.ok(&["assign", "YT-1", "dana b"]);
}

/// Ray shares `PROJECT` (YT) with Dana, who has projects of her own with
/// `keys`, each with one task.
fn colliding(url: &str, keys: &[&str]) -> (Person, String, Person) {
    let (ray, ray_code, dana, dana_code) = ray_and_dana(url);
    ray.ok(&["add", "Edit the intro", "--project", "YT"]);
    ray.sync();
    for (index, key) in keys.iter().enumerate() {
        let name = format!("Mine {index}");
        dana.ok(&["project", "add", &name, "--key", key]);
        dana.ok(&["add", &format!("Own task {index}"), "--project", key]);
    }
    ray.ok(&["share", "invite", PROJECT, &dana_code]);
    dana.ok(&["share", "invites"]);
    (ray, ray_code, dana)
}

#[test]
fn a_shared_project_whose_key_is_taken_gets_a_local_alias() {
    let (_runtime, url) = relay();
    let (_ray, ray_code, dana) = colliding(&url, &["YT"]);

    let joined = dana.ok(&["share", "accept", "1", "--from", &ray_code]);

    assert!(joined.contains("Joined YouTube channel as YC"), "{joined}");
    assert!(joined.contains("YT is taken here"), "{joined}");
    let list = dana.ok(&["list", "--project", "YC"]);
    assert!(list.contains("YC-1 Write the script"), "{list}");
    assert!(list.contains("YC-2 Edit the intro"), "{list}");
    assert!(dana.ok(&["view", "yc-1"]).contains("Write the script"));
    assert!(dana.ok(&["list", "--project", "YT"]).contains("Own task 0"));
    let task = dana.json(&["view", "YC-2"]);
    assert_eq!(task["result"]["data"]["name"], "YC-2");
    let project = dana.json(&["share", "alias", "YC"]);
    assert_eq!(project["result"]["data"]["owner_key"], "YT");
    assert_eq!(project["result"]["data"]["alias"], "YC");
    let projects = dana.ok(&["project", "list"]);
    assert!(
        projects
            .lines()
            .any(|line| line.starts_with("YC ") && line.ends_with("(its owner's key is YT)")),
        "{projects}"
    );
    let projects = dana.json(&["project", "list"]);
    let shared = projects["result"]["data"]
        .as_array()
        .expect("projects")
        .iter()
        .find(|project| project["name"] == "YouTube channel")
        .expect("the shared project");
    assert_eq!(shared["key"], "YC");
    assert_eq!(shared["owner_key"], "YT");

    // The alias is the store's own: the view is still the fold of the log.
    let store = tracker_store::Store::open(dana.home().join("tracker.sqlite3")).expect("store");
    assert_eq!(
        store.load_view().expect("view"),
        tracker_core::fold(&store.all_ops().expect("ops")).expect("fold")
    );
    assert_eq!(store.project_aliases().expect("aliases").len(), 1);
}

#[test]
fn the_alias_skips_keys_that_are_taken_too() {
    let (_runtime, url) = relay();
    let (_ray, ray_code, dana) = colliding(&url, &["YT", "YC"]);

    let joined = dana.json(&["share", "accept", "1", "--from", &ray_code]);

    assert_eq!(joined["result"]["data"]["key"], "YC2");
    assert_eq!(joined["result"]["data"]["owner_key"], "YT");
    assert!(dana.ok(&["view", "YC2-1"]).contains("Write the script"));
}

#[test]
fn the_owners_key_resolves_where_no_name_shown_here_takes_it() {
    let (_runtime, url) = relay();
    let (_ray, ray_code, dana) = colliding(&url, &["YT"]);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);

    // YT-1 is shown here for Dana's own task, so it keeps meaning that one.
    assert!(dana.ok(&["view", "YT-1"]).contains("Own task 0"));
    assert!(
        dana.ok(&["view", "YT-2"]).contains("Edit the intro"),
        "only the shared project has a task 2"
    );
    let list = dana.ok(&["list", "--project", "YT"]);
    assert!(
        list.contains("Own task 0") && !list.contains("Write the script"),
        "{list}"
    );
    let list = dana.ok(&["list", "--project", PROJECT]);
    assert!(list.contains("YC-1 Write the script"), "{list}");
}

#[test]
fn the_alias_can_be_changed_and_survives_a_rebuild() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana) = colliding(&url, &["YT"]);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);

    assert_eq!(dana.ok(&["share", "alias", "YC"]), "YC\n");
    let changed = dana.ok(&["share", "alias", "YC", "tube"]);
    assert!(changed.contains("TUBE"), "{changed}");
    assert!(dana.ok(&["view", "TUBE-1"]).contains("Write the script"));
    dana.fails(&["view", "YC-1"], 3);
    dana.fails(&["share", "alias", "TUBE", "YT"], 4);
    dana.fails(&["share", "alias", "TUBE", "Mine 0"], 2);
    dana.fails(&["share", "alias", "Mine 0", "MN"], 4);
    ray.fails(&["share", "alias", "YT", "RAY"], 4);

    dana.ok(&["admin", "rebuild"]);
    assert!(
        dana.ok(&["list", "--project", "TUBE"])
            .contains("TUBE-1 Write the script")
    );
    let activity = dana.ok(&["activity", "--project", "TUBE"]);
    assert!(activity.contains("TUBE-2"), "{activity}");
    assert!(!activity.contains("YT-"), "{activity}");
}

/// How many ops a person's store holds.
fn op_count(person: &Person) -> usize {
    tracker_store::Store::open(person.home().join("tracker.sqlite3"))
        .expect("store")
        .all_ops()
        .expect("ops")
        .len()
}

/// The project commands that write `project.set`, on project `id`.
fn project_settings(id: &str) -> [Vec<String>; 4] {
    [
        vec!["rename".into(), id.into(), "Renamed".into()],
        vec!["ranking".into(), id.into(), "explicit".into()],
        vec!["key".into(), id.into(), "NEWKEY".into()],
        vec!["archive".into(), id.into()],
    ]
}

fn project_command(command: &[String]) -> Vec<&str> {
    std::iter::once("project")
        .chain(command.iter().map(String::as_str))
        .collect()
}

#[test]
fn a_member_cannot_change_the_settings_of_a_project_shared_with_them() {
    let (_runtime, url) = relay();
    let (_ray, ray_code, dana, _) = invited(&url);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    let before = op_count(&dana);

    for command in project_settings("YT") {
        let args = project_command(&command);
        let error = dana.fails(&args, 4);
        assert!(error.contains("YouTube channel"), "{error}");
        assert!(error.contains("shared with you by Ray"), "{error}");
        assert!(error.contains("only its owner can"), "{error}");
        assert_eq!(op_count(&dana), before, "{args:?} wrote nothing");
    }
    let error = dana.fails(&["project", "key", "YT", "NEWKEY"], 4);
    assert!(error.contains("tracker share alias YT"), "{error}");
    // The project is unchanged, and its tasks still work.
    let projects = dana.ok(&["project", "list"]);
    assert!(
        projects
            .lines()
            .any(|line| line.starts_with("YT ") && line.contains("YouTube channel")),
        "{projects}"
    );
    dana.ok(&["add", "Still allowed", "--project", "YT"]);
}

#[test]
fn an_aliased_joined_project_points_to_share_alias_for_its_key() {
    let (_runtime, url) = relay();
    let (_ray, ray_code, dana) = colliding(&url, &["YT"]);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    let before = op_count(&dana);

    let error = dana.fails(&["project", "key", "YC", "TUBE"], 4);

    assert!(error.contains("tracker share alias YC"), "{error}");
    assert_eq!(op_count(&dana), before);
}

#[test]
fn owners_and_personal_projects_keep_every_project_command() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, _) = invited(&url);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    ray.sync();
    dana.ok(&["project", "add", "Dana's own", "--key", "DO"]);
    let personal = Person::new(&url);
    personal.ok(&["project", "add", "Alone", "--key", "AL"]);

    for (person, id) in [(&ray, "YT"), (&dana, "DO"), (&personal, "AL")] {
        // After the key changes, the old key still names the project.
        for command in project_settings(id) {
            let args = project_command(&command);
            let before = op_count(person);
            person.ok(&args);
            assert!(op_count(person) > before, "{args:?} wrote an op");
        }
    }
}

#[test]
fn a_change_the_relay_would_refuse_is_named_with_how_to_recover() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, _) = invited(&url);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    dana.sync();
    // No command writes such an op any more; an older version could, so
    // write it to the store directly, as Dana.
    {
        let mut store =
            tracker_store::Store::open(dana.home().join("tracker.sqlite3")).expect("store");
        let project = *store
            .shared_projects()
            .expect("shared")
            .first()
            .map(|shared| &shared.project)
            .expect("the joined project");
        let mut transaction = store.begin_write().expect("write");
        let (account, device) = transaction
            .local_identity()
            .expect("identity")
            .expect("an identity");
        let last = transaction.last_hlc().expect("hlc").expect("a clock");
        let mut clock = tracker_core::HlcClock::resume(device, last);
        let now = tracker_app::now_ms().expect("now");
        let meta = tracker_core::OpMeta {
            id: tracker_core::OpId::from(uuid::Uuid::now_v7()),
            device,
            actor: tracker_core::ActorId::from(account.into_uuid()),
            hlc: clock.tick(now).expect("tick"),
        };
        let op = tracker_core::rename_project(
            transaction.view(),
            project,
            "Dana's name for it".to_owned(),
            meta,
        )
        .expect("rename");
        transaction.append(&op, now).expect("append");
        transaction.commit().expect("commit");
    }

    dana.sync();

    let output = dana.run(&["list"]);
    let warning = String::from_utf8_lossy(&output.stderr);
    assert_eq!(warning.lines().count(), 1, "{warning}");
    assert!(warning.starts_with("warning: "), "{warning}");
    assert!(warning.contains("1 change"), "{warning}");
    assert!(warning.contains("only the project's owner"), "{warning}");
    assert!(warning.contains("ask the owner"), "{warning}");
    let status = dana.ok(&["sync", "status"]);
    assert!(status.contains("only the project's owner"), "{status}");
    let json = dana.json(&["sync", "status"]);
    assert!(
        json["result"]["data"]["last_error"]
            .as_str()
            .is_some_and(|error| error.contains("ask the owner")),
        "{json}"
    );
    // It leaves the outbox when it is refused, so the warning is said once
    // and the next sync clears it.
    assert_eq!(json["result"]["data"]["pending"], 0, "{json}");
    dana.sync();
    let output = dana.run(&["list"]);
    assert!(output.stderr.is_empty(), "the warning clears: {output:?}");
    let json = dana.json(&["sync", "status"]);
    assert_eq!(
        json["result"]["data"]["last_error"],
        serde_json::Value::Null
    );
    // Like a local op the relay holds otherwise, it stays applied here.
    assert!(dana.ok(&["project", "list"]).contains("Dana's name for it"));
    // Everyone else still has the owner's name for it.
    ray.sync();
    assert!(ray.ok(&["project", "list"]).contains("YouTube channel"));
}

#[test]
fn a_key_that_becomes_taken_after_accepting_gets_an_alias_at_the_next_sync() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana) = colliding(&url, &["MN"]);
    let joined = dana.json(&["share", "accept", "1", "--from", &ray_code]);
    assert_eq!(joined["result"]["data"]["key"], "YT", "YT is free here");

    ray.ok(&["project", "key", "YT", "MN"]);
    ray.sync();
    dana.sync();

    let alias = dana.json(&["share", "alias", "YC"]);
    assert_eq!(alias["result"]["data"]["owner_key"], "MN");
    assert_eq!(alias["result"]["data"]["alias"], "YC");
    assert!(dana.ok(&["view", "MN-1"]).contains("Own task 0"));
    assert!(dana.ok(&["view", "YC-1"]).contains("Write the script"));
}

/// The person a store writes as.
fn person_of(person: &Person) -> tracker_core::AccountId {
    tracker_store::Store::open(person.home().join("tracker.sqlite3"))
        .expect("store")
        .local_identity()
        .expect("identity")
        .expect("an identity")
        .0
}

/// Writes an op to `person`'s store directly, with `actor` as its actor,
/// as a command could not: an owner uploading a change in a member's name
/// (encryption specification, Authorship rule 3).
fn write_as(
    person: &Person,
    actor: tracker_core::AccountId,
    build: impl FnOnce(&tracker_core::View, tracker_core::OpMeta) -> tracker_core::Op,
) {
    let mut store =
        tracker_store::Store::open(person.home().join("tracker.sqlite3")).expect("store");
    let mut transaction = store.begin_write().expect("write");
    let (_, device) = transaction
        .local_identity()
        .expect("identity")
        .expect("an identity");
    let last = transaction.last_hlc().expect("hlc").expect("a clock");
    let now = tracker_app::now_ms().expect("now");
    let meta = tracker_core::OpMeta {
        id: tracker_core::OpId::from(uuid::Uuid::now_v7()),
        device,
        actor: tracker_core::ActorId::from(actor.into_uuid()),
        hlc: tracker_core::HlcClock::resume(device, last)
            .tick(now)
            .expect("tick"),
    };
    let op = build(transaction.view(), meta);
    transaction.append(&op, now).expect("append");
    transaction.commit().expect("commit");
}

/// Share codes, local times and the IDs of people no project names.
fn activity_filters() -> Vec<(&'static str, &'static str)> {
    let mut filters = codes();
    filters.extend([
        (
            r"[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} [+-][0-9]{2}:[0-9]{2}",
            "[time]",
        ),
        (r"unknown person \([0-9a-f]{8}\)", "unknown person ([id])"),
    ]);
    filters
}

#[test]
fn the_activity_log_names_people_and_shows_sharing_events() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, _) = invited(&url);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    dana.ok(&["config", "set", "name", "Dana B"]);
    dana.ok(&["add", "Record the voice-over", "--project", "YT"]);
    dana.ok(&["share", "leave", "YT"]);
    dana.ok(&["share", "rejoin", "YT"]);
    dana.sync();
    ray.sync();
    // Ray uploads a change in Dana's name, which no command does.
    let task = tracker_app::Context::with_store(
        tracker_store::Store::open(ray.home().join("tracker.sqlite3")).expect("store"),
    )
    .task("YT-1")
    .expect("YT-1");
    write_as(&ray, person_of(&dana), |view, meta| {
        tracker_core::set_task_fields(
            view,
            task,
            tracker_core::TaskPatch {
                title: Some("Write the script, as Dana".to_owned()),
                ..Default::default()
            },
            meta,
        )
        .expect("retitle")
    });
    ray.sync();
    dana.sync();

    insta::with_settings!({ filters => activity_filters() }, {
        insta::assert_snapshot!("activity_owner", ray.ok(&["activity", "--project", "YT"]));
        insta::assert_snapshot!("activity_member", dana.ok(&["activity", "--project", "YT"]));
    });
    let uploaded = dana.ok(&["activity", "YT-1"]);
    assert!(uploaded.contains("me, uploaded by Ray"), "{uploaded}");

    let json = dana.json(&["activity", "--project", "YT"]);
    let entries = json["result"]["data"]["entries"]
        .as_array()
        .expect("entries");
    let by_ray = entries
        .iter()
        .find(|entry| {
            entry["description"]
                .as_str()
                .is_some_and(|text| text.contains("as Dana"))
        })
        .expect("the uploaded change");
    assert_eq!(by_ray["actor_name"], "me");
    assert_eq!(by_ray["signer"]["person_name"], "Ray");
    assert_eq!(by_ray["signer"]["person"], person_of(&ray).to_string());
    let joined = entries
        .iter()
        .find(|entry| entry["changes"][0]["joined"] == true && entry["actor_name"] == "me")
        .expect("Dana's acceptance");
    assert_eq!(joined["changes"][0]["change"], "person_field");
    // Ops whose signer is their actor's own person have no signer field.
    let own = ray.json(&["activity", "--project", "YT"]);
    assert!(
        own["result"]["data"]["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .filter(|entry| entry["actor_name"] == "me")
            .all(|entry| entry.get("signer").is_none()),
        "{own}"
    );
}

#[test]
fn names_in_the_activity_log_from_another_account_are_escaped() {
    let (_runtime, url) = relay();
    let ray = Person::new(&url);
    ray.ok(&["project", "add", "Evil name", "--key", "EV"]);
    rename_by_hand(&ray, "EV", "Evil\u{202e}name");
    ray.ready("Ray");
    let dana = Person::new(&url);
    let dana_code = dana.ready("Dana");
    let ray_code = ray.json(&["share", "id"])["result"]["data"]["share_code"]
        .as_str()
        .expect("code")
        .to_owned();
    ray.ok(&["share", "invite", "EV", &dana_code]);
    let ray_id = tracker_store::Store::open(ray.home().join("tracker.sqlite3"))
        .expect("store")
        .local_identity()
        .expect("identity")
        .expect("the store has written")
        .0;
    commit_by_hand(
        &ray,
        "EV",
        tracker_core::OpKind::MemberSet,
        &tracker_core::MemberSet {
            person: ray_id,
            name: Some("Ray\u{202e}".to_owned()),
            left: None,
        },
    );
    ray.sync();
    dana.ok(&["share", "invites"]);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);

    let activity = dana.ok(&["activity", "--project", "EV"]);

    assert!(!activity.contains('\u{202e}'), "{activity}");
    assert!(activity.contains("Ray\\u{202e}"), "{activity}");
    let json = dana.json(&["activity", "--project", "EV"]);
    assert!(json.to_string().contains('\u{202e}'), "JSON is exact");
}

/// The assignee of task `name` in `person`'s store.
fn assignee_of(person: &Person, name: &str) -> String {
    person.json(&["view", name])["result"]["data"]["assignee"]
        .as_str()
        .expect("an assignee")
        .to_owned()
}

#[test]
fn every_person_of_a_shared_project_is_named_by_share_code_in_every_store() {
    let (_runtime, url) = relay();
    let (ray, ray_code, dana, dana_code) = invited(&url);
    let lee = Person::new(&url);
    let lee_code = lee.ready("Lee");
    ray.ok(&["share", "invite", PROJECT, &lee_code]);
    lee.ok(&["share", "invites"]);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    lee.ok(&["share", "accept", "1", "--from", &ray_code]);
    ray.sync();
    dana.sync();
    lee.sync();
    let ray_id = person_of(&ray).to_string();
    let dana_id = person_of(&dana).to_string();
    // "tracker-share-1-abcde-fg": seven letters of the code.
    let prefix = |code: &str| code[.."tracker-share-1-abcde-fg".len()].to_owned();

    // A member names the owner, who was never invited.
    dana.ok(&["assign", "YT-1", &ray_code]);
    assert_eq!(assignee_of(&dana, "YT-1"), ray_id, "by the whole code");
    dana.ok(&["unassign", "YT-1"]);
    dana.ok(&["assign", "YT-1", &prefix(&ray_code)]);
    assert_eq!(assignee_of(&dana, "YT-1"), ray_id, "by a prefix");
    // The owner names a member, and so does another member.
    ray.ok(&["assign", "YT-1", &dana_code]);
    assert_eq!(assignee_of(&ray, "YT-1"), dana_id);
    lee.ok(&["assign", "YT-1", &prefix(&dana_code)]);
    assert_eq!(assignee_of(&lee, "YT-1"), dana_id);
    lee.ok(&["assign", "YT-1", &prefix(&ray_code)]);
    assert_eq!(assignee_of(&lee, "YT-1"), ray_id);

    let members = dana.ok(&["share", "members", "YT"]);
    assert!(
        members.contains(&prefix(&ray_code)),
        "the owner with their code: {members}"
    );
}

/// Ray shares `PROJECT` (YT) with Dana, who has accepted, and both stores
/// have synced.
fn shared(url: &str) -> (Person, Person) {
    let (ray, ray_code, dana, _) = invited(url);
    dana.ok(&["share", "accept", "1", "--from", &ray_code]);
    ray.sync();
    dana.sync();
    (ray, dana)
}

#[test]
fn share_members_reads_the_store_without_waiting_for_a_running_sync() {
    let (_runtime, url) = relay();
    let (ray, _) = shared(&url);
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(ray.home().join("tracker.sqlite3.sync-lock"))
        .expect("lock file");
    lock.lock()
        .expect("hold the sync lock, as a running sync does");

    let started = std::time::Instant::now();
    let members = ray.json(&["share", "members", "YT"]);

    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "waited {:?} for the sync",
        started.elapsed()
    );
    let data = &members["result"]["data"];
    assert_eq!(data["people"].as_array().map(Vec::len), Some(2));
    assert_eq!(data["me"], person_of(&ray).to_string());
    assert_eq!(data["people"][0]["me"], true);
    assert_eq!(data["people"][1]["name"], "Dana");
}

/// The task named `name` in a JSON task list.
fn task_named<'a>(tasks: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    tasks
        .as_array()
        .expect("tasks")
        .iter()
        .find(|task| task["name"] == name)
        .unwrap_or_else(|| panic!("{name} in {tasks}"))
}

#[test]
fn task_and_project_json_name_people_and_say_how_a_project_is_shared() {
    let (_runtime, url) = relay();
    let (ray, dana) = shared(&url);
    ray.ok(&["add", "Cut the trailer", "--project", "YT", "--for", "dana"]);
    ray.ok(&["add", "Publish", "--project", "YT"]);
    ray.ok(&["assign", "YT-1", "me"]);
    ray.ok(&["dep", "add", "YT-2", "YT-1"]);
    ray.sync();
    dana.sync();

    let tasks = dana.json(&["next", "--everyone"])["result"]["data"].clone();
    let rays = task_named(&tasks, "YT-1");
    assert_eq!(rays["assignee"], person_of(&ray).to_string());
    assert_eq!(rays["assignee_name"], "Ray");
    assert_eq!(rays["assigned_to_me"], false);
    let unassigned = task_named(&tasks, "YT-3");
    assert_eq!(unassigned["assignee_name"], serde_json::Value::Null);
    assert_eq!(unassigned["assigned_to_me"], false);
    let all = dana.json(&["list"])["result"]["data"].clone();
    let mine = task_named(&all, "YT-2");
    assert_eq!(mine["assignee_name"], "me");
    assert_eq!(mine["assigned_to_me"], true);
    let view = dana.json(&["view", "YT-2"])["result"]["data"].clone();
    assert_eq!(view["assignee_name"], "me");
    assert_eq!(view["blocked_by"][0]["assignee_name"], "Ray");
    assert_eq!(view["blocked_by"][0]["assigned_to_me"], false);
    let ray_view = ray.json(&["view", "YT-2"])["result"]["data"].clone();
    assert_eq!(ray_view["assignee_name"], "Dana");
    assert_eq!(ray_view["blocked_by"][0]["assignee_name"], "me");
    assert_eq!(ray_view["blocked_by"][0]["assigned_to_me"], true);

    let project = |person: &Person, key: &str| {
        person.json(&["project", "list"])["result"]["data"]
            .as_array()
            .expect("projects")
            .iter()
            .find(|project| project["key"] == key)
            .unwrap_or_else(|| panic!("{key}"))
            .clone()
    };
    for (person, role) in [(&ray, "owner"), (&dana, "member")] {
        let yt = project(person, "YT");
        assert_eq!(yt["shared"], true, "{yt}");
        assert_eq!(yt["role"], role, "{yt}");
        assert_eq!(yt["people"], 2, "{yt}");
        let inbox = project(person, "INBOX");
        assert_eq!(inbox["shared"], false, "{inbox}");
        assert_eq!(inbox["role"], "owner", "{inbox}");
        assert_eq!(inbox["people"], 1, "{inbox}");
    }
    let shown = dana.json(&["project", "key", "YT"])["result"]["data"].clone();
    assert_eq!(shown["shared"], true, "{shown}");
    assert_eq!(shown["role"], "member", "{shown}");
    assert_eq!(shown["people"], 2, "{shown}");
}
