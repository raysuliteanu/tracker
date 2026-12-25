//! Device lists over HTTP (docs/sync-wire-protocol.md, "Removing a device"):
//! the list routes called by a live, a retired and an unlisted device of the
//! account, by a co-member, by a non-member and without a bearer; the device
//! list checks; and what the relay refuses a device that its account's list
//! does not hold as live. A device cannot be removed yet: a removal needs a
//! device manifest, which the relay does not store yet, so a `02` is refused
//! as one whose manifest is missing.

#![allow(clippy::expect_used)]

mod support;

use axum::{Router, http::StatusCode};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use support::client::{Client, ORIGIN, app_with, call, call_text, code, keyring_stream, share};
use tracker_proto::{
    DeviceId, DeviceListEntry, DeviceListHash, DeviceListRecord, DeviceListRecordBytes,
    DeviceListSignature, KeyCheck, ManifestHash, Sequence, StreamId, SyncAccountId,
};
use tracker_server::{Config, Quota, SharingLimits};

const PROJECT: StreamId = StreamId::from_bytes([200; 32]);
const OWN: &str = "/v1/device-list";

const NOT_FOUND: (StatusCode, &str) = (StatusCode::NOT_FOUND, "not_found");
const INVALID: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "invalid_request");
const UNSUPPORTED: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "unsupported_version");
const HEAD_CHANGED: (StatusCode, &str) = (StatusCode::CONFLICT, "head_changed");
const CONFLICT: (StatusCode, &str) = (StatusCode::CONFLICT, "identity_conflict");
const NO_TOKEN: (StatusCode, &str) = (StatusCode::UNAUTHORIZED, "invalid_token");
const REMOVED: (StatusCode, &str) = (StatusCode::FORBIDDEN, "device_removed");
const NOT_LISTED: (StatusCode, &str) = (StatusCode::FORBIDDEN, "device_not_listed");

fn config() -> Config {
    Config::new(ORIGIN.parse().expect("origin"))
}

fn refused(response: &(StatusCode, Value)) -> (StatusCode, &str) {
    (response.0, code(&response.1))
}

fn list_uri(account: SyncAccountId) -> String {
    format!("/v1/accounts/{account}/device-list")
}

async fn enroll(app: &Router, client: &Client) -> String {
    let (status, body) = client.create(app, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    client.session(app).await
}

async fn join(app: &Router, client: &Client) -> String {
    let (status, body) = client.join(app).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    client.session(app).await
}

/// The type `01` record that adds `client`'s device.
fn added(client: &Client) -> DeviceListRecord {
    DeviceListRecord::Add {
        device_id: DeviceId::from_bytes(client.device_id),
        device_key: client.device_key(),
        time: 1,
    }
}

/// The type `03` record in which `client`'s device retires.
fn retired(client: &Client) -> DeviceListRecord {
    DeviceListRecord::Retire {
        device_id: DeviceId::from_bytes(client.device_id),
        time: 2,
    }
}

/// The entry of `account`'s list after `entries` that holds `record`, signed
/// by `signer`.
fn entry(
    account: &Client,
    entries: &[DeviceListEntry],
    record: &DeviceListRecord,
    signer: &SigningKey,
) -> DeviceListEntry {
    signed(account, entries, record.encode(), signer)
}

fn signed(
    account: &Client,
    entries: &[DeviceListEntry],
    record: DeviceListRecordBytes,
    signer: &SigningKey,
) -> DeviceListEntry {
    let mut entry = DeviceListEntry {
        v: 1,
        account: account.account_id(),
        index: Sequence::new(entries.len() as u64 + 1).expect("index"),
        prev: entries.last().map_or(DeviceListHash::ZERO, |last| {
            last.chain_hash().expect("version 1")
        }),
        record,
        sig: DeviceListSignature::from_bytes([0; 64]),
    };
    sign(&mut entry, signer);
    entry
}

/// Signs `entry` again, as it stands.
fn sign(entry: &mut DeviceListEntry, signer: &SigningKey) {
    let frame = entry.signature_frame().expect("version 1");
    entry.sig = DeviceListSignature::from_bytes(signer.sign(&frame).to_bytes());
}

async fn post(
    app: &Router,
    token: &str,
    uri: &str,
    entry: &DeviceListEntry,
    if_head: u64,
) -> (StatusCode, Value) {
    let body = json!({ "entry": entry, "if_head": if_head.to_string() });
    call(app, "POST", uri, Some(body), Some(token)).await
}

async fn get(app: &Router, token: &str, uri: &str, query: &str) -> (StatusCode, Value) {
    call(app, "GET", &format!("{uri}?{query}"), None, Some(token)).await
}

/// Account 1 with a live device, one that retired, and one that joined and
/// is not on the list; a co-member on account 1's roster, whose own account
/// has no list; and a stranger.
struct People {
    app: Router,
    live: Client,
    retired: Client,
    unlisted: Client,
    member: Client,
    lives: String,
    retireds: String,
    unlisteds: String,
    members: String,
    strangers: String,
    entries: Vec<DeviceListEntry>,
}

impl People {
    fn account(&self) -> SyncAccountId {
        self.live.account_id()
    }

    /// The next entry of account 1's list, signed by the account key.
    fn next(&self, record: &DeviceListRecord) -> DeviceListEntry {
        entry(&self.live, &self.entries, record, &self.live.account)
    }

    fn head(&self) -> u64 {
        self.entries.len() as u64
    }

    /// Appends `record`, signed by the account key, as the live device.
    async fn append(&mut self, record: &DeviceListRecord) {
        let next = self.next(record);
        let response = post(&self.app, &self.lives, OWN, &next, self.head()).await;
        assert_eq!(response, (StatusCode::OK, json!(next)));
        self.entries.push(next);
    }
}

async fn people_with(config: Config) -> People {
    let (app, _) = app_with(config).await;
    let live = Client::new(1, 11);
    let retired_device = Client::new(1, 12);
    let unlisted = Client::new(1, 13);
    let member = Client::new(2, 21);
    let stranger = Client::new(3, 31);
    let lives = enroll(&app, &live).await;
    let old_retireds = join(&app, &retired_device).await;
    let unlisteds = join(&app, &unlisted).await;
    let members = enroll(&app, &member).await;
    let strangers = enroll(&app, &stranger).await;
    share(&app, &lives, &live, PROJECT, &[&member]).await;

    let mut people = People {
        app,
        live,
        retired: retired_device,
        unlisted,
        member,
        lives,
        retireds: old_retireds.clone(),
        unlisteds,
        members,
        strangers,
        entries: Vec::new(),
    };
    people.append(&added(&people.live)).await;
    people.append(&added(&people.retired)).await;
    // The device retires itself, while it is live.
    let retirement = entry(
        &people.live,
        &people.entries,
        &retired(&people.retired),
        &people.retired.device,
    );
    let response = post(&people.app, &old_retireds, OWN, &retirement, 2).await;
    assert_eq!(response, (StatusCode::OK, json!(retirement)));
    people.entries.push(retirement);
    assert_eq!(
        refused(&get(&people.app, &old_retireds, OWN, "after=0").await),
        NO_TOKEN,
        "a retirement ends the device's sessions"
    );
    people.retireds = people.retired.session(&people.app).await;
    people
}

async fn people() -> People {
    people_with(config()).await
}

#[tokio::test]
async fn info_reports_device_lists_and_the_largest_manifest_only_when_configured() {
    let (app, _) = app_with(config()).await;
    let (status, body) = call(&app, "GET", "/v1/info", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (
            body.get("device_list"),
            body.get("rekey"),
            body.get("max_cut_digests")
        ),
        (None, None, None),
        "a relay that does not report device lists: {body}"
    );

    let (app, _) = app_with(Config {
        device_list: true,
        ..config()
    })
    .await;
    let (_, body) = call(&app, "GET", "/v1/info", None, None).await;
    assert_eq!(
        (
            &body["device_list"],
            body.get("rekey"),
            &body["max_cut_digests"]
        ),
        (
            &json!(true),
            None,
            &json!(SharingLimits::default().max_cut_digests)
        ),
        "{body}"
    );
}

#[tokio::test]
async fn every_device_list_route_needs_a_bearer() {
    let People {
        app, live, entries, ..
    } = people().await;
    let push = json!({ "entry": entries[0], "if_head": "0" });
    let account = list_uri(live.account_id());
    for (method, uri, body) in [
        ("GET", format!("{OWN}?after=0"), None),
        ("POST", OWN.to_owned(), Some(push.clone())),
        ("GET", format!("{account}?after=0"), None),
        ("POST", account.clone(), Some(push)),
    ] {
        for token in [None, Some("not-a-token")] {
            let response = call(&app, method, &uri, body.clone(), token).await;
            assert_eq!(refused(&response), NO_TOKEN, "{method} {uri}");
        }
    }
}

#[tokio::test]
async fn the_list_is_read_in_pages_by_every_enrolled_device_of_the_account() {
    let people = people().await;
    let app = &people.app;
    let all = json!({ "head": "3", "entries": people.entries });
    for token in [&people.lives, &people.retireds, &people.unlisteds] {
        assert_eq!(
            get(app, token, OWN, "after=0").await,
            (StatusCode::OK, all.clone())
        );
    }
    assert_eq!(
        get(app, &people.lives, OWN, "after=1&limit=1").await,
        (
            StatusCode::OK,
            json!({ "head": "3", "entries": [people.entries[1]] })
        )
    );
    assert_eq!(
        get(app, &people.lives, OWN, "after=3").await,
        (StatusCode::OK, json!({ "head": "3", "entries": [] }))
    );
    assert_eq!(
        refused(&get(app, &people.lives, OWN, "after=4").await),
        (StatusCode::CONFLICT, "invalid_cursor")
    );
    for query in [
        "",
        "after=01",
        "after=0&limit=0",
        "after=0&limit=257",
        "after=0&x=1",
    ] {
        assert_eq!(
            refused(&get(app, &people.lives, OWN, query).await),
            INVALID,
            "{query}"
        );
    }
    assert_eq!(
        refused(&get(app, &people.members, OWN, "after=0").await),
        NOT_FOUND,
        "the co-member's own account has no list"
    );
}

#[tokio::test]
async fn another_accounts_list_is_read_as_its_devices_are_looked_up() {
    let people = people().await;
    let app = &people.app;
    let uri = list_uri(people.account());
    let all = json!({ "head": "3", "entries": people.entries });
    for token in [&people.lives, &people.members] {
        assert_eq!(
            get(app, token, &uri, "after=0").await,
            (StatusCode::OK, all.clone())
        );
    }
    assert_eq!(
        refused(&get(app, &people.retireds, &uri, "after=0").await),
        REMOVED
    );
    assert_eq!(
        refused(&get(app, &people.unlisteds, &uri, "after=0").await),
        NOT_LISTED
    );
    assert_eq!(
        refused(&get(app, &people.strangers, &uri, "after=0").await),
        NOT_FOUND
    );
    assert_eq!(
        refused(
            &get(
                app,
                &people.lives,
                &list_uri(people.member.account_id()),
                "after=0"
            )
            .await
        ),
        NOT_FOUND,
        "a co-member with no list"
    );
    assert_eq!(
        refused(
            &get(
                app,
                &people.lives,
                "/v1/accounts/AAAA/device-list",
                "after=0"
            )
            .await
        ),
        INVALID
    );
}

#[tokio::test]
async fn who_may_append_to_the_list() {
    let mut people = people().await;
    let own = list_uri(people.account());

    // A retired device may not append, even an entry the list holds.
    let replay = people.entries[0].clone();
    for uri in [OWN, own.as_str()] {
        assert_eq!(
            refused(&post(&people.app, &people.retireds, uri, &replay, 0).await),
            REMOVED,
            "{uri}"
        );
    }
    assert_eq!(
        refused(&post(&people.app, &people.unlisteds, &own, &replay, 0).await),
        NOT_LISTED,
        "the account's route is not one of the two exceptions"
    );
    assert_eq!(
        refused(&post(&people.app, &people.strangers, &own, &replay, 0).await),
        NOT_FOUND
    );

    // A co-member returns an entry the relay holds, and appends one that
    // proves itself.
    assert_eq!(
        post(&people.app, &people.members, &own, &replay, 0).await,
        (StatusCode::OK, json!(replay))
    );
    let fourth = people.next(&added(&Client::new(1, 14)));
    assert_eq!(
        post(&people.app, &people.members, &own, &fourth, 3).await,
        (StatusCode::OK, json!(fourth))
    );
    people.entries.push(fourth);

    // A device that the list does not hold appends its own entry, and is
    // then live.
    let unlisted = people.next(&added(&people.unlisted));
    assert_eq!(
        post(&people.app, &people.unlisteds, OWN, &unlisted, 4).await,
        (StatusCode::OK, json!(unlisted))
    );
    people.entries.push(unlisted);
    let all = json!({ "head": "5", "entries": people.entries });
    assert_eq!(
        get(&people.app, &people.unlisteds, &own, "after=0").await,
        (StatusCode::OK, all)
    );
}

#[tokio::test]
async fn a_replayed_entry_changes_nothing_and_a_race_has_one_winner() {
    let mut people = people().await;
    let app = &people.app;
    for if_head in [0, 3, 7] {
        assert_eq!(
            post(app, &people.lives, OWN, &people.entries[0], if_head).await,
            (StatusCode::OK, json!(people.entries[0])),
            "whatever head it names: {if_head}"
        );
    }
    let ours = people.next(&added(&Client::new(1, 14)));
    let theirs = people.next(&added(&Client::new(1, 15)));
    assert_eq!(
        post(app, &people.lives, OWN, &ours, 3).await,
        (StatusCode::OK, json!(ours))
    );
    assert_eq!(
        refused(&post(app, &people.lives, OWN, &theirs, 3).await),
        HEAD_CHANGED,
        "the loser is told to refresh"
    );
    people.entries.push(ours);
    let all = json!({ "head": "4", "entries": people.entries });
    assert_eq!(
        get(app, &people.lives, OWN, "after=0").await,
        (StatusCode::OK, all)
    );
}

#[tokio::test]
async fn each_broken_rule_is_refused_and_nothing_is_stored() {
    let people = people().await;
    let app = &people.app;
    let live = &people.live;
    let new_device = Client::new(1, 14);
    let other_account = Client::new(9, 91);
    let next = people.next(&added(&new_device));

    let mut wrong_account = next.clone();
    wrong_account.account = other_account.account_id();
    sign(&mut wrong_account, &live.account);
    let mut skipped = next.clone();
    skipped.index = Sequence::new(5).expect("index");
    sign(&mut skipped, &live.account);
    let mut wrong_prev = next.clone();
    wrong_prev.prev = DeviceListHash::from_bytes([9; 32]);
    sign(&mut wrong_prev, &live.account);
    let mut long = next.record.as_bytes().to_vec();
    long.push(0);
    let mut unknown = next.record.as_bytes().to_vec();
    unknown[0] = 7;
    let mut version = next.clone();
    version.v = 2;
    let removal = DeviceListRecord::Remove {
        device_id: DeviceId::from_bytes(live.device_id),
        time: 3,
        count: 0,
        manifest_hash: ManifestHash::from_bytes([0; 32]),
    };
    let generation = DeviceListRecord::Generation {
        generation: 1,
        key_check: KeyCheck::from_bytes([1; 32]),
        time: 3,
    };

    let cases: Vec<(&str, DeviceListEntry, (StatusCode, &str))> = vec![
        ("another account", wrong_account, INVALID),
        ("an index past the next", skipped, INVALID),
        ("a wrong prev", wrong_prev, INVALID),
        (
            "an add signed by a device",
            entry(live, &people.entries, &added(&new_device), &live.device),
            INVALID,
        ),
        (
            "a device ID the list holds",
            people.next(&DeviceListRecord::Add {
                device_id: DeviceId::from_bytes(live.device_id),
                device_key: new_device.device_key(),
                time: 1,
            }),
            INVALID,
        ),
        (
            "a device key the list holds",
            people.next(&DeviceListRecord::Add {
                device_id: DeviceId::from_bytes(new_device.device_id),
                device_key: live.device_key(),
                time: 1,
            }),
            INVALID,
        ),
        (
            "a retirement signed by the account key",
            people.next(&retired(live)),
            INVALID,
        ),
        (
            "a retirement of a device the list lacks",
            entry(
                live,
                &people.entries,
                &retired(&new_device),
                &new_device.device,
            ),
            INVALID,
        ),
        (
            "a second retirement",
            entry(
                live,
                &people.entries,
                &retired(&people.retired),
                &people.retired.device,
            ),
            INVALID,
        ),
        (
            "a record of the wrong length",
            signed(
                live,
                &people.entries,
                DeviceListRecordBytes::try_from(long).expect("record"),
                &live.account,
            ),
            INVALID,
        ),
        (
            "an unknown record type",
            signed(
                live,
                &people.entries,
                DeviceListRecordBytes::try_from(unknown).expect("record"),
                &live.account,
            ),
            UNSUPPORTED,
        ),
        ("another version", version, UNSUPPORTED),
        (
            "a keyring generation, on a relay without rekey",
            people.next(&generation),
            UNSUPPORTED,
        ),
        (
            "a removal, whose device manifest is not stored",
            people.next(&removal),
            HEAD_CHANGED,
        ),
    ];
    for (case, entry, expected) in cases {
        assert_eq!(
            refused(&post(app, &people.lives, OWN, &entry, 3).await),
            expected,
            "{case}"
        );
    }
    assert_eq!(
        refused(&post(app, &people.lives, OWN, &next, 2).await),
        HEAD_CHANGED,
        "a stale head"
    );
    let all = json!({ "head": "3", "entries": people.entries });
    assert_eq!(
        get(app, &people.lives, OWN, "after=0").await,
        (StatusCode::OK, all)
    );
}

#[tokio::test]
async fn the_first_entry_adds_a_device_and_creates_the_list() {
    let (app, _) = app_with(config()).await;
    let client = Client::new(1, 11);
    let token = enroll(&app, &client).await;
    let retirement = entry(&client, &[], &retired(&client), &client.device);
    assert_eq!(
        refused(&post(&app, &token, OWN, &retirement, 0).await),
        INVALID
    );
    assert_eq!(refused(&get(&app, &token, OWN, "after=0").await), NOT_FOUND);
    let first = entry(&client, &[], &added(&client), &client.account);
    assert_eq!(
        post(&app, &token, OWN, &first, 0).await,
        (StatusCode::OK, json!(first))
    );
}

#[tokio::test]
async fn an_added_device_that_the_relay_does_not_know_is_enrolled() {
    let mut people = people().await;
    let newcomer = Client::new(1, 14);
    people.append(&added(&newcomer)).await;
    // Enrolled with the key of its entry, and so issued a session, but not
    // among the devices with certificates.
    let newcomers = newcomer.session(&people.app).await;
    let (status, body) = call(&people.app, "GET", "/v1/devices", None, Some(&newcomers)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ids: Vec<&str> = body["devices"]
        .as_array()
        .expect("devices")
        .iter()
        .map(|device| device["device_id"].as_str().expect("device ID"))
        .collect();
    assert!(
        !ids.contains(
            &DeviceId::from_bytes(newcomer.device_id)
                .to_string()
                .as_str()
        ),
        "{body}"
    );
    // Joining with a certificate gives it one.
    let (status, body) = newcomer.join(&people.app).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let uri = format!("/v1/devices/{}", DeviceId::from_bytes(newcomer.device_id));
    let (status, body) = call(&people.app, "GET", &uri, None, Some(&newcomers)).await;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!(newcomer.device_record()))
    );
}

#[tokio::test]
async fn an_added_device_never_rebinds_a_device_id_or_key() {
    let people = people().await;
    // The unlisted device is enrolled with its own key, and the stranger's
    // device key is enrolled under another account.
    let unlisted = people.unlisted.device_id;
    let stranger = Client::new(3, 31);
    for record in [
        DeviceListRecord::Add {
            device_id: DeviceId::from_bytes(unlisted),
            device_key: Client::new(1, 14).device_key(),
            time: 1,
        },
        DeviceListRecord::Add {
            device_id: DeviceId::from_bytes([14; 16]),
            device_key: stranger.device_key(),
            time: 1,
        },
    ] {
        assert_eq!(
            refused(&post(&people.app, &people.lives, OWN, &people.next(&record), 3).await),
            CONFLICT
        );
    }
}

/// Every route but the two device list routes of the bearer's own account,
/// with a body that would be refused after authentication.
fn other_routes(people: &People) -> Vec<(&'static str, String, Option<Value>)> {
    let account = people.account();
    let device = DeviceId::from_bytes(people.live.device_id);
    let keyring = keyring_stream(account);
    let shared = format!("/v1/accounts/{account}/streams/{PROJECT}");
    let id = StreamId::from_bytes([5; 32]);
    let body = Some(json!({}));
    vec![
        ("GET", "/v1/devices".to_owned(), None),
        ("GET", format!("/v1/devices/{device}"), None),
        ("GET", "/v1/streams".to_owned(), None),
        ("GET", format!("/v1/streams/{keyring}?after=0"), None),
        ("POST", format!("/v1/streams/{keyring}/ops"), body.clone()),
        ("PUT", "/v1/keys".to_owned(), body.clone()),
        ("GET", format!("/v1/accounts/{account}/keys"), None),
        (
            "POST",
            format!("/v1/accounts/{account}/devices"),
            body.clone(),
        ),
        (
            "GET",
            format!("/v1/accounts/{account}/devices/{device}"),
            None,
        ),
        ("GET", format!("{shared}?after=0"), None),
        ("POST", format!("{shared}/ops"), body.clone()),
        ("GET", format!("{shared}/roster?after=0"), None),
        ("POST", format!("{shared}/roster"), body.clone()),
        (
            "POST",
            format!("/v1/accounts/{account}/mailbox"),
            body.clone(),
        ),
        ("GET", "/v1/mailbox".to_owned(), None),
        ("DELETE", format!("/v1/mailbox/{id}"), None),
        ("GET", format!("{shared}/cuts/1?after=0"), None),
        ("PUT", format!("{shared}/cuts/1"), body.clone()),
        (
            "POST",
            format!("/v1/accounts/{account}/key-updates"),
            body.clone(),
        ),
        ("GET", "/v1/key-updates".to_owned(), None),
        ("DELETE", format!("/v1/key-updates/{id}"), None),
        ("GET", format!("{}?after=0", list_uri(account)), None),
        ("POST", list_uri(account), body),
    ]
}

fn is_device_refusal(response: &(StatusCode, Value)) -> bool {
    ["device_removed", "device_not_listed"].contains(&code(&response.1))
}

#[tokio::test]
async fn every_other_route_serves_only_a_live_device() {
    let people = people().await;
    for (method, uri, body) in other_routes(&people) {
        let app = &people.app;
        let response = call(app, method, &uri, body.clone(), Some(&people.retireds)).await;
        assert_eq!(refused(&response), REMOVED, "{method} {uri}");
        let response = call(app, method, &uri, body.clone(), Some(&people.unlisteds)).await;
        assert_eq!(refused(&response), NOT_LISTED, "{method} {uri}");
        let response = call(app, method, &uri, body, Some(&people.lives)).await;
        assert!(
            !is_device_refusal(&response),
            "{method} {uri}: {response:?}"
        );
    }
}

#[tokio::test]
async fn nothing_changes_for_an_account_with_no_list() {
    let people = people().await;
    // The co-member's account has no list; a second device of it joins.
    let second = Client::new(2, 22);
    let seconds = join(&people.app, &second).await;
    for token in [&people.members, &seconds] {
        for (method, uri, body) in other_routes(&people) {
            let response = call(&people.app, method, &uri, body, Some(token)).await;
            assert!(
                !is_device_refusal(&response),
                "{method} {uri}: {response:?}"
            );
        }
    }
    let keyring = keyring_stream(people.member.account_id());
    let envelope = second.envelope(keyring.parse().expect("keyring"), 1, 0);
    let (status, body) = call(
        &people.app,
        "POST",
        &format!("/v1/streams/{keyring}/ops"),
        Some(json!({ "envelopes": [envelope], "if_head": "0" })),
        Some(&seconds),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = get(
        &people.app,
        &people.members,
        &format!("/v1/streams/{keyring}"),
        "after=0",
    )
    .await;
    assert_eq!(
        (status, &body["head"]),
        (StatusCode::OK, &json!("1")),
        "{body}"
    );
}

#[tokio::test]
async fn device_list_appends_are_limited_in_rate() {
    let mut people = people_with(Config {
        sharing_limits: SharingLimits {
            // The three appends that set up the list, and one more.
            device_list_appends_per_hour: 4,
            ..SharingLimits::default()
        },
        ..config()
    })
    .await;
    people.append(&added(&Client::new(1, 14))).await;
    let next = people.next(&added(&Client::new(1, 15)));
    let (status, _) = post(&people.app, &people.lives, OWN, &next, 4).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // Counted per account: the co-member has its own.
    assert_eq!(
        post(
            &people.app,
            &people.members,
            &list_uri(people.account()),
            &next,
            4
        )
        .await,
        (StatusCode::OK, json!(next))
    );
}

#[tokio::test]
async fn entries_count_against_the_accounts_stored_bytes() {
    // Two roster entries (an owner record of 53 bytes and a member record of
    // 85) and three list entries (two adds of 57 bytes and a retirement of
    // 25), with room for nothing more.
    let roster: u64 = [53, 85]
        .iter()
        .map(|record| 8 + 32 + 16 + record + 64)
        .sum();
    let list = 2 * (8 + 32 + 57 + 64) + (8 + 32 + 25 + 64);
    let people = people_with(Config {
        quota: Quota {
            max_bytes: roster + list,
            max_ops_per_hour: 100_000,
        },
        ..config()
    })
    .await;
    let next = people.next(&added(&Client::new(1, 14)));
    assert_eq!(
        refused(&post(&people.app, &people.lives, OWN, &next, 3).await),
        (StatusCode::FORBIDDEN, "quota_exceeded")
    );
}

#[tokio::test]
async fn oversized_device_list_bodies_are_refused_before_parsing() {
    let people = people().await;
    let body = format!(
        "{}{}",
        json!({ "entry": people.entries[0], "if_head": "0" }),
        " ".repeat(2048)
    );
    for uri in [OWN.to_owned(), list_uri(people.account())] {
        let response = call_text(
            &people.app,
            "POST",
            &uri,
            Some(body.clone()),
            Some(&people.lives),
        )
        .await;
        assert_eq!(
            refused(&response),
            (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
            "{uri}"
        );
    }
}
