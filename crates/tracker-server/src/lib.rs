//! The sync relay. It stores and serves encrypted envelopes, and depends on no
//! workspace crate but `tracker-proto`, so it cannot read task content. See
//! `docs/sync-wire-protocol.md`.

use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::{HeaderValue, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use tracker_proto::{Error, ErrorCode};

mod api;
mod limits;
mod logging;
mod postgres;
mod settings;
mod sqlite;
mod storage;

pub use api::Config;
pub use limits::{RateLimits, SharingLimits};
pub use logging::{LogDetail, LogFormat, LogSettings, init as init_logging};
pub use postgres::PostgresStorage;
pub use settings::{Command, Database, ProxyNetwork, Settings, USAGE, wants_help};
pub use sqlite::SqliteStorage;
pub use storage::{
    ChallengeUse, Charge, DeviceListPage, IssuedChallenge, KeyUpdateQuota, ListStanding,
    MailboxQuota, NewAccount, NewSession, Quota, Registered, RemovalCheck, RosterPage, RosterQuota,
    Storage, StorageError, StoredAccount, StreamPage,
};

/// The relay's routes, serving `storage` as `config` describes.
pub fn router<S: Storage + Clone + 'static>(storage: S, config: Config) -> Router {
    let body_limit =
        usize::try_from(config.max_batch_bytes.saturating_mul(2)).unwrap_or(usize::MAX) + 64 * 1024;
    let manifest_limit = api::max_cut_manifest_bytes(config.sharing_limits.max_cut_digests);
    let state = api::AppState {
        storage,
        config: std::sync::Arc::new(config),
        limiter: std::sync::Arc::default(),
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
        .route("/v1/info", get(api::info::<S>))
        .route("/v1/streams", get(api::streams::<S>))
        .route("/v1/streams/{stream}", get(api::pull::<S>))
        .route("/v1/streams/{stream}/ops", post(api::push::<S>))
        .route(
            "/v1/keys",
            put(api::put_key_bundle::<S>).layer(DefaultBodyLimit::max(api::MAX_KEY_BUNDLE_BYTES)),
        )
        .route("/v1/accounts/{account}/keys", get(api::key_bundle::<S>))
        .route(
            "/v1/accounts/{account}/devices",
            post(api::register_account_device::<S>)
                .layer(DefaultBodyLimit::max(api::MAX_DEVICE_RECORD_BYTES)),
        )
        .route(
            "/v1/accounts/{account}/devices/{device}",
            get(api::account_device::<S>),
        )
        .route(
            "/v1/accounts/{account}/streams/{stream}",
            get(api::shared_pull::<S>),
        )
        .route(
            "/v1/accounts/{account}/streams/{stream}/ops",
            post(api::shared_push::<S>),
        )
        .route(
            "/v1/accounts/{account}/streams/{stream}/roster",
            get(api::roster_pull::<S>)
                .post(api::roster_push::<S>)
                .layer(DefaultBodyLimit::max(api::MAX_ROSTER_PUSH_BYTES)),
        )
        .route(
            "/v1/accounts/{account}/mailbox",
            post(api::post_invitation::<S>).layer(DefaultBodyLimit::max(api::MAX_INVITATION_BYTES)),
        )
        .route("/v1/mailbox", get(api::mailbox::<S>))
        .route("/v1/mailbox/{id}", delete(api::delete_invitation::<S>))
        .route(
            "/v1/accounts/{account}/streams/{stream}/cuts/{epoch}",
            get(api::cut_page::<S>)
                .put(api::put_cut_manifest::<S>)
                .layer(DefaultBodyLimit::max(manifest_limit)),
        )
        .route(
            "/v1/accounts/{account}/key-updates",
            post(api::post_key_update::<S>).layer(DefaultBodyLimit::max(api::MAX_KEY_UPDATE_BYTES)),
        )
        .route("/v1/key-updates", get(api::key_updates::<S>))
        .route("/v1/key-updates/{id}", delete(api::delete_key_update::<S>))
        .route(
            "/v1/device-list",
            get(api::device_list_pull::<S>)
                .post(api::device_list_push::<S>)
                .layer(DefaultBodyLimit::max(api::MAX_DEVICE_LIST_PUSH_BYTES)),
        )
        .route(
            "/v1/accounts/{account}/device-list",
            get(api::account_device_list_pull::<S>)
                .post(api::account_device_list_push::<S>)
                .layer(DefaultBodyLimit::max(api::MAX_DEVICE_LIST_PUSH_BYTES)),
        )
        .route(
            "/v1/device-list/manifests/{device}",
            get(api::device_manifest_page::<S>)
                .put(api::put_device_manifest::<S>)
                .layer(DefaultBodyLimit::max(manifest_limit)),
        )
        .route(
            "/v1/accounts/{account}/streams/{stream}/device-cuts/{member}/{device}",
            get(api::device_cut_page::<S>)
                .put(api::put_device_cut_manifest::<S>)
                .layer(DefaultBodyLimit::max(manifest_limit)),
        )
        .fallback(not_found)
        // Room for a full batch as base64 JSON.
        .layer(DefaultBodyLimit::max(body_limit))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            limits::limit::<S>,
        ))
        // Outside the rate limit, so refused requests are logged too.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            logging::log_requests::<S>,
        ))
        .with_state(state)
        .layer(middleware::map_response(no_store))
}

async fn not_found() -> Response {
    error_response(StatusCode::NOT_FOUND, ErrorCode::NotFound, None)
}

pub(crate) fn error_response(
    status: StatusCode,
    code: ErrorCode,
    index: Option<usize>,
) -> Response {
    let error = Error {
        code,
        index: index.map(|index| index as u64),
    };
    let mut response = (status, Json(error)).into_response();
    // For the request's log line.
    response.extensions_mut().insert(code);
    response
}

/// Protocol responses carry credentials and private records.
async fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
