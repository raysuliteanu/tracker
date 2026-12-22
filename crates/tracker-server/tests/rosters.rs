//! Rosters and members' pulls of shared project streams over HTTP
//! (docs/sync-wire-protocol.md, "Roster" and "Shared project streams"), called
//! by the owner, a member, a non-member and without a bearer.

#![allow(clippy::expect_used)]

mod support;

use axum::{Router, http::StatusCode};
use serde_json::{Value, json};
use support::client::{
    Client, ORIGIN, app, app_with, call, call_text, code, keyring_stream, post_roster, roster_uri,
    share,
};
use tracker_proto::{
    RosterEntry, RosterHash, RosterRecordBytes, Sequence, StreamId, SyncAccountId,
};
use tracker_server::{Config, Quota, SharingLimits};

const PROJECT: StreamId = StreamId::from_bytes([200; 32]);

const NOT_FOUND: (StatusCode, &str) = (StatusCode::NOT_FOUND, "not_found");
const INVALID: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "invalid_request");
const UNSUPPORTED: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "unsupported_version");
const HEAD_CHANGED: (StatusCode, &str) = (StatusCode::CONFLICT, "head_changed");

async fn enroll(app: &Router, client: &Client) -> String {
    let (status, body) = client.create(app, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    client.session(app).await
}

fn refused(response: &(StatusCode, Value)) -> (StatusCode, &str) {
    (response.0, code(&response.1))
}

async fn get_roster(
    app: &Router,
    token: &str,
    owner: SyncAccountId,
    stream: StreamId,
    query: &str,
) -> (StatusCode, Value) {
    let uri = format!("{}?{query}", roster_uri(owner, stream));
    call(app, "GET", &uri, None, Some(token)).await
}

fn shared_uri(owner: SyncAccountId, stream: StreamId, query: &str) -> String {
    format!("/v1/accounts/{owner}/streams/{stream}?{query}")
}

/// The next entry after `entries`, signed by `owner`'s device.
fn next(
    owner: &Client,
    entries: &[RosterEntry],
    record: &tracker_proto::RosterRecord,
) -> RosterEntry {
    let prev = entries.last().map_or(RosterHash::ZERO, |last| {
        last.chain_hash().expect("version 1")
    });
    owner.roster_entry(PROJECT, entries.len() as u64 + 1, prev, record)
}

/// An owner, a member on the owner's roster for `PROJECT`, and a stranger.
struct People {
    app: Router,
    owner: Client,
    member: Client,
    stranger: Client,
    owners: String,
    members: String,
    strangers: String,
    entries: Vec<RosterEntry>,
}

async fn people_with(config: Config) -> People {
    let (app, _) = app_with(config).await;
    let owner = Client::new(1, 11);
    let member = Client::new(2, 21);
    let stranger = Client::new(3, 31);
    let owners = enroll(&app, &owner).await;
    let members = enroll(&app, &member).await;
    let strangers = enroll(&app, &stranger).await;
    let entries = share(&app, &owners, &owner, PROJECT, &[&member]).await;
    People {
        app,
        owner,
        member,
        stranger,
        owners,
        members,
        strangers,
        entries,
    }
}

async fn people() -> People {
    people_with(Config::new(ORIGIN.parse().expect("origin"))).await
}

#[tokio::test]
async fn every_roster_route_needs_a_bearer() {
    let People {
        app,
        owner,
        entries,
        ..
    } = people().await;
    let account = owner.account_id();
    let push = json!({ "entry": entries[0], "if_head": "0" });
    for (method, uri, body) in [
        (
            "GET",
            format!("{}?after=0", roster_uri(account, PROJECT)),
            None,
        ),
        ("POST", roster_uri(account, PROJECT), Some(push)),
        ("GET", shared_uri(account, PROJECT, "after=0"), None),
    ] {
        for token in [None, Some("not-a-token")] {
            let response = call(&app, method, &uri, body.clone(), token).await;
            assert_eq!(
                refused(&response),
                (StatusCode::UNAUTHORIZED, "invalid_token"),
                "{method} {uri}"
            );
        }
    }
}

#[tokio::test]
async fn the_owner_creates_a_roster_that_members_read_in_pages() {
    let (app, _) = app(false).await;
    let owner = Client::new(1, 11);
    let member = Client::new(2, 21);
    let owners = enroll(&app, &owner).await;
    let members = enroll(&app, &member).await;
    let account = owner.account_id();
    let first = next(&owner, &[], &owner.owner_record(1, 1));

    assert_eq!(
        post_roster(&app, &owners, &first, 0).await,
        (StatusCode::OK, json!(first))
    );
    assert_eq!(
        post_roster(&app, &owners, &first, 0).await,
        (StatusCode::OK, json!(first)),
        "a replayed entry changes nothing"
    );
    assert_eq!(
        post_roster(&app, &owners, &first, 7).await,
        (StatusCode::OK, json!(first)),
        "whatever head it names"
    );
    let second = next(
        &owner,
        std::slice::from_ref(&first),
        &member.member_record(2, 1),
    );
    assert_eq!(
        post_roster(&app, &owners, &second, 1).await,
        (StatusCode::OK, json!(second))
    );

    let all = json!({ "head": "2", "entries": [first, second] });
    for token in [&owners, &members] {
        assert_eq!(
            get_roster(&app, token, account, PROJECT, "after=0").await,
            (StatusCode::OK, all.clone())
        );
    }
    assert_eq!(
        get_roster(&app, &members, account, PROJECT, "after=0&limit=1").await,
        (StatusCode::OK, json!({ "head": "2", "entries": [first] }))
    );
    assert_eq!(
        get_roster(&app, &members, account, PROJECT, "after=1&limit=1").await,
        (StatusCode::OK, json!({ "head": "2", "entries": [second] }))
    );
    assert_eq!(
        get_roster(&app, &members, account, PROJECT, "after=2").await,
        (StatusCode::OK, json!({ "head": "2", "entries": [] }))
    );
    assert_eq!(
        refused(&get_roster(&app, &members, account, PROJECT, "after=3").await),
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
            refused(&get_roster(&app, &members, account, PROJECT, query).await),
            INVALID,
            "{query}"
        );
    }
}

#[tokio::test]
async fn to_a_non_member_a_roster_looks_like_one_that_does_not_exist() {
    let People {
        app,
        owner,
        stranger,
        owners,
        members,
        strangers,
        entries,
        ..
    } = people().await;
    let account = owner.account_id();
    let missing = get_roster(
        &app,
        &strangers,
        account,
        StreamId::from_bytes([9; 32]),
        "after=0",
    )
    .await;
    assert_eq!(refused(&missing), NOT_FOUND);

    assert_eq!(
        get_roster(&app, &strangers, account, PROJECT, "after=0").await,
        missing
    );
    assert_eq!(
        get_roster(
            &app,
            &strangers,
            SyncAccountId::from_bytes([9; 32]),
            PROJECT,
            "after=0"
        )
        .await,
        missing,
        "an unknown owner"
    );
    assert_eq!(
        get_roster(
            &app,
            &owners,
            account,
            StreamId::from_bytes([9; 32]),
            "after=0"
        )
        .await,
        missing,
        "the owner's stream that has no roster"
    );
    assert_eq!(
        get_roster(
            &app,
            &members,
            account,
            StreamId::from_bytes([9; 32]),
            "after=0"
        )
        .await,
        missing,
        "another stream of the owner"
    );
    // Nor can the stranger post: a replayed entry, the next entry, an entry
    // for a missing roster, or a forged entry that adds the stranger.
    let third = next(&owner, &entries, &stranger.member_record(3, 1));
    let mut forged = third.clone();
    stranger.sign_roster(&mut forged);
    let mut elsewhere = owner.roster_entry(
        StreamId::from_bytes([9; 32]),
        1,
        RosterHash::ZERO,
        &owner.owner_record(1, 1),
    );
    owner.sign_roster(&mut elsewhere);
    for (case, entry, head) in [
        ("replayed", &entries[1], 1),
        ("forged", &forged, 2),
        ("forged, at another head", &forged, 5),
        ("for a missing roster", &elsewhere, 0),
    ] {
        assert_eq!(
            post_roster(&app, &strangers, entry, head).await,
            missing,
            "{case}"
        );
    }
    let mut members_entry_for_another =
        next(&owner, &entries, &Client::new(4, 41).member_record(4, 1));
    owner.sign_roster(&mut members_entry_for_another);
    assert_eq!(
        post_roster(&app, &strangers, &members_entry_for_another, 2).await,
        missing,
        "an owner-signed entry that adds someone else"
    );
    // A member cannot create a roster for another of the owner's streams.
    assert_eq!(post_roster(&app, &members, &elsewhere, 0).await, missing);
    assert_eq!(
        get_roster(&app, &owners, account, PROJECT, "after=0")
            .await
            .1["head"],
        "2",
        "nothing was appended"
    );
}

#[tokio::test]
async fn an_owner_signed_entry_is_appended_by_a_member_or_the_account_it_adds() {
    let People {
        app,
        owner,
        member,
        stranger,
        members,
        strangers,
        mut entries,
        ..
    } = people().await;
    let carol = Client::new(4, 41);
    let carols = enroll(&app, &carol).await;

    // The member returns an entry that the owner signed.
    let third = next(&owner, &entries, &carol.member_record(4, 1));
    assert_eq!(
        post_roster(&app, &members, &third, 2).await,
        (StatusCode::OK, json!(third))
    );
    entries.push(third);
    assert_eq!(
        get_roster(&app, &carols, owner.account_id(), PROJECT, "after=2")
            .await
            .1["head"],
        "3",
        "the added account reads the roster"
    );
    // The account that an entry adds appends it, then reads the roster.
    let fourth = next(&owner, &entries, &stranger.member_record(3, 1));
    assert_eq!(
        post_roster(&app, &strangers, &fourth, 3).await,
        (StatusCode::OK, json!(fourth))
    );
    entries.push(fourth);
    assert_eq!(
        get_roster(&app, &strangers, owner.account_id(), PROJECT, "after=3")
            .await
            .1["head"],
        "4"
    );
    // An entry signed by a member's device is not the owner's.
    let mut members_own = next(&owner, &entries, &Client::new(5, 51).member_record(5, 1));
    member.sign_roster(&mut members_own);
    assert_eq!(
        refused(&post_roster(&app, &members, &members_own, 4).await),
        INVALID
    );
}

#[tokio::test]
async fn each_broken_rule_is_refused_and_nothing_is_stored() {
    let People {
        app,
        owner,
        member,
        stranger,
        owners,
        entries,
        ..
    } = people().await;
    let add = |client: &Client, person: u8, epoch: u32| client.member_record(person, epoch);
    let valid = next(&owner, &entries, &add(&stranger, 3, 1));
    let mut cases: Vec<(&str, RosterEntry, (StatusCode, &str))> = Vec::new();

    let mut wrong_index = valid.clone();
    wrong_index.index = Sequence::new(4).expect("4");
    owner.sign_roster(&mut wrong_index);
    cases.push(("a wrong index", wrong_index, INVALID));
    let mut wrong_prev = valid.clone();
    wrong_prev.prev = entries[0].chain_hash().expect("version 1");
    owner.sign_roster(&mut wrong_prev);
    cases.push(("a wrong prev", wrong_prev, INVALID));
    let mut wrong_signer = valid.clone();
    member.sign_roster(&mut wrong_signer);
    cases.push(("a member's device as signer", wrong_signer, INVALID));
    let mut unknown_device = valid.clone();
    Client::new(1, 19).sign_roster(&mut unknown_device);
    cases.push((
        "an owner's device the relay does not know",
        unknown_device,
        INVALID,
    ));
    let mut altered = valid.clone();
    altered.record = add(&stranger, 3, 2).encode();
    cases.push(("a record other than the one signed", altered, INVALID));
    cases.push((
        "a second owner record",
        next(&owner, &entries, &owner.owner_record(9, 1)),
        INVALID,
    ));
    cases.push((
        "an account already on the roster",
        next(&owner, &entries, &add(&member, 9, 1)),
        INVALID,
    ));
    cases.push((
        "the owner's account as a member",
        next(&owner, &entries, &add(&owner, 9, 1)),
        INVALID,
    ));
    cases.push((
        "a person ID already on the roster",
        next(&owner, &entries, &add(&stranger, 2, 1)),
        INVALID,
    ));
    // The roster epoch is 1; an epoch of 0 is not a record at all.
    cases.push((
        "a record with epoch 0",
        next(&owner, &entries, &add(&stranger, 3, 0)),
        INVALID,
    ));
    let mut short = valid.clone();
    short.record = RosterRecordBytes::try_from(vec![2; 20]).expect("record");
    owner.sign_roster(&mut short);
    cases.push(("a record of the wrong length", short, INVALID));
    let mut unknown = valid.clone();
    unknown.record = RosterRecordBytes::try_from(vec![3, 1, 2, 3]).expect("record");
    owner.sign_roster(&mut unknown);
    cases.push(("an unknown record type", unknown, UNSUPPORTED));
    let mut other_version = valid.clone();
    other_version.v = 2;
    cases.push(("another version", other_version, UNSUPPORTED));
    let mut other_stream = valid.clone();
    other_stream.stream = StreamId::from_bytes([9; 32]);
    owner.sign_roster(&mut other_stream);

    for (case, entry, expected) in cases {
        assert_eq!(
            refused(&post_roster(&app, &owners, &entry, 2).await),
            expected,
            "{case}"
        );
    }
    let body = json!({ "entry": other_stream, "if_head": "2" });
    let response = call(
        &app,
        "POST",
        &roster_uri(owner.account_id(), PROJECT),
        Some(body),
        Some(&owners),
    )
    .await;
    assert_eq!(refused(&response), INVALID, "an entry for another stream");
    let mut unknown_field = json!({ "entry": valid, "if_head": "2" });
    unknown_field["entry"]["extra"] = json!(1);
    let response = call(
        &app,
        "POST",
        &roster_uri(owner.account_id(), PROJECT),
        Some(unknown_field),
        Some(&owners),
    )
    .await;
    assert_eq!(refused(&response), INVALID, "an unknown field");
    assert_eq!(
        get_roster(&app, &owners, owner.account_id(), PROJECT, "after=0")
            .await
            .1["head"],
        "2",
        "nothing was appended"
    );
    // A decreasing epoch needs a roster epoch above 1.
    let raised = next(&owner, &entries, &add(&stranger, 3, 5));
    assert_eq!(
        post_roster(&app, &owners, &raised, 2).await.0,
        StatusCode::OK
    );
    let mut grown = entries.clone();
    grown.push(raised);
    let lower = next(&owner, &grown, &add(&Client::new(4, 41), 4, 4));
    assert_eq!(
        refused(&post_roster(&app, &owners, &lower, 3).await),
        INVALID
    );
}

#[tokio::test]
async fn a_stale_head_is_told_to_refresh() {
    let People {
        app,
        owner,
        stranger,
        owners,
        members,
        entries,
        ..
    } = people().await;
    let ours = next(&owner, &entries, &stranger.member_record(3, 1));
    let theirs = next(&owner, &entries, &Client::new(4, 41).member_record(4, 1));

    assert_eq!(
        refused(&post_roster(&app, &owners, &ours, 1).await),
        HEAD_CHANGED,
        "an old head"
    );
    let (a, b) = tokio::join!(
        post_roster(&app, &owners, &ours, 2),
        post_roster(&app, &members, &theirs, 2)
    );
    let (winner, loser) = match (refused(&a), refused(&b)) {
        ((StatusCode::OK, _), HEAD_CHANGED) => (ours, theirs),
        (HEAD_CHANGED, (StatusCode::OK, _)) => (theirs, ours),
        other => panic!("one append should win and one be told to refresh: {other:?}"),
    };
    // The loser refreshes and proposes its entry again, after the winner.
    let (status, pulled) = get_roster(&app, &owners, owner.account_id(), PROJECT, "after=2").await;
    assert_eq!(
        (status, &pulled["entries"]),
        (StatusCode::OK, &json!([winner]))
    );
    let mut refreshed = entries.clone();
    refreshed.push(winner);
    let record = loser.record().expect("record");
    let again = next(&owner, &refreshed, &record);
    assert_eq!(
        post_roster(&app, &owners, &again, 3).await,
        (StatusCode::OK, json!(again))
    );
}

#[tokio::test]
async fn a_roster_on_a_keyring_stream_is_refused() {
    let (app, _) = app(false).await;
    let owner = Client::new(1, 11);
    let owners = enroll(&app, &owner).await;
    let keyring: StreamId = keyring_stream(owner.account_id()).parse().expect("stream");
    let entry = owner.roster_entry(keyring, 1, RosterHash::ZERO, &owner.owner_record(1, 1));

    assert_eq!(
        refused(&post_roster(&app, &owners, &entry, 0).await),
        INVALID
    );
    assert_eq!(
        refused(&get_roster(&app, &owners, owner.account_id(), keyring, "after=0").await),
        NOT_FOUND
    );
}

#[tokio::test]
async fn a_member_pulls_the_shared_stream_in_pages_and_a_non_member_cannot() {
    let People {
        app,
        owner,
        owners,
        members,
        strangers,
        ..
    } = people().await;
    let account = owner.account_id();
    let ops = format!("/v1/streams/{PROJECT}/ops");
    let envelopes = [1, 2, 3].map(|op| owner.envelope(PROJECT, op, 1));
    let push = json!({ "envelopes": envelopes });
    let (status, pushed) = call(&app, "POST", &ops, Some(push), Some(&owners)).await;
    assert_eq!(status, StatusCode::OK, "{pushed}");
    let entries = &pushed["entries"];

    let (status, first) = call(
        &app,
        "GET",
        &shared_uri(account, PROJECT, "after=0&limit=2"),
        None,
        Some(&members),
    )
    .await;
    assert_eq!(
        (status, first),
        (
            StatusCode::OK,
            json!({ "head": "3", "entries": [entries[0], entries[1]] })
        )
    );
    let op = entries[1]["envelope"]["op_id"].as_str().expect("op");
    let (status, rest) = call(
        &app,
        "GET",
        &shared_uri(account, PROJECT, &format!("after=2&after_op={op}")),
        None,
        Some(&members),
    )
    .await;
    assert_eq!(
        (status, rest),
        (
            StatusCode::OK,
            json!({ "head": "3", "entries": [entries[2]] })
        )
    );
    let wrong_op = entries[0]["envelope"]["op_id"].as_str().expect("op");
    let response = call(
        &app,
        "GET",
        &shared_uri(account, PROJECT, &format!("after=2&after_op={wrong_op}")),
        None,
        Some(&members),
    )
    .await;
    assert_eq!(refused(&response), (StatusCode::CONFLICT, "invalid_cursor"));
    // The owner, on the roster, reads it there too.
    let (status, _) = call(
        &app,
        "GET",
        &shared_uri(account, PROJECT, "after=0"),
        None,
        Some(&owners),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // A stream the owner has with no roster, the owner's keyring, and an
    // unknown stream: each is missing to the member, and the shared one is
    // missing to the stranger.
    let unshared = StreamId::from_bytes([201; 32]);
    let push = json!({ "envelopes": [owner.envelope(unshared, 1, 1)] });
    let uri = format!("/v1/streams/{unshared}/ops");
    assert_eq!(
        call(&app, "POST", &uri, Some(push), Some(&owners)).await.0,
        StatusCode::OK
    );
    let missing = call(
        &app,
        "GET",
        &shared_uri(account, StreamId::from_bytes([9; 32]), "after=0"),
        None,
        Some(&members),
    )
    .await;
    assert_eq!(refused(&missing), NOT_FOUND);
    let keyring: StreamId = keyring_stream(account).parse().expect("stream");
    for (case, token, stream) in [
        ("an unshared stream", &members, unshared),
        ("the keyring", &members, keyring),
        ("the shared stream, to a stranger", &strangers, PROJECT),
    ] {
        let response = call(
            &app,
            "GET",
            &shared_uri(account, stream, "after=0"),
            None,
            Some(token),
        )
        .await;
        assert_eq!(response, missing, "{case}");
    }
    let unknown_owner = call(
        &app,
        "GET",
        &shared_uri(SyncAccountId::from_bytes([9; 32]), PROJECT, "after=0"),
        None,
        Some(&strangers),
    )
    .await;
    assert_eq!(unknown_owner, missing);
    let malformed = call(
        &app,
        "GET",
        &shared_uri(account, PROJECT, "after=1"),
        None,
        Some(&members),
    )
    .await;
    assert_eq!(refused(&malformed), INVALID, "after_op is required past 0");
}

#[tokio::test]
async fn a_roster_may_come_before_its_stream_has_an_entry() {
    let People {
        app,
        owner,
        owners,
        members,
        ..
    } = people().await;
    // The roster exists; the stream does not, for the member as for the owner.
    let response = call(
        &app,
        "GET",
        &shared_uri(owner.account_id(), PROJECT, "after=0"),
        None,
        Some(&members),
    )
    .await;
    assert_eq!(refused(&response), NOT_FOUND);
    let own = call(
        &app,
        "GET",
        &format!("/v1/streams/{PROJECT}?after=0"),
        None,
        Some(&owners),
    )
    .await;
    assert_eq!(response, own);
}

#[tokio::test]
async fn the_owner_addressed_push_is_not_served_yet() {
    let People {
        app,
        owner,
        members,
        member,
        ..
    } = people().await;
    // TRK-210 adds it with the shared-stream push rule.
    let push = json!({ "envelopes": [member.envelope(PROJECT, 1, 1)] });
    let uri = format!("/v1/accounts/{}/streams/{PROJECT}/ops", owner.account_id());
    let response = call(&app, "POST", &uri, Some(push), Some(&members)).await;
    let unmatched = call(&app, "POST", "/v1/nothing", None, Some(&members)).await;
    assert_eq!(refused(&response), NOT_FOUND);
    assert_eq!(response, unmatched);
}

#[tokio::test]
async fn roster_creations_are_limited_in_rate_and_number() {
    let (app, _) = app_with(Config {
        sharing_limits: SharingLimits {
            roster_creations_per_hour: 2,
            max_rosters: 1,
            ..SharingLimits::default()
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let owner = Client::new(1, 11);
    let owners = enroll(&app, &owner).await;
    let create = |stream: u8| {
        owner.roster_entry(
            StreamId::from_bytes([stream; 32]),
            1,
            RosterHash::ZERO,
            &owner.owner_record(1, 1),
        )
    };

    assert_eq!(
        post_roster(&app, &owners, &create(1), 0).await.0,
        StatusCode::OK
    );
    assert_eq!(
        post_roster(&app, &owners, &create(1), 0).await.0,
        StatusCode::OK,
        "a replay creates nothing"
    );
    assert_eq!(
        refused(&post_roster(&app, &owners, &create(2), 0).await),
        (StatusCode::FORBIDDEN, "quota_exceeded"),
        "one roster at most"
    );
    assert_eq!(
        refused(&post_roster(&app, &owners, &create(3), 0).await),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
}

#[tokio::test]
async fn roster_entries_count_against_the_owners_stored_bytes() {
    // Entry 1 counts 173 bytes, each member's entry 205, and each op 40.
    let People {
        app,
        owner,
        member,
        stranger,
        owners,
        members,
        entries,
        ..
    } = people_with(Config {
        quota: Quota {
            max_bytes: 173 + 205,
            max_ops_per_hour: 100,
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;

    let third = next(&owner, &entries, &stranger.member_record(3, 1));
    assert_eq!(
        refused(&post_roster(&app, &members, &third, 2).await),
        (StatusCode::FORBIDDEN, "quota_exceeded"),
        "appended by a member, charged to the owner"
    );
    let push =
        |client: &Client, stream: StreamId| json!({ "envelopes": [client.envelope(stream, 1, 1)] });
    let own = StreamId::from_bytes([202; 32]);
    let uri = format!("/v1/streams/{own}/ops");
    assert_eq!(
        refused(&call(&app, "POST", &uri, Some(push(&owner, own)), Some(&owners)).await),
        (StatusCode::FORBIDDEN, "quota_exceeded")
    );
    assert_eq!(
        call(&app, "POST", &uri, Some(push(&member, own)), Some(&members))
            .await
            .0,
        StatusCode::OK,
        "the member's own bytes are untouched"
    );
}

#[tokio::test]
async fn oversized_roster_bodies_are_refused_before_parsing() {
    let People {
        app,
        owner,
        owners,
        entries,
        ..
    } = people().await;
    let body = format!(
        "{}{}",
        json!({ "entry": entries[1], "if_head": "1" }),
        " ".repeat(2048)
    );
    let response = call_text(
        &app,
        "POST",
        &roster_uri(owner.account_id(), PROJECT),
        Some(body),
        Some(&owners),
    )
    .await;
    assert_eq!(
        refused(&response),
        (StatusCode::PAYLOAD_TOO_LARGE, "too_large")
    );
}
