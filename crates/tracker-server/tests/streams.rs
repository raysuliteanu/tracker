//! Pushing and pulling stream entries over HTTP.

#![allow(clippy::expect_used)]

mod support;

use axum::{Router, http::StatusCode};
use serde_json::{Value, json};
use support::client::{Client, ORIGIN, app, app_with, call, code, keyring_stream};
use tracker_proto::{Envelope, StreamId, WireOpId};
use tracker_server::Config;

/// An account with one enrolled device and a session.
async fn enrolled(app: &Router) -> (Client, String) {
    let client = Client::new(1, 11);
    let (status, _) = client.create(app, None).await;
    assert_eq!(status, StatusCode::OK);
    let token = client.session(app).await;
    (client, token)
}

fn project() -> StreamId {
    StreamId::from_bytes([200; 32])
}

fn keyring(client: &Client) -> StreamId {
    keyring_stream(client.account_id()).parse().expect("stream")
}

async fn push(
    app: &Router,
    token: &str,
    stream: StreamId,
    envelopes: &[Envelope],
    if_head: Option<&str>,
) -> (StatusCode, Value) {
    let mut body = json!({ "envelopes": envelopes });
    if let Some(head) = if_head {
        body["if_head"] = json!(head);
    }
    call(
        app,
        "POST",
        &format!("/v1/streams/{stream}/ops"),
        Some(body),
        Some(token),
    )
    .await
}

async fn pull(app: &Router, token: &str, stream: StreamId, query: &str) -> (StatusCode, Value) {
    call(
        app,
        "GET",
        &format!("/v1/streams/{stream}?{query}"),
        None,
        Some(token),
    )
    .await
}

fn seqs(body: &Value) -> Vec<String> {
    body["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| entry["seq"].as_str().expect("seq").to_owned())
        .collect()
}

fn op(n: u8) -> String {
    WireOpId::from_bytes([n; 32]).to_string()
}

#[tokio::test]
async fn info_describes_the_relay() {
    let (app, _) = app(true).await;

    let (status, body) = call(&app, "GET", "/v1/info", None, None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "versions": [1],
            "invite_required": true,
            "max_ciphertext_bytes": 65536,
            "max_batch_envelopes": 256,
            "max_batch_bytes": 1048576,
        })
    );
}

#[tokio::test]
async fn info_reports_sharing_when_the_relay_serves_it() {
    let (app, _) = app_with(Config {
        sharing: true,
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;

    let (status, body) = call(&app, "GET", "/v1/info", None, None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sharing"], json!(true));
}

#[tokio::test]
async fn pushed_entries_are_pulled_after_a_cursor() {
    let (app, _) = app(false).await;
    let (client, token) = enrolled(&app).await;
    let batch: Vec<_> = (1..=3).map(|n| client.envelope(project(), n, 1)).collect();

    let (status, body) = push(&app, &token, project(), &batch, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(seqs(&body), ["1", "2", "3"]);

    let (status, all) = pull(&app, &token, project(), "after=0").await;
    assert_eq!(status, StatusCode::OK, "{all}");
    assert_eq!(
        (all["head"].clone(), seqs(&all)),
        (json!("3"), vec!["1".into(), "2".into(), "3".into()])
    );
    assert_eq!(
        all["entries"][0]["envelope"],
        serde_json::to_value(&batch[0]).expect("json")
    );

    let (_, rest) = pull(
        &app,
        &token,
        project(),
        &format!("after=2&after_op={}", op(2)),
    )
    .await;
    assert_eq!(seqs(&rest), ["3"]);
    let (_, page) = pull(&app, &token, project(), "after=0&limit=2").await;
    assert_eq!(seqs(&page), ["1", "2"]);
    let (_, empty) = pull(
        &app,
        &token,
        project(),
        &format!("after=3&after_op={}", op(3)),
    )
    .await;
    assert_eq!((empty["head"].clone(), seqs(&empty).len()), (json!("3"), 0));
}

#[tokio::test]
async fn a_retried_push_returns_the_original_entries() {
    let (app, _) = app(false).await;
    let (client, token) = enrolled(&app).await;
    let first = [
        client.envelope(project(), 1, 1),
        client.envelope(project(), 2, 1),
    ];
    let (_, original) = push(&app, &token, project(), &first, None).await;

    let (status, retried) = push(&app, &token, project(), &first, None).await;
    assert_eq!((status, retried.clone()), (StatusCode::OK, original));

    let mixed = [
        client.envelope(project(), 3, 1),
        client.envelope(project(), 1, 1),
    ];
    let (_, body) = push(&app, &token, project(), &mixed, None).await;
    assert_eq!(seqs(&body), ["3", "1"]);
}

#[tokio::test]
async fn an_invalid_envelope_rejects_the_whole_batch() {
    let (app, _) = app(false).await;
    let (client, token) = enrolled(&app).await;
    let other_device = Client::new(1, 12);
    other_device.join(&app).await;

    let mut bad_signature = client.envelope(project(), 2, 1);
    bad_signature.op_id = WireOpId::from_bytes([9; 32]);
    let mut wrong_stream = client.envelope(StreamId::from_bytes([7; 32]), 2, 1);
    wrong_stream.stream = project();
    let cases = [
        ("a signature over other bytes", bad_signature),
        (
            "an envelope for another stream",
            client.envelope(StreamId::from_bytes([7; 32]), 2, 1),
        ),
        ("a signature from another stream", wrong_stream),
        (
            "another device's envelope",
            other_device.envelope(project(), 2, 1),
        ),
        (
            "epoch 0 on a project stream",
            client.envelope(project(), 2, 0),
        ),
    ];
    for (case, envelope) in cases {
        let batch = [client.envelope(project(), 1, 1), envelope];
        let (status, body) = push(&app, &token, project(), &batch, None).await;
        assert_eq!(
            (status, code(&body), body["index"].clone()),
            (StatusCode::FORBIDDEN, "invalid_envelope", json!(1)),
            "{case}"
        );
    }
    let (status, _) = pull(&app, &token, project(), "after=0").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "nothing was stored");
}

#[tokio::test]
async fn an_unknown_envelope_version_is_unsupported() {
    let (app, _) = app(false).await;
    let (client, token) = enrolled(&app).await;
    let mut envelope = client.envelope(project(), 1, 1);
    envelope.v = 2;

    let (status, body) = push(&app, &token, project(), &[envelope], None).await;

    assert_eq!(
        (status, code(&body)),
        (StatusCode::BAD_REQUEST, "unsupported_version")
    );
}

#[tokio::test]
async fn a_keyring_push_is_one_envelope_at_an_expected_head() {
    let (app, _) = app(false).await;
    let (client, token) = enrolled(&app).await;
    let keyring = keyring(&client);
    let record = |n| client.envelope(keyring, n, 0);

    let (status, body) = push(&app, &token, keyring, &[record(1)], None).await;
    assert_eq!(
        (status, code(&body)),
        (StatusCode::BAD_REQUEST, "invalid_request"),
        "if_head is required"
    );
    let (status, body) = push(&app, &token, keyring, &[record(1), record(2)], Some("0")).await;
    assert_eq!(
        (status, code(&body)),
        (StatusCode::BAD_REQUEST, "invalid_request"),
        "one envelope"
    );
    let (status, body) = push(
        &app,
        &token,
        keyring,
        &[client.envelope(keyring, 1, 1)],
        Some("0"),
    )
    .await;
    assert_eq!(
        (status, code(&body)),
        (StatusCode::FORBIDDEN, "invalid_envelope"),
        "epoch 0 only"
    );

    let (status, body) = push(&app, &token, keyring, &[record(1)], Some("0")).await;
    assert_eq!(
        (status, seqs(&body)),
        (StatusCode::OK, vec!["1".to_owned()])
    );
    let (status, body) = push(&app, &token, keyring, &[record(2)], Some("0")).await;
    assert_eq!(
        (status, code(&body)),
        (StatusCode::CONFLICT, "head_changed")
    );

    let (status, body) = push(
        &app,
        &token,
        project(),
        &[client.envelope(project(), 1, 1)],
        Some("0"),
    )
    .await;
    assert_eq!(
        (status, code(&body)),
        (StatusCode::BAD_REQUEST, "invalid_request"),
        "if_head is for the keyring"
    );
}

#[tokio::test]
async fn pushes_over_the_relay_limits_are_too_large() {
    let (app, _) = app_with(Config {
        max_ciphertext_bytes: 40,
        max_batch_envelopes: 2,
        max_batch_bytes: 100,
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let (client, token) = enrolled(&app).await;
    let mut big = client.envelope(project(), 1, 1);
    big.ciphertext = vec![0; 41].try_into().expect("ciphertext");

    let (status, body) = push(&app, &token, project(), &[big], None).await;
    assert_eq!(
        (status, code(&body), body["index"].clone()),
        (StatusCode::PAYLOAD_TOO_LARGE, "too_large", json!(0))
    );
    let three: Vec<_> = (1..=3).map(|n| client.envelope(project(), n, 1)).collect();
    let (status, body) = push(&app, &token, project(), &three, None).await;
    assert_eq!(
        (status, code(&body)),
        (StatusCode::PAYLOAD_TOO_LARGE, "too_large")
    );
}

#[tokio::test]
async fn a_pull_page_stops_at_the_byte_limit_but_returns_one_entry() {
    let (app, _) = app_with(Config {
        max_batch_bytes: 100,
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let (client, token) = enrolled(&app).await;
    for n in 1..=3 {
        push(
            &app,
            &token,
            project(),
            &[client.envelope(project(), n, 1)],
            None,
        )
        .await;
    }

    let (_, page) = pull(&app, &token, project(), "after=0").await;

    // Each ciphertext is 40 bytes, so two fit in 100.
    assert_eq!(seqs(&page), ["1", "2"]);
}

#[tokio::test]
async fn a_cursor_must_match_the_stream() {
    let (app, _) = app(false).await;
    let (client, token) = enrolled(&app).await;
    push(
        &app,
        &token,
        project(),
        &[
            client.envelope(project(), 1, 1),
            client.envelope(project(), 2, 1),
        ],
        None,
    )
    .await;

    for (query, expected) in [
        (
            format!("after=3&after_op={}", op(3)),
            (StatusCode::CONFLICT, "invalid_cursor"),
        ),
        (
            format!("after=1&after_op={}", op(2)),
            (StatusCode::CONFLICT, "invalid_cursor"),
        ),
        (
            "after=1".to_owned(),
            (StatusCode::BAD_REQUEST, "invalid_request"),
        ),
        (
            format!("after=0&after_op={}", op(1)),
            (StatusCode::BAD_REQUEST, "invalid_request"),
        ),
        (
            "after=01".to_owned(),
            (StatusCode::BAD_REQUEST, "invalid_request"),
        ),
        ("".to_owned(), (StatusCode::BAD_REQUEST, "invalid_request")),
        (
            "after=0&limit=257".to_owned(),
            (StatusCode::BAD_REQUEST, "invalid_request"),
        ),
        (
            "after=0&other=1".to_owned(),
            (StatusCode::BAD_REQUEST, "invalid_request"),
        ),
    ] {
        let (status, body) = pull(&app, &token, project(), &query).await;
        assert_eq!((status, code(&body)), expected, "{query}");
    }
    let (status, body) = pull(&app, &token, StreamId::from_bytes([5; 32]), "after=0").await;
    assert_eq!((status, code(&body)), (StatusCode::NOT_FOUND, "not_found"));
}

#[tokio::test]
async fn streams_are_listed_for_the_tokens_account_only() {
    let (app, _) = app(false).await;
    let (client, token) = enrolled(&app).await;
    push(
        &app,
        &token,
        project(),
        &[client.envelope(project(), 1, 1)],
        None,
    )
    .await;
    let bob = Client::new(2, 21);
    bob.create(&app, None).await;
    let bob_token = bob.session(&app).await;
    let bob_stream = StreamId::from_bytes([1; 32]);
    push(
        &app,
        &bob_token,
        bob_stream,
        &[bob.envelope(bob_stream, 1, 1)],
        None,
    )
    .await;

    let (status, body) = call(&app, "GET", "/v1/streams", None, Some(&token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut expected = vec![keyring(&client).to_string(), project().to_string()];
    expected.sort();
    let ids: Vec<_> = body["streams"]
        .as_array()
        .expect("streams")
        .iter()
        .map(|stream| stream["id"].as_str().expect("id").to_owned())
        .collect();
    assert_eq!(ids, expected);
    assert_eq!(body["next_after"], Value::Null);

    let (_, first) = call(&app, "GET", "/v1/streams?limit=1", None, Some(&token)).await;
    assert_eq!(first["next_after"], json!(expected[0]));
    let project_entry = body["streams"]
        .as_array()
        .expect("streams")
        .iter()
        .find(|stream| stream["id"] == json!(project().to_string()))
        .expect("project");
    assert_eq!(
        project_entry,
        &json!({"id": project().to_string(), "head": "1", "head_op": op(1), "kind": "project"})
    );

    // Bob's stream is not visible, and pulling it looks like a missing stream.
    let (status, _) = pull(&app, &token, bob_stream, "after=0").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stream_routes_need_a_valid_token() {
    let (app, _) = app(false).await;
    let client = Client::new(1, 11);
    for (method, uri, body) in [
        ("GET", "/v1/streams".to_owned(), None),
        ("GET", format!("/v1/streams/{}?after=0", project()), None),
        (
            "POST",
            format!("/v1/streams/{}/ops", project()),
            Some(json!({"envelopes": [client.envelope(project(), 1, 1)]})),
        ),
    ] {
        let (status, body) = call(&app, method, &uri, body, None).await;
        assert_eq!(
            (status, code(&body)),
            (StatusCode::UNAUTHORIZED, "invalid_token"),
            "{uri}"
        );
    }
}
