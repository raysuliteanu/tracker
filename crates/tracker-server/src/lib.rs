//! The sync relay. It stores and serves encrypted envelopes, and depends on no
//! workspace crate but `tracker-proto`, so it cannot read task content. See
//! `docs/sync-wire-protocol.md`.

use axum::{
    Json, Router,
    http::{HeaderValue, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
};
use tracker_proto::{Error, ErrorCode};

mod postgres;
mod sqlite;
mod storage;

pub use postgres::PostgresStorage;
pub use sqlite::SqliteStorage;
pub use storage::{NewAccount, Registered, Storage, StorageError, StoredAccount, StreamPage};

pub fn router() -> Router {
    Router::new()
        .fallback(not_found)
        .layer(middleware::map_response(no_store))
}

async fn not_found() -> Response {
    error_response(StatusCode::NOT_FOUND, ErrorCode::NotFound)
}

fn error_response(status: StatusCode, code: ErrorCode) -> Response {
    (status, Json(Error { code, index: None })).into_response()
}

/// Protocol responses carry credentials and private records.
async fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
