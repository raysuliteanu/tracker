//! Mailboxes over HTTP (docs/sync-wire-protocol.md, "Access" and "Mailbox"),
//! called by the owner who sends, the recipient, a member who is not the
//! owner, a stranger, and without a bearer.

#![allow(clippy::expect_used)]

mod support;

use axum::{Router, http::StatusCode};
use serde_json::{Value, json};
use support::client::{
    Client, ORIGIN, app_with, call, call_text, code, mailbox_uri, post_invitation, share,
};
use tracker_proto::{Ciphertext, DeviceId, Invitation, InvitationId, StreamId, SyncAccountId};
use tracker_server::{Config, Quota, SharingLimits};

const PROJECT: StreamId = StreamId::from_bytes([200; 32]);

const NOT_FOUND: (StatusCode, &str) = (StatusCode::NOT_FOUND, "not_found");
const INVALID: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "invalid_request");
const CONFLICT: (StatusCode, &str) = (StatusCode::CONFLICT, "identity_conflict");
const QUOTA: (StatusCode, &str) = (StatusCode::FORBIDDEN, "quota_exceeded");

async fn enroll(app: &Router, client: &Client) -> String {
    let (status, body) = client.create(app, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    client.session(app).await
}

fn refused(response: &(StatusCode, Value)) -> (StatusCode, &str) {
    (response.0, code(&response.1))
}

async fn list(app: &Router, token: &str, query: &str) -> (StatusCode, Value) {
    call(
        app,
        "GET",
        &format!("/v1/mailbox?{query}"),
        None,
        Some(token),
    )
    .await
}

async fn delete(app: &Router, token: &str, id: &str) -> (StatusCode, Value) {
    call(
        app,
        "DELETE",
        &format!("/v1/mailbox/{id}"),
        None,
        Some(token),
    )
    .await
}

fn id(byte: u8) -> String {
    InvitationId::from_bytes([byte; 32]).to_string()
}

/// An owner, two members on the owner's roster for `PROJECT`, and a stranger.
struct People {
    app: Router,
    owner: Client,
    member: Client,
    other: Client,
    stranger: Client,
    owners: String,
    members: String,
    others: String,
    strangers: String,
}

async fn people_with(config: Config) -> People {
    let (app, _) = app_with(config).await;
    let owner = Client::new(1, 11);
    let member = Client::new(2, 21);
    let other = Client::new(4, 41);
    let stranger = Client::new(3, 31);
    let owners = enroll(&app, &owner).await;
    let members = enroll(&app, &member).await;
    let others = enroll(&app, &other).await;
    let strangers = enroll(&app, &stranger).await;
    share(&app, &owners, &owner, PROJECT, &[&member, &other]).await;
    People {
        app,
        owner,
        member,
        other,
        stranger,
        owners,
        members,
        others,
        strangers,
    }
}

async fn people() -> People {
    people_with(Config::new(ORIGIN.parse().expect("origin"))).await
}

#[tokio::test]
async fn every_mailbox_route_needs_a_bearer() {
    let People {
        app, owner, member, ..
    } = people().await;
    let invitation = json!(owner.invitation(member.account_id(), PROJECT, 1));
    for (method, uri, body) in [
        ("POST", mailbox_uri(member.account_id()), Some(invitation)),
        ("GET", "/v1/mailbox".to_owned(), None),
        ("DELETE", format!("/v1/mailbox/{}", id(1)), None),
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
async fn the_owner_posts_and_the_recipient_lists_and_deletes() {
    let People {
        app,
        owner,
        member,
        other,
        owners,
        members,
        others,
        ..
    } = people().await;
    let invitation = owner.invitation(member.account_id(), PROJECT, 7);

    assert_eq!(
        post_invitation(&app, &owners, &invitation).await,
        (StatusCode::OK, json!(invitation))
    );
    assert_eq!(
        post_invitation(&app, &owners, &invitation).await,
        (StatusCode::OK, json!(invitation)),
        "posted again"
    );
    let mine = json!({ "invitations": [invitation], "next_after": null });
    assert_eq!(
        list(&app, &members, "").await,
        (StatusCode::OK, mine.clone())
    );
    let empty = json!({ "invitations": [], "next_after": null });
    for token in [&owners, &others] {
        assert_eq!(
            list(&app, token, "").await,
            (StatusCode::OK, empty.clone()),
            "only the recipient sees it"
        );
    }
    // Deleting by another account touches nothing, and says nothing.
    assert_eq!(
        delete(&app, &owners, &id(7)).await,
        (StatusCode::OK, json!({}))
    );
    assert_eq!(list(&app, &members, "").await, (StatusCode::OK, mine));
    assert_eq!(
        delete(&app, &members, &id(7)).await,
        (StatusCode::OK, json!({}))
    );
    assert_eq!(
        delete(&app, &members, &id(7)).await,
        (StatusCode::OK, json!({})),
        "an unknown ID succeeds"
    );
    assert_eq!(list(&app, &members, "").await, (StatusCode::OK, empty));
    assert_eq!(
        post_invitation(&app, &owners, &invitation).await,
        (StatusCode::OK, json!(invitation)),
        "a deleted invitation posted again is stored again"
    );
    assert_eq!(
        list(&app, &members, "").await.1["invitations"],
        json!([invitation])
    );
    // The other member's mailbox is its own.
    let theirs = owner.invitation(other.account_id(), PROJECT, 8);
    assert_eq!(
        post_invitation(&app, &owners, &theirs).await.0,
        StatusCode::OK
    );
    assert_eq!(
        list(&app, &others, "").await.1["invitations"],
        json!([theirs])
    );
    assert_eq!(
        list(&app, &members, "").await.1["invitations"],
        json!([invitation])
    );
}

#[tokio::test]
async fn a_new_invitation_replaces_the_old_and_a_replaced_one_returns() {
    let People {
        app,
        owner,
        member,
        owners,
        members,
        ..
    } = people().await;
    let first = owner.invitation(member.account_id(), PROJECT, 7);
    let second = owner.invitation(member.account_id(), PROJECT, 9);
    assert_eq!(
        post_invitation(&app, &owners, &first).await.0,
        StatusCode::OK
    );

    assert_eq!(
        post_invitation(&app, &owners, &second).await,
        (StatusCode::OK, json!(second))
    );
    assert_eq!(
        list(&app, &members, "").await.1["invitations"],
        json!([second])
    );
    assert_eq!(
        post_invitation(&app, &owners, &first).await,
        (StatusCode::OK, json!(first)),
        "a replaced invitation posted again is stored again"
    );
    assert_eq!(
        list(&app, &members, "").await.1["invitations"],
        json!([first])
    );
    // The same ID with other bytes is the stored invitation.
    let mut resealed = first.clone();
    resealed.ciphertext = Ciphertext::try_from(vec![1; 80]).expect("ciphertext");
    owner.sign_invitation(&mut resealed);
    assert_eq!(
        post_invitation(&app, &owners, &resealed).await,
        (StatusCode::OK, json!(first))
    );
}

#[tokio::test]
async fn the_mailbox_is_read_in_pages_ordered_by_id() {
    let (app, _) = app_with(Config::new(ORIGIN.parse().expect("origin"))).await;
    let member = Client::new(2, 21);
    let members = enroll(&app, &member).await;
    // Three owners, each inviting the member once.
    let mut invitations = Vec::new();
    for (account, invitation_id) in [(5, 30), (6, 10), (7, 20)] {
        let owner = Client::new(account, account * 10 + 1);
        let token = enroll(&app, &owner).await;
        share(&app, &token, &owner, PROJECT, &[&member]).await;
        let invitation = owner.invitation(member.account_id(), PROJECT, invitation_id);
        assert_eq!(
            post_invitation(&app, &token, &invitation).await.0,
            StatusCode::OK
        );
        invitations.push(invitation);
    }
    let [by_five, by_six, by_seven] = [0, 1, 2].map(|at| invitations[at].clone());

    assert_eq!(
        list(&app, &members, "limit=2").await,
        (
            StatusCode::OK,
            json!({ "invitations": [by_six, by_seven], "next_after": id(20) })
        )
    );
    assert_eq!(
        list(&app, &members, &format!("after={}&limit=2", id(20))).await,
        (
            StatusCode::OK,
            json!({ "invitations": [by_five], "next_after": null })
        )
    );
    assert_eq!(
        list(&app, &members, &format!("after={}", id(30))).await,
        (
            StatusCode::OK,
            json!({ "invitations": [], "next_after": null })
        )
    );
    for query in ["limit=0", "limit=257", "after=xyz", "x=1"] {
        assert_eq!(
            refused(&list(&app, &members, query).await),
            INVALID,
            "{query}"
        );
    }
    assert_eq!(refused(&delete(&app, &members, "xyz").await), INVALID);
}

#[tokio::test]
async fn only_the_owner_of_a_roster_that_lists_the_recipient_may_post() {
    let People {
        app,
        owner,
        member,
        other,
        stranger,
        owners,
        members,
        strangers,
        ..
    } = people().await;
    let missing = post_invitation(
        &app,
        &owners,
        &owner.invitation(SyncAccountId::from_bytes([9; 32]), PROJECT, 1),
    )
    .await;
    assert_eq!(refused(&missing), NOT_FOUND, "an unknown recipient");

    let cases = [
        (
            "a stranger, for a project of its own with no roster",
            &strangers,
            stranger.invitation(member.account_id(), PROJECT, 2),
        ),
        (
            "a member who is not the owner, to another member",
            &members,
            member.invitation(other.account_id(), PROJECT, 3),
        ),
        (
            "the owner, to an account its roster does not list",
            &owners,
            owner.invitation(stranger.account_id(), PROJECT, 4),
        ),
        (
            "the owner, for a stream with no roster",
            &owners,
            owner.invitation(member.account_id(), StreamId::from_bytes([9; 32]), 5),
        ),
    ];
    for (case, token, invitation) in cases {
        assert_eq!(
            post_invitation(&app, token, &invitation).await,
            missing,
            "{case}"
        );
    }
    // The stranger owns a roster too, but not this one.
    let strangers_project = StreamId::from_bytes([201; 32]);
    share(&app, &strangers, &stranger, strangers_project, &[]).await;
    assert_eq!(
        post_invitation(
            &app,
            &strangers,
            &stranger.invitation(member.account_id(), PROJECT, 6)
        )
        .await,
        missing
    );
    for token in [&members, &strangers] {
        assert_eq!(
            list(&app, token, "").await.1["invitations"],
            json!([]),
            "nothing was stored"
        );
    }
}

#[tokio::test]
async fn each_field_that_does_not_match_the_bearer_or_path_is_refused() {
    let People {
        app,
        owner,
        member,
        other,
        owners,
        members,
        ..
    } = people().await;
    let valid = owner.invitation(member.account_id(), PROJECT, 7);
    let mut cases: Vec<(&str, Invitation, (StatusCode, &str))> = Vec::new();

    let mut other_sender = valid.clone();
    other_sender.from = other.account_id();
    owner.sign_invitation(&mut other_sender);
    cases.push(("from another account", other_sender, INVALID));
    let mut other_device = valid.clone();
    other_device.device = DeviceId::from_bytes([12; 16]);
    owner.sign_invitation(&mut other_device);
    cases.push(("a device that is not the bearer's", other_device, INVALID));
    let mut by_member = valid.clone();
    by_member.device = DeviceId::from_bytes(member.device_id);
    member.sign_invitation(&mut by_member);
    cases.push(("a device of another account", by_member, INVALID));
    let mut bad_signature = valid.clone();
    bad_signature.sig = other.invitation(member.account_id(), PROJECT, 7).sig;
    cases.push(("a signature by another key", bad_signature, INVALID));
    let mut altered = valid.clone();
    altered.stream = StreamId::from_bytes([9; 32]);
    cases.push(("a field other than the one signed", altered, INVALID));
    let mut to_self = owner.invitation(owner.account_id(), PROJECT, 7);
    owner.sign_invitation(&mut to_self);
    cases.push(("to its own sender", to_self, INVALID));
    let mut other_version = valid.clone();
    other_version.v = 2;
    cases.push((
        "another version",
        other_version,
        (StatusCode::BAD_REQUEST, "unsupported_version"),
    ));

    for (case, invitation, expected) in cases {
        let response = call(
            &app,
            "POST",
            &mailbox_uri(invitation.to),
            Some(json!(invitation)),
            Some(&owners),
        )
        .await;
        assert_eq!(refused(&response), expected, "{case}");
    }
    let response = call(
        &app,
        "POST",
        &mailbox_uri(other.account_id()),
        Some(json!(valid)),
        Some(&owners),
    )
    .await;
    assert_eq!(
        refused(&response),
        INVALID,
        "to another account than the path"
    );
    let mut unknown_field = json!(valid);
    unknown_field["extra"] = json!(1);
    let response = call(
        &app,
        "POST",
        &mailbox_uri(member.account_id()),
        Some(unknown_field),
        Some(&owners),
    )
    .await;
    assert_eq!(refused(&response), INVALID, "an unknown field");
    let mut short = json!(valid);
    short["kem_ct"] = json!("AAAA");
    let response = call(
        &app,
        "POST",
        &mailbox_uri(member.account_id()),
        Some(short),
        Some(&owners),
    )
    .await;
    assert_eq!(
        refused(&response),
        INVALID,
        "an X-Wing kem_ct of the wrong length"
    );
    let response = call(
        &app,
        "POST",
        "/v1/accounts/xyz/mailbox",
        Some(json!(valid)),
        Some(&owners),
    )
    .await;
    assert_eq!(refused(&response), INVALID, "a malformed account");
    assert_eq!(
        list(&app, &members, "").await.1["invitations"],
        json!([]),
        "nothing was stored"
    );
}

#[tokio::test]
async fn an_id_held_for_another_sender_never_matches() {
    let People {
        app,
        owner,
        member,
        stranger,
        owners,
        members,
        strangers,
        ..
    } = people().await;
    let strangers_project = StreamId::from_bytes([201; 32]);
    share(&app, &strangers, &stranger, strangers_project, &[&member]).await;
    let ours = owner.invitation(member.account_id(), PROJECT, 7);
    assert_eq!(
        post_invitation(&app, &owners, &ours).await.0,
        StatusCode::OK
    );

    let theirs = stranger.invitation(member.account_id(), strangers_project, 7);
    assert_eq!(
        refused(&post_invitation(&app, &strangers, &theirs).await),
        CONFLICT
    );
    assert_eq!(
        list(&app, &members, "").await.1["invitations"],
        json!([ours]),
        "neither returned nor replaced"
    );
    let fresh = stranger.invitation(member.account_id(), strangers_project, 8);
    assert_eq!(
        post_invitation(&app, &strangers, &fresh).await,
        (StatusCode::OK, json!(fresh))
    );
}

#[tokio::test]
async fn mailbox_posts_are_limited_in_rate_and_number() {
    let People {
        app,
        owner,
        member,
        other,
        owners,
        ..
    } = people_with(Config {
        sharing_limits: SharingLimits {
            mailbox_posts_per_hour: 4,
            max_invitations: 1,
            ..SharingLimits::default()
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let first = owner.invitation(member.account_id(), PROJECT, 1);

    assert_eq!(
        post_invitation(&app, &owners, &first).await.0,
        StatusCode::OK
    );
    assert_eq!(
        post_invitation(&app, &owners, &first).await.0,
        StatusCode::OK,
        "posted again"
    );
    assert_eq!(
        refused(
            &post_invitation(
                &app,
                &owners,
                &owner.invitation(other.account_id(), PROJECT, 2)
            )
            .await
        ),
        QUOTA,
        "one invitation at most"
    );
    assert_eq!(
        post_invitation(
            &app,
            &owners,
            &owner.invitation(member.account_id(), PROJECT, 3)
        )
        .await
        .0,
        StatusCode::OK,
        "a replacement needs no room"
    );
    assert_eq!(
        refused(&post_invitation(&app, &owners, &first).await),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
}

#[tokio::test]
async fn invitations_count_against_the_senders_stored_bytes() {
    // Entry 1 counts 173 bytes, each member's entry 205, and an invitation
    // with this filler 1297: ID, alg, device, kem_ct, 64 of ciphertext, sig.
    let rosters = 173 + 2 * 205;
    let People {
        app,
        owner,
        member,
        other,
        owners,
        members,
        ..
    } = people_with(Config {
        quota: Quota {
            max_bytes: rosters + 1297,
            max_ops_per_hour: 100,
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;

    assert_eq!(
        post_invitation(
            &app,
            &owners,
            &owner.invitation(member.account_id(), PROJECT, 1)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        refused(
            &post_invitation(
                &app,
                &owners,
                &owner.invitation(other.account_id(), PROJECT, 2)
            )
            .await
        ),
        QUOTA
    );
    assert_eq!(delete(&app, &members, &id(1)).await.0, StatusCode::OK);
    assert_eq!(
        post_invitation(
            &app,
            &owners,
            &owner.invitation(other.account_id(), PROJECT, 2)
        )
        .await
        .0,
        StatusCode::OK,
        "the recipient's deletion released the bytes"
    );
}

#[tokio::test]
async fn oversized_invitations_are_refused_before_parsing() {
    let People {
        app,
        owner,
        member,
        owners,
        ..
    } = people().await;
    let body = format!(
        "{}{}",
        json!(owner.invitation(member.account_id(), PROJECT, 1)),
        " ".repeat(16 * 1024)
    );
    let response = call_text(
        &app,
        "POST",
        &mailbox_uri(member.account_id()),
        Some(body),
        Some(&owners),
    )
    .await;
    assert_eq!(
        refused(&response),
        (StatusCode::PAYLOAD_TOO_LARGE, "too_large")
    );
}
