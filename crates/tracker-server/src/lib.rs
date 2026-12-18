//! The sync relay. It stores and serves encrypted envelopes, and depends on no
//! workspace crate but `tracker-proto`, so it cannot read task content. See
//! `docs/sync-wire-protocol.md`.

use axum::{
    Json, Router,
    http::{HeaderValue, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use tracker_proto::{Error, ErrorCode};

mod api;
mod postgres;
mod sqlite;
mod storage;

pub use api::Config;
pub use postgres::PostgresStorage;
pub use sqlite::SqliteStorage;
pub use storage::{
    ChallengeUse, IssuedChallenge, NewAccount, NewSession, Registered, Storage, StorageError,
    StoredAccount, StreamPage,
};

/// The relay's routes, serving `storage` as `config` describes.
pub fn router<S: Storage + Clone + 'static>(storage: S, config: Config) -> Router {
    let state = api::AppState {
        storage,
        config: std::sync::Arc::new(config),
    };
    Router::new()
        .route("/v1/challenges", post(api::issue_challenge::<S>))
        .route("/v1/accounts", post(api::create_account::<S>))
        .route(
            "/v1/devices",
            post(api::join_device::<S>).get(api::devices::<S>),
        )
        .route("/v1/devices/{device}", get(api::device::<S>))
        .route("/v1/sessions", post(api::create_session::<S>))
        .fallback(not_found)
        .with_state(state)
        .layer(middleware::map_response(no_store))
}

async fn not_found() -> Response {
    error_response(StatusCode::NOT_FOUND, ErrorCode::NotFound)
}

pub(crate) fn error_response(status: StatusCode, code: ErrorCode) -> Response {
    (status, Json(Error { code, index: None })).into_response()
}

/// Protocol responses carry credentials and private records.
async fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
