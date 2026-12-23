//! Pushes to shared project streams over HTTP (docs/sync-wire-protocol.md,
//! "Shared project streams"): through the owner-addressed route and the
//! owner's own one, by the owner, members and non-members, with each rule of
//! signer and epoch broken, and with the quotas that apply.

#![allow(clippy::expect_used)]

mod support;

use axum::{Router, http::StatusCode};
use serde_json::{Value, json};
use support::client::{
    Client, ORIGIN, app_with, call, code, cut_of, keyring_stream, post_roster, put_manifest,
};
use tracker_proto::{Envelope, RosterEntry, RosterHash, RosterRecord, StreamId, SyncAccountId};
use tracker_server::{Config, Quota, SharingLimits};

const PROJECT: StreamId = StreamId::from_bytes([200; 32]);

const NOT_FOUND: (StatusCode, &str) = (StatusCode::NOT_FOUND, "not_found");
const INVALID_ENVELOPE: (StatusCode, &str) = (StatusCode::FORBIDDEN, "invalid_envelope");
const QUOTA: (StatusCode, &str) = (StatusCode::FORBIDDEN, "quota_exceeded");

async fn enroll(app: &Router, client: &Client) -> String {
    let (status, body) = client.create(app, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    client.session(app).await
}

fn refused(response: &(StatusCode, Value)) -> (StatusCode, &str) {
    (response.0, code(&response.1))
}

fn shared_ops(owner: SyncAccountId, stream: StreamId) -> String {
    format!("/v1/accounts/{owner}/streams/{stream}/ops")
}

fn own_ops(stream: StreamId) -> String {
    format!("/v1/streams/{stream}/ops")
}

async fn push(app: &Router, token: &str, uri: &str, envelopes: &[Envelope]) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        uri,
        Some(json!({ "envelopes": envelopes })),
        Some(token),
    )
    .await
}

fn seqs(body: &Value) -> Vec<&str> {
    body["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| entry["seq"].as_str().expect("seq"))
        .collect()
}

/// The owner's project with Bob added at epoch 2, Dave added at epoch 2 and
/// removed, and Carol added at epoch 3, so the owner's membership is epochs 1
/// to 3, Bob's 2 to 3, Dave's 2 and Carol's 3; and a stranger. Epoch 2 is
/// closed, and its cut lists `listed`: an envelope of Bob's, one of Dave's and
/// one of Carol's, none of them stored.
struct People {
    app: Router,
    owner: Client,
    bob: Client,
    carol: Client,
    dave: Client,
    stranger: Client,
    owners: String,
    bobs: String,
    carols: String,
    daves: String,
    strangers: String,
    listed: [Envelope; 3],
}

impl People {
    fn shared(&self) -> String {
        shared_ops(self.owner.account_id(), PROJECT)
    }

    /// `client`'s envelope of the owner's project.
    fn envelope(&self, client: &Client, op: u8, epoch: u32) -> Envelope {
        client.envelope_for(self.owner.account_id(), PROJECT, op, epoch)
    }

    async fn pulled(&self) -> Vec<String> {
        let uri = format!("/v1/streams/{PROJECT}?after=0");
        let (status, body) = call(&self.app, "GET", &uri, None, Some(&self.owners)).await;
        if status == StatusCode::NOT_FOUND {
            return Vec::new();
        }
        assert_eq!(status, StatusCode::OK, "{body}");
        seqs(&body).into_iter().map(str::to_owned).collect()
    }
}

async fn people_with(config: Config) -> People {
    let (app, _) = app_with(config).await;
    let owner = Client::new(1, 11);
    let bob = Client::new(2, 21);
    let carol = Client::new(4, 41);
    let dave = Client::new(5, 51);
    let stranger = Client::new(3, 31);
    let owners = enroll(&app, &owner).await;
    let bobs = enroll(&app, &bob).await;
    let carols = enroll(&app, &carol).await;
    let daves = enroll(&app, &dave).await;
    let strangers = enroll(&app, &stranger).await;
    let in_epoch_2 = |client: &Client, op| client.envelope_for(owner.account_id(), PROJECT, op, 2);
    let listed = [
        in_epoch_2(&bob, 100),
        in_epoch_2(&dave, 101),
        in_epoch_2(&carol, 102),
    ];
    let manifest = owner.manifest(PROJECT, 2, &listed.iter().collect::<Vec<_>>());
    let records: [RosterRecord; 6] = [
        owner.owner_record(1, 2),
        bob.member_record(2, 2),
        dave.member_record(5, 2),
        RosterRecord::Remove {
            account_id: dave.account_id(),
            new_epoch: 3,
        },
        cut_of(&manifest),
        carol.member_record(4, 3),
    ];
    let mut entries: Vec<RosterEntry> = Vec::new();
    for record in &records {
        if matches!(record, RosterRecord::Cut { .. }) {
            let (status, body) = put_manifest(&app, &owners, &manifest).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let prev = entries.last().map_or(RosterHash::ZERO, |last| {
            last.chain_hash().expect("version 1")
        });
        let entry = owner.roster_entry(PROJECT, entries.len() as u64 + 1, prev, record);
        let (status, body) = post_roster(&app, &owners, &entry, entries.len() as u64).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        entries.push(entry);
    }
    People {
        app,
        owner,
        bob,
        carol,
        dave,
        stranger,
        owners,
        bobs,
        carols,
        daves,
        strangers,
        listed,
    }
}

async fn people() -> People {
    people_with(Config::new(ORIGIN.parse().expect("origin"))).await
}

#[tokio::test]
async fn the_owner_addressed_push_needs_a_bearer() {
    let people = people().await;
    let body = json!({ "envelopes": [people.envelope(&people.bob, 1, 3)] });
    for token in [None, Some("not-a-token")] {
        let response = call(
            &people.app,
            "POST",
            &people.shared(),
            Some(body.clone()),
            token,
        )
        .await;
        assert_eq!(
            refused(&response),
            (StatusCode::UNAUTHORIZED, "invalid_token")
        );
    }
}

#[tokio::test]
async fn members_push_through_the_owner_addressed_route_and_the_owner_through_either() {
    let people = people().await;
    let People {
        app,
        owner,
        bob,
        carol,
        owners,
        bobs,
        carols,
        ..
    } = &people;

    let response = push(app, bobs, &people.shared(), &[people.envelope(bob, 1, 3)]).await;
    assert_eq!((response.0, seqs(&response.1)), (StatusCode::OK, vec!["1"]));
    let response = push(
        app,
        owners,
        &own_ops(PROJECT),
        &[people.envelope(owner, 2, 1)],
    )
    .await;
    assert_eq!(
        (response.0, seqs(&response.1)),
        (StatusCode::OK, vec!["2"]),
        "the owner's own route"
    );
    let response = push(
        app,
        owners,
        &people.shared(),
        &[people.envelope(owner, 3, 3)],
    )
    .await;
    assert_eq!(
        (response.0, seqs(&response.1)),
        (StatusCode::OK, vec!["3"]),
        "the owner-addressed route, by the owner"
    );
    let response = push(
        app,
        carols,
        &people.shared(),
        &[people.envelope(carol, 4, 3)],
    )
    .await;
    assert_eq!((response.0, seqs(&response.1)), (StatusCode::OK, vec!["4"]));

    let uri = format!(
        "/v1/accounts/{}/streams/{PROJECT}?after=0",
        owner.account_id()
    );
    let (status, pulled) = call(app, "GET", &uri, None, Some(bobs)).await;
    assert_eq!(
        (status, seqs(&pulled)),
        (StatusCode::OK, vec!["1", "2", "3", "4"])
    );
}

#[tokio::test]
async fn any_member_returns_another_members_envelope_unchanged() {
    let people = people().await;
    let People {
        app,
        owner,
        bob,
        carol,
        owners,
        bobs,
        ..
    } = &people;
    let bobs_envelope = people.envelope(bob, 1, 3);
    let (status, first) = push(
        app,
        bobs,
        &people.shared(),
        std::slice::from_ref(&bobs_envelope),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");

    // Retried by the owner and by Bob: the stored entry, through either route.
    for (token, uri) in [(owners, own_ops(PROJECT)), (bobs, people.shared())] {
        assert_eq!(
            push(app, token, &uri, std::slice::from_ref(&bobs_envelope)).await,
            (StatusCode::OK, first.clone())
        );
    }
    // Carol's envelope that the relay never had, returned by the owner, and
    // the owner's, returned by Bob, in one batch with a known one.
    let carols_envelope = people.envelope(carol, 2, 3);
    let owners_envelope = people.envelope(owner, 3, 1);
    let response = push(app, owners, &own_ops(PROJECT), &[carols_envelope]).await;
    assert_eq!((response.0, seqs(&response.1)), (StatusCode::OK, vec!["2"]));
    let response = push(
        app,
        bobs,
        &people.shared(),
        &[bobs_envelope, owners_envelope],
    )
    .await;
    assert_eq!(
        (response.0, seqs(&response.1)),
        (StatusCode::OK, vec!["1", "3"])
    );
    assert_eq!(people.pulled().await, ["1", "2", "3"]);
}

#[tokio::test]
async fn an_envelope_that_no_member_device_signed_is_refused() {
    let people = people().await;
    let People {
        app,
        owner,
        bob,
        stranger,
        bobs,
        ..
    } = &people;
    let mut cases: Vec<(&str, Envelope)> = vec![
        (
            "signed by a device of an account not on the roster",
            people.envelope(stranger, 1, 3),
        ),
        (
            "signed by a device the relay does not know",
            people.envelope(&Client::new(2, 29), 1, 3),
        ),
        (
            "signed for the member's own account",
            bob.envelope(PROJECT, 1, 3),
        ),
        (
            "for another stream",
            bob.envelope_for(owner.account_id(), StreamId::from_bytes([9; 32]), 1, 3),
        ),
    ];
    let mut wrong_key = people.envelope(bob, 1, 3);
    wrong_key.sig = people.envelope(stranger, 1, 3).sig;
    cases.push(("a member's device ID with another key", wrong_key));
    let mut altered = people.envelope(bob, 1, 3);
    altered.key_epoch = 2;
    cases.push(("a field other than the one signed", altered));

    for (case, envelope) in cases {
        let batch = [people.envelope(bob, 7, 3), envelope];
        let response = push(app, bobs, &people.shared(), &batch).await;
        assert_eq!(refused(&response), INVALID_ENVELOPE, "{case}");
        assert_eq!(response.1["index"], 1, "{case}");
    }
    assert!(people.pulled().await.is_empty(), "nothing was stored");
}

#[tokio::test]
async fn key_epochs_must_lie_in_the_signers_membership() {
    let people = people().await;
    let People {
        app,
        owner,
        bob,
        carol,
        dave,
        owners,
        bobs,
        listed,
        ..
    } = &people;
    let cases = [
        (owner, 0, false),
        // Before sharing: no removal closed epoch 1, and it needs no cut.
        (owner, 1, true),
        (owner, 3, true),
        (owner, 4, false),
        (bob, 1, false),
        (bob, 3, true),
        (bob, 4, false),
        (carol, 2, false),
        (carol, 3, true),
        (dave, 1, false),
        (dave, 3, false),
        // Epoch 2 is closed, and these are not in its cut.
        (owner, 2, false),
        (bob, 2, false),
        (dave, 2, false),
    ];
    for (op, (signer, epoch, accepted)) in cases.into_iter().enumerate() {
        let envelope = people.envelope(signer, op as u8 + 1, epoch);
        let response = push(app, bobs, &people.shared(), &[envelope]).await;
        if accepted {
            assert_eq!(response.0, StatusCode::OK, "epoch {epoch}: {}", response.1);
        } else {
            assert_eq!(refused(&response), INVALID_ENVELOPE, "epoch {epoch}");
        }
    }
    // The cut's envelopes are taken, a removed account's included, but not
    // Carol's: epoch 2 is outside her membership.
    let response = push(app, bobs, &people.shared(), &listed[..2]).await;
    assert_eq!(response.0, StatusCode::OK, "{}", response.1);
    let response = push(app, bobs, &people.shared(), &listed[2..]).await;
    assert_eq!(refused(&response), INVALID_ENVELOPE);
    // Through the owner's own route too.
    let response = push(
        app,
        owners,
        &own_ops(PROJECT),
        &[people.envelope(bob, 20, 1)],
    )
    .await;
    assert_eq!(refused(&response), INVALID_ENVELOPE);
}

#[tokio::test]
async fn a_device_on_two_member_accounts_gets_the_wider_membership() {
    let people = people().await;
    let People {
        app,
        carol,
        bobs,
        listed,
        ..
    } = &people;
    // Carol's envelope that the cut of epoch 2 lists.
    let early = listed[2].clone();
    assert_eq!(
        refused(&push(app, bobs, &people.shared(), std::slice::from_ref(&early)).await),
        INVALID_ENVELOPE,
        "Carol's membership starts at epoch 3"
    );
    // Bob enrolls Carol's device ID and key as his own, which join allows.
    let twin = Client::new(2, 41);
    let (status, body) = twin.join(app).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    assert_eq!(
        push(app, bobs, &people.shared(), &[early]).await.0,
        StatusCode::OK,
        "Bob's membership starts at epoch 2"
    );
    assert_eq!(
        refused(&push(app, bobs, &people.shared(), &[people.envelope(carol, 2, 1)]).await),
        INVALID_ENVELOPE,
        "and neither at 1"
    );
}

#[tokio::test]
async fn to_a_non_member_a_shared_stream_looks_like_one_that_does_not_exist() {
    let people = people().await;
    let People {
        app,
        owner,
        bob,
        dave,
        stranger,
        owners,
        bobs,
        daves,
        strangers,
        ..
    } = &people;
    let envelope = [people.envelope(bob, 1, 3)];
    let missing = push(
        app,
        strangers,
        &shared_ops(SyncAccountId::from_bytes([9; 32]), PROJECT),
        &envelope,
    )
    .await;
    assert_eq!(refused(&missing), NOT_FOUND);

    assert_eq!(
        push(app, strangers, &people.shared(), &envelope).await,
        missing,
        "a stranger"
    );
    let strangers_own = [people.envelope(stranger, 1, 3)];
    assert_eq!(
        push(app, strangers, &people.shared(), &strangers_own).await,
        missing,
        "a stranger, with an envelope of its own device"
    );
    for envelope in [people.envelope(bob, 1, 3), people.envelope(dave, 2, 2)] {
        assert_eq!(
            push(app, daves, &people.shared(), &[envelope]).await,
            missing,
            "a removed account"
        );
    }
    // A stream of the owner with no roster, and the keyring, to the owner and
    // to a member: the owner-addressed route reaches shared streams only.
    let unshared = StreamId::from_bytes([201; 32]);
    let response = push(
        app,
        owners,
        &own_ops(unshared),
        &[owner.envelope(unshared, 1, 1)],
    )
    .await;
    assert_eq!(response.0, StatusCode::OK, "{}", response.1);
    let keyring: StreamId = keyring_stream(owner.account_id()).parse().expect("stream");
    for (case, token, stream) in [
        ("an unshared stream, to its owner", owners, unshared),
        ("an unshared stream, to a member", bobs, unshared),
        ("the keyring, to its owner", owners, keyring),
        ("the keyring, to a member", bobs, keyring),
    ] {
        let envelopes = [owner.envelope(stream, 2, 1)];
        assert_eq!(
            push(
                app,
                token,
                &shared_ops(owner.account_id(), stream),
                &envelopes
            )
            .await,
            missing,
            "{case}"
        );
    }
    assert!(people.pulled().await.is_empty(), "nothing was stored");
}

#[tokio::test]
async fn a_member_pushing_through_its_own_route_reaches_only_its_own_stream() {
    let people = people().await;
    let People { app, bob, bobs, .. } = &people;

    let response = push(app, bobs, &own_ops(PROJECT), &[people.envelope(bob, 1, 3)]).await;
    assert_eq!(refused(&response), INVALID_ENVELOPE);
    assert!(people.pulled().await.is_empty());
    let (status, streams) = call(app, "GET", "/v1/streams", None, Some(bobs)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        streams["streams"].as_array().expect("streams").len(),
        1,
        "only Bob's keyring"
    );
}

#[tokio::test]
async fn an_unshared_stream_keeps_the_rule_of_the_bearers_own_device() {
    let people = people().await;
    let People {
        app,
        owner,
        bob,
        owners,
        ..
    } = &people;
    let unshared = StreamId::from_bytes([201; 32]);
    let response = push(
        app,
        owners,
        &own_ops(unshared),
        &[bob.envelope_for(owner.account_id(), unshared, 1, 1)],
    )
    .await;
    assert_eq!(
        refused(&response),
        INVALID_ENVELOPE,
        "a co-member's device is not the bearer's"
    );
    let response = push(
        app,
        owners,
        &own_ops(unshared),
        &[owner.envelope(unshared, 1, 7)],
    )
    .await;
    assert_eq!(response.0, StatusCode::OK, "no roster epoch bounds it");
}

#[tokio::test]
async fn stored_bytes_are_charged_to_the_owner() {
    // The roster's entries count 173 bytes for the owner's, 205 for each
    // addition, 157 for the removal and 165 for the cut, and the cut's
    // manifest of three digests 128; each op 40.
    let people = people_with(Config {
        quota: Quota {
            max_bytes: 173 + 3 * 205 + 157 + 165 + 128 + 80,
            max_ops_per_hour: 100,
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let People {
        app,
        owner,
        bob,
        owners,
        bobs,
        ..
    } = &people;
    let batch = [people.envelope(bob, 1, 3), people.envelope(bob, 2, 3)];
    assert_eq!(
        push(app, bobs, &people.shared(), &batch).await.0,
        StatusCode::OK
    );

    assert_eq!(
        refused(&push(app, bobs, &people.shared(), &[people.envelope(bob, 3, 3)]).await),
        QUOTA,
        "the owner's bytes are used"
    );
    assert_eq!(
        push(app, bobs, &people.shared(), &batch).await.0,
        StatusCode::OK,
        "a retry stores nothing new"
    );
    let own = StreamId::from_bytes([202; 32]);
    assert_eq!(
        refused(&push(app, owners, &own_ops(own), &[owner.envelope(own, 1, 1)]).await),
        QUOTA
    );
    assert_eq!(
        push(app, bobs, &own_ops(own), &[bob.envelope(own, 1, 1)])
            .await
            .0,
        StatusCode::OK,
        "Bob's own bytes are untouched"
    );
}

#[tokio::test]
async fn new_ops_are_charged_to_the_pusher() {
    let people = people_with(Config {
        quota: Quota {
            max_bytes: 1 << 20,
            max_ops_per_hour: 2,
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let People {
        app,
        owner,
        bob,
        carol,
        owners,
        bobs,
        carols,
        ..
    } = &people;
    let batch = [people.envelope(bob, 1, 3), people.envelope(bob, 2, 3)];
    assert_eq!(
        push(app, bobs, &people.shared(), &batch).await.0,
        StatusCode::OK
    );

    assert_eq!(
        refused(&push(app, bobs, &people.shared(), &[people.envelope(bob, 3, 3)]).await),
        QUOTA,
        "Bob's new ops are used"
    );
    let own = StreamId::from_bytes([202; 32]);
    assert_eq!(
        refused(&push(app, bobs, &own_ops(own), &[bob.envelope(own, 1, 1)]).await),
        QUOTA,
        "on his own streams too"
    );
    for (token, envelope) in [
        (owners, people.envelope(owner, 4, 3)),
        (carols, people.envelope(carol, 5, 3)),
    ] {
        assert_eq!(
            push(app, token, &people.shared(), &[envelope]).await.0,
            StatusCode::OK,
            "the owner's and Carol's are not"
        );
    }
    // Bob's envelope returned by the owner counts against the owner.
    let response = push(
        app,
        owners,
        &own_ops(PROJECT),
        &[people.envelope(bob, 6, 3)],
    )
    .await;
    assert_eq!(response.0, StatusCode::OK);
    assert_eq!(
        refused(
            &push(
                app,
                owners,
                &own_ops(PROJECT),
                &[people.envelope(owner, 7, 3)]
            )
            .await
        ),
        QUOTA
    );
}

#[tokio::test]
async fn a_shared_project_has_its_own_byte_limit() {
    let people = people_with(Config {
        sharing_limits: SharingLimits {
            max_project_bytes: 80,
            ..SharingLimits::default()
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let People {
        app,
        owner,
        bob,
        owners,
        bobs,
        ..
    } = &people;
    let batch = [people.envelope(bob, 1, 3), people.envelope(bob, 2, 3)];
    assert_eq!(
        push(app, bobs, &people.shared(), &batch).await.0,
        StatusCode::OK
    );

    assert_eq!(
        refused(&push(app, bobs, &people.shared(), &[people.envelope(bob, 3, 3)]).await),
        QUOTA,
        "a member reaches the project's limit"
    );
    assert_eq!(
        refused(
            &push(
                app,
                owners,
                &own_ops(PROJECT),
                &[people.envelope(owner, 4, 1)]
            )
            .await
        ),
        QUOTA,
        "and so does the owner, on this project"
    );
    assert_eq!(
        push(app, bobs, &people.shared(), &batch).await.0,
        StatusCode::OK,
        "a retry stores nothing new"
    );
    let own = StreamId::from_bytes([202; 32]);
    let envelopes: Vec<_> = (1..=3).map(|op| owner.envelope(own, op, 1)).collect();
    assert_eq!(
        push(app, owners, &own_ops(own), &envelopes).await.0,
        StatusCode::OK,
        "the owner's other projects are not limited by it"
    );
}

#[tokio::test]
async fn a_member_device_the_relay_forgot_is_registered_and_its_envelope_returned() {
    let people = people().await;
    let People {
        app, carol, owners, ..
    } = &people;
    // A device of Carol's that the relay does not know, as after a restore.
    let forgotten = Client::new(4, 42);
    let envelope = people.envelope(&forgotten, 1, 3);
    let response = push(
        app,
        owners,
        &own_ops(PROJECT),
        std::slice::from_ref(&envelope),
    )
    .await;
    assert_eq!(refused(&response), INVALID_ENVELOPE, "not yet registered");

    let uri = format!("/v1/accounts/{}/devices", carol.account_id());
    let record = json!({ "device": forgotten.device_record() });
    let (status, body) = call(app, "POST", &uri, Some(record), Some(owners)).await;
    assert_eq!(status, StatusCode::OK, "the owner registers it: {body}");

    let response = push(app, owners, &own_ops(PROJECT), &[envelope]).await;
    assert_eq!((response.0, seqs(&response.1)), (StatusCode::OK, vec!["1"]));
}
