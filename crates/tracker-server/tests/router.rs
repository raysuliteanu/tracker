#![allow(clippy::expect_used)]

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use tower::ServiceExt as _;
use tracker_proto::{Error, ErrorCode, from_json};

#[tokio::test]
async fn an_unknown_route_is_a_protocol_not_found_error() {
    let storage = tracker_server::SqliteStorage::open(":memory:")
        .await
        .expect("storage");
    let config = tracker_server::Config {
        origin: "https://relay.example".parse().expect("origin"),
        invite_required: false,
    };
    let response = tracker_server::router(storage, config)
        .oneshot(
            Request::get("/v1/nothing")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("router should answer");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(response.into_body(), 1024).await.expect("body");
    let error: Error = from_json(&body).expect("body should be a protocol error");
    assert_eq!((error.code, error.index), (ErrorCode::NotFound, None));
}
