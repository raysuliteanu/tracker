//! Removing a member over HTTP (docs/sync-wire-protocol.md, "Removing a
//! member"): the roster checks of records `03` and `04`, cut manifests, the
//! epoch checks on a push, key updates, and what a removed account may still
//! reach.

#![allow(clippy::expect_used)]

mod support;

use axum::{Router, http::StatusCode};
use serde_json::{Value, json};
use support::client::{
    Client, ORIGIN, app_with, call, code, cut_of, cut_uri, key_updates_uri, post_invitation,
    post_key_update, post_returned_roster, post_roster, put_manifest, roster_uri, share,
};
use tracker_proto::{
    AccountKey, CutManifest, DeviceId, Envelope, PersonId, RosterEntry, RosterHash, RosterRecord,
    StreamId, manifest_hash,
};
use tracker_server::{Config, SharingLimits};

const PROJECT: StreamId = StreamId::from_bytes([200; 32]);
const OTHER_PROJECT: StreamId = StreamId::from_bytes([201; 32]);

const NOT_FOUND: (StatusCode, &str) = (StatusCode::NOT_FOUND, "not_found");
const INVALID: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "invalid_request");
const HEAD_CHANGED: (StatusCode, &str) = (StatusCode::CONFLICT, "head_changed");
const INVALID_ENVELOPE: (StatusCode, &str) = (StatusCode::FORBIDDEN, "invalid_envelope");
const NO_TOKEN: (StatusCode, &str) = (StatusCode::UNAUTHORIZED, "invalid_token");

async fn enroll(app: &Router, client: &Client) -> String {
    let (status, body) = client.create(app, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    client.session(app).await
}

fn refused(response: &(StatusCode, Value)) -> (StatusCode, &str) {
    (response.0, code(&response.1))
}

/// The owner's project shared with Bob (person 2) and Carol (person 3) at
/// epoch 1, and a stranger (person 4 when added).
struct People {
    app: Router,
    owner: Client,
    bob: Client,
    carol: Client,
    stranger: Client,
    owners: String,
    bobs: String,
    carols: String,
    strangers: String,
    entries: Vec<RosterEntry>,
}

impl People {
    /// The next entry of the project's roster, signed by the owner's device.
    fn next(&self, record: &RosterRecord) -> RosterEntry {
        let prev = self.entries.last().map_or(RosterHash::ZERO, |last| {
            last.chain_hash().expect("version 1")
        });
        self.owner
            .roster_entry(PROJECT, self.entries.len() as u64 + 1, prev, record)
    }

    /// Posts `record` as the next entry, by the owner.
    async fn post(&self, record: &RosterRecord) -> (StatusCode, Value) {
        post_roster(
            &self.app,
            &self.owners,
            &self.next(record),
            self.entries.len() as u64,
        )
        .await
    }

    /// Appends `record`, which must be accepted.
    async fn append(&mut self, record: &RosterRecord) {
        let entry = self.next(record);
        let (status, body) =
            post_roster(&self.app, &self.owners, &entry, self.entries.len() as u64).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        self.entries.push(entry);
    }

    fn removal(&self, client: &Client, new_epoch: u32) -> RosterRecord {
        RosterRecord::Remove {
            account_id: client.account_id(),
            new_epoch,
        }
    }

    /// The cut of `epoch` for a manifest of no digests.
    fn cut(&self, epoch: u32) -> RosterRecord {
        RosterRecord::Cut {
            epoch,
            count: 0,
            manifest_hash: manifest_hash(self.owner.account_id(), PROJECT, epoch, &[]),
        }
    }

    /// Removes Bob and cuts epoch 1, with a manifest of no digests.
    async fn remove_bob(&mut self) {
        let removal = self.removal(&self.bob, 2);
        self.append(&removal).await;
        self.cut_with(&[]).await;
    }

    /// Puts the manifest of epoch 1 that lists `envelopes`, and cuts it.
    async fn cut_with(&mut self, envelopes: &[&Envelope]) -> CutManifest {
        let manifest = self.owner.manifest(PROJECT, 1, envelopes);
        let (status, body) = put_manifest(&self.app, &self.owners, &manifest).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        self.append(&cut_of(&manifest)).await;
        manifest
    }

    /// `client`'s envelope of the project.
    fn envelope(&self, client: &Client, op: u8, epoch: u32) -> Envelope {
        client.envelope_for(self.owner.account_id(), PROJECT, op, epoch)
    }

    /// Pushes `envelopes` to the project as `token`'s bearer.
    async fn push(&self, token: &str, envelopes: &[&Envelope]) -> (StatusCode, Value) {
        let uri = format!(
            "/v1/accounts/{}/streams/{PROJECT}/ops",
            self.owner.account_id()
        );
        call(
            &self.app,
            "POST",
            &uri,
            Some(json!({ "envelopes": envelopes })),
            Some(token),
        )
        .await
    }

    fn cut_uri(&self, epoch: u32) -> String {
        cut_uri(self.owner.account_id(), PROJECT, epoch)
    }

    async fn roster_head(&self) -> Value {
        let uri = format!("{}?after=0", roster_uri(self.owner.account_id(), PROJECT));
        call(&self.app, "GET", &uri, None, Some(&self.owners))
            .await
            .1["head"]
            .clone()
    }
}

async fn people_with(config: Config) -> People {
    let (app, _) = app_with(config).await;
    let owner = Client::new(1, 11);
    let bob = Client::new(2, 21);
    let carol = Client::new(4, 41);
    let stranger = Client::new(3, 31);
    let owners = enroll(&app, &owner).await;
    let bobs = enroll(&app, &bob).await;
    let carols = enroll(&app, &carol).await;
    let strangers = enroll(&app, &stranger).await;
    let entries = share(&app, &owners, &owner, PROJECT, &[&bob, &carol]).await;
    People {
        app,
        owner,
        bob,
        carol,
        stranger,
        owners,
        bobs,
        carols,
        strangers,
        entries,
    }
}

async fn people() -> People {
    people_with(Config::new(ORIGIN.parse().expect("origin"))).await
}

#[tokio::test]
async fn info_reports_removal_and_the_largest_manifest() {
    let config = Config {
        sharing: true,
        removal: true,
        ..Config::new(ORIGIN.parse().expect("origin"))
    };
    let (app, _) = app_with(config.clone()).await;
    let (status, body) = call(&app, "GET", "/v1/info", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&body["removal"], &body["max_cut_digests"]),
        (
            &json!(true),
            &json!(SharingLimits::default().max_cut_digests)
        )
    );

    let (app, _) = app_with(Config {
        removal: false,
        ..config
    })
    .await;
    let (_, body) = call(&app, "GET", "/v1/info", None, None).await;
    assert_eq!(
        (body.get("removal"), body.get("max_cut_digests")),
        (None, None),
        "a relay that does not report removal: {body}"
    );
}

#[tokio::test]
async fn a_removal_is_followed_only_by_its_cut() {
    let mut people = people().await;
    let removal = people.removal(&people.bob, 2);
    people.append(&removal).await;

    let carol_later = people.removal(&people.carol, 3);
    let stranger_added = people.stranger.member_record(4, 2);
    for (case, record) in [
        ("an addition", stranger_added),
        ("another removal", carol_later),
        ("the cut of another epoch", people.cut(2)),
    ] {
        assert_eq!(refused(&people.post(&record).await), INVALID, "{case}");
    }
    assert_eq!(
        refused(&people.post(&people.cut(1)).await),
        HEAD_CHANGED,
        "no manifest is stored"
    );
    let empty = people.owner.manifest(PROJECT, 1, &[]);
    let (status, body) = put_manifest(&people.app, &people.owners, &empty).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut wrong_count = people.cut(1);
    if let RosterRecord::Cut { count, .. } = &mut wrong_count {
        *count = 1;
    }
    assert_eq!(
        refused(&people.post(&wrong_count).await),
        HEAD_CHANGED,
        "the manifest's count differs"
    );
    let mut wrong_hash = people.cut(1);
    if let RosterRecord::Cut { manifest_hash, .. } = &mut wrong_hash {
        *manifest_hash = tracker_proto::ManifestHash::from_bytes([9; 32]);
    }
    assert_eq!(
        refused(&people.post(&wrong_hash).await),
        HEAD_CHANGED,
        "the manifest's hash differs"
    );
    assert_eq!(people.roster_head().await, "4");
    people.append(&people.cut(1)).await;
    assert_eq!(people.roster_head().await, "5");

    let stranger_added = people.stranger.member_record(4, 2);
    people.append(&stranger_added).await;
    assert_eq!(people.roster_head().await, "6");
}

#[tokio::test]
async fn each_broken_rule_of_removal_is_refused() {
    let mut people = people().await;
    people.remove_bob().await;
    let bob_as = |person: u8| RosterRecord::Member {
        account_id: people.bob.account_id(),
        account_key: AccountKey::from_bytes(people.bob.account_key()),
        person_id: PersonId::from_bytes([person; 16]),
        epoch: 2,
    };
    let cases = [
        ("the owner's removal", people.removal(&people.owner, 3)),
        (
            "a removal of a stranger",
            people.removal(&people.stranger, 3),
        ),
        (
            "a removal of a removed account",
            people.removal(&people.bob, 3),
        ),
        ("a new epoch two above", people.removal(&people.carol, 4)),
        (
            "a new epoch that is the roster epoch",
            people.removal(&people.carol, 2),
        ),
        ("a cut repeated", people.cut(1)),
        ("a cut of an open epoch", people.cut(2)),
        ("a removed account added as another person", bob_as(9)),
        (
            "another account with a removed account's person ID",
            people.stranger.member_record(2, 2),
        ),
        (
            "an addition below the roster epoch",
            people.stranger.member_record(4, 1),
        ),
    ];
    for (case, record) in cases {
        assert_eq!(refused(&people.post(&record).await), INVALID, "{case}");
    }
    assert_eq!(people.roster_head().await, "5", "nothing was appended");

    // Added again as the same person, at the roster epoch.
    people.append(&bob_as(2)).await;
    let uri = format!(
        "/v1/accounts/{}/streams/{PROJECT}/ops",
        people.owner.account_id()
    );
    let envelope = people
        .bob
        .envelope_for(people.owner.account_id(), PROJECT, 1, 2);
    let (status, body) = call(
        &people.app,
        "POST",
        &uri,
        Some(json!({ "envelopes": [envelope] })),
        Some(&people.bobs),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "a member again: {body}");
}

#[tokio::test]
async fn a_removed_account_reads_the_roster_and_nothing_else() {
    let mut people = people().await;
    let owner = people.owner.account_id();
    let envelope = |client: &Client, op: u8, epoch: u32| json!({ "envelopes": [client.envelope_for(owner, PROJECT, op, epoch)] });
    let stream = format!("/v1/accounts/{owner}/streams/{PROJECT}");
    let (status, body) = call(
        &people.app,
        "POST",
        &format!("{stream}/ops"),
        Some(envelope(&people.bob, 1, 1)),
        Some(&people.bobs),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let removal = people.removal(&people.bob, 2);
    people.append(&removal).await;
    let pushed = people.bob.envelope_for(owner, PROJECT, 1, 1);
    people.cut_with(&[&pushed]).await;

    let roster = format!("{}?after=0", roster_uri(owner, PROJECT));
    let (status, read) = call(&people.app, "GET", &roster, None, Some(&people.bobs)).await;
    assert_eq!(
        (status, read),
        (
            StatusCode::OK,
            json!({ "head": "5", "entries": people.entries })
        ),
        "the removed account verifies its own removal"
    );
    // It may return a stored entry, as any account the roster has listed.
    assert_eq!(
        post_roster(&people.app, &people.bobs, &people.entries[4], 5)
            .await
            .0,
        StatusCode::OK
    );

    let device = |client: &Client| {
        format!(
            "/v1/accounts/{}/devices/{}",
            client.account_id(),
            DeviceId::from_bytes(client.device_id)
        )
    };
    let requests: [(&str, String, Option<Value>); 5] = [
        ("GET", format!("{stream}?after=0"), None),
        (
            "POST",
            format!("{stream}/ops"),
            Some(envelope(&people.bob, 2, 1)),
        ),
        ("GET", device(&people.carol), None),
        (
            "POST",
            format!("/v1/accounts/{}/devices", people.carol.account_id()),
            Some(json!({ "device": people.carol.device_record() })),
        ),
        (
            "POST",
            format!("/v1/accounts/{owner}/devices"),
            Some(json!({ "device": Client::new(1, 13).device_record() })),
        ),
    ];
    for (method, uri, body) in requests {
        let removed = call(&people.app, method, &uri, body.clone(), Some(&people.bobs)).await;
        let stranger = call(&people.app, method, &uri, body, Some(&people.strangers)).await;
        assert_eq!(refused(&removed), NOT_FOUND, "{method} {uri}");
        assert_eq!(removed, stranger, "as a non-member: {method} {uri}");
    }
    // It looks up the owner's devices, and no one else's, to verify the
    // roster it reads; a stranger still cannot.
    let (status, body) = call(
        &people.app,
        "GET",
        &device(&people.owner),
        None,
        Some(&people.bobs),
    )
    .await;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!(people.owner.device_record()))
    );
    let stranger = call(
        &people.app,
        "GET",
        &device(&people.owner),
        None,
        Some(&people.strangers),
    )
    .await;
    assert_eq!(refused(&stranger), NOT_FOUND);
    // Nobody can leave the removed account an invitation to the project.
    let invitation = people.owner.invitation(people.bob.account_id(), PROJECT, 7);
    assert_eq!(
        refused(&post_invitation(&people.app, &people.owners, &invitation).await),
        NOT_FOUND
    );
    // Current members still look up the removed account's devices, to verify
    // what it wrote.
    for token in [&people.owners, &people.carols] {
        let (status, body) =
            call(&people.app, "GET", &device(&people.bob), None, Some(token)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

#[tokio::test]
async fn a_removal_deletes_the_invitations_waiting_for_the_removed_account() {
    let mut people = people().await;
    share(
        &people.app,
        &people.owners,
        &people.owner,
        OTHER_PROJECT,
        &[&people.bob],
    )
    .await;
    let invitations = [
        people.owner.invitation(people.bob.account_id(), PROJECT, 1),
        people
            .owner
            .invitation(people.carol.account_id(), PROJECT, 2),
        people
            .owner
            .invitation(people.bob.account_id(), OTHER_PROJECT, 3),
    ];
    for invitation in &invitations {
        let (status, body) = post_invitation(&people.app, &people.owners, invitation).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let removal = people.removal(&people.bob, 2);
    people.append(&removal).await;

    let held = |token: String| {
        let app = people.app.clone();
        async move {
            let (status, body) = call(&app, "GET", "/v1/mailbox", None, Some(&token)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body["invitations"].clone()
        }
    };
    assert_eq!(held(people.bobs.clone()).await, json!([invitations[2]]));
    assert_eq!(held(people.carols.clone()).await, json!([invitations[1]]));
}

#[tokio::test]
async fn a_cut_needs_a_manifest_that_lists_every_envelope_of_its_epoch() {
    let mut people = people().await;
    let early = people.envelope(&people.bob, 1, 1);
    assert_eq!(people.push(&people.bobs, &[&early]).await.0, StatusCode::OK);
    let removal = people.removal(&people.bob, 2);
    people.append(&removal).await;

    let empty = people.owner.manifest(PROJECT, 1, &[]);
    assert_eq!(
        put_manifest(&people.app, &people.owners, &empty).await.0,
        StatusCode::OK
    );
    assert_eq!(
        refused(&people.post(&cut_of(&empty)).await),
        HEAD_CHANGED,
        "the stream holds an envelope that the manifest lacks"
    );
    people.cut_with(&[&early]).await;
    assert_eq!(people.roster_head().await, "5");
}

/// As after a restore that lost the removal: the removed member pushed at
/// the epoch again, and repair returns the cut with the manifest that lacks
/// what they pushed.
#[tokio::test]
async fn a_returned_cut_is_stored_although_the_stream_holds_an_envelope_its_manifest_lacks() {
    let mut people = people().await;
    let early = people.envelope(&people.bob, 1, 1);
    // Pushed to the restored relay, which had forgotten the removal.
    let late = people.envelope(&people.bob, 2, 1);
    assert_eq!(
        people.push(&people.bobs, &[&early, &late]).await.0,
        StatusCode::OK
    );
    let removal = people.removal(&people.bob, 2);
    people.append(&removal).await;
    let manifest = people.owner.manifest(PROJECT, 1, &[&early]);
    let returned = people.next(&cut_of(&manifest));
    assert_eq!(
        refused(&post_returned_roster(&people.app, &people.owners, &returned, 4).await),
        HEAD_CHANGED,
        "no manifest is stored"
    );
    assert_eq!(
        put_manifest(&people.app, &people.owners, &manifest).await.0,
        StatusCode::OK
    );
    assert_eq!(
        refused(&people.post(&cut_of(&manifest)).await),
        HEAD_CHANGED,
        "without returned, the stream holds an envelope that the manifest lacks"
    );
    let mut wrong_count = cut_of(&manifest);
    if let RosterRecord::Cut { count, .. } = &mut wrong_count {
        *count = 2;
    }
    let other = people.owner.manifest(PROJECT, 1, &[&early, &late]);
    for (case, record) in [("count", wrong_count), ("hash", cut_of(&other))] {
        assert_eq!(
            refused(
                &post_returned_roster(&people.app, &people.owners, &people.next(&record), 4).await
            ),
            HEAD_CHANGED,
            "returned, with a stored manifest whose {case} differs from the cut's"
        );
    }
    let owner = RosterRecord::Owner {
        account_key: AccountKey::from_bytes(people.owner.account_key()),
        person_id: PersonId::from_bytes([1; 16]),
        epoch: 2,
    };
    let member = people.stranger.member_record(4, 2);
    let another_removal = people.removal(&people.carol, 3);
    for (case, record) in [
        ("an owner record", owner),
        ("an addition", member),
        ("a removal", another_removal),
    ] {
        assert_eq!(
            refused(
                &post_returned_roster(&people.app, &people.owners, &people.next(&record), 4).await
            ),
            INVALID,
            "returned with {case}"
        );
    }

    assert_eq!(
        post_returned_roster(&people.app, &people.owners, &returned, 4).await,
        (StatusCode::OK, json!(returned))
    );
    people.entries.push(returned);
    let stream = format!(
        "/v1/accounts/{}/streams/{PROJECT}?after=0",
        people.owner.account_id()
    );
    let (status, body) = call(&people.app, "GET", &stream, None, Some(&people.carols)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .any(|entry| entry["envelope"] == json!(late)),
        "the relay keeps what the removed member pushed: {body}"
    );
    let unlisted = people.envelope(&people.carol, 3, 1);
    for (case, envelope) in [("the kept one", &late), ("a new one", &unlisted)] {
        for token in [&people.owners, &people.carols] {
            assert_eq!(
                refused(&people.push(token, &[envelope]).await),
                INVALID_ENVELOPE,
                "{case}: an envelope of the closed epoch that the manifest lacks"
            );
        }
    }
    let later = people.envelope(&people.bob, 3, 1);
    assert_eq!(
        refused(&people.push(&people.bobs, &[&later]).await),
        NOT_FOUND,
        "the removed member pushes nothing"
    );
    let response = people.push(&people.carols, &[&early]).await;
    assert_eq!(response.0, StatusCode::OK, "a listed one: {}", response.1);
}

#[tokio::test]
async fn a_manifest_is_replaced_before_its_cut_and_refused_after_it() {
    let mut people = people().await;
    let removal = people.removal(&people.bob, 2);
    people.append(&removal).await;
    let lost = people.envelope(&people.carol, 1, 1);
    let other = people.envelope(&people.carol, 2, 1);
    let first = people.owner.manifest(PROJECT, 1, &[&other]);
    let uri = people.cut_uri(1);
    let body = |manifest: &CutManifest| Some(json!(manifest));

    // Before the cut: only the owner puts one, and a later put replaces it.
    for token in [&people.carols, &people.bobs, &people.strangers] {
        let response = call(&people.app, "PUT", &uri, body(&first), Some(token)).await;
        assert_eq!(refused(&response), NOT_FOUND);
    }
    let response = call(&people.app, "PUT", &uri, body(&first), None).await;
    assert_eq!(refused(&response), NO_TOKEN);
    assert_eq!(
        put_manifest(&people.app, &people.owners, &first).await,
        (StatusCode::OK, json!({}))
    );
    let manifest = people.cut_with(&[&lost, &other]).await;

    // After it: immutable, and returned by any current member.
    assert_eq!(
        refused(&put_manifest(&people.app, &people.owners, &first).await),
        (StatusCode::CONFLICT, "identity_conflict"),
        "another manifest after the cut"
    );
    for token in [&people.owners, &people.carols] {
        assert_eq!(
            put_manifest(&people.app, token, &manifest).await,
            (StatusCode::OK, json!({}))
        );
    }
    for token in [&people.bobs, &people.strangers] {
        assert_eq!(
            refused(&put_manifest(&people.app, token, &manifest).await),
            NOT_FOUND
        );
    }

    // Read by current members only, in pages.
    let page = |after: u64, limit: u32| format!("{uri}?after={after}&limit={limit}");
    for token in [&people.owners, &people.carols] {
        let (status, read) = call(&people.app, "GET", &page(0, 1), None, Some(token)).await;
        assert_eq!(
            (status, read),
            (
                StatusCode::OK,
                json!({ "epoch": 1, "count": 2, "digests": [manifest.digests[0]], "next_after": 1 })
            )
        );
    }
    let (_, read) = call(
        &people.app,
        "GET",
        &format!("{uri}?after=1"),
        None,
        Some(&people.carols),
    )
    .await;
    assert_eq!(
        read,
        json!({ "epoch": 1, "count": 2, "digests": [manifest.digests[1]], "next_after": null })
    );
    let (status, read) = call(&people.app, "GET", &page(2, 5), None, Some(&people.carols)).await;
    assert_eq!(
        (status, &read["digests"], &read["next_after"]),
        (StatusCode::OK, &json!([]), &Value::Null)
    );
    assert_eq!(
        refused(&call(&people.app, "GET", &page(3, 5), None, Some(&people.carols)).await),
        (StatusCode::CONFLICT, "invalid_cursor")
    );
    for token in [&people.bobs, &people.strangers] {
        assert_eq!(
            refused(&call(&people.app, "GET", &page(0, 5), None, Some(token)).await),
            NOT_FOUND
        );
    }
    assert_eq!(
        refused(&call(&people.app, "GET", &page(0, 5), None, None).await),
        NO_TOKEN
    );
    assert_eq!(
        refused(
            &call(
                &people.app,
                "GET",
                &format!("{}?after=0", people.cut_uri(2)),
                None,
                Some(&people.owners)
            )
            .await
        ),
        NOT_FOUND,
        "no manifest for the epoch"
    );
}

#[tokio::test]
async fn a_malformed_or_oversized_manifest_is_refused() {
    let people = people_with(Config {
        sharing_limits: SharingLimits {
            max_cut_digests: 2,
            ..SharingLimits::default()
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let envelopes: Vec<Envelope> = (1..=3)
        .map(|op| people.envelope(&people.carol, op, 1))
        .collect();
    let all: Vec<&Envelope> = envelopes.iter().collect();
    let three = people.owner.manifest(PROJECT, 1, &all);
    assert_eq!(
        refused(&put_manifest(&people.app, &people.owners, &three).await),
        (StatusCode::PAYLOAD_TOO_LARGE, "too_large")
    );

    let two = people.owner.manifest(PROJECT, 1, &all[..2]);
    let mut unordered = two.clone();
    unordered.digests.reverse();
    let mut repeated = two.clone();
    repeated.digests[1] = repeated.digests[0];
    let mut zero = two.clone();
    zero.epoch = 0;
    for (case, manifest, uri) in [
        ("unordered", unordered, people.cut_uri(1)),
        ("a repeated digest", repeated, people.cut_uri(1)),
        (
            "another epoch than the path",
            two.clone(),
            people.cut_uri(2),
        ),
        ("epoch 0", zero, people.cut_uri(0)),
    ] {
        let response = call(
            &people.app,
            "PUT",
            &uri,
            Some(json!(manifest)),
            Some(&people.owners),
        )
        .await;
        assert_eq!(refused(&response), INVALID, "{case}");
    }
    let mut later = two.clone();
    later.v = 2;
    assert_eq!(
        refused(&put_manifest(&people.app, &people.owners, &later).await),
        (StatusCode::BAD_REQUEST, "unsupported_version")
    );
    assert_eq!(
        put_manifest(&people.app, &people.owners, &two).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_closed_epoch_takes_only_what_its_cut_lists() {
    let mut people = people().await;
    let bobs = people.envelope(&people.bob, 1, 1);
    assert_eq!(people.push(&people.bobs, &[&bobs]).await.0, StatusCode::OK);
    let removal = people.removal(&people.bob, 2);
    people.append(&removal).await;

    // Between the removal and its cut, the closed epoch takes nothing.
    let lost = people.envelope(&people.carol, 2, 1);
    for token in [&people.carols, &people.owners] {
        assert_eq!(
            refused(&people.push(token, &[&lost]).await),
            INVALID_ENVELOPE
        );
    }
    // A cut listing an envelope that the relay never stored, as after a
    // restore: it is returned, by anyone who holds it.
    people.cut_with(&[&bobs, &lost]).await;
    let response = people.push(&people.owners, &[&lost]).await;
    assert_eq!(response.0, StatusCode::OK, "{}", response.1);
    let unlisted = people.envelope(&people.carol, 3, 1);
    let response = people.push(&people.carols, &[&bobs, &unlisted]).await;
    assert_eq!(
        (refused(&response), &response.1["index"]),
        (INVALID_ENVELOPE, &json!(1)),
        "an envelope the cut does not list"
    );
    let response = people.push(&people.carols, &[&bobs, &lost]).await;
    assert_eq!(
        response.0,
        StatusCode::OK,
        "listed ones, returned again: {}",
        response.1
    );
    let current = people.envelope(&people.carol, 4, 2);
    assert_eq!(
        people.push(&people.carols, &[&current]).await.0,
        StatusCode::OK,
        "the roster epoch takes new envelopes"
    );
}

#[tokio::test]
async fn key_updates_reach_current_members_only() {
    let mut people = people().await;
    let carol = people.carol.account_id();
    let for_carol = people.owner.key_update(carol, PROJECT, 2, 1);
    let app = people.app.clone();
    let held = |token: String| {
        let app = app.clone();
        async move {
            let (status, body) = call(&app, "GET", "/v1/key-updates", None, Some(&token)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };

    assert_eq!(
        post_key_update(&people.app, &people.owners, &for_carol).await,
        (StatusCode::OK, json!(for_carol))
    );
    assert_eq!(
        post_key_update(&people.app, &people.owners, &for_carol).await,
        (StatusCode::OK, json!(for_carol)),
        "posted again"
    );
    let replacement = people.owner.key_update(carol, PROJECT, 2, 2);
    assert_eq!(
        post_key_update(&people.app, &people.owners, &replacement).await,
        (StatusCode::OK, json!(replacement)),
        "a new one for the epoch replaces it"
    );
    assert_eq!(
        held(people.carols.clone()).await,
        json!({ "updates": [replacement], "next_after": null })
    );

    let mut unsigned = people.owner.key_update(carol, PROJECT, 2, 3);
    unsigned.ciphertext = tracker_proto::Ciphertext::try_from(vec![0; 93]).expect("ciphertext");
    let mut later = people.owner.key_update(carol, PROJECT, 2, 4);
    later.v = 2;
    let cases = [
        (
            "an epoch above the roster epoch + 1",
            people.owner.key_update(carol, PROJECT, 3, 5),
            &people.owners,
            INVALID,
        ),
        ("a signature that fails", unsigned, &people.owners, INVALID),
        (
            "another version",
            later,
            &people.owners,
            (StatusCode::BAD_REQUEST, "unsupported_version"),
        ),
        (
            "to a stranger",
            people
                .owner
                .key_update(people.stranger.account_id(), PROJECT, 2, 6),
            &people.owners,
            NOT_FOUND,
        ),
        (
            "for a project the sender does not own",
            people
                .carol
                .key_update(people.bob.account_id(), PROJECT, 2, 7),
            &people.carols,
            NOT_FOUND,
        ),
        (
            "naming another sender than the bearer",
            people.owner.key_update(carol, PROJECT, 2, 8),
            &people.carols,
            INVALID,
        ),
        (
            "for a project that is not shared",
            people.owner.key_update(carol, OTHER_PROJECT, 1, 11),
            &people.owners,
            NOT_FOUND,
        ),
    ];
    for (case, update, token, expected) in cases {
        assert_eq!(
            refused(&post_key_update(&people.app, token, &update).await),
            expected,
            "{case}"
        );
    }
    let response = call(
        &people.app,
        "POST",
        &key_updates_uri(carol),
        Some(json!(people.owner.key_update(carol, PROJECT, 2, 9))),
        None,
    )
    .await;
    assert_eq!(refused(&response), NO_TOKEN);
    // An ID that the recipient holds from another key update.
    share(
        &people.app,
        &people.owners,
        &people.owner,
        OTHER_PROJECT,
        &[&people.carol],
    )
    .await;
    assert_eq!(
        refused(
            &post_key_update(
                &people.app,
                &people.owners,
                &people.owner.key_update(carol, OTHER_PROJECT, 2, 2)
            )
            .await
        ),
        (StatusCode::CONFLICT, "identity_conflict")
    );

    // Bob's update goes with his removal; he can post none after it.
    let for_bob = people
        .owner
        .key_update(people.bob.account_id(), PROJECT, 2, 10);
    assert_eq!(
        post_key_update(&people.app, &people.owners, &for_bob)
            .await
            .0,
        StatusCode::OK
    );
    people.remove_bob().await;
    assert_eq!(
        held(people.bobs.clone()).await,
        json!({ "updates": [], "next_after": null })
    );
    assert_eq!(
        refused(&post_key_update(&people.app, &people.owners, &for_bob).await),
        NOT_FOUND
    );

    // Only the recipient deletes, and an unknown ID succeeds.
    let delete = format!("/v1/key-updates/{}", replacement.id);
    for token in [&people.owners, &people.carols, &people.carols] {
        assert_eq!(
            call(&people.app, "DELETE", &delete, None, Some(token)).await,
            (StatusCode::OK, json!({}))
        );
    }
    assert_eq!(
        held(people.carols.clone()).await,
        json!({ "updates": [], "next_after": null })
    );
    assert_eq!(
        refused(&call(&people.app, "GET", "/v1/key-updates", None, None).await),
        NO_TOKEN
    );
}

#[tokio::test]
async fn key_updates_and_manifests_are_limited_in_rate_and_number() {
    let people = people_with(Config {
        sharing_limits: SharingLimits {
            key_update_posts_per_hour: 3,
            max_key_updates: 1,
            manifest_puts_per_hour: 2,
            ..SharingLimits::default()
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let (bob, carol) = (people.bob.account_id(), people.carol.account_id());
    let post = |update: tracker_proto::KeyUpdate| {
        let (app, token) = (people.app.clone(), people.owners.clone());
        async move { post_key_update(&app, &token, &update).await }
    };
    assert_eq!(
        post(people.owner.key_update(bob, PROJECT, 2, 1)).await.0,
        StatusCode::OK
    );
    assert_eq!(
        refused(&post(people.owner.key_update(carol, PROJECT, 2, 2)).await),
        (StatusCode::FORBIDDEN, "quota_exceeded"),
        "one key update at most"
    );
    assert_eq!(
        post(people.owner.key_update(bob, PROJECT, 2, 3)).await.0,
        StatusCode::OK,
        "a replacement needs no room"
    );
    let response = post(people.owner.key_update(bob, PROJECT, 2, 3)).await;
    assert_eq!(
        refused(&response),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );

    let manifest = people.owner.manifest(PROJECT, 1, &[]);
    for _ in 0..2 {
        assert_eq!(
            put_manifest(&people.app, &people.owners, &manifest).await.0,
            StatusCode::OK
        );
    }
    assert_eq!(
        refused(&put_manifest(&people.app, &people.owners, &manifest).await),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
}
