//! `tracker sync repair` with a shared project, after the relay lost
//! everything: what it prints for each shared project, in both orders of
//! owner and member (docs/sync-wire-protocol.md, "Repair with shared
//! projects"; sharing design §6.6).

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

use std::{
    net::SocketAddr,
    path::Path,
    process::{Command, Output},
};

const ORIGIN: &str = "https://relay.test";

/// A relay with sharing for `ORIGIN` on 127.0.0.1, with nothing stored,
/// until the runtime drops.
fn relay() -> (tokio::runtime::Runtime, String) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let mut config = tracker_server::Config::new(ORIGIN.parse().expect("origin"));
    config.sharing = true;
    config.removal = true;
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

    /// Enables sync, sets the name and publishes the share code.
    fn ready(&self, name: &str) -> String {
        self.ok(&[
            "--json",
            "sync",
            "enable",
            "--relay",
            ORIGIN,
            "--secret-store",
            "file",
        ]);
        self.ok(&["config", "set", "name", name]);
        let output = self.ok(&["--json", "share", "id"]);
        let value: serde_json::Value = serde_json::from_str(&output).expect("JSON");
        value["result"]["data"]["share_code"]
            .as_str()
            .expect("share code")
            .to_owned()
    }

    fn sync(&self) {
        self.ok(&["sync", "now"]);
    }

    /// `sync repair --json`: its exit code and its document, which is
    /// checked against the schema.
    fn repair_json(&self) -> (Option<i32>, serde_json::Value) {
        let output = self.run(&["--json", "sync", "repair"]);
        let value: serde_json::Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
                panic!(
                    "no JSON document: {}",
                    String::from_utf8_lossy(&output.stderr)
                )
            });
        let schema: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../../docs/json-schema.json"))
                .expect("schema should be valid JSON");
        let validator = jsonschema::validator_for(&schema).expect("schema should compile");
        let errors: Vec<_> = validator
            .iter_errors(&value)
            .map(|error| error.to_string())
            .collect();
        assert!(errors.is_empty(), "{errors:?}: {value}");
        (output.status.code(), value)
    }
}

/// Ray owns "YouTube channel" (YT) and shares it with Dana, named `dana`;
/// each wrote a task in it, and both devices have everything.
fn shared(url: &str, dana: &str) -> (Person, Person) {
    let ray = Person::new(url);
    ray.ok(&["project", "add", "YouTube channel", "--key", "YT"]);
    ray.ok(&["add", "Write the script", "--project", "YT"]);
    let ray_code = ray.ready("Ray");
    let member = Person::new(url);
    let member_code = member.ready("Dana");
    ray.ok(&["share", "invite", "YT", &member_code]);
    member.ok(&["share", "invites"]);
    member.ok(&["share", "accept", "1", "--from", &ray_code]);
    if dana != "Dana" {
        say_name_by_hand(&member, "YT", dana);
    }
    member.ok(&["add", "Record the voice-over", "--project", "YT"]);
    member.sync();
    ray.sync();
    member.sync();
    (ray, member)
}

/// Says `name` as `person`'s display name in project `key` with an op made
/// by hand, as an older version or another client could: commands refuse
/// control and formatting characters in names (ADR 0018).
fn say_name_by_hand(person: &Person, key: &str, name: &str) {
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
        kind: tracker_core::OpKind::MemberSet,
        kind_ver: 1,
        body: tracker_core::encode_body(&tracker_core::MemberSet {
            person: account,
            name: Some(name.to_owned()),
            left: None,
        })
        .expect("body"),
    };
    store.commit_local(&op, wall_ms).expect("commit");
}

/// The one shared project in a repair document.
fn project(document: &serde_json::Value) -> &serde_json::Value {
    let projects = document["result"]["data"]["shared_projects"]
        .as_array()
        .expect("shared_projects");
    assert_eq!(projects.len(), 1, "{document}");
    &projects[0]
}

/// Both devices have both tasks once they sync on the repaired relay.
fn converged(ray: &Person, dana: &Person) {
    ray.sync();
    dana.sync();
    ray.sync();
    for person in [ray, dana] {
        let list = person.ok(&["list", "--project", "YT"]);
        assert!(list.contains("Write the script"), "{list}");
        assert!(list.contains("Record the voice-over"), "{list}");
    }
}

#[test]
fn a_member_repairing_first_waits_for_the_owner_and_exits_non_zero() {
    let (_runtime, url) = relay();
    let (mut ray, mut dana) = shared(&url, "Dana");
    // The same origin, with nothing stored.
    let (_wiped, wiped) = relay();
    ray.url.clone_from(&wiped);
    dana.url.clone_from(&wiped);

    let output = dana.run(&["sync", "repair"]);

    assert_eq!(output.status.code(), Some(5));
    let text = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(
        text.contains("YouTube channel (YT) waits for its owner's repair"),
        "{text}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("YouTube channel"), "{stderr}");
    assert!(stderr.contains("tracker sync repair"), "{stderr}");
    let (code, document) = dana.repair_json();
    assert_eq!(code, Some(5));
    let waiting = project(&document);
    assert_eq!(waiting["outcome"], "waits_for_owner");
    assert_eq!(waiting["owner"], false);
    assert_eq!(waiting["project_name"], "YouTube channel");
    assert_eq!(waiting["envelopes_uploaded"], 0, "nothing uploaded");

    let repaired = ray.ok(&["sync", "repair"]);
    assert!(repaired.contains("YouTube channel (YT)"), "{repaired}");
    assert!(repaired.contains("restored 2 roster entries"), "{repaired}");
    assert!(repaired.contains("unchanged"), "{repaired}");
    let (code, document) = dana.repair_json();
    assert_eq!(code, Some(0));
    assert_eq!(project(&document)["outcome"], "repaired");
    converged(&ray, &dana);
}

#[test]
fn the_owner_repairing_first_names_the_member_whose_envelopes_wait() {
    let (_runtime, url) = relay();
    let (mut ray, mut dana) = shared(&url, "Dana\u{202e}");
    let (_wiped, wiped) = relay();
    ray.url.clone_from(&wiped);
    dana.url.clone_from(&wiped);

    let (code, document) = ray.repair_json();

    assert_eq!(code, Some(0));
    let restored = project(&document);
    assert_eq!(restored["outcome"], "repaired");
    assert_eq!(restored["owner"], true);
    assert_eq!(
        restored["roster_entries_restored"],
        serde_json::json!([1, 2])
    );
    let waiting = restored["waiting"].as_array().expect("waiting");
    assert_eq!(waiting.len(), 1, "{restored}");
    assert_eq!(waiting[0]["name"], "Dana\u{202e}", "JSON is exact");
    assert!(waiting[0]["envelopes"].as_u64() > Some(0), "{restored}");
    assert!(
        waiting[0]["share_code"]
            .as_str()
            .is_some_and(|code| code.starts_with("tracker-share-1-")),
        "{restored}"
    );

    // Run again, the same is restored already; Dana's envelopes still wait.
    let text = ray.ok(&["sync", "repair"]);
    assert!(!text.contains('\u{202e}'), "{text}");
    assert!(text.contains("waits for Dana\\u{202e}'s repair"), "{text}");

    let (code, document) = dana.repair_json();
    assert_eq!(code, Some(0));
    let returned = project(&document);
    assert_eq!(returned["outcome"], "repaired");
    assert!(
        returned["envelopes_uploaded"].as_u64() > Some(0),
        "{returned}"
    );
    converged(&ray, &dana);
}

#[test]
fn a_repair_with_nothing_lost_says_so_for_each_shared_project() {
    let (_runtime, url) = relay();
    let (ray, _dana) = shared(&url, "Dana");

    let text = ray.ok(&["sync", "repair"]);

    assert!(text.contains("repaired sync with"), "{text}");
    assert!(
        text.contains("YouTube channel (YT): nothing to restore"),
        "{text}"
    );
}

#[test]
fn a_removed_members_repair_says_so_restores_nothing_and_succeeds() {
    let (_runtime, url) = relay();
    let (ray, dana) = shared(&url, "Dana");
    let dana_account = tracker_store::Store::open(dana.home().join("tracker.sqlite3"))
        .expect("store")
        .enrollment()
        .expect("read")
        .expect("enrolled")
        .account_id;
    {
        let mut store =
            tracker_store::Store::open(ray.home().join("tracker.sqlite3")).expect("store");
        let project = store
            .load_view()
            .expect("view")
            .projects
            .values()
            .find(|project| project.key.as_deref() == Some("YT"))
            .expect("the project")
            .id;
        let secrets = tracker_sync::FileSecretStore::new(ray.home().join("secrets"), "device");
        let transport = tracker_sync::HttpTransport::new(&url).expect("transport");
        let mut engine =
            tracker_sync::SyncEngine::open(&mut store, &transport, &secrets).expect("engine");
        let now = u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_millis(),
        )
        .expect("ms");
        engine
            .remove_member(
                project,
                tracker_core::SyncAccountId::from_bytes(dana_account),
                &mut tracker_sync::OsRandom,
                now,
            )
            .expect("Dana is removed");
    }
    let tasks = dana.ok(&["list", "--project", "YT"]);

    let (code, document) = dana.repair_json();

    assert_eq!(code, Some(0), "{document}");
    let project = project(&document);
    assert_eq!(project["outcome"], "removed");
    assert_eq!(project["envelopes_uploaded"], 0);
    let text = dana.ok(&["sync", "repair"]);
    assert!(
        text.contains("YouTube channel (YT): you were removed from it; nothing to restore"),
        "{text}"
    );
    assert_eq!(
        dana.ok(&["list", "--project", "YT"]),
        tasks,
        "Dana's tasks stay"
    );
}
