//! Per-IP rate limits and per-account quotas over HTTP.

#![allow(clippy::expect_used)]

mod support;

use std::net::SocketAddr;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::connect_info::MockConnectInfo,
    http::{Request, StatusCode, header},
};
use serde_json::{Value, json};
use support::client::{Client, ORIGIN, app_with, call, code};
use tower::ServiceExt as _;
use tracker_proto::StreamId;
use tracker_server::{Config, Quota, RateLimits, SqliteStorage, router};

fn config(requests: u32, challenges: u32) -> Config {
    Config {
        rate_limits: RateLimits {
            requests_per_minute: requests,
            challenges_per_minute: challenges,
        },
        trusted_proxies: vec!["10.0.0.1".parse().expect("proxy")],
        ..Config::new(ORIGIN.parse().expect("origin"))
    }
}

/// The router as seen by a connection from `peer`.
async fn from_peer(config: Config, peer: &str) -> Router {
    let storage = SqliteStorage::open(":memory:").await.expect("storage");
    router(storage, config).layer(MockConnectInfo(
        format!("{peer}:4000").parse::<SocketAddr>().expect("peer"),
    ))
}

async fn get_info(
    app: &Router,
    forwarded_for: Option<&str>,
) -> (StatusCode, Option<String>, Value) {
    let mut request = Request::get("/v1/info");
    if let Some(client) = forwarded_for {
        request = request.header("x-forwarded-for", client);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let retry_after = response
        .headers()
        .get(header::RETRY_AFTER)
        .map(|value| value.to_str().expect("ASCII").to_owned());
    let body = to_bytes(response.into_body(), 4096).await.expect("body");
    (
        status,
        retry_after,
        serde_json::from_slice(&body).expect("JSON"),
    )
}

#[tokio::test]
async fn requests_over_the_rate_from_one_address_are_limited() {
    let app = from_peer(config(3, 100), "192.0.2.7").await;

    for _ in 0..3 {
        assert_eq!(get_info(&app, None).await.0, StatusCode::OK);
    }
    let (status, retry_after, body) = get_info(&app, None).await;

    assert_eq!(
        (status, code(&body)),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
    let seconds: u64 = retry_after.expect("Retry-After").parse().expect("seconds");
    assert!((1..=60).contains(&seconds), "{seconds}");
}

#[tokio::test]
async fn challenges_have_their_own_lower_rate() {
    let app = from_peer(config(100, 1), "192.0.2.7").await;
    let client = Client::new(1, 11);

    let (first, _) = call(
        &app,
        "POST",
        "/v1/challenges",
        Some(client.request("create")),
        None,
    )
    .await;
    let (second, body) = call(
        &app,
        "POST",
        "/v1/challenges",
        Some(client.request("create")),
        None,
    )
    .await;

    assert_eq!(first, StatusCode::OK);
    assert_eq!(
        (second, code(&body)),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
    assert_eq!(
        get_info(&app, None).await.0,
        StatusCode::OK,
        "other requests still pass"
    );
}

#[tokio::test]
async fn a_trusted_proxy_names_the_client() {
    let app = from_peer(config(1, 100), "10.0.0.1").await;

    assert_eq!(get_info(&app, Some("198.51.100.1")).await.0, StatusCode::OK);
    assert_eq!(get_info(&app, Some("198.51.100.2")).await.0, StatusCode::OK);
    // The proxy appends the address it saw, so the last one counts.
    assert_eq!(
        get_info(&app, Some("203.0.113.9, 198.51.100.1")).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn other_peers_cannot_choose_their_address() {
    let app = from_peer(config(1, 100), "192.0.2.7").await;

    assert_eq!(get_info(&app, Some("198.51.100.1")).await.0, StatusCode::OK);
    assert_eq!(
        get_info(&app, Some("198.51.100.2")).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn a_push_over_the_accounts_quota_is_refused() {
    let (app, _) = app_with(Config {
        quota: Quota {
            max_bytes: 100,
            max_ops_per_hour: 100,
        },
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await;
    let client = Client::new(1, 11);
    client.create(&app, None).await;
    let token = client.session(&app).await;
    let stream = StreamId::from_bytes([200; 32]);
    let push = |ops: &[u8]| {
        let envelopes: Vec<_> = ops
            .iter()
            .map(|&op| client.envelope(stream, op, 1))
            .collect();
        json!({ "envelopes": envelopes })
    };
    let uri = format!("/v1/streams/{stream}/ops");

    let (status, _) = call(&app, "POST", &uri, Some(push(&[1, 2])), Some(&token)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(&app, "POST", &uri, Some(push(&[3])), Some(&token)).await;
    assert_eq!(
        (status, code(&body)),
        (StatusCode::FORBIDDEN, "quota_exceeded")
    );
}
