//! Removing a member over HTTP (docs/sync-wire-protocol.md, "Removing a
//! member"): the roster checks of records `03` and `04`, and what a removed
//! account may still reach.

#![allow(clippy::expect_used)]

mod support;

use axum::{Router, http::StatusCode};
use serde_json::{Value, json};
use support::client::{
    Client, ORIGIN, app_with, call, code, post_invitation, post_roster, roster_uri, share,
};
use tracker_proto::{
    AccountKey, DeviceId, PersonId, RosterEntry, RosterHash, RosterRecord, StreamId, manifest_hash,
};
use tracker_server::{Config, SharingLimits};

const PROJECT: StreamId = StreamId::from_bytes([200; 32]);
const OTHER_PROJECT: StreamId = StreamId::from_bytes([201; 32]);

const NOT_FOUND: (StatusCode, &str) = (StatusCode::NOT_FOUND, "not_found");
const INVALID: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "invalid_request");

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

    /// Removes Bob and cuts epoch 1.
    async fn remove_bob(&mut self) {
        let removal = self.removal(&self.bob, 2);
        self.append(&removal).await;
        let cut = self.cut(1);
        self.append(&cut).await;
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
    let mut wrong_hash = people.cut(1);
    if let RosterRecord::Cut { count, .. } = &mut wrong_hash {
        *count = 1;
    }
    // The relay checks no manifest yet, so any count and hash for the
    // closed epoch is its cut.
    people.append(&wrong_hash).await;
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
    people.remove_bob().await;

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
        ("GET", device(&people.owner), None),
        (
            "POST",
            format!("/v1/accounts/{}/devices", people.carol.account_id()),
            Some(json!({ "device": people.carol.device_record() })),
        ),
    ];
    for (method, uri, body) in requests {
        let removed = call(&people.app, method, &uri, body.clone(), Some(&people.bobs)).await;
        let stranger = call(&people.app, method, &uri, body, Some(&people.strangers)).await;
        assert_eq!(refused(&removed), NOT_FOUND, "{method} {uri}");
        assert_eq!(removed, stranger, "as a non-member: {method} {uri}");
    }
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
