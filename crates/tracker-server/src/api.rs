//! Enrollment, sessions and devices (docs/sync-wire-protocol.md, "Enrollment
//! and sessions").

use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use tracker_proto::{
    Account, Action, AuthProof, Challenge, ChallengeRequest, ChallengeResponse, CreateAccount,
    Device, DeviceId, DeviceList, ErrorCode, JoinDevice, Origin, Session, SessionRequest,
    SessionToken, StreamId, SyncAccountId, device_certificate_frame, from_json,
};

use crate::storage::{
    ChallengeUse, IssuedChallenge, NewAccount, NewSession, Storage, StorageError,
};

const CHALLENGE_SECONDS: u64 = 60;
const SESSION_SECONDS: u64 = 15 * 60;
const DEFAULT_PAGE: u32 = 100;
const MAX_PAGE: u32 = 256;

/// How this relay is deployed.
#[derive(Debug, Clone)]
pub struct Config {
    /// The public origin that proofs are bound to, from the deployment, never
    /// from a request.
    pub origin: Origin,
    /// Hosted relays require an invite code to create an account; self-hosted
    /// ones usually do not.
    pub invite_required: bool,
}

#[derive(Clone)]
pub(crate) struct AppState<S> {
    pub storage: S,
    pub config: std::sync::Arc<Config>,
}

/// A protocol error response. Its body names only the error code.
pub(crate) struct ApiError(StatusCode, ErrorCode);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        crate::error_response(self.0, self.1)
    }
}

impl From<StorageError> for ApiError {
    fn from(error: StorageError) -> Self {
        match error {
            StorageError::IdentityConflict => {
                Self(StatusCode::CONFLICT, ErrorCode::IdentityConflict)
            }
            StorageError::NotFound => not_found(),
            StorageError::InvalidChallenge => invalid_proof(),
            StorageError::InvalidInvite => Self(StatusCode::FORBIDDEN, ErrorCode::InvalidInvite),
            StorageError::HeadChanged => Self(StatusCode::CONFLICT, ErrorCode::HeadChanged),
            StorageError::SequenceExhausted => {
                Self(StatusCode::CONFLICT, ErrorCode::SequenceExhausted)
            }
            StorageError::DuplicateOpId { .. } => invalid_request(),
            StorageError::Backend(message) => {
                // The detail stays in the server's log, never in a response.
                eprintln!("storage error: {message}");
                unavailable()
            }
        }
    }
}

fn invalid_request() -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, ErrorCode::InvalidRequest)
}

fn invalid_proof() -> ApiError {
    ApiError(StatusCode::UNAUTHORIZED, ErrorCode::InvalidProof)
}

fn invalid_token() -> ApiError {
    ApiError(StatusCode::UNAUTHORIZED, ErrorCode::InvalidToken)
}

fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, ErrorCode::NotFound)
}

fn unavailable() -> ApiError {
    ApiError(StatusCode::SERVICE_UNAVAILABLE, ErrorCode::Unavailable)
}

fn parse<T: DeserializeOwned>(body: &Bytes) -> Result<T, ApiError> {
    from_json(body).map_err(|_| invalid_request())
}

fn now() -> Result<u64, ApiError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(|_| unavailable())
}

fn random<const N: usize>() -> Result<[u8; N], ApiError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| unavailable())?;
    Ok(bytes)
}

fn verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> Result<(), ApiError> {
    VerifyingKey::from_bytes(public)
        .and_then(|key| key.verify_strict(message, &Signature::from_bytes(signature)))
        .map_err(|_| invalid_proof())
}

/// Checks a proof against the stored challenge: right action, this relay's
/// origin, and the key of the original request.
async fn verified_request<S: Storage>(
    state: &AppState<S>,
    challenge: Challenge,
    action: Action,
    proof: &tracker_proto::Proof,
    now: u64,
) -> Result<ChallengeRequest, ApiError> {
    let request = state
        .storage
        .challenge(&challenge, now)
        .await?
        .ok_or_else(invalid_proof)?;
    if request.action != action {
        return Err(invalid_proof());
    }
    let frame = AuthProof {
        action,
        origin: &state.config.origin,
        account: request.account_id,
        device: request.device_id,
        device_key: request.device_key,
        challenge,
    }
    .frame();
    verify(request.device_key.as_bytes(), &frame, proof.as_bytes())?;
    Ok(request)
}

fn keyring_stream(account: &SyncAccountId) -> StreamId {
    StreamId::from_bytes(
        Sha256::new()
            .chain_update(b"tracker/v1/keyring-stream")
            .chain_update(account.as_bytes())
            .finalize()
            .into(),
    )
}

fn certified_device(
    account_key: &[u8; 32],
    request: &ChallengeRequest,
    certificate: tracker_proto::Certificate,
) -> Result<Device, ApiError> {
    let frame = device_certificate_frame(request.account_id, request.device_id, request.device_key);
    verify(account_key, &frame, certificate.as_bytes())?;
    Ok(Device {
        device_id: request.device_id,
        device_key: request.device_key,
        certificate,
    })
}

pub(crate) async fn issue_challenge<S: Storage>(
    State(state): State<AppState<S>>,
    body: Bytes,
) -> Result<Json<ChallengeResponse>, ApiError> {
    let request: ChallengeRequest = parse(&body)?;
    let now = now()?;
    let challenge = Challenge::from_bytes(random()?);
    // The response is the same whether or not the account or device exists.
    state
        .storage
        .put_challenge(
            &IssuedChallenge {
                challenge,
                request,
                expires_at: now + CHALLENGE_SECONDS,
            },
            now,
        )
        .await?;
    Ok(Json(ChallengeResponse {
        challenge,
        expires_in: CHALLENGE_SECONDS,
    }))
}

pub(crate) async fn create_account<S: Storage>(
    State(state): State<AppState<S>>,
    body: Bytes,
) -> Result<Json<Account>, ApiError> {
    let body: CreateAccount = parse(&body)?;
    let now = now()?;
    let request =
        verified_request(&state, body.challenge, Action::Create, &body.proof, now).await?;
    let account_id: [u8; 32] = Sha256::digest(body.account_key.as_bytes()).into();
    if account_id != *request.account_id.as_bytes() {
        return Err(invalid_proof());
    }
    let first_device = certified_device(body.account_key.as_bytes(), &request, body.certificate)?;
    let invite: Option<[u8; 32]> = if state.config.invite_required {
        let code = body
            .invite_code
            .ok_or(ApiError(StatusCode::FORBIDDEN, ErrorCode::InvalidInvite))?;
        Some(Sha256::digest(code.as_bytes()).into())
    } else {
        None
    };
    let keyring_stream = keyring_stream(&request.account_id);
    state
        .storage
        .create_account(
            &NewAccount {
                account_id: request.account_id,
                account_key: body.account_key,
                keyring_stream,
                first_device,
            },
            invite.as_ref(),
            &ChallengeUse {
                challenge: body.challenge,
                now,
            },
        )
        .await?;
    Ok(Json(Account {
        account_id: request.account_id,
        keyring_stream,
    }))
}

pub(crate) async fn join_device<S: Storage>(
    State(state): State<AppState<S>>,
    body: Bytes,
) -> Result<Json<Account>, ApiError> {
    let body: JoinDevice = parse(&body)?;
    let now = now()?;
    let request = verified_request(&state, body.challenge, Action::Join, &body.proof, now).await?;
    let account = state
        .storage
        .account(&request.account_id)
        .await?
        .ok_or_else(not_found)?;
    let device = certified_device(account.account_key.as_bytes(), &request, body.certificate)?;
    state
        .storage
        .register_device(
            &request.account_id,
            &device,
            &ChallengeUse {
                challenge: body.challenge,
                now,
            },
        )
        .await?;
    Ok(Json(Account {
        account_id: request.account_id,
        keyring_stream: account.keyring_stream,
    }))
}

pub(crate) async fn create_session<S: Storage>(
    State(state): State<AppState<S>>,
    body: Bytes,
) -> Result<Json<Session>, ApiError> {
    let body: SessionRequest = parse(&body)?;
    let now = now()?;
    let request =
        verified_request(&state, body.challenge, Action::Session, &body.proof, now).await?;
    let enrolled = state
        .storage
        .device(&request.account_id, &request.device_id)
        .await?;
    if enrolled.is_none_or(|device| device.device_key != request.device_key) {
        return Err(invalid_proof());
    }
    let token = SessionToken::from_bytes(random()?);
    state
        .storage
        .create_session(
            &NewSession {
                token_digest: Sha256::digest(token.as_bytes()).into(),
                account: request.account_id,
                device: request.device_id,
                expires_at: now + SESSION_SECONDS,
            },
            &ChallengeUse {
                challenge: body.challenge,
                now,
            },
        )
        .await?;
    Ok(Json(Session {
        token,
        expires_in: SESSION_SECONDS,
    }))
}

/// The account of the request's bearer token.
async fn authenticate<S: Storage>(
    state: &AppState<S>,
    headers: &HeaderMap,
) -> Result<SyncAccountId, ApiError> {
    let token: SessionToken = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|token| token.parse().ok())
        .ok_or_else(invalid_token)?;
    let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    let (account, _) = state
        .storage
        .session(&digest, now()?)
        .await?
        .ok_or_else(invalid_token)?;
    Ok(account)
}

pub(crate) async fn device<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(device): Path<String>,
) -> Result<Json<Device>, ApiError> {
    let account = authenticate(&state, &headers).await?;
    let device: DeviceId = device.parse().map_err(|_| invalid_request())?;
    state
        .storage
        .device(&account, &device)
        .await?
        .map(Json)
        .ok_or_else(not_found)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Page {
    after: Option<String>,
    limit: Option<u32>,
}

pub(crate) async fn devices<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<DeviceList>, ApiError> {
    let account = authenticate(&state, &headers).await?;
    let Query(page) = query.map_err(|_| invalid_request())?;
    let limit = page.limit.unwrap_or(DEFAULT_PAGE);
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(invalid_request());
    }
    let after: Option<DeviceId> = page
        .after
        .map(|after| after.parse())
        .transpose()
        .map_err(|_| invalid_request())?;
    // One more than the page shows whether another page follows.
    let mut devices = state
        .storage
        .list_devices(&account, after.as_ref(), limit + 1)
        .await?;
    let next_after = if devices.len() > limit as usize {
        devices.truncate(limit as usize);
        devices.last().map(|device| device.device_id)
    } else {
        None
    };
    Ok(Json(DeviceList {
        devices,
        next_after,
    }))
}
