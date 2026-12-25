//! Removing a device over HTTP (docs/sync-wire-protocol.md, "Removing a
//! device"): the device manifest and device cut manifest routes called by a
//! live, a removed, a retired and an unlisted device of the account, by a
//! co-member, by a non-member and without a bearer; a removal with each
//! condition of its manifest broken; a manifest replaced before the removal
//! and refused after it; every other route refused to a removed device; a
//! push of a removed device's envelope into each kind of stream, listed and
//! not listed, before and after the roster's device cut; and a device cut
//! with each condition broken, and a removal and a device cut that repair
//! returns. The removal, the pushes, the device cuts and the refused routes
//! run again on Postgres when `TRACKER_TEST_POSTGRES_URL`
//! is set, as by `just test-postgres`.

#![allow(clippy::expect_used)]

mod support;

use std::sync::atomic::{AtomicU32, Ordering};

use axum::{Router, http::StatusCode};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use support::client::{
    Client, ORIGIN, app_with, call, call_text, code, keyring_stream, post_returned_roster,
    post_roster, share,
};
use tracker_proto::{
    DeviceCutManifest, DeviceId, DeviceListEntry, DeviceListHash, DeviceListRecord,
    DeviceListSignature, DeviceManifest, Envelope, EnvelopeDigest, RosterEntry, RosterRecord,
    Sequence, StreamId, SyncAccountId,
};
use tracker_server::{Config, PostgresStorage, SharingLimits, router};

/// The account's project that it shares with no one.
const PRIVATE: StreamId = StreamId::from_bytes([190; 32]);
/// The account's project that it shares with the co-member.
const SHARED: StreamId = StreamId::from_bytes([200; 32]);
/// The co-member's project that it shares with the account.
const THEIRS: StreamId = StreamId::from_bytes([210; 32]);
const OWN: &str = "/v1/device-list";

const OK: StatusCode = StatusCode::OK;
const NOT_FOUND: (StatusCode, &str) = (StatusCode::NOT_FOUND, "not_found");
const INVALID: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "invalid_request");
const UNSUPPORTED: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "unsupported_version");
const HEAD_CHANGED: (StatusCode, &str) = (StatusCode::CONFLICT, "head_changed");
const CONFLICT: (StatusCode, &str) = (StatusCode::CONFLICT, "identity_conflict");
const CURSOR: (StatusCode, &str) = (StatusCode::CONFLICT, "invalid_cursor");
const NO_TOKEN: (StatusCode, &str) = (StatusCode::UNAUTHORIZED, "invalid_token");
const REMOVED: (StatusCode, &str) = (StatusCode::FORBIDDEN, "device_removed");
const NOT_LISTED: (StatusCode, &str) = (StatusCode::FORBIDDEN, "device_not_listed");
const INVALID_ENVELOPE: (StatusCode, &str) = (StatusCode::FORBIDDEN, "invalid_envelope");
const TOO_LARGE: (StatusCode, &str) = (StatusCode::PAYLOAD_TOO_LARGE, "too_large");

fn config() -> Config {
    Config {
        sharing: true,
        removal: true,
        device_list: true,
        ..Config::new(ORIGIN.parse().expect("origin"))
    }
}

fn refused(response: &(StatusCode, Value)) -> (StatusCode, &str) {
    (response.0, code(&response.1))
}

fn device_id(client: &Client) -> DeviceId {
    DeviceId::from_bytes(client.device_id)
}

fn manifest_uri(device: &Client) -> String {
    format!("/v1/device-list/manifests/{}", device_id(device))
}

fn device_cut_uri(
    owner: SyncAccountId,
    stream: StreamId,
    account: SyncAccountId,
    device: &Client,
) -> String {
    format!(
        "/v1/accounts/{owner}/streams/{stream}/device-cuts/{account}/{}",
        device_id(device)
    )
}

fn digests(owner: SyncAccountId, envelopes: &[&Envelope]) -> Vec<EnvelopeDigest> {
    let mut digests: Vec<EnvelopeDigest> = envelopes
        .iter()
        .map(|envelope| envelope.digest(owner).expect("version 1"))
        .collect();
    digests.sort();
    digests
}

/// The device manifest of `device`, of `account`, listing `envelopes` of
/// streams that `account` owns.
fn device_manifest(account: &Client, device: &Client, envelopes: &[&Envelope]) -> DeviceManifest {
    DeviceManifest {
        v: 1,
        account: account.account_id(),
        device: device_id(device),
        digests: digests(account.account_id(), envelopes),
    }
}

/// The device cut manifest, in `owner`'s `stream`, of `device`, of
/// `account`, listing `envelopes` of that stream.
fn device_cut_manifest(
    owner: SyncAccountId,
    stream: StreamId,
    account: &Client,
    device: &Client,
    envelopes: &[&Envelope],
) -> DeviceCutManifest {
    DeviceCutManifest {
        v: 1,
        owner,
        stream,
        account: account.account_id(),
        device: device_id(device),
        digests: digests(owner, envelopes),
    }
}

fn removal(manifest: &DeviceManifest) -> DeviceListRecord {
    DeviceListRecord::Remove {
        device_id: manifest.device,
        time: 3,
        count: manifest.digests.len() as u64,
        manifest_hash: manifest.hash().expect("version 1"),
    }
}

fn device_cut(manifest: &DeviceCutManifest) -> RosterRecord {
    RosterRecord::DeviceCut {
        account_id: manifest.account,
        device_id: manifest.device,
        count: manifest.digests.len() as u64,
        manifest_hash: manifest.hash().expect("version 1"),
    }
}

/// The entry of `account`'s list after `entries` that holds `record`, signed
/// by `signer`.
fn list_entry(
    account: &Client,
    entries: &[DeviceListEntry],
    record: &DeviceListRecord,
    signer: &SigningKey,
) -> DeviceListEntry {
    let mut entry = DeviceListEntry {
        v: 1,
        account: account.account_id(),
        index: Sequence::new(entries.len() as u64 + 1).expect("index"),
        prev: entries.last().map_or(DeviceListHash::ZERO, |last| {
            last.chain_hash().expect("version 1")
        }),
        record: record.encode(),
        sig: DeviceListSignature::from_bytes([0; 64]),
    };
    let frame = entry.signature_frame().expect("version 1");
    entry.sig = DeviceListSignature::from_bytes(signer.sign(&frame).to_bytes());
    entry
}

fn added(client: &Client) -> DeviceListRecord {
    DeviceListRecord::Add {
        device_id: device_id(client),
        device_key: client.device_key(),
        time: 1,
    }
}

async fn post_list(
    app: &Router,
    token: &str,
    entry: &DeviceListEntry,
    if_head: u64,
) -> (StatusCode, Value) {
    let body = json!({ "entry": entry, "if_head": if_head.to_string() });
    call(app, "POST", OWN, Some(body), Some(token)).await
}

/// As [`post_list`], with `returned`, as repair posts a removal.
async fn post_returned(
    app: &Router,
    token: &str,
    entry: &DeviceListEntry,
    if_head: u64,
) -> (StatusCode, Value) {
    let body = json!({ "entry": entry, "if_head": if_head.to_string(), "returned": true });
    call(app, "POST", OWN, Some(body), Some(token)).await
}

async fn push(
    app: &Router,
    token: &str,
    uri: &str,
    envelopes: &[&Envelope],
    if_head: Option<u64>,
) -> (StatusCode, Value) {
    let mut body = json!({ "envelopes": envelopes });
    if let Some(head) = if_head {
        body["if_head"] = json!(head.to_string());
    }
    call(app, "POST", uri, Some(body), Some(token)).await
}

fn own_ops(stream: StreamId) -> String {
    format!("/v1/streams/{stream}/ops")
}

fn shared_ops(owner: SyncAccountId, stream: StreamId) -> String {
    format!("/v1/accounts/{owner}/streams/{stream}/ops")
}

/// What the device to be removed pushed while it was live: an envelope in
/// each kind of stream.
struct Sent {
    keyring: Envelope,
    private: Envelope,
    shared: Envelope,
    theirs: Envelope,
}

/// Account 1 with a live device, a device to be removed, one that retired
/// and one that joined and is not on the list; account 2, the co-member,
/// with no list and two devices; and a stranger. Account 1 shares `SHARED`
/// with account 2, and account 2 shares `THEIRS` with account 1.
struct World {
    app: Router,
    live: Client,
    removed: Client,
    retired: Client,
    unlisted: Client,
    member: Client,
    member_second: Client,
    lives: String,
    removeds: String,
    retireds: String,
    unlisteds: String,
    members: String,
    strangers: String,
    list: Vec<DeviceListEntry>,
    shared_roster: Vec<RosterEntry>,
    theirs_roster: Vec<RosterEntry>,
    sent: Sent,
}

async fn enroll(app: &Router, client: &Client) -> String {
    let (status, body) = client.create(app, None).await;
    assert_eq!(status, OK, "{body}");
    client.session(app).await
}

async fn join(app: &Router, client: &Client) -> String {
    let (status, body) = client.join(app).await;
    assert_eq!(status, OK, "{body}");
    client.session(app).await
}

impl World {
    fn account(&self) -> SyncAccountId {
        self.live.account_id()
    }

    fn keyring(&self) -> StreamId {
        keyring_stream(self.account()).parse().expect("keyring")
    }

    fn head(&self) -> u64 {
        self.list.len() as u64
    }

    /// The next entry of account 1's list, signed by the account key.
    fn next(&self, record: &DeviceListRecord) -> DeviceListEntry {
        list_entry(&self.live, &self.list, record, &self.live.account)
    }

    async fn append(&mut self, record: &DeviceListRecord) {
        let next = self.next(record);
        let response = post_list(&self.app, &self.lives, &next, self.head()).await;
        assert_eq!(response, (OK, json!(next)));
        self.list.push(next);
    }

    /// The manifest of the device to be removed that lists what it pushed
    /// to account 1's streams, and `more`.
    fn manifest(&self, more: &[&Envelope]) -> DeviceManifest {
        let sent = &self.sent;
        let mut envelopes = vec![&sent.keyring, &sent.private, &sent.shared];
        envelopes.extend_from_slice(more);
        device_manifest(&self.live, &self.removed, &envelopes)
    }

    async fn put_manifest(&self, token: &str, manifest: &DeviceManifest) -> (StatusCode, Value) {
        call(
            &self.app,
            "PUT",
            &manifest_uri(&self.removed),
            Some(json!(manifest)),
            Some(token),
        )
        .await
    }

    /// Removes the device with `manifest`, and gives it a new session.
    async fn remove(&mut self, manifest: &DeviceManifest) {
        assert_eq!(
            self.put_manifest(&self.lives, manifest).await,
            (OK, json!({}))
        );
        self.append(&removal(manifest)).await;
        self.removeds = self.removed.session(&self.app).await;
    }

    /// Appends `record` to account 1's roster of `SHARED`, as its live device.
    async fn append_shared(&mut self, record: &RosterRecord) -> (StatusCode, Value) {
        self.append_shared_as(record, false).await
    }

    /// As [`World::append_shared`], with `returned` as given.
    async fn append_shared_as(
        &mut self,
        record: &RosterRecord,
        returned: bool,
    ) -> (StatusCode, Value) {
        let response = roster_append(
            &self.app,
            &self.lives,
            &self.live,
            SHARED,
            &self.shared_roster,
            record,
            returned,
        )
        .await;
        if response.0 == OK {
            self.shared_roster
                .push(serde_json::from_value(response.1.clone()).expect("entry"));
        }
        response
    }

    /// Appends `record` to account 2's roster of `THEIRS`, as its device.
    async fn append_theirs(&mut self, record: &RosterRecord) -> (StatusCode, Value) {
        let response = roster_append(
            &self.app,
            &self.members,
            &self.member,
            THEIRS,
            &self.theirs_roster,
            record,
            false,
        )
        .await;
        if response.0 == OK {
            self.theirs_roster
                .push(serde_json::from_value(response.1.clone()).expect("entry"));
        }
        response
    }
}

async fn roster_append(
    app: &Router,
    token: &str,
    owner: &Client,
    stream: StreamId,
    entries: &[RosterEntry],
    record: &RosterRecord,
    returned: bool,
) -> (StatusCode, Value) {
    let prev = entries
        .last()
        .map_or(tracker_proto::RosterHash::ZERO, |last| {
            last.chain_hash().expect("version 1")
        });
    let entry = owner.roster_entry(stream, entries.len() as u64 + 1, prev, record);
    if returned {
        post_returned_roster(app, token, &entry, entries.len() as u64).await
    } else {
        post_roster(app, token, &entry, entries.len() as u64).await
    }
}

async fn world_with(config: Config) -> World {
    world_in(app_with(config).await.0).await
}

async fn world_in(app: Router) -> World {
    let live = Client::new(1, 11);
    let removed = Client::new(1, 12);
    let retired = Client::new(1, 13);
    let unlisted = Client::new(1, 14);
    let member = Client::new(2, 21);
    let member_second = Client::new(2, 22);
    let stranger = Client::new(3, 31);
    let lives = enroll(&app, &live).await;
    let removeds = join(&app, &removed).await;
    let old_retireds = join(&app, &retired).await;
    let unlisteds = join(&app, &unlisted).await;
    let members = enroll(&app, &member).await;
    join(&app, &member_second).await;
    let strangers = enroll(&app, &stranger).await;
    let shared_roster = share(&app, &lives, &live, SHARED, &[&member]).await;
    let theirs_roster = share(&app, &members, &member, THEIRS, &[&live]).await;

    let account = live.account_id();
    let keyring: StreamId = keyring_stream(account).parse().expect("keyring");
    let sent = Sent {
        keyring: removed.envelope(keyring, 1, 0),
        private: removed.envelope(PRIVATE, 2, 1),
        shared: removed.envelope(SHARED, 3, 1),
        theirs: removed.envelope_for(member.account_id(), THEIRS, 4, 1),
    };
    for (uri, envelope, if_head) in [
        (own_ops(keyring), &sent.keyring, Some(0)),
        (own_ops(PRIVATE), &sent.private, None),
        (own_ops(SHARED), &sent.shared, None),
        (shared_ops(member.account_id(), THEIRS), &sent.theirs, None),
    ] {
        let (status, body) = push(&app, &removeds, &uri, &[envelope], if_head).await;
        assert_eq!(status, OK, "{uri}: {body}");
    }

    let mut world = World {
        app,
        live,
        removed,
        retired,
        unlisted,
        member,
        member_second,
        lives,
        removeds,
        retireds: old_retireds.clone(),
        unlisteds,
        members,
        strangers,
        list: Vec::new(),
        shared_roster,
        theirs_roster,
        sent,
    };
    world.append(&added(&world.live)).await;
    world.append(&added(&world.removed)).await;
    world.append(&added(&world.retired)).await;
    let retirement = list_entry(
        &world.live,
        &world.list,
        &DeviceListRecord::Retire {
            device_id: device_id(&world.retired),
            time: 2,
        },
        &world.retired.device,
    );
    assert_eq!(
        post_list(&world.app, &old_retireds, &retirement, 3).await,
        (OK, json!(retirement))
    );
    world.list.push(retirement);
    world.retireds = world.retired.session(&world.app).await;
    world
}

async fn world() -> World {
    world_with(config()).await
}

#[tokio::test]
async fn a_removal_needs_a_device_manifest_that_lists_every_envelope_of_the_device() {
    a_removal_needs_its_manifest(world().await).await;
}

async fn a_removal_needs_its_manifest(mut world: World) {
    let full = world.manifest(&[]);
    let sent = &world.sent;
    assert_eq!(
        refused(&post_list(&world.app, &world.lives, &world.next(&removal(&full)), 4).await),
        HEAD_CHANGED,
        "no manifest is stored"
    );

    let lacking = device_manifest(&world.live, &world.removed, &[&sent.keyring, &sent.shared]);
    assert_eq!(
        world.put_manifest(&world.lives, &lacking).await,
        (OK, json!({}))
    );
    assert_eq!(
        refused(&post_list(&world.app, &world.lives, &world.next(&removal(&lacking)), 4).await),
        HEAD_CHANGED,
        "a stream of the account holds an envelope of the device that the manifest lacks"
    );

    assert_eq!(
        world.put_manifest(&world.lives, &full).await,
        (OK, json!({}))
    );
    let other = device_manifest(
        &world.live,
        &world.removed,
        &[&sent.keyring, &sent.private, &sent.theirs],
    );
    for (case, record) in [
        (
            "count",
            DeviceListRecord::Remove {
                device_id: device_id(&world.removed),
                time: 3,
                count: 4,
                manifest_hash: full.hash().expect("version 1"),
            },
        ),
        ("hash", removal(&other)),
    ] {
        assert_eq!(
            refused(&post_list(&world.app, &world.lives, &world.next(&record), 4).await),
            HEAD_CHANGED,
            "a stored manifest whose {case} differs from the removal's"
        );
    }
    let (status, _) = call(
        &world.app,
        "GET",
        "/v1/streams",
        None,
        Some(&world.removeds),
    )
    .await;
    assert_eq!(status, OK, "the device is still live");

    // The envelope in the co-member's project is not the account's to list.
    let old_session = world.removeds.clone();
    world.remove(&full).await;
    assert_eq!(
        refused(&call(&world.app, "GET", OWN, None, Some(&old_session)).await),
        NO_TOKEN,
        "the removal ends the device's sessions"
    );
    let (status, body) = call(
        &world.app,
        "GET",
        &format!("{OWN}?after=0"),
        None,
        Some(&world.removeds),
    )
    .await;
    assert_eq!(
        (status, &body["head"]),
        (OK, &json!("5")),
        "a new session reads the list: {body}"
    );
    assert_eq!(
        refused(
            &call(
                &world.app,
                "GET",
                "/v1/streams",
                None,
                Some(&world.removeds)
            )
            .await
        ),
        REMOVED
    );
}

#[tokio::test]
async fn a_returned_removal_is_stored_although_a_stream_holds_an_envelope_its_manifest_lacks() {
    a_returned_removal(world().await).await;
}

/// As after a restore that lost the removal: the device pushed again, and
/// repair returns the removal with the manifest that lacks what it pushed.
async fn a_returned_removal(mut world: World) {
    let full = world.manifest(&[]);
    let returned = world.next(&removal(&full));
    assert_eq!(
        refused(&post_returned(&world.app, &world.lives, &returned, 4).await),
        HEAD_CHANGED,
        "no manifest is stored"
    );
    let late = world.removed.envelope(SHARED, 40, 1);
    assert_eq!(
        push(
            &world.app,
            &world.removeds,
            &own_ops(SHARED),
            &[&late],
            None
        )
        .await
        .0,
        OK
    );
    assert_eq!(
        world.put_manifest(&world.lives, &full).await,
        (OK, json!({}))
    );
    assert_eq!(
        refused(&post_list(&world.app, &world.lives, &returned, 4).await),
        HEAD_CHANGED,
        "without returned, the stream holds an envelope that the manifest lacks"
    );
    let sent = &world.sent;
    let other = device_manifest(
        &world.live,
        &world.removed,
        &[&sent.keyring, &sent.private, &sent.theirs],
    );
    for (case, record) in [
        (
            "count",
            DeviceListRecord::Remove {
                device_id: device_id(&world.removed),
                time: 3,
                count: 4,
                manifest_hash: full.hash().expect("version 1"),
            },
        ),
        ("hash", removal(&other)),
    ] {
        assert_eq!(
            refused(&post_returned(&world.app, &world.lives, &world.next(&record), 4).await),
            HEAD_CHANGED,
            "returned, with a stored manifest whose {case} differs from the removal's"
        );
    }
    let addition = world.next(&added(&world.unlisted));
    let retirement = list_entry(
        &world.live,
        &world.list,
        &DeviceListRecord::Retire {
            device_id: device_id(&world.live),
            time: 2,
        },
        &world.live.device,
    );
    for (case, entry) in [("an addition", &addition), ("a retirement", &retirement)] {
        assert_eq!(
            refused(&post_returned(&world.app, &world.lives, entry, 4).await),
            INVALID,
            "returned with {case}"
        );
    }

    let old_session = world.removeds.clone();
    assert_eq!(
        post_returned(&world.app, &world.lives, &returned, 4).await,
        (OK, json!(returned))
    );
    world.list.push(returned);
    assert_eq!(
        refused(&call(&world.app, "GET", OWN, None, Some(&old_session)).await),
        NO_TOKEN,
        "the removal ends the device's sessions"
    );
    world.removeds = world.removed.session(&world.app).await;
    let (status, body) = call(
        &world.app,
        "GET",
        &format!("/v1/streams/{SHARED}?after=0"),
        None,
        Some(&world.lives),
    )
    .await;
    assert_eq!(status, OK, "{body}");
    assert!(
        body["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .any(|entry| entry["envelope"] == json!(late)),
        "the relay keeps what the device pushed: {body}"
    );
    let later = world.removed.envelope(SHARED, 41, 1);
    assert_eq!(
        refused(
            &push(
                &world.app,
                &world.removeds,
                &own_ops(SHARED),
                &[&later],
                None
            )
            .await
        ),
        REMOVED
    );
    for envelope in [&late, &later] {
        assert_eq!(
            refused(
                &push(
                    &world.app,
                    &world.lives,
                    &own_ops(SHARED),
                    &[envelope],
                    None
                )
                .await
            ),
            INVALID_ENVELOPE,
            "an envelope of the device that the manifest lacks"
        );
    }
}

#[tokio::test]
async fn a_device_manifest_is_replaced_before_the_removal_and_refused_after_it() {
    let mut world = world().await;
    let unsent = world.removed.envelope(SHARED, 50, 1);
    let three = world.manifest(&[]);
    let four = world.manifest(&[&unsent]);
    assert_eq!(
        world.put_manifest(&world.lives, &three).await,
        (OK, json!({}))
    );
    assert_eq!(
        world.put_manifest(&world.lives, &four).await,
        (OK, json!({}))
    );
    let page = |world: &World| {
        let uri = format!("{}?after=0", manifest_uri(&world.removed));
        let token = world.lives.clone();
        let app = world.app.clone();
        async move { call(&app, "GET", &uri, None, Some(&token)).await }
    };
    assert_eq!(
        page(&world).await,
        (
            OK,
            json!({ "count": 4, "digests": four.digests, "next_after": null })
        ),
        "the later put replaced the first"
    );
    world.append(&removal(&four)).await;
    assert_eq!(
        refused(&world.put_manifest(&world.lives, &three).await),
        CONFLICT,
        "immutable once the device is removed"
    );
    assert_eq!(
        world.put_manifest(&world.lives, &four).await,
        (OK, json!({})),
        "the same again, as repair returns it"
    );
    assert_eq!(
        page(&world).await.1["count"],
        json!(4),
        "and nothing changed"
    );
}

#[tokio::test]
async fn the_device_manifest_routes_by_each_caller() {
    let mut world = world().await;
    let manifest = world.manifest(&[]);
    world.remove(&manifest).await;
    let uri = manifest_uri(&world.removed);
    let get = format!("{uri}?after=0");
    let body = Some(json!(manifest));
    let cases = [
        (Some(&world.lives), Ok(()), Ok(())),
        (Some(&world.removeds), Err(REMOVED), Err(REMOVED)),
        (Some(&world.retireds), Err(REMOVED), Err(REMOVED)),
        (Some(&world.unlisteds), Err(NOT_LISTED), Err(NOT_LISTED)),
        // The manifest names account 1, not the bearer's account.
        (Some(&world.members), Err(INVALID), Err(NOT_FOUND)),
        (Some(&world.strangers), Err(INVALID), Err(NOT_FOUND)),
        (None, Err(NO_TOKEN), Err(NO_TOKEN)),
    ];
    for (token, put, read) in cases {
        let token = token.map(String::as_str);
        let response = call(&world.app, "PUT", &uri, body.clone(), token).await;
        match put {
            Ok(()) => assert_eq!(response, (OK, json!({})), "{token:?}"),
            Err(expected) => assert_eq!(refused(&response), expected, "put {token:?}"),
        }
        let response = call(&world.app, "GET", &get, None, token).await;
        match read {
            Ok(()) => assert_eq!(
                response,
                (
                    OK,
                    json!({ "count": 3, "digests": manifest.digests, "next_after": null })
                ),
                "{token:?}"
            ),
            Err(expected) => assert_eq!(refused(&response), expected, "get {token:?}"),
        }
    }

    let lives = Some(world.lives.as_str());
    assert_eq!(
        call(
            &world.app,
            "GET",
            &format!("{uri}?after=1&limit=1"),
            None,
            lives
        )
        .await,
        (
            OK,
            json!({ "count": 3, "digests": [manifest.digests[1]], "next_after": 2 })
        )
    );
    assert_eq!(
        call(&world.app, "GET", &format!("{uri}?after=3"), None, lives).await,
        (OK, json!({ "count": 3, "digests": [], "next_after": null }))
    );
    assert_eq!(
        refused(&call(&world.app, "GET", &format!("{uri}?after=4"), None, lives).await),
        CURSOR
    );
    for query in [
        "",
        "?after=x",
        "?after=0&limit=0",
        "?after=0&limit=16385",
        "?after=0&x=1",
    ] {
        assert_eq!(
            refused(&call(&world.app, "GET", &format!("{uri}{query}"), None, lives).await),
            INVALID,
            "{query}"
        );
    }
    assert_eq!(
        refused(
            &call(
                &world.app,
                "GET",
                &format!("{}?after=0", manifest_uri(&world.live)),
                None,
                lives
            )
            .await
        ),
        NOT_FOUND,
        "a device with no manifest"
    );
    assert_eq!(
        refused(
            &call(
                &world.app,
                "GET",
                "/v1/device-list/manifests/AAAA?after=0",
                None,
                lives
            )
            .await
        ),
        INVALID
    );
}

#[tokio::test]
async fn a_device_manifest_is_checked_before_it_is_stored() {
    let world = world_with(Config {
        sharing_limits: SharingLimits {
            max_cut_digests: 2,
            ..SharingLimits::default()
        },
        ..config()
    })
    .await;
    let sent = &world.sent;
    let two = device_manifest(&world.live, &world.removed, &[&sent.keyring, &sent.private]);
    let mut unordered = two.clone();
    unordered.digests.reverse();
    let mut repeated = two.clone();
    repeated.digests[1] = repeated.digests[0];
    let mut other_account = two.clone();
    other_account.account = world.member.account_id();
    let mut other_device = two.clone();
    other_device.device = device_id(&world.retired);
    let mut version = two.clone();
    version.v = 2;
    let mut unknown_field = json!(two);
    unknown_field["extra"] = json!(1);
    let cases: Vec<(&str, Value, (StatusCode, &str))> = vec![
        ("unordered digests", json!(unordered), INVALID),
        ("a repeated digest", json!(repeated), INVALID),
        ("another account", json!(other_account), INVALID),
        (
            "another device than the path's",
            json!(other_device),
            INVALID,
        ),
        ("another version", json!(version), UNSUPPORTED),
        ("an unknown field", unknown_field, INVALID),
        (
            "more digests than the limit",
            json!(world.manifest(&[])),
            TOO_LARGE,
        ),
    ];
    for (case, body, expected) in cases {
        let response = call(
            &world.app,
            "PUT",
            &manifest_uri(&world.removed),
            Some(body),
            Some(&world.lives),
        )
        .await;
        assert_eq!(refused(&response), expected, "{case}");
    }
    let oversized = format!("{}{}", json!(two), " ".repeat(2 * 46 + 1024));
    let response = call_text(
        &world.app,
        "PUT",
        &manifest_uri(&world.removed),
        Some(oversized),
        Some(&world.lives),
    )
    .await;
    assert_eq!(refused(&response), TOO_LARGE, "a body over the bound");
    assert_eq!(
        world.put_manifest(&world.lives, &two).await,
        (OK, json!({}))
    );
}

#[tokio::test]
async fn manifest_puts_are_limited_in_rate() {
    let world = world_with(Config {
        sharing_limits: SharingLimits {
            manifest_puts_per_hour: 1,
            ..SharingLimits::default()
        },
        ..config()
    })
    .await;
    let manifest = world.manifest(&[]);
    assert_eq!(
        world.put_manifest(&world.lives, &manifest).await,
        (OK, json!({}))
    );
    let (status, _) = world.put_manifest(&world.lives, &manifest).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let cut = device_cut_manifest(world.account(), SHARED, &world.live, &world.removed, &[]);
    let (status, _) = call(
        &world.app,
        "PUT",
        &device_cut_uri(world.account(), SHARED, world.account(), &world.removed),
        Some(json!(cut)),
        Some(&world.lives),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "device cut manifests count as manifest puts"
    );
}

#[tokio::test]
async fn pushes_of_a_removed_devices_envelopes_into_each_kind_of_stream() {
    pushes_of_a_removed_devices_envelopes(world().await).await;
}

async fn pushes_of_a_removed_devices_envelopes(mut world: World) {
    let unsent = world.removed.envelope(SHARED, 50, 1);
    let manifest = world.manifest(&[&unsent]);
    world.remove(&manifest).await;
    let (app, account, member) = (&world.app, world.account(), world.member.account_id());
    let sent = &world.sent;

    // The removed device itself pushes nothing.
    for (uri, envelope, if_head) in [
        (
            own_ops(world.keyring()),
            world.removed.envelope(world.keyring(), 60, 0),
            Some(1),
        ),
        (
            own_ops(PRIVATE),
            world.removed.envelope(PRIVATE, 61, 1),
            None,
        ),
        (own_ops(SHARED), world.removed.envelope(SHARED, 62, 1), None),
        (
            shared_ops(member, THEIRS),
            world.removed.envelope_for(member, THEIRS, 63, 1),
            None,
        ),
    ] {
        assert_eq!(
            refused(&push(app, &world.removeds, &uri, &[&envelope], if_head).await),
            REMOVED,
            "{uri}"
        );
    }

    // In the keyring and a project that is not shared, an envelope is the
    // bearer device's own, listed or not.
    assert_eq!(
        refused(
            &push(
                app,
                &world.lives,
                &own_ops(world.keyring()),
                &[&sent.keyring],
                Some(1)
            )
            .await
        ),
        INVALID_ENVELOPE
    );
    assert_eq!(
        refused(&push(app, &world.lives, &own_ops(PRIVATE), &[&sent.private], None).await),
        INVALID_ENVELOPE
    );

    // In the account's own shared project, only what the device manifest lists.
    assert_eq!(
        push(app, &world.lives, &own_ops(SHARED), &[&unsent], None)
            .await
            .0,
        OK,
        "listed, through the owner's route"
    );
    let unlisted = world.removed.envelope(SHARED, 51, 1);
    assert_eq!(
        refused(
            &push(
                app,
                &world.members,
                &shared_ops(account, SHARED),
                &[&unlisted],
                None
            )
            .await
        ),
        INVALID_ENVELOPE,
        "not listed, through the member's route"
    );
    assert_eq!(
        push(
            app,
            &world.members,
            &shared_ops(account, SHARED),
            &[&sent.shared],
            None
        )
        .await
        .0,
        OK,
        "listed, and stored already"
    );

    // In a project that another account owns, a removal in the account's own
    // list changes nothing until that roster holds the device cut.
    let theirs = world.removed.envelope_for(member, THEIRS, 52, 1);
    assert_eq!(
        push(app, &world.members, &own_ops(THEIRS), &[&theirs], None)
            .await
            .0,
        OK,
        "through the owner's route"
    );
    let theirs = world.removed.envelope_for(member, THEIRS, 53, 1);
    assert_eq!(
        push(
            app,
            &world.lives,
            &shared_ops(member, THEIRS),
            &[&theirs],
            None
        )
        .await
        .0,
        OK,
        "through the member's route"
    );

    // A retired device's envelopes count; a device that the list does not
    // hold signs nothing; an account with no list has its certified devices.
    let retired = world.retired.envelope(SHARED, 54, 1);
    assert_eq!(
        push(app, &world.lives, &own_ops(SHARED), &[&retired], None)
            .await
            .0,
        OK
    );
    let unlisted = world.unlisted.envelope(SHARED, 55, 1);
    assert_eq!(
        refused(&push(app, &world.lives, &own_ops(SHARED), &[&unlisted], None).await),
        INVALID_ENVELOPE
    );
    let unlisted = world.unlisted.envelope_for(member, THEIRS, 56, 1);
    assert_eq!(
        refused(&push(app, &world.members, &own_ops(THEIRS), &[&unlisted], None).await),
        INVALID_ENVELOPE
    );
    let second = world.member_second.envelope_for(account, SHARED, 57, 1);
    assert_eq!(
        push(app, &world.lives, &own_ops(SHARED), &[&second], None)
            .await
            .0,
        OK
    );
}

#[tokio::test]
async fn a_device_cut_in_the_owners_project_and_in_another_accounts() {
    device_cuts(world().await).await;
}

async fn device_cuts(mut world: World) {
    let unsent = world.removed.envelope(SHARED, 50, 1);
    let manifest = world.manifest(&[&unsent]);
    world.remove(&manifest).await;
    let (account, member) = (world.account(), world.member.account_id());
    let put = |world: &World, token: &str, cut: &DeviceCutManifest| {
        let (app, token) = (world.app.clone(), token.to_owned());
        let uri = device_cut_uri(cut.owner, cut.stream, cut.account, &world.removed);
        let body = json!(cut);
        async move { call(&app, "PUT", &uri, Some(body), Some(&token)).await }
    };

    // The account's own project.
    let empty = device_cut_manifest(account, SHARED, &world.live, &world.removed, &[]);
    let full = device_cut_manifest(
        account,
        SHARED,
        &world.live,
        &world.removed,
        &[&world.sent.shared],
    );
    let stranger = Client::new(3, 31);
    let mut of_stranger = empty.clone();
    of_stranger.account = stranger.account_id();
    assert_eq!(
        refused(&world.append_shared(&device_cut(&of_stranger)).await),
        INVALID,
        "an account the roster has never listed"
    );
    assert_eq!(
        refused(&world.append_shared(&device_cut(&full)).await),
        HEAD_CHANGED,
        "no manifest is stored"
    );
    assert_eq!(put(&world, &world.lives, &empty).await, (OK, json!({})));
    assert_eq!(
        refused(&world.append_shared(&device_cut(&empty)).await),
        HEAD_CHANGED,
        "the stream holds an envelope of the device that the manifest lacks"
    );
    assert_eq!(put(&world, &world.lives, &full).await, (OK, json!({})));
    let wrong_count = RosterRecord::DeviceCut {
        account_id: account,
        device_id: device_id(&world.removed),
        count: 2,
        manifest_hash: full.hash().expect("version 1"),
    };
    for (case, record) in [("count", wrong_count), ("hash", device_cut(&empty))] {
        assert_eq!(
            refused(&world.append_shared(&record).await),
            HEAD_CHANGED,
            "a stored manifest whose {case} differs"
        );
    }
    assert_eq!(world.append_shared(&device_cut(&full)).await.0, OK);
    assert_eq!(
        refused(&world.append_shared(&device_cut(&full)).await),
        INVALID,
        "a second device cut of the device"
    );
    let app = &world.app;
    assert_eq!(
        refused(&push(app, &world.lives, &own_ops(SHARED), &[&unsent], None).await),
        INVALID_ENVELOPE,
        "the device manifest lists it, the device cut does not"
    );
    assert_eq!(
        push(
            app,
            &world.members,
            &shared_ops(account, SHARED),
            &[&world.sent.shared],
            None
        )
        .await
        .0,
        OK,
        "both list it"
    );

    // The co-member's project: its owner cuts account 1's device.
    let before = world.removed.envelope_for(member, THEIRS, 60, 1);
    assert_eq!(
        push(app, &world.members, &own_ops(THEIRS), &[&before], None)
            .await
            .0,
        OK,
        "before the device cut"
    );
    let theirs = device_cut_manifest(
        member,
        THEIRS,
        &world.live,
        &world.removed,
        &[&world.sent.theirs, &before],
    );
    assert_eq!(put(&world, &world.members, &theirs).await, (OK, json!({})));
    assert_eq!(world.append_theirs(&device_cut(&theirs)).await.0, OK);
    let app = &world.app;
    let after = world.removed.envelope_for(member, THEIRS, 61, 1);
    assert_eq!(
        refused(
            &push(
                app,
                &world.lives,
                &shared_ops(member, THEIRS),
                &[&after],
                None
            )
            .await
        ),
        INVALID_ENVELOPE,
        "not listed, after the device cut"
    );
    assert_eq!(
        push(
            app,
            &world.lives,
            &shared_ops(member, THEIRS),
            &[&before],
            None
        )
        .await
        .0,
        OK,
        "listed"
    );
}

#[tokio::test]
async fn a_returned_device_cut_is_stored_although_the_stream_holds_an_envelope_its_manifest_lacks()
{
    a_returned_device_cut(world().await).await;
}

/// As after a restore that lost the removal and its device cut: the device
/// pushed to the project again, and repair returns the removal and the
/// device cut with manifests that lack what it pushed.
async fn a_returned_device_cut(mut world: World) {
    let late = world.removed.envelope(SHARED, 40, 1);
    assert_eq!(
        push(
            &world.app,
            &world.removeds,
            &own_ops(SHARED),
            &[&late],
            None
        )
        .await
        .0,
        OK
    );
    let manifest = world.manifest(&[]);
    assert_eq!(
        world.put_manifest(&world.lives, &manifest).await,
        (OK, json!({}))
    );
    let returned = world.next(&removal(&manifest));
    assert_eq!(
        post_returned(&world.app, &world.lives, &returned, world.head()).await,
        (OK, json!(returned))
    );
    world.list.push(returned);
    world.removeds = world.removed.session(&world.app).await;

    let account = world.account();
    let full = device_cut_manifest(
        account,
        SHARED,
        &world.live,
        &world.removed,
        &[&world.sent.shared],
    );
    assert_eq!(
        refused(&world.append_shared_as(&device_cut(&full), true).await),
        HEAD_CHANGED,
        "no manifest is stored"
    );
    let uri = device_cut_uri(account, SHARED, account, &world.removed);
    assert_eq!(
        call(
            &world.app,
            "PUT",
            &uri,
            Some(json!(full)),
            Some(&world.lives)
        )
        .await,
        (OK, json!({}))
    );
    assert_eq!(
        refused(&world.append_shared(&device_cut(&full)).await),
        HEAD_CHANGED,
        "without returned, the stream holds an envelope of the device that the manifest lacks"
    );
    let wrong_count = RosterRecord::DeviceCut {
        account_id: account,
        device_id: device_id(&world.removed),
        count: 2,
        manifest_hash: full.hash().expect("version 1"),
    };
    let other = device_cut_manifest(
        account,
        SHARED,
        &world.live,
        &world.removed,
        &[&world.sent.shared, &late],
    );
    for (case, record) in [("count", wrong_count), ("hash", device_cut(&other))] {
        assert_eq!(
            refused(&world.append_shared_as(&record, true).await),
            HEAD_CHANGED,
            "returned, with a stored manifest whose {case} differs from the device cut's"
        );
    }

    assert_eq!(world.append_shared_as(&device_cut(&full), true).await.0, OK);
    let app = &world.app;
    let (status, body) = call(
        app,
        "GET",
        &format!("/v1/streams/{SHARED}?after=0"),
        None,
        Some(&world.lives),
    )
    .await;
    assert_eq!(status, OK, "{body}");
    assert!(
        body["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .any(|entry| entry["envelope"] == json!(late)),
        "the relay keeps what the device pushed: {body}"
    );
    let later = world.removed.envelope(SHARED, 41, 1);
    assert_eq!(
        refused(&push(app, &world.removeds, &own_ops(SHARED), &[&later], None).await),
        REMOVED
    );
    for envelope in [&late, &later] {
        assert_eq!(
            refused(&push(app, &world.lives, &own_ops(SHARED), &[envelope], None).await),
            INVALID_ENVELOPE,
            "an envelope of the device that the device cut lacks"
        );
        assert_eq!(
            refused(
                &push(
                    app,
                    &world.members,
                    &shared_ops(account, SHARED),
                    &[envelope],
                    None
                )
                .await
            ),
            INVALID_ENVELOPE,
            "by the co-member too"
        );
    }
    assert_eq!(
        push(
            app,
            &world.members,
            &shared_ops(account, SHARED),
            &[&world.sent.shared],
            None
        )
        .await
        .0,
        OK,
        "listed"
    );
}

#[tokio::test]
async fn the_device_cut_routes_by_each_caller() {
    let mut world = world().await;
    let manifest = world.manifest(&[]);
    world.remove(&manifest).await;
    let account = world.account();
    let uri = device_cut_uri(account, SHARED, account, &world.removed);
    let full = device_cut_manifest(
        account,
        SHARED,
        &world.live,
        &world.removed,
        &[&world.sent.shared],
    );
    let empty = device_cut_manifest(account, SHARED, &world.live, &world.removed, &[]);
    let page = json!({ "count": 1, "digests": full.digests, "next_after": null });
    let get = format!("{uri}?after=0");

    assert_eq!(
        refused(&call(&world.app, "GET", &get, None, Some(&world.members)).await),
        NOT_FOUND,
        "none is stored"
    );
    // Before the device cut, only the owner may put one.
    let before = [
        (Some(&world.members), Err(NOT_FOUND), Ok(())),
        (Some(&world.removeds), Err(REMOVED), Err(REMOVED)),
        (Some(&world.retireds), Err(REMOVED), Err(REMOVED)),
        (Some(&world.unlisteds), Err(NOT_LISTED), Err(NOT_LISTED)),
        (Some(&world.strangers), Err(NOT_FOUND), Err(NOT_FOUND)),
        (None, Err(NO_TOKEN), Err(NO_TOKEN)),
        (Some(&world.lives), Ok(()), Ok(())),
    ];
    for (token, put, read) in before {
        let token = token.map(String::as_str);
        let response = call(&world.app, "PUT", &uri, Some(json!(full)), token).await;
        match put {
            Ok(()) => assert_eq!(response, (OK, json!({})), "{token:?}"),
            Err(expected) => assert_eq!(refused(&response), expected, "put {token:?}"),
        }
        let response = call(&world.app, "GET", &get, None, token).await;
        match read {
            // The member reads it before the owner's put, so it reads none.
            Ok(()) if token == Some(world.members.as_str()) => {
                assert_eq!(refused(&response), NOT_FOUND)
            }
            Ok(()) => assert_eq!(response, (OK, page.clone()), "{token:?}"),
            Err(expected) => assert_eq!(refused(&response), expected, "get {token:?}"),
        }
    }
    assert_eq!(
        call(&world.app, "GET", &get, None, Some(&world.members)).await,
        (OK, page.clone()),
        "a current member reads it before the device cut"
    );
    assert_eq!(world.append_shared(&device_cut(&full)).await.0, OK);

    // After it, any current member returns the same manifest, and no one
    // another.
    for token in [&world.members, &world.lives] {
        assert_eq!(
            call(&world.app, "PUT", &uri, Some(json!(full)), Some(token)).await,
            (OK, json!({}))
        );
        assert_eq!(
            refused(&call(&world.app, "PUT", &uri, Some(json!(empty)), Some(token)).await),
            CONFLICT
        );
    }
    let members = Some(world.members.as_str());
    assert_eq!(
        call(&world.app, "GET", &format!("{uri}?after=1"), None, members).await,
        (OK, json!({ "count": 1, "digests": [], "next_after": null }))
    );
    assert_eq!(
        refused(&call(&world.app, "GET", &format!("{uri}?after=2"), None, members).await),
        CURSOR
    );
    for query in ["", "?after=x", "?after=0&limit=0", "?after=0&limit=16385"] {
        assert_eq!(
            refused(&call(&world.app, "GET", &format!("{uri}{query}"), None, members).await),
            INVALID,
            "{query}"
        );
    }
    let other_device = device_cut_uri(account, SHARED, account, &world.retired);
    assert_eq!(
        refused(
            &call(
                &world.app,
                "GET",
                &format!("{other_device}?after=0"),
                None,
                members
            )
            .await
        ),
        NOT_FOUND
    );
    let lives = Some(world.lives.as_str());
    let mut version = empty.clone();
    version.v = 2;
    for (case, target, body, expected) in [
        (
            "another device than the path's",
            other_device.clone(),
            json!(empty),
            INVALID,
        ),
        ("another version", uri.clone(), json!(version), UNSUPPORTED),
        (
            "another account than the path's",
            device_cut_uri(account, SHARED, world.member.account_id(), &world.removed),
            json!(empty),
            INVALID,
        ),
    ] {
        assert_eq!(
            refused(&call(&world.app, "PUT", &target, Some(body), lives).await),
            expected,
            "{case}"
        );
    }
}

/// Every route but the bearer's own device list, with a body that would be
/// refused after authentication.
fn other_routes(world: &World) -> Vec<(&'static str, String, Option<Value>)> {
    let account = world.account();
    let device = device_id(&world.live);
    let keyring = world.keyring();
    let shared = format!("/v1/accounts/{account}/streams/{SHARED}");
    let id = StreamId::from_bytes([5; 32]);
    let body = Some(json!({}));
    let manifest = manifest_uri(&world.removed);
    let cut = device_cut_uri(account, SHARED, account, &world.removed);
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
        (
            "GET",
            format!("/v1/accounts/{account}/device-list?after=0"),
            None,
        ),
        (
            "POST",
            format!("/v1/accounts/{account}/device-list"),
            body.clone(),
        ),
        ("POST", OWN.to_owned(), body.clone()),
        ("GET", format!("{manifest}?after=0"), None),
        ("PUT", manifest, body.clone()),
        ("GET", format!("{cut}?after=0"), None),
        ("PUT", cut, body),
    ]
}

#[tokio::test]
async fn every_other_route_refuses_a_removed_device() {
    every_other_route_refuses(world().await).await;
}

async fn every_other_route_refuses(mut world: World) {
    let manifest = world.manifest(&[]);
    world.remove(&manifest).await;
    for (method, uri, body) in other_routes(&world) {
        let app = &world.app;
        let response = call(app, method, &uri, body.clone(), Some(&world.removeds)).await;
        assert_eq!(refused(&response), REMOVED, "{method} {uri}");
        let response = call(app, method, &uri, body, Some(&world.lives)).await;
        assert!(
            !["device_removed", "device_not_listed"].contains(&code(&response.1)),
            "{method} {uri}: {response:?}"
        );
    }
}

static NEXT_DATABASE: AtomicU32 = AtomicU32::new(0);

/// A relay on an empty Postgres database, or `None` when no Postgres is
/// configured outside CI; `just test-postgres` provides one.
async fn postgres_world() -> Option<World> {
    let admin: tokio_postgres::Config = match std::env::var("TRACKER_TEST_POSTGRES_URL") {
        Ok(url) => url
            .parse()
            .expect("TRACKER_TEST_POSTGRES_URL should be valid"),
        Err(_) if std::env::var_os("CI").is_some() => {
            panic!("TRACKER_TEST_POSTGRES_URL must be set in CI")
        }
        Err(_) => return None,
    };
    let name = format!(
        "tracker_device_removal_{}_{}",
        std::process::id(),
        NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
    );
    let (client, connection) = admin
        .connect(tokio_postgres::NoTls)
        .await
        .expect("test Postgres should accept connections");
    tokio::spawn(connection);
    for statement in [
        format!("DROP DATABASE IF EXISTS {name}"),
        format!("CREATE DATABASE {name}"),
    ] {
        client.batch_execute(&statement).await.expect("database");
    }
    let mut config = admin;
    config.dbname(&name);
    let storage = PostgresStorage::connect(config).await.expect("connect");
    Some(world_in(router(storage, self::config())).await)
}

/// The removal end to end on a relay that stores in Postgres: the manifest
/// and the removal, the removed device refused on every route, its pushes
/// judged by the manifest and the device cuts.
#[tokio::test]
async fn a_removal_end_to_end_on_postgres() {
    let Some(world) = postgres_world().await else {
        return;
    };
    a_removal_needs_its_manifest(world).await;
    let Some(world) = postgres_world().await else {
        return;
    };
    a_returned_removal(world).await;
    let Some(world) = postgres_world().await else {
        return;
    };
    pushes_of_a_removed_devices_envelopes(world).await;
    let Some(world) = postgres_world().await else {
        return;
    };
    device_cuts(world).await;
    let Some(world) = postgres_world().await else {
        return;
    };
    a_returned_device_cut(world).await;
    let Some(world) = postgres_world().await else {
        return;
    };
    every_other_route_refuses(world).await;
}
