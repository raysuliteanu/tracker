//! Enrollment, sessions, devices and streams (docs/sync-wire-protocol.md,
//! "Enrollment and sessions" and "Streams and sequences"), the sharing
//! routes for key bundles, devices of other accounts, rosters, members' pulls
//! of shared project streams and mailboxes ("Sharing"), and the routes of
//! removal: cut manifests and key updates ("Removing a member").

use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    Json,
    body::Bytes,
    extract::{
        Path, Query, State,
        rejection::{BytesRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use tracker_proto::{
    Account, AccountKey, Action, AuthProof, Challenge, ChallengeRequest, ChallengeResponse,
    CreateAccount, CutManifest, CutPage, Device, DeviceCutManifest, DeviceId, DeviceKey,
    DeviceList, DeviceListChain, DeviceListEntry, DeviceListKey, DeviceListPull, DeviceListPush,
    DeviceListRecord, DeviceListSignature, DeviceListSigners, DeviceManifest, DeviceRecord,
    DeviceState, DigestPage, EnvelopeDigest, ErrorCode, Info, InvalidDeviceListEntry,
    InvalidDeviceListRecord, InvalidRosterEntry, InvalidRosterRecord, Invitation, InvitationId,
    JoinDevice, KeyBundle, KeyUpdate, KeyUpdateId, KeyUpdates, Mailbox, ManifestHash,
    MembershipRange, Origin, Pull, Push, PushResult, RosterChain, RosterChange, RosterEntry,
    RosterPull, RosterPush, RosterRecord, RosterSignature, RosterSigners, Sequence, Session,
    SessionRequest, SessionToken, StreamId, StreamList, SyncAccountId, VERSION, WireOpId,
    device_certificate_frame, from_json,
};

use crate::{
    limits::{RateLimits, SharingLimits},
    storage::{
        ChallengeUse, Charge, IssuedChallenge, KeyUpdateQuota, ListStanding, MailboxQuota,
        NewAccount, NewSession, Quota, RemovalCheck, RosterQuota, Storage, StorageError,
    },
};

const CHALLENGE_SECONDS: u64 = 60;
const SESSION_SECONDS: u64 = 15 * 60;
const DEFAULT_PAGE: u32 = 100;
const MAX_PAGE: u32 = 256;

/// The largest `KeyBundle` body read, checked before parsing. The largest valid
/// bundle, eight keys of 4096 bytes as compact JSON, is about 44 KiB.
pub(crate) const MAX_KEY_BUNDLE_BYTES: usize = 48 * 1024;
/// The largest `DeviceRecord` body read, checked before parsing. A valid one
/// is about 200 bytes.
pub(crate) const MAX_DEVICE_RECORD_BYTES: usize = 1024;
/// The largest `RosterPush` body read, checked before parsing. A valid one,
/// with a record of the most bytes, is under 900 bytes.
pub(crate) const MAX_ROSTER_PUSH_BYTES: usize = 2 * 1024;
/// The largest `Invitation` body read, checked before parsing. A valid one with
/// an X-Wing encapsulation is about 2 KiB with one epoch key and 8 KiB with
/// about 190; a key encapsulation of another `alg` may take up to 5.5 KiB.
pub(crate) const MAX_INVITATION_BYTES: usize = 16 * 1024;
/// The largest `KeyUpdate` body read, checked before parsing. A valid one with
/// an X-Wing encapsulation is about 2 KiB; a key encapsulation of another
/// `alg` may take up to 5.5 KiB.
pub(crate) const MAX_KEY_UPDATE_BYTES: usize = 8 * 1024;
/// The largest `DeviceListPush` body read, checked before parsing. A valid
/// one, with a record of the most bytes, is under 700 bytes.
pub(crate) const MAX_DEVICE_LIST_PUSH_BYTES: usize = 2 * 1024;
/// The digests of a manifest returned in one page, at most and by default.
const MAX_CUT_PAGE: u32 = 16 * 1024;

/// The largest `CutManifest`, `DeviceManifest` or `DeviceCutManifest` body
/// read, checked before parsing: room for `max_cut_digests` digests of 43
/// base64url characters, quoted and separated.
pub(crate) fn max_cut_manifest_bytes(max_cut_digests: u64) -> usize {
    usize::try_from(max_cut_digests.saturating_mul(46))
        .unwrap_or(usize::MAX)
        .saturating_add(1024)
}

/// How this relay is deployed.
#[derive(Debug, Clone)]
pub struct Config {
    /// The public origin that proofs are bound to, from the deployment, never
    /// from a request.
    pub origin: Origin,
    /// Hosted relays require an invite code to create an account; self-hosted
    /// ones usually do not.
    pub invite_required: bool,
    /// The largest ciphertext the relay accepts. Raise it to admit large
    /// historical ops; never lower it below what is stored.
    pub max_ciphertext_bytes: u64,
    pub max_batch_envelopes: u64,
    /// The most ciphertext bytes in one push, and in one pull page.
    pub max_batch_bytes: u64,
    pub quota: Quota,
    pub rate_limits: RateLimits,
    pub sharing_limits: SharingLimits,
    /// Whether `Info` reports that the relay serves the sharing routes. The
    /// routes are served either way; a client sends no sharing request to a
    /// relay that does not report them. The relay's settings turn it on.
    /// `Config::new` leaves it off, so that a relay embedded in tests behaves
    /// as one from before sharing unless a test turns it on.
    pub sharing: bool,
    /// Whether `Info` reports, beside sharing, that the relay enforces the
    /// removal of members. The relay enforces it either way; `Config::new`
    /// leaves it off, so that a test can embed a relay from before removal.
    pub removal: bool,
    /// Whether `Info` reports that the relay keeps device lists, so that a
    /// device can be removed. The relay serves the device list routes, and
    /// refuses devices as an account's list says, either way; `Config::new`
    /// leaves it off, so that a test can embed a relay from before device
    /// lists.
    pub device_list: bool,
    /// How much personal metadata the logs keep.
    pub log_detail: crate::LogDetail,
    /// Proxies whose `X-Forwarded-For` header names the client. Trust no
    /// other source of client addresses.
    pub trusted_proxies: Vec<crate::ProxyNetwork>,
}

impl Config {
    /// A self-hosting configuration with the default limits.
    pub fn new(origin: Origin) -> Self {
        Self {
            origin,
            invite_required: false,
            max_ciphertext_bytes: 64 * 1024,
            max_batch_envelopes: 256,
            max_batch_bytes: 1024 * 1024,
            quota: Quota {
                max_bytes: 1024 * 1024 * 1024,
                max_ops_per_hour: 100_000,
            },
            log_detail: crate::LogDetail::Short,
            rate_limits: RateLimits {
                requests_per_minute: 600,
                challenges_per_minute: 20,
            },
            sharing_limits: SharingLimits::default(),
            sharing: false,
            removal: false,
            device_list: false,
            trusted_proxies: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct AppState<S> {
    pub storage: S,
    pub config: std::sync::Arc<Config>,
    pub limiter: std::sync::Arc<crate::limits::Limiter>,
}

/// A protocol error response. Its body names only the error code, and for a
/// push, the position of the envelope at fault.
pub(crate) struct ApiError(StatusCode, ErrorCode, Option<usize>);

impl ApiError {
    fn at(self, index: usize) -> Self {
        Self(self.0, self.1, Some(index))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        crate::error_response(self.0, self.1, self.2)
    }
}

impl From<StorageError> for ApiError {
    fn from(error: StorageError) -> Self {
        match error {
            StorageError::IdentityConflict => {
                crate::logging::record_reason("account or device exists with other keys");
                Self(StatusCode::CONFLICT, ErrorCode::IdentityConflict, None)
            }
            StorageError::NotFound => not_found(),
            StorageError::InvalidChallenge => {
                crate::logging::record_reason("challenge unknown, used or expired");
                invalid_proof()
            }
            StorageError::InvalidInvite => {
                Self(StatusCode::FORBIDDEN, ErrorCode::InvalidInvite, None)
            }
            StorageError::QuotaExceeded => {
                Self(StatusCode::FORBIDDEN, ErrorCode::QuotaExceeded, None)
            }
            StorageError::HeadChanged => Self(StatusCode::CONFLICT, ErrorCode::HeadChanged, None),
            StorageError::SequenceExhausted => {
                Self(StatusCode::CONFLICT, ErrorCode::SequenceExhausted, None)
            }
            StorageError::DuplicateOpId { index } => invalid_request().at(index),
            // Callers check the push again; one that kept losing ends here.
            StorageError::DeviceListChanged => {
                crate::logging::record_reason(
                    "the device list kept changing while a push was stored",
                );
                unavailable()
            }
            StorageError::Backend(message) => {
                // The detail stays in the server's log, never in a response.
                tracing::error!(error = %message, "storage error");
                crate::logging::record_reason("storage error");
                unavailable()
            }
        }
    }
}

fn invalid_request() -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, ErrorCode::InvalidRequest, None)
}

fn invalid_proof() -> ApiError {
    ApiError(StatusCode::UNAUTHORIZED, ErrorCode::InvalidProof, None)
}

fn invalid_token() -> ApiError {
    ApiError(StatusCode::UNAUTHORIZED, ErrorCode::InvalidToken, None)
}

fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, ErrorCode::NotFound, None)
}

fn unavailable() -> ApiError {
    ApiError(
        StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::Unavailable,
        None,
    )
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

/// Checks a signature; `reason` explains a failure in the log.
fn verify(
    public: &[u8; 32],
    message: &[u8],
    signature: &[u8; 64],
    reason: &'static str,
) -> Result<(), ApiError> {
    VerifyingKey::from_bytes(public)
        .and_then(|key| key.verify_strict(message, &Signature::from_bytes(signature)))
        .map_err(|_| {
            crate::logging::record_reason(reason);
            invalid_proof()
        })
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
        .ok_or_else(|| {
            crate::logging::record_reason("challenge unknown, used or expired");
            invalid_proof()
        })?;
    crate::logging::record_identity(
        request.account_id.as_bytes(),
        request.device_id.as_bytes(),
        state.config.log_detail,
    );
    if request.action != action {
        crate::logging::record_reason("challenge issued for another action");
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
    // The proof covers this relay's origin, so a client using another
    // address for the relay fails here.
    verify(
        request.device_key.as_bytes(),
        &frame,
        proof.as_bytes(),
        "proof signature does not verify; check that TRACKER_SERVER_ORIGIN matches the clients' --relay",
    )?;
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
    verify(
        account_key,
        &frame,
        certificate.as_bytes(),
        "device certificate does not verify against the account key",
    )?;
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
        crate::logging::record_reason("account key does not match the account ID");
        return Err(invalid_proof());
    }
    let first_device = certified_device(body.account_key.as_bytes(), &request, body.certificate)?;
    let invite: Option<[u8; 32]> = if state.config.invite_required {
        let code = body.invite_code.ok_or(ApiError(
            StatusCode::FORBIDDEN,
            ErrorCode::InvalidInvite,
            None,
        ))?;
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
    // A device that a device list enrolled has no certificate, and is still
    // issued a session.
    let enrolled = state
        .storage
        .device_key(&request.account_id, &request.device_id)
        .await?;
    if enrolled != Some(request.device_key) {
        crate::logging::record_reason("device is not enrolled, or its key changed");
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

/// Which devices of an account that has a device list a route serves
/// (docs/sync-wire-protocol.md, "What the relay refuses a device"). For an
/// account with no list, every route serves every enrolled device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Serves {
    /// Live devices only: every route but the two below.
    Live,
    /// Every device that the list has not removed or retired, so that one
    /// it does not hold can append its own entry: `POST /v1/device-list`.
    Unretired,
    /// Every enrolled device, so that a removed one can verify its removal
    /// and one that joined can find the head: `GET /v1/device-list`.
    Enrolled,
}

/// The refusal of a device that stands where it does on its account's list,
/// on a route that serves `serves`; `None` if the route serves it.
fn refusal(standing: ListStanding, serves: Serves) -> Option<(ErrorCode, &'static str)> {
    let removed = (
        ErrorCode::DeviceRemoved,
        "the account's device list removed or retired the bearer's device",
    );
    let not_listed = (
        ErrorCode::DeviceNotListed,
        "the account's device list does not hold the bearer's device",
    );
    match (standing, serves) {
        (ListStanding::NoList | ListStanding::Listed(DeviceState::Live), _)
        | (_, Serves::Enrolled)
        | (ListStanding::NotListed, Serves::Unretired) => None,
        (ListStanding::Listed(DeviceState::Retired | DeviceState::Removed), _) => Some(removed),
        (ListStanding::NotListed, Serves::Live) => Some(not_listed),
    }
}

/// The account and device of the request's bearer token, for a route that
/// serves only live devices of an account that has a device list.
async fn authenticate<S: Storage>(
    state: &AppState<S>,
    headers: &HeaderMap,
) -> Result<(SyncAccountId, DeviceId), ApiError> {
    authenticate_for(state, headers, Serves::Live).await
}

/// The account and device of the request's bearer token, if the route
/// serves the device.
async fn authenticate_for<S: Storage>(
    state: &AppState<S>,
    headers: &HeaderMap,
    serves: Serves,
) -> Result<(SyncAccountId, DeviceId), ApiError> {
    let (account, device) = bearer(state, headers).await?;
    let standing = state.storage.device_standing(&account, &device).await?;
    if let Some((code, reason)) = refusal(standing, serves) {
        crate::logging::record_reason(reason);
        return Err(ApiError(StatusCode::FORBIDDEN, code, None));
    }
    Ok((account, device))
}

/// The account and device of the request's bearer token.
async fn bearer<S: Storage>(
    state: &AppState<S>,
    headers: &HeaderMap,
) -> Result<(SyncAccountId, DeviceId), ApiError> {
    let token: SessionToken = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|token| token.parse().ok())
        .ok_or_else(|| {
            crate::logging::record_reason("missing or malformed bearer token");
            invalid_token()
        })?;
    let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    let (account, device) = state
        .storage
        .session(&digest, now()?)
        .await?
        .ok_or_else(|| {
            crate::logging::record_reason("session unknown or expired");
            invalid_token()
        })?;
    crate::logging::record_identity(
        account.as_bytes(),
        device.as_bytes(),
        state.config.log_detail,
    );
    Ok((account, device))
}

pub(crate) async fn device<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(device): Path<String>,
) -> Result<Json<Device>, ApiError> {
    let (account, _) = authenticate(&state, &headers).await?;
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
    let (account, _) = authenticate(&state, &headers).await?;
    let Query(page) = query.map_err(|_| invalid_request())?;
    let limit = page_limit(page.limit)?;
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

fn page_limit(limit: Option<u32>) -> Result<u32, ApiError> {
    let limit = limit.unwrap_or(DEFAULT_PAGE);
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(invalid_request());
    }
    Ok(limit)
}

fn invalid_envelope() -> ApiError {
    ApiError(StatusCode::FORBIDDEN, ErrorCode::InvalidEnvelope, None)
}

fn too_large() -> ApiError {
    ApiError(StatusCode::PAYLOAD_TOO_LARGE, ErrorCode::TooLarge, None)
}

fn invalid_cursor() -> ApiError {
    ApiError(StatusCode::CONFLICT, ErrorCode::InvalidCursor, None)
}

pub(crate) async fn info<S: Storage>(State(state): State<AppState<S>>) -> Json<Info> {
    let config = &state.config;
    let removal = config.sharing && config.removal;
    Json(Info {
        versions: vec![VERSION],
        invite_required: config.invite_required,
        max_ciphertext_bytes: config.max_ciphertext_bytes,
        max_batch_envelopes: config.max_batch_envelopes,
        max_batch_bytes: config.max_batch_bytes,
        sharing: config.sharing,
        removal,
        // The limit of a device manifest too.
        max_cut_digests: (removal || config.device_list)
            .then_some(config.sharing_limits.max_cut_digests),
        device_list: config.device_list,
    })
}

pub(crate) async fn streams<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<StreamList>, ApiError> {
    let (account, _) = authenticate(&state, &headers).await?;
    let Query(page) = query.map_err(|_| invalid_request())?;
    let limit = page_limit(page.limit)?;
    let after: Option<StreamId> = page
        .after
        .map(|after| after.parse())
        .transpose()
        .map_err(|_| invalid_request())?;
    let mut streams = state
        .storage
        .list_streams(&account, after.as_ref(), limit + 1)
        .await?;
    let next_after = if streams.len() > limit as usize {
        streams.truncate(limit as usize);
        streams.last().map(|stream| stream.id)
    } else {
        None
    };
    Ok(Json(StreamList {
        streams,
        next_after,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PullQuery {
    after: Option<String>,
    after_op: Option<String>,
    limit: Option<u32>,
}

pub(crate) async fn pull<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(stream): Path<String>,
    query: Result<Query<PullQuery>, QueryRejection>,
) -> Result<Json<Pull>, ApiError> {
    let (account, _) = authenticate(&state, &headers).await?;
    let stream: StreamId = stream.parse().map_err(|_| invalid_request())?;
    pull_stream(&state, &account, &stream, query).await
}

/// A member's pull of a shared project stream, addressed by its owner: as the
/// owner's own pull, for a bearer that is a current member. To anyone else,
/// a removed member included, the stream looks exactly like one that does
/// not exist.
pub(crate) async fn shared_pull<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path((owner, stream)): Path<(String, String)>,
    query: Result<Query<PullQuery>, QueryRejection>,
) -> Result<Json<Pull>, ApiError> {
    let (bearer, _) = authenticate(&state, &headers).await?;
    let owner: SyncAccountId = owner.parse().map_err(|_| invalid_request())?;
    let stream: StreamId = stream.parse().map_err(|_| invalid_request())?;
    on_roster(&state, &owner, &stream, &bearer).await?;
    pull_stream(&state, &owner, &stream, query).await
}

/// Refuses a bearer that is not a current member of `owner`'s project
/// `stream`, exactly as if neither the roster nor the stream existed.
async fn on_roster<S: Storage>(
    state: &AppState<S>,
    owner: &SyncAccountId,
    stream: &StreamId,
    bearer: &SyncAccountId,
) -> Result<(), ApiError> {
    if state
        .storage
        .is_current_member(owner, stream, bearer)
        .await?
    {
        return Ok(());
    }
    crate::logging::record_reason("no roster for the stream lists the bearer as a member");
    Err(not_found())
}

/// Entries of `account`'s `stream` after the query's cursor.
async fn pull_stream<S: Storage>(
    state: &AppState<S>,
    account: &SyncAccountId,
    stream: &StreamId,
    query: Result<Query<PullQuery>, QueryRejection>,
) -> Result<Json<Pull>, ApiError> {
    let (account, stream) = (*account, *stream);
    let Query(query) = query.map_err(|_| invalid_request())?;
    let after: Sequence = query
        .after
        .ok_or_else(invalid_request)?
        .parse()
        .map_err(|_| invalid_request())?;
    // The op at the cursor is required past the start, so a relay restored
    // from a backup cannot silently reuse the client's position.
    let after_op: Option<WireOpId> = match (after == Sequence::ZERO, query.after_op) {
        (true, None) => None,
        (false, Some(op)) => Some(op.parse().map_err(|_| invalid_request())?),
        _ => return Err(invalid_request()),
    };
    let limit = page_limit(query.limit)?;
    let page = state
        .storage
        .read(&account, &stream, after, limit)
        .await?
        .ok_or_else(not_found)?;
    if after > page.head {
        return Err(invalid_cursor());
    }
    if let Some(after_op) = after_op
        && state.storage.op_at(&account, &stream, after).await? != Some(after_op)
    {
        return Err(invalid_cursor());
    }
    // Stop at the byte limit, but always return one entry, even if the limit
    // was lowered after it was stored.
    let mut bytes = 0;
    let entries = page
        .entries
        .into_iter()
        .take_while(|entry| {
            bytes += entry.envelope.ciphertext.as_bytes().len() as u64;
            bytes <= state.config.max_batch_bytes
        })
        .collect::<Vec<_>>();
    let entries = if entries.is_empty() {
        state
            .storage
            .read(&account, &stream, after, 1)
            .await?
            .map(|page| page.entries)
            .unwrap_or_default()
    } else {
        entries
    };
    Ok(Json(Pull {
        head: page.head,
        entries,
    }))
}

pub(crate) async fn push<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(stream): Path<String>,
    body: Bytes,
) -> Result<Json<PushResult>, ApiError> {
    let (bearer, device) = authenticate(&state, &headers).await?;
    let stream: StreamId = stream.parse().map_err(|_| invalid_request())?;
    let push = checked_push(&state, &body)?;
    // The bearer's own stream: shared, if it has a roster.
    match state.storage.roster(&bearer, &stream).await? {
        Some(roster) => push_shared(&state, &bearer, roster, push).await,
        None => push_own(&state, &bearer, &device, &stream, push).await,
    }
    .map(Json)
}

/// A push to a shared project stream, addressed by its owner
/// (docs/sync-wire-protocol.md, "Shared project streams"). To a bearer that
/// is not a current member, the stream looks exactly like one that does not
/// exist.
pub(crate) async fn shared_push<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path((owner, stream)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<PushResult>, ApiError> {
    let (bearer, _) = authenticate(&state, &headers).await?;
    let owner: SyncAccountId = owner.parse().map_err(|_| invalid_request())?;
    let stream: StreamId = stream.parse().map_err(|_| invalid_request())?;
    let push = checked_push(&state, &body)?;
    let roster = member_roster(&state, &owner, &stream, &bearer).await?;
    push_shared(&state, &bearer, roster, push).await.map(Json)
}

/// The roster of `owner`'s project `stream`, for a bearer that it lists as a
/// current member; to anyone else, the stream does not exist.
async fn member_roster<S: Storage>(
    state: &AppState<S>,
    owner: &SyncAccountId,
    stream: &StreamId,
    bearer: &SyncAccountId,
) -> Result<RosterChain, ApiError> {
    state
        .storage
        .roster(owner, stream)
        .await?
        .filter(|roster| roster.is_current_member(bearer))
        .ok_or_else(|| {
            crate::logging::record_reason("no roster for the stream lists the bearer as a member");
            not_found()
        })
}

/// A push with each envelope's version, and the batch's sizes, checked: the
/// checks that do not depend on the stream.
fn checked_push<S>(state: &AppState<S>, body: &Bytes) -> Result<Push, ApiError> {
    let push: Push = parse(body)?;
    if let Some(index) = push
        .envelopes
        .iter()
        .position(|envelope| envelope.v != VERSION)
    {
        return Err(unsupported_version().at(index));
    }
    let config = &state.config;
    if push.envelopes.len() as u64 > config.max_batch_envelopes {
        return Err(too_large());
    }
    let sizes = push
        .envelopes
        .iter()
        .map(|envelope| envelope.ciphertext.as_bytes().len() as u64);
    if let Some(index) = sizes
        .clone()
        .position(|size| size > config.max_ciphertext_bytes)
    {
        return Err(too_large().at(index));
    }
    if sizes.sum::<u64>() > config.max_batch_bytes {
        return Err(too_large());
    }
    Ok(push)
}

/// A push to a stream that is not shared: every envelope is signed by the
/// bearer's own device ("Streams and sequences").
async fn push_own<S: Storage>(
    state: &AppState<S>,
    account: &SyncAccountId,
    device: &DeviceId,
    stream: &StreamId,
    push: Push,
) -> Result<PushResult, ApiError> {
    let (account, device, stream) = (*account, *device, *stream);
    let stored = state
        .storage
        .account(&account)
        .await?
        .ok_or_else(invalid_token)?;
    let keyring = stream == stored.keyring_stream;
    let shape_is_valid = if keyring {
        push.if_head.is_some() && push.envelopes.len() == 1
    } else {
        push.if_head.is_none()
    };
    if !shape_is_valid {
        return Err(invalid_request());
    }
    let signer = state
        .storage
        .device_key(&account, &device)
        .await?
        .ok_or_else(invalid_token)?;
    for (index, envelope) in push.envelopes.iter().enumerate() {
        let epoch_is_valid = (envelope.key_epoch == 0) == keyring;
        if envelope.stream != stream || envelope.device != device || !epoch_is_valid {
            return Err(invalid_envelope().at(index));
        }
        let header = envelope
            .header(account)
            .map_err(|_| invalid_envelope().at(index))?;
        verify(
            signer.as_bytes(),
            &header.signature_frame(&envelope.ciphertext),
            envelope.sig.as_bytes(),
            "envelope signature does not verify for its device",
        )
        .map_err(|_| invalid_envelope().at(index))?;
    }
    // Stored only while the list is the one that serves the bearer's device,
    // so that nothing it signs slips in after a removal that its manifest
    // does not list ("Push checks").
    for _ in 0..ROSTER_ATTEMPTS {
        let list = state.storage.device_list(&account).await?;
        let standing = list.as_ref().map_or(ListStanding::NoList, |list| {
            list.state(device)
                .map_or(ListStanding::NotListed, ListStanding::Listed)
        });
        if let Some((code, reason)) = refusal(standing, Serves::Live) {
            crate::logging::record_reason(reason);
            return Err(ApiError(StatusCode::FORBIDDEN, code, None));
        }
        let charge = Charge {
            pusher: account,
            quota: state.config.quota,
            max_stream_bytes: None,
            roster_head: None,
            device_list_head: Some(list.map_or(Sequence::ZERO, |list| list.head())),
        };
        match state
            .storage
            .append_charged(
                &account,
                &stream,
                &push.envelopes,
                push.if_head,
                charge,
                now()?,
            )
            .await
        {
            Err(StorageError::DeviceListChanged) => {}
            entries => return Ok(PushResult { entries: entries? }),
        }
    }
    Err(StorageError::DeviceListChanged.into())
}

/// How many times a push to a shared stream is checked against a roster that
/// changed while it was being stored, before the relay gives up.
const ROSTER_ATTEMPTS: usize = 3;

/// A push to a shared project stream by `bearer`, a current member, through
/// either route. If the roster changes before the push is stored, it is
/// checked again against the new one.
async fn push_shared<S: Storage>(
    state: &AppState<S>,
    bearer: &SyncAccountId,
    roster: RosterChain,
    push: Push,
) -> Result<PushResult, ApiError> {
    let mut roster = roster;
    for _ in 0..ROSTER_ATTEMPTS {
        if let Some(result) = push_checked(state, bearer, &roster, &push).await? {
            return Ok(result);
        }
        roster = member_roster(state, &roster.owner(), &roster.stream(), bearer).await?;
    }
    crate::logging::record_reason(
        "the roster or the owner's device list kept changing while the push was stored",
    );
    Err(unavailable())
}

/// A push to a shared project stream, checked against `roster`
/// (docs/sync-wire-protocol.md, "Shared project streams" and "Epoch checks
/// on a push"). In place of "matching signer and bearer device": each
/// envelope is signed by a device of some account that the roster has listed
/// (for an account with a device list, one its list has added, whatever its
/// state), at a key epoch within one of that account's membership ranges and
/// not above the roster epoch. So a member can return another member's
/// envelope unchanged, a removed one's included, which repair needs. An epoch
/// that a removal closed takes only what its cut's manifest lists, and
/// nothing before the cut. An account counts for a device that the roster
/// cut only if the device cut's manifest lists the envelope, and the owner
/// for a device its list removed only if the device manifest does ("Push
/// checks"). `None` if the roster or the owner's device list changed before
/// the push was stored.
async fn push_checked<S: Storage>(
    state: &AppState<S>,
    bearer: &SyncAccountId,
    roster: &RosterChain,
    push: &Push,
) -> Result<Option<PushResult>, ApiError> {
    let (owner, stream) = (roster.owner(), roster.stream());
    // A roster's stream is never a keyring, so a push to it has no head.
    if push.if_head.is_some() {
        return Err(invalid_request());
    }
    let roster_epoch = roster.epoch();
    // Epochs below that of entry 1 are from before sharing: no removal
    // closed them, and they need no cut.
    let first_shared = roster.accounts().first().map_or(0, |owner| owner.epoch);
    // Read once, and its head checked again when the push is stored.
    let owner_list = state.storage.device_list(&owner).await?;
    // The devices with each ID among the roster's accounts, with the
    // membership of each one's account.
    type Signers = Vec<(SyncAccountId, DeviceKey, Vec<MembershipRange>)>;
    let mut signers: std::collections::HashMap<DeviceId, Signers> =
        std::collections::HashMap::new();
    // The manifests of closed epochs, as stored.
    let mut manifests: std::collections::HashMap<u32, Option<Vec<EnvelopeDigest>>> =
        std::collections::HashMap::new();
    // The owner's device manifests, and the device cut manifests, as stored.
    let mut removed: std::collections::HashMap<DeviceId, Option<Vec<EnvelopeDigest>>> =
        std::collections::HashMap::new();
    let mut device_cuts: std::collections::HashMap<
        (SyncAccountId, DeviceId),
        Option<Vec<EnvelopeDigest>>,
    > = std::collections::HashMap::new();
    let listed = |digests: Option<&Option<Vec<EnvelopeDigest>>>, digest: &EnvelopeDigest| {
        digests
            .and_then(Option::as_ref)
            .is_some_and(|digests| digests.binary_search(digest).is_ok())
    };
    for (index, envelope) in push.envelopes.iter().enumerate() {
        if envelope.stream != stream {
            crate::logging::record_reason("envelope names another stream than the path");
            return Err(invalid_envelope().at(index));
        }
        let header = envelope
            .header(owner)
            .map_err(|_| invalid_envelope().at(index))?;
        let device = envelope.device;
        if let std::collections::hash_map::Entry::Vacant(slot) = signers.entry(device) {
            let devices = state
                .storage
                .roster_devices(&owner, &stream, &device)
                .await?
                .into_iter()
                .map(|(account, key)| (account, key, roster.membership(&account)))
                .collect();
            slot.insert(devices);
        }
        let epoch = envelope.key_epoch;
        let verifying: Vec<(SyncAccountId, Vec<MembershipRange>)> = signers
            .get(&device)
            .into_iter()
            .flatten()
            .filter(|(_, key, _)| crate::storage::signed_by(owner, envelope, key))
            .map(|(account, _, membership)| (*account, membership.clone()))
            .collect();
        if verifying.is_empty() {
            crate::logging::record_reason(
                "envelope is not signed by a device of an account on the roster",
            );
            return Err(invalid_envelope().at(index));
        }
        // An account counts as the signer unless a removal of the device
        // limits it to a manifest that does not list the envelope.
        let digest = header.digest(&envelope.ciphertext, &envelope.sig);
        let mut counting = Vec::new();
        for (account, membership) in verifying {
            if roster.device_cut(&account, device).is_some() {
                if let std::collections::hash_map::Entry::Vacant(slot) =
                    device_cuts.entry((account, device))
                {
                    slot.insert(
                        state
                            .storage
                            .device_cut_digests(&owner, &stream, &account, &device)
                            .await?,
                    );
                }
                if !listed(device_cuts.get(&(account, device)), &digest) {
                    continue;
                }
            }
            let removed_by_owner = account == owner
                && owner_list.as_ref().and_then(|list| list.state(device))
                    == Some(DeviceState::Removed);
            if removed_by_owner {
                if let std::collections::hash_map::Entry::Vacant(slot) = removed.entry(device) {
                    slot.insert(
                        state
                            .storage
                            .device_manifest_digests(&owner, &device)
                            .await?,
                    );
                }
                if !listed(removed.get(&device), &digest) {
                    continue;
                }
            }
            counting.push(membership);
        }
        if counting.is_empty() {
            crate::logging::record_reason(
                "envelope of a removed device is not in the manifest of its removal",
            );
            return Err(invalid_envelope().at(index));
        }
        // If several accounts count, the widest of their ranges applies;
        // clients decide the signer.
        let in_range = counting.iter().flatten().any(|range| range.contains(epoch));
        if !in_range || epoch > roster_epoch {
            crate::logging::record_reason(
                "envelope key epoch is outside its signer's membership or above the roster epoch",
            );
            return Err(invalid_envelope().at(index));
        }
        if epoch < roster_epoch && epoch >= first_shared {
            if roster.cut(epoch).is_none() {
                crate::logging::record_reason(
                    "envelope key epoch was closed by a removal and has no cut yet",
                );
                return Err(invalid_envelope().at(index));
            }
            if let std::collections::hash_map::Entry::Vacant(slot) = manifests.entry(epoch) {
                slot.insert(state.storage.cut_digests(&owner, &stream, epoch).await?);
            }
            if !listed(manifests.get(&epoch), &digest) {
                crate::logging::record_reason(
                    "envelope of a closed key epoch is not in its cut's manifest",
                );
                return Err(invalid_envelope().at(index));
            }
        }
    }
    let charge = Charge {
        pusher: *bearer,
        quota: state.config.quota,
        max_stream_bytes: Some(state.config.sharing_limits.max_project_bytes),
        roster_head: Some(roster.head()),
        device_list_head: Some(owner_list.map_or(Sequence::ZERO, |list| list.head())),
    };
    match state
        .storage
        .append_charged(&owner, &stream, &push.envelopes, None, charge, now()?)
        .await
    {
        Ok(entries) => Ok(Some(PushResult { entries })),
        // With no `if_head`, only the roster's head can have changed, or the
        // owner's device list.
        Err(StorageError::HeadChanged | StorageError::DeviceListChanged) => Ok(None),
        Err(error) => Err(refused(
            error,
            &[(
                StorageError::QuotaExceeded,
                "owner's stored bytes, project's bytes or bearer's new ops are used",
            )],
        )),
    }
}

/// A body read up to its route's limit. A longer one is `413 too_large`.
fn bounded(body: Result<Bytes, BytesRejection>) -> Result<Bytes, ApiError> {
    body.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            crate::logging::record_reason("body over the route's limit");
            too_large()
        } else {
            invalid_request()
        }
    })
}

/// Refuses a request about `account` from a bearer of another account that is
/// not a co-member, exactly as if `account` did not exist.
async fn in_scope<S: Storage>(
    state: &AppState<S>,
    bearer: &SyncAccountId,
    account: &SyncAccountId,
) -> Result<(), ApiError> {
    if bearer == account || state.storage.are_co_members(bearer, account).await? {
        return Ok(());
    }
    crate::logging::record_reason("account is neither the bearer's nor a co-member's");
    Err(not_found())
}

/// Converts a storage error, then records `reasons`' text for it, which is
/// more precise than the generic one.
fn refused(error: StorageError, reasons: &[(StorageError, &'static str)]) -> ApiError {
    let reason = reasons
        .iter()
        .find(|(known, _)| *known == error)
        .map(|(_, reason)| *reason);
    let refusal = ApiError::from(error);
    if let Some(reason) = reason {
        crate::logging::record_reason(reason);
    }
    refusal
}

fn invalid_bundle(reason: &'static str) -> ApiError {
    crate::logging::record_reason(reason);
    invalid_request()
}

pub(crate) async fn put_key_bundle<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<KeyBundle>, ApiError> {
    let (account, device) = authenticate(&state, &headers).await?;
    // Parsing checks the form of the keys and the length of each key whose
    // `alg` is known.
    let bundle: KeyBundle = parse(&bounded(body)?)?;
    let stored = state
        .storage
        .account(&account)
        .await?
        .ok_or_else(invalid_token)?;
    let enrolled = state
        .storage
        .device_key(&account, &device)
        .await?
        .ok_or_else(invalid_token)?;
    // The chain, in the order of "Account encryption key and key bundle" in
    // docs/sync-encryption.md, after the relay's own checks of whose it is.
    if bundle.account_id != account {
        return Err(invalid_bundle("key bundle names another account"));
    }
    if bundle.account_key.sync_account_id() != bundle.account_id
        || bundle.account_key != stored.account_key
    {
        return Err(invalid_bundle(
            "key bundle's account key is not the account's",
        ));
    }
    if bundle.device.device_id != device || bundle.device.device_key != enrolled {
        return Err(invalid_bundle("key bundle's device is not the bearer's"));
    }
    let certificate = device_certificate_frame(
        bundle.account_id,
        bundle.device.device_id,
        bundle.device.device_key,
    );
    verify(
        bundle.account_key.as_bytes(),
        &certificate,
        bundle.device.certificate.as_bytes(),
        "key bundle's device certificate does not verify",
    )
    .map_err(|_| invalid_request())?;
    verify(
        bundle.device.device_key.as_bytes(),
        &bundle.signature_frame(),
        bundle.sig.as_bytes(),
        "key bundle signature does not verify",
    )
    .map_err(|_| invalid_request())?;
    if !bundle
        .keys
        .as_slice()
        .iter()
        .any(|key| key.alg.public_key_length().is_some())
    {
        return Err(invalid_bundle("key bundle holds no key of a known alg"));
    }
    let held = state
        .storage
        .put_key_bundle(&bundle, state.config.quota)
        .await
        .map_err(|error| {
            refused(
                error,
                &[(
                    StorageError::IdentityConflict,
                    "key bundle neither extends nor is extended by the stored one",
                )],
            )
        })?;
    Ok(Json(held))
}

pub(crate) async fn key_bundle<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(account): Path<String>,
) -> Result<Json<KeyBundle>, Response> {
    let (bearer, _) = authenticate(&state, &headers)
        .await
        .map_err(IntoResponse::into_response)?;
    if let Err(wait) = state
        .limiter
        .key_bundle_fetch(bearer.as_bytes(), state.config.sharing_limits)
    {
        crate::logging::record_reason("key bundle fetches over the account's rate");
        return Err(crate::limits::rate_limited(wait));
    }
    let account: SyncAccountId = account
        .parse()
        .map_err(|_| invalid_request().into_response())?;
    // Any bearer may fetch any bundle: an invitation starts here.
    match state.storage.key_bundle(&account).await {
        Ok(Some(bundle)) => Ok(Json(bundle)),
        Ok(None) => Err(not_found().into_response()),
        Err(error) => Err(ApiError::from(error).into_response()),
    }
}

pub(crate) async fn account_device<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path((account, device)): Path<(String, String)>,
) -> Result<Json<Device>, ApiError> {
    let (bearer, _) = authenticate(&state, &headers).await?;
    let account: SyncAccountId = account.parse().map_err(|_| invalid_request())?;
    let device: DeviceId = device.parse().map_err(|_| invalid_request())?;
    may_look_up_devices(&state, &bearer, &account).await?;
    state
        .storage
        .device(&account, &device)
        .await?
        .map(Json)
        .ok_or_else(not_found)
}

/// Refuses a device lookup of `account` to a bearer that may not make one,
/// exactly as if `account` did not exist (docs/sync-wire-protocol.md,
/// "Access after a removal"). A removed member must still verify the
/// owner's signatures on the roster it may read; registering stays for
/// co-members.
async fn may_look_up_devices<S: Storage>(
    state: &AppState<S>,
    bearer: &SyncAccountId,
    account: &SyncAccountId,
) -> Result<(), ApiError> {
    let listed_by_owner =
        bearer != account && state.storage.owner_has_listed(account, bearer).await?;
    if !listed_by_owner {
        in_scope(state, bearer, account).await?;
    }
    Ok(())
}

pub(crate) async fn register_account_device<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(account): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Device>, Response> {
    let (bearer, _) = authenticate(&state, &headers)
        .await
        .map_err(IntoResponse::into_response)?;
    let account: SyncAccountId = account
        .parse()
        .map_err(|_| invalid_request().into_response())?;
    in_scope(&state, &bearer, &account)
        .await
        .map_err(IntoResponse::into_response)?;
    // Counted for the account the device joins and for the one registering
    // it, before the certificate is checked, so a flood of invalid records
    // is limited too.
    let accounts = if bearer == account {
        vec![account.as_bytes()]
    } else {
        vec![account.as_bytes(), bearer.as_bytes()]
    };
    if let Err(wait) = state
        .limiter
        .device_registration(&accounts, state.config.sharing_limits)
    {
        crate::logging::record_reason("device registrations over the account's rate");
        return Err(crate::limits::rate_limited(wait));
    }
    register_record(&state, &account, body)
        .await
        .map(Json)
        .map_err(IntoResponse::into_response)
}

/// Registers a device from its record, with no challenge: the certificate
/// proves it (docs/sync-wire-protocol.md, "Devices of other accounts").
async fn register_record<S: Storage>(
    state: &AppState<S>,
    account: &SyncAccountId,
    body: Result<Bytes, BytesRejection>,
) -> Result<Device, ApiError> {
    let DeviceRecord { device } = parse(&bounded(body)?)?;
    let stored = state
        .storage
        .account(account)
        .await?
        .ok_or_else(not_found)?;
    let frame = device_certificate_frame(*account, device.device_id, device.device_key);
    verify(
        stored.account_key.as_bytes(),
        &frame,
        device.certificate.as_bytes(),
        "device certificate does not verify against the account key",
    )
    .map_err(|_| invalid_request())?;
    state
        .storage
        .register_device_record(account, &device, state.config.sharing_limits.max_devices)
        .await
        .map_err(|error| {
            refused(
                error,
                &[
                    (
                        StorageError::IdentityConflict,
                        "device ID has another key, or the key is enrolled under another account",
                    ),
                    (StorageError::QuotaExceeded, "account has its most devices"),
                ],
            )
        })?;
    Ok(device)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RosterQuery {
    after: Option<String>,
    limit: Option<u32>,
}

/// A roster's entries after a cursor, for a bearer that it has ever listed,
/// so that a removed member's device can verify its own removal
/// (docs/sync-wire-protocol.md, "Roster" and "Access after a removal").
pub(crate) async fn roster_pull<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path((owner, stream)): Path<(String, String)>,
    query: Result<Query<RosterQuery>, QueryRejection>,
) -> Result<Json<RosterPull>, ApiError> {
    let (bearer, _) = authenticate(&state, &headers).await?;
    let owner: SyncAccountId = owner.parse().map_err(|_| invalid_request())?;
    let stream: StreamId = stream.parse().map_err(|_| invalid_request())?;
    if !state.storage.roster_lists(&owner, &stream, &bearer).await? {
        crate::logging::record_reason("no roster for the stream lists the bearer");
        return Err(not_found());
    }
    let Query(query) = query.map_err(|_| invalid_request())?;
    let after: Sequence = query
        .after
        .ok_or_else(invalid_request)?
        .parse()
        .map_err(|_| invalid_request())?;
    let limit = page_limit(query.limit)?;
    let page = state
        .storage
        .roster_page(&owner, &stream, after, limit)
        .await?
        .ok_or_else(not_found)?;
    if after > page.head {
        return Err(invalid_cursor());
    }
    Ok(Json(RosterPull {
        head: page.head,
        entries: page.entries,
    }))
}

/// The roster signer as the relay knows it: the device that the entry names,
/// enrolled under the owner's account, if its certificate verifies under the
/// owner's key.
struct EnrolledSigner(Option<Device>);

impl RosterSigners for EnrolledSigner {
    fn certified_key(
        &self,
        owner: SyncAccountId,
        owner_key: &AccountKey,
        device: DeviceId,
    ) -> Option<DeviceKey> {
        let enrolled = self
            .0
            .as_ref()
            .filter(|enrolled| enrolled.device_id == device)?;
        let frame = device_certificate_frame(owner, device, enrolled.device_key);
        VerifyingKey::from_bytes(owner_key.as_bytes())
            .and_then(|key| {
                key.verify_strict(
                    &frame,
                    &Signature::from_bytes(enrolled.certificate.as_bytes()),
                )
            })
            .ok()
            .map(|()| enrolled.device_key)
    }

    fn verifies(&self, key: &DeviceKey, message: &[u8], sig: &RosterSignature) -> bool {
        VerifyingKey::from_bytes(key.as_bytes())
            .and_then(|key| key.verify_strict(message, &Signature::from_bytes(sig.as_bytes())))
            .is_ok()
    }
}

/// The answer to an entry that cannot follow the roster, with the reason for
/// the log.
fn invalid_roster_entry(error: InvalidRosterEntry) -> ApiError {
    let reason = match error {
        InvalidRosterEntry::Version(_) => "roster entry of an unsupported version",
        InvalidRosterEntry::Record(InvalidRosterRecord::UnknownType(_)) => {
            "roster record of a type this relay does not know"
        }
        InvalidRosterEntry::OtherRoster => "roster entry names another owner or stream",
        InvalidRosterEntry::Index => "roster entry index is not the one after the head",
        InvalidRosterEntry::Prev => "roster entry prev is not the hash of the head entry",
        InvalidRosterEntry::Record(InvalidRosterRecord::Position) => {
            "roster owner record is not exactly at index 1"
        }
        InvalidRosterEntry::Record(InvalidRosterRecord::Length) => {
            "roster record has the wrong length for its type"
        }
        InvalidRosterEntry::Record(InvalidRosterRecord::AccountKey) => {
            "roster record's account key does not hash to its account"
        }
        InvalidRosterEntry::Record(InvalidRosterRecord::Epoch) => "roster record's epoch is 0",
        InvalidRosterEntry::Signer => {
            "roster entry is not signed by an enrolled device of the owner"
        }
        InvalidRosterEntry::Signature => "roster entry signature does not verify",
        InvalidRosterEntry::DuplicateAccount => "roster entry adds an account already on it",
        InvalidRosterEntry::DuplicatePerson => "roster entry adds a person ID already on it",
        InvalidRosterEntry::WrongEpoch => "roster entry epoch is not the roster epoch",
        InvalidRosterEntry::IdentityChanged => {
            "roster entry adds a removed account again with another key or person ID"
        }
        InvalidRosterEntry::RemovesOwner => "roster entry removes the owner",
        InvalidRosterEntry::NotCurrentMember => {
            "roster entry removes an account that is not a current member"
        }
        InvalidRosterEntry::WrongNewEpoch => {
            "roster removal's new epoch is not the roster epoch + 1"
        }
        InvalidRosterEntry::CutMissing => "roster entry is not the cut that a closed epoch needs",
        InvalidRosterEntry::NotClosed => "roster cut names an epoch that no removal closed",
        InvalidRosterEntry::CutRepeated => "roster cut names an epoch that already has one",
        InvalidRosterEntry::DeviceCutAccount => {
            "roster device cut names an account that is not the owner or listed"
        }
        InvalidRosterEntry::DeviceCutRepeated => {
            "roster device cut names an account and device that already have one"
        }
    };
    crate::logging::record_reason(reason);
    if error.is_unknown_type() || matches!(error, InvalidRosterEntry::Version(_)) {
        ApiError(StatusCode::BAD_REQUEST, ErrorCode::UnsupportedVersion, None)
    } else {
        invalid_request()
    }
}

/// Appends the next entry of a roster, or creates the roster with entry 1
/// (docs/sync-wire-protocol.md, "Roster").
pub(crate) async fn roster_push<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path((owner, stream)): Path<(String, String)>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<RosterEntry>, Response> {
    let (bearer, _) = authenticate(&state, &headers)
        .await
        .map_err(IntoResponse::into_response)?;
    append_roster_entry(&state, &bearer, &owner, &stream, body).await
}

async fn append_roster_entry<S: Storage>(
    state: &AppState<S>,
    bearer: &SyncAccountId,
    owner: &str,
    stream: &str,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<RosterEntry>, Response> {
    let refuse = IntoResponse::into_response;
    let owner: SyncAccountId = owner.parse().map_err(|_| refuse(invalid_request()))?;
    let stream: StreamId = stream.parse().map_err(|_| refuse(invalid_request()))?;
    let RosterPush {
        entry,
        if_head,
        returned,
    } = parse(&bounded(body).map_err(refuse)?).map_err(refuse)?;
    // A record that does not decode keeps its own answer below. Only the
    // body is read here, so the answer says nothing about the roster.
    if returned
        && matches!(
            entry.record(),
            Ok(record) if !matches!(record, RosterRecord::Cut { .. } | RosterRecord::DeviceCut { .. })
        )
    {
        crate::logging::record_reason(
            "roster push is returned with a record that is not a cut or device cut",
        );
        return Err(refuse(invalid_request()));
    }
    let check = if returned {
        RemovalCheck::Returned
    } else {
        RemovalCheck::EveryEnvelope
    };
    let storage = &state.storage;
    let Some(account) = storage
        .account(&owner)
        .await
        .map_err(|error| refuse(error.into()))?
    else {
        crate::logging::record_reason("no roster for the stream lists the bearer");
        return Err(refuse(not_found()));
    };
    let stored = storage
        .roster(&owner, &stream)
        .await
        .map_err(|error| refuse(error.into()))?;
    let exists = stored.is_some();
    let chain = stored.unwrap_or_else(|| RosterChain::new(owner, stream));
    let signer = storage
        .device(&owner, &entry.device)
        .await
        .map_err(|error| refuse(error.into()))?;
    let verdict = chain.verify_next(&entry, &EnrolledSigner(signer));
    let identical = storage
        .roster_entry(&owner, &stream, entry.index)
        .await
        .map_err(|error| refuse(error.into()))?
        .is_some_and(|stored| stored == entry);
    // The owner and the accounts the roster has listed, removed ones
    // included, may append: an entry proves itself. So may the account that
    // the entry adds, but only with an entry that proves itself, so that
    // no one else learns whether the roster exists.
    let adds_bearer = matches!(
        entry.record(),
        Ok(RosterRecord::Member { account_id, .. }) if account_id == *bearer
    );
    let in_scope = *bearer == owner
        || chain.account(bearer).is_some()
        || (adds_bearer && (identical || verdict.is_ok()));
    if !in_scope {
        crate::logging::record_reason("no roster for the stream lists the bearer");
        return Err(refuse(not_found()));
    }
    if identical {
        return Ok(Json(entry));
    }
    if !exists
        && let Err(wait) = state
            .limiter
            .roster_creation(bearer.as_bytes(), state.config.sharing_limits)
    {
        crate::logging::record_reason("roster creations over the account's rate");
        return Err(crate::limits::rate_limited(wait));
    }
    if entry.owner != owner || entry.stream != stream {
        crate::logging::record_reason("roster entry names another owner or stream than the path");
        return Err(refuse(invalid_request()));
    }
    if stream == account.keyring_stream {
        crate::logging::record_reason("a roster's stream is never a keyring stream");
        return Err(refuse(invalid_request()));
    }
    // Before the entry's own checks, so that the loser of a race is told to
    // refresh rather than that its index is wrong.
    if if_head != chain.head() {
        crate::logging::record_reason("roster head is not the one the append expected");
        return Err(refuse(ApiError(
            StatusCode::CONFLICT,
            ErrorCode::HeadChanged,
            None,
        )));
    }
    // The roster rules of a removal, a cut and a device cut are the chain's.
    // A cut's or device cut's manifest is checked by storage, in the
    // append's transaction, so that no push or manifest put falls between
    // the check and the cut.
    let change = verdict.map_err(|error| refuse(invalid_roster_entry(error)))?;
    let head_changed = match change {
        RosterChange::Cut(_) => {
            "roster head changed, or the cut's manifest is missing, differs from the cut, \
             or lacks an envelope of its epoch"
        }
        RosterChange::DeviceCut(_) => {
            "roster head changed, or the device cut's manifest is missing, differs from the \
             device cut, or lacks an envelope that the device signed"
        }
        RosterChange::Added(_) | RosterChange::Removed(_) => {
            "roster head is not the one the append expected"
        }
    };
    let limits = RosterQuota {
        quota: state.config.quota,
        max_rosters: state.config.sharing_limits.max_rosters,
    };
    let appended = storage
        .append_roster(&entry, check, limits)
        .await
        .map_err(|error| {
            refuse(refused(
                error,
                &[
                    (StorageError::HeadChanged, head_changed),
                    (
                        StorageError::QuotaExceeded,
                        "owner has its most rosters or stored bytes",
                    ),
                ],
            ))
        })?;
    Ok(Json(appended))
}

fn unsupported_version() -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, ErrorCode::UnsupportedVersion, None)
}

fn invalid_invitation(reason: &'static str) -> ApiError {
    crate::logging::record_reason(reason);
    invalid_request()
}

/// Leaves an invitation in an account's mailbox (docs/sync-wire-protocol.md,
/// "Mailbox").
pub(crate) async fn post_invitation<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(account): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Invitation>, Response> {
    let (bearer, device) = authenticate(&state, &headers)
        .await
        .map_err(IntoResponse::into_response)?;
    // Counted before any other check, so a flood of invalid or out-of-scope
    // posts is limited too, and a refusal says nothing about the recipient.
    if let Err(wait) = state
        .limiter
        .mailbox_post(bearer.as_bytes(), state.config.sharing_limits)
    {
        crate::logging::record_reason("mailbox posts over the account's rate");
        return Err(crate::limits::rate_limited(wait));
    }
    deliver(&state, &bearer, &device, &account, body)
        .await
        .map(Json)
        .map_err(IntoResponse::into_response)
}

async fn deliver<S: Storage>(
    state: &AppState<S>,
    bearer: &SyncAccountId,
    device: &DeviceId,
    account: &str,
    body: Result<Bytes, BytesRejection>,
) -> Result<Invitation, ApiError> {
    let recipient: SyncAccountId = account.parse().map_err(|_| invalid_request())?;
    // Parsing checks the length of a key encapsulation whose `alg` is known.
    let invitation: Invitation = parse(&bounded(body)?)?;
    let header = invitation.header().map_err(|_| {
        crate::logging::record_reason("invitation of an unsupported version");
        unsupported_version()
    })?;
    // These name only the bearer's own account and device, so they come
    // before the recipient is looked at.
    if invitation.to != recipient {
        return Err(invalid_invitation(
            "invitation's recipient is not the mailbox's account",
        ));
    }
    if invitation.from != *bearer {
        return Err(invalid_invitation(
            "invitation names a sender other than the bearer",
        ));
    }
    if invitation.device != *device {
        return Err(invalid_invitation(
            "invitation's device is not the bearer's",
        ));
    }
    if invitation.to == invitation.from {
        return Err(invalid_invitation("invitation to its own sender"));
    }
    let enrolled = state
        .storage
        .device_key(bearer, device)
        .await?
        .ok_or_else(invalid_token)?;
    verify(
        enrolled.as_bytes(),
        &header.signature_frame(&invitation.kem_ct, &invitation.ciphertext),
        invitation.sig.as_bytes(),
        "invitation signature does not verify",
    )
    .map_err(|_| invalid_request())?;
    // To a sender whose roster does not list the recipient as a current
    // member, the recipient's mailbox looks exactly like one that does not
    // exist.
    const OUT_OF_SCOPE: &str =
        "no roster of the bearer for the stream lists the recipient as a member";
    if !state
        .storage
        .is_current_member(bearer, &invitation.stream, &recipient)
        .await?
    {
        crate::logging::record_reason(OUT_OF_SCOPE);
        return Err(not_found());
    }
    let limits = MailboxQuota {
        quota: state.config.quota,
        max_invitations: state.config.sharing_limits.max_invitations,
    };
    state
        .storage
        .post_invitation(&invitation, limits)
        .await
        .map_err(|error| {
            refused(
                error,
                &[
                    (
                        StorageError::IdentityConflict,
                        "invitation ID is another invitation's in the mailbox",
                    ),
                    (
                        StorageError::QuotaExceeded,
                        "sender has its most invitations or stored bytes",
                    ),
                    (StorageError::NotFound, OUT_OF_SCOPE),
                ],
            )
        })
}

/// The bearer's own mailbox, in pages ordered by invitation ID.
pub(crate) async fn mailbox<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Mailbox>, ApiError> {
    let (account, _) = authenticate(&state, &headers).await?;
    let Query(page) = query.map_err(|_| invalid_request())?;
    let limit = page_limit(page.limit)?;
    let after: Option<InvitationId> = page
        .after
        .map(|after| after.parse())
        .transpose()
        .map_err(|_| invalid_request())?;
    let mut invitations = state
        .storage
        .mailbox(&account, after.as_ref(), limit + 1)
        .await?;
    let next_after = if invitations.len() > limit as usize {
        invitations.truncate(limit as usize);
        invitations.last().map(|invitation| invitation.id)
    } else {
        None
    };
    Ok(Json(Mailbox {
        invitations,
        next_after,
    }))
}

/// Removes an invitation from the bearer's own mailbox. An unknown ID succeeds.
pub(crate) async fn delete_invitation<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (account, _) = authenticate(&state, &headers).await?;
    let id: InvitationId = id.parse().map_err(|_| invalid_request())?;
    state.storage.delete_invitation(&account, &id).await?;
    Ok(Json(serde_json::json!({})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CutQuery {
    after: Option<String>,
    limit: Option<u32>,
}

/// A cut manifest's epoch, from the path: a positive number.
fn path_epoch(epoch: &str) -> Result<u32, ApiError> {
    epoch
        .parse()
        .ok()
        .filter(|epoch| *epoch > 0)
        .ok_or_else(invalid_request)
}

/// Stores the manifest of a closed epoch (docs/sync-wire-protocol.md, "Cut
/// manifests"): the owner's before its cut, which a later put replaces; once
/// the cut is stored, any current member's that equals it.
pub(crate) async fn put_cut_manifest<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path((owner, stream, epoch)): Path<(String, String, String)>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<serde_json::Value>, Response> {
    let (bearer, _) = authenticate(&state, &headers)
        .await
        .map_err(IntoResponse::into_response)?;
    // Counted before any other check, so a flood of invalid puts is limited
    // too.
    if let Err(wait) = state
        .limiter
        .manifest_put(bearer.as_bytes(), state.config.sharing_limits)
    {
        crate::logging::record_reason("manifest puts over the account's rate");
        return Err(crate::limits::rate_limited(wait));
    }
    store_manifest(&state, &bearer, &owner, &stream, &epoch, body)
        .await
        .map(|()| Json(serde_json::json!({})))
        .map_err(IntoResponse::into_response)
}

async fn store_manifest<S: Storage>(
    state: &AppState<S>,
    bearer: &SyncAccountId,
    owner: &str,
    stream: &str,
    epoch: &str,
    body: Result<Bytes, BytesRejection>,
) -> Result<(), ApiError> {
    let owner: SyncAccountId = owner.parse().map_err(|_| invalid_request())?;
    let stream: StreamId = stream.parse().map_err(|_| invalid_request())?;
    let epoch = path_epoch(epoch)?;
    // Parsing checks the order and the absence of repeats.
    let manifest: CutManifest = parse(&bounded(body)?)?;
    let hash = manifest.hash().map_err(|_| {
        crate::logging::record_reason("cut manifest of an unsupported version");
        unsupported_version()
    })?;
    if manifest.digests.len() as u64 > state.config.sharing_limits.max_cut_digests {
        crate::logging::record_reason("cut manifest holds more digests than the relay's limit");
        return Err(too_large());
    }
    if manifest.owner != owner || manifest.stream != stream || manifest.epoch != epoch {
        crate::logging::record_reason("cut manifest names another owner, stream or epoch");
        return Err(invalid_request());
    }
    // The owner may put one at any time; a current member only once the cut
    // is stored, to return one that a restored relay lost. To anyone else,
    // the roster does not exist.
    let roster = member_roster(state, &owner, &stream, bearer).await?;
    if *bearer != owner && roster.cut(epoch).is_none() {
        crate::logging::record_reason("a member puts a manifest only after its cut");
        return Err(not_found());
    }
    state
        .storage
        .put_cut_manifest(&manifest, hash, state.config.quota)
        .await
        .map_err(|error| {
            refused(
                error,
                &[
                    (
                        StorageError::IdentityConflict,
                        "cut manifest differs from the stored cut",
                    ),
                    (StorageError::QuotaExceeded, "owner's stored bytes are used"),
                ],
            )
        })
}

/// A page of a stored cut manifest, for a current member.
pub(crate) async fn cut_page<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path((owner, stream, epoch)): Path<(String, String, String)>,
    query: Result<Query<CutQuery>, QueryRejection>,
) -> Result<Json<CutPage>, ApiError> {
    let (bearer, _) = authenticate(&state, &headers).await?;
    let owner: SyncAccountId = owner.parse().map_err(|_| invalid_request())?;
    let stream: StreamId = stream.parse().map_err(|_| invalid_request())?;
    let epoch = path_epoch(&epoch)?;
    on_roster(&state, &owner, &stream, &bearer).await?;
    let Query(query) = query.map_err(|_| invalid_request())?;
    let after: u64 = query
        .after
        .ok_or_else(invalid_request)?
        .parse()
        .map_err(|_| invalid_request())?;
    let limit = query.limit.unwrap_or(MAX_CUT_PAGE);
    if !(1..=MAX_CUT_PAGE).contains(&limit) {
        return Err(invalid_request());
    }
    let (count, digests) = state
        .storage
        .cut_page(&owner, &stream, epoch, after, limit)
        .await?
        .ok_or_else(|| {
            crate::logging::record_reason("no manifest is stored for the epoch");
            not_found()
        })?;
    if after > count {
        return Err(invalid_cursor());
    }
    let received = after + digests.len() as u64;
    Ok(Json(CutPage {
        epoch,
        count,
        digests,
        next_after: (received < count).then_some(received),
    }))
}

/// Counts a manifest put against the bearer's rate, before any other check,
/// so a flood of invalid puts is limited too. Device manifests and device
/// cut manifests share the bucket of cut manifests.
fn limit_manifest_put<S>(state: &AppState<S>, bearer: &SyncAccountId) -> Result<(), Response> {
    state
        .limiter
        .manifest_put(bearer.as_bytes(), state.config.sharing_limits)
        .map_err(|wait| {
            crate::logging::record_reason("manifest puts over the account's rate");
            crate::limits::rate_limited(wait)
        })
}

/// A device manifest or device cut manifest from a body, checked as a cut
/// manifest is: the order and the absence of repeats by parsing, then the
/// version and the relay's limit.
fn parsed_manifest<T: DeserializeOwned>(
    state_limit: u64,
    body: Result<Bytes, BytesRejection>,
    hash: impl FnOnce(&T) -> Option<(usize, ManifestHash)>,
) -> Result<(T, ManifestHash), ApiError> {
    let manifest: T = parse(&bounded(body)?)?;
    let Some((count, hash)) = hash(&manifest) else {
        crate::logging::record_reason("manifest of an unsupported version");
        return Err(unsupported_version());
    };
    if count as u64 > state_limit {
        crate::logging::record_reason("manifest holds more digests than the relay's limit");
        return Err(too_large());
    }
    Ok((manifest, hash))
}

/// The query of a manifest page: `after`, and a limit up to
/// [`MAX_CUT_PAGE`].
fn digest_query(query: Result<Query<CutQuery>, QueryRejection>) -> Result<(u64, u32), ApiError> {
    let Query(query) = query.map_err(|_| invalid_request())?;
    let after: u64 = query
        .after
        .ok_or_else(invalid_request)?
        .parse()
        .map_err(|_| invalid_request())?;
    let limit = query.limit.unwrap_or(MAX_CUT_PAGE);
    if !(1..=MAX_CUT_PAGE).contains(&limit) {
        return Err(invalid_request());
    }
    Ok((after, limit))
}

/// A page of a stored manifest read after `after`, or `404` if none is
/// stored.
fn digest_page(
    after: u64,
    page: Option<(u64, Vec<EnvelopeDigest>)>,
) -> Result<Json<DigestPage>, ApiError> {
    let (count, digests) = page.ok_or_else(|| {
        crate::logging::record_reason("no manifest is stored for the device");
        not_found()
    })?;
    if after > count {
        return Err(invalid_cursor());
    }
    let received = after + digests.len() as u64;
    Ok(Json(DigestPage {
        count,
        digests,
        next_after: (received < count).then_some(received),
    }))
}

/// Stores a device manifest of the bearer's account
/// (docs/sync-wire-protocol.md, "Manifests"): replaced by a later put until
/// the list removes the device, and immutable after.
pub(crate) async fn put_device_manifest<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(device): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<serde_json::Value>, Response> {
    let (bearer, _) = authenticate(&state, &headers)
        .await
        .map_err(IntoResponse::into_response)?;
    limit_manifest_put(&state, &bearer)?;
    store_device_manifest(&state, &bearer, &device, body)
        .await
        .map(|()| Json(serde_json::json!({})))
        .map_err(IntoResponse::into_response)
}

async fn store_device_manifest<S: Storage>(
    state: &AppState<S>,
    bearer: &SyncAccountId,
    device: &str,
    body: Result<Bytes, BytesRejection>,
) -> Result<(), ApiError> {
    let device: DeviceId = device.parse().map_err(|_| invalid_request())?;
    let (manifest, hash) = parsed_manifest(
        state.config.sharing_limits.max_cut_digests,
        body,
        |manifest: &DeviceManifest| Some((manifest.digests.len(), manifest.hash().ok()?)),
    )?;
    if manifest.account != *bearer || manifest.device != device {
        crate::logging::record_reason(
            "device manifest names another account than the bearer's or another device",
        );
        return Err(invalid_request());
    }
    state
        .storage
        .put_device_manifest(&manifest, hash, state.config.quota)
        .await
        .map_err(|error| {
            refused(
                error,
                &[
                    (
                        StorageError::IdentityConflict,
                        "device manifest differs from the stored removal",
                    ),
                    (
                        StorageError::QuotaExceeded,
                        "account's stored bytes are used",
                    ),
                ],
            )
        })
}

/// A page of a device manifest of the bearer's account.
pub(crate) async fn device_manifest_page<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(device): Path<String>,
    query: Result<Query<CutQuery>, QueryRejection>,
) -> Result<Json<DigestPage>, ApiError> {
    let (bearer, _) = authenticate(&state, &headers).await?;
    let device: DeviceId = device.parse().map_err(|_| invalid_request())?;
    let (after, limit) = digest_query(query)?;
    let page = state
        .storage
        .device_manifest_page(&bearer, &device, after, limit)
        .await?;
    digest_page(after, page)
}

/// The path of a device cut manifest: owner, stream, account and device.
fn device_cut_path(
    (owner, stream, account, device): &(String, String, String, String),
) -> Result<(SyncAccountId, StreamId, SyncAccountId, DeviceId), ApiError> {
    Ok((
        owner.parse().map_err(|_| invalid_request())?,
        stream.parse().map_err(|_| invalid_request())?,
        account.parse().map_err(|_| invalid_request())?,
        device.parse().map_err(|_| invalid_request())?,
    ))
}

/// Stores a device cut manifest, as a cut manifest is stored, with the
/// roster's device cut in place of the cut ("Manifests").
pub(crate) async fn put_device_cut_manifest<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(path): Path<(String, String, String, String)>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<serde_json::Value>, Response> {
    let (bearer, _) = authenticate(&state, &headers)
        .await
        .map_err(IntoResponse::into_response)?;
    limit_manifest_put(&state, &bearer)?;
    store_device_cut_manifest(&state, &bearer, &path, body)
        .await
        .map(|()| Json(serde_json::json!({})))
        .map_err(IntoResponse::into_response)
}

async fn store_device_cut_manifest<S: Storage>(
    state: &AppState<S>,
    bearer: &SyncAccountId,
    path: &(String, String, String, String),
    body: Result<Bytes, BytesRejection>,
) -> Result<(), ApiError> {
    let (owner, stream, account, device) = device_cut_path(path)?;
    let (manifest, hash) = parsed_manifest(
        state.config.sharing_limits.max_cut_digests,
        body,
        |manifest: &DeviceCutManifest| Some((manifest.digests.len(), manifest.hash().ok()?)),
    )?;
    if manifest.owner != owner
        || manifest.stream != stream
        || manifest.account != account
        || manifest.device != device
    {
        crate::logging::record_reason(
            "device cut manifest names another owner, stream, account or device",
        );
        return Err(invalid_request());
    }
    // The owner may put one at any time; a current member only once the
    // device cut is stored. To anyone else, the roster does not exist.
    let roster = member_roster(state, &owner, &stream, bearer).await?;
    if *bearer != owner && roster.device_cut(&account, device).is_none() {
        crate::logging::record_reason("a member puts a device cut manifest only after its cut");
        return Err(not_found());
    }
    state
        .storage
        .put_device_cut_manifest(&manifest, hash, state.config.quota)
        .await
        .map_err(|error| {
            refused(
                error,
                &[
                    (
                        StorageError::IdentityConflict,
                        "device cut manifest differs from the stored device cut",
                    ),
                    (StorageError::QuotaExceeded, "owner's stored bytes are used"),
                ],
            )
        })
}

/// A page of a device cut manifest, for a current member.
pub(crate) async fn device_cut_page<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(path): Path<(String, String, String, String)>,
    query: Result<Query<CutQuery>, QueryRejection>,
) -> Result<Json<DigestPage>, ApiError> {
    let (bearer, _) = authenticate(&state, &headers).await?;
    let (owner, stream, account, device) = device_cut_path(&path)?;
    on_roster(&state, &owner, &stream, &bearer).await?;
    let (after, limit) = digest_query(query)?;
    let page = state
        .storage
        .device_cut_page(&owner, &stream, &account, &device, after, limit)
        .await?;
    digest_page(after, page)
}

/// Leaves a key update for a current member (docs/sync-wire-protocol.md,
/// "Key updates").
pub(crate) async fn post_key_update<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(account): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<KeyUpdate>, Response> {
    let (bearer, device) = authenticate(&state, &headers)
        .await
        .map_err(IntoResponse::into_response)?;
    // Counted before any other check, as for a mailbox post.
    if let Err(wait) = state
        .limiter
        .key_update_post(bearer.as_bytes(), state.config.sharing_limits)
    {
        crate::logging::record_reason("key update posts over the account's rate");
        return Err(crate::limits::rate_limited(wait));
    }
    deliver_key_update(&state, &bearer, &device, &account, body)
        .await
        .map(Json)
        .map_err(IntoResponse::into_response)
}

async fn deliver_key_update<S: Storage>(
    state: &AppState<S>,
    bearer: &SyncAccountId,
    device: &DeviceId,
    account: &str,
    body: Result<Bytes, BytesRejection>,
) -> Result<KeyUpdate, ApiError> {
    let recipient: SyncAccountId = account.parse().map_err(|_| invalid_request())?;
    // Parsing checks the length of a key encapsulation whose `alg` is known.
    let update: KeyUpdate = parse(&bounded(body)?)?;
    let header = update.header().map_err(|_| {
        crate::logging::record_reason("key update of an unsupported version");
        unsupported_version()
    })?;
    // These name only the bearer's own account and device, so they come
    // before the recipient is looked at.
    if update.to != recipient {
        return Err(invalid_invitation(
            "key update's recipient is not the path's account",
        ));
    }
    if update.from != *bearer {
        return Err(invalid_invitation(
            "key update names a sender other than the bearer",
        ));
    }
    if update.device != *device {
        return Err(invalid_invitation(
            "key update's device is not the bearer's",
        ));
    }
    let enrolled = state
        .storage
        .device_key(bearer, device)
        .await?
        .ok_or_else(invalid_token)?;
    verify(
        enrolled.as_bytes(),
        &header.signature_frame(&update.kem_ct, &update.ciphertext),
        update.sig.as_bytes(),
        "key update signature does not verify",
    )
    .map_err(|_| invalid_request())?;
    // To a sender whose roster does not list the recipient as a current
    // member, the recipient looks exactly like one that does not exist.
    const OUT_OF_SCOPE: &str =
        "no roster of the bearer for the stream lists the recipient as a member";
    let roster = state
        .storage
        .roster(bearer, &update.stream)
        .await?
        .filter(|roster| roster.is_current_member(&recipient))
        .ok_or_else(|| {
            crate::logging::record_reason(OUT_OF_SCOPE);
            not_found()
        })?;
    if u64::from(update.epoch) > u64::from(roster.epoch()) + 1 {
        return Err(invalid_invitation(
            "key update's epoch is above the roster epoch + 1",
        ));
    }
    let limits = KeyUpdateQuota {
        quota: state.config.quota,
        max_key_updates: state.config.sharing_limits.max_key_updates,
    };
    state
        .storage
        .post_key_update(&update, limits)
        .await
        .map_err(|error| {
            refused(
                error,
                &[
                    (
                        StorageError::IdentityConflict,
                        "key update ID is another key update's for the recipient",
                    ),
                    (
                        StorageError::QuotaExceeded,
                        "sender has its most key updates or stored bytes",
                    ),
                    (StorageError::NotFound, OUT_OF_SCOPE),
                ],
            )
        })
}

/// The bearer's own key updates, in pages ordered by ID.
pub(crate) async fn key_updates<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<KeyUpdates>, ApiError> {
    let (account, _) = authenticate(&state, &headers).await?;
    let Query(page) = query.map_err(|_| invalid_request())?;
    let limit = page_limit(page.limit)?;
    let after: Option<KeyUpdateId> = page
        .after
        .map(|after| after.parse())
        .transpose()
        .map_err(|_| invalid_request())?;
    let mut updates = state
        .storage
        .key_updates(&account, after.as_ref(), limit + 1)
        .await?;
    let next_after = if updates.len() > limit as usize {
        updates.truncate(limit as usize);
        updates.last().map(|update| update.id)
    } else {
        None
    };
    Ok(Json(KeyUpdates {
        updates,
        next_after,
    }))
}

/// Removes one of the bearer's own key updates. An unknown ID succeeds.
pub(crate) async fn delete_key_update<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (account, _) = authenticate(&state, &headers).await?;
    let id: KeyUpdateId = id.parse().map_err(|_| invalid_request())?;
    state.storage.delete_key_update(&account, &id).await?;
    Ok(Json(serde_json::json!({})))
}

/// The bearer's own account's device list, for any of its enrolled devices,
/// so that a removed one can verify its removal and one that joined can find
/// the head (docs/sync-wire-protocol.md, "Routes for device removal").
pub(crate) async fn device_list_pull<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    query: Result<Query<RosterQuery>, QueryRejection>,
) -> Result<Json<DeviceListPull>, ApiError> {
    let (account, _) = authenticate_for(&state, &headers, Serves::Enrolled).await?;
    device_list_page(&state, &account, query).await.map(Json)
}

/// Another account's device list, for a bearer that may look up its devices.
pub(crate) async fn account_device_list_pull<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(account): Path<String>,
    query: Result<Query<RosterQuery>, QueryRejection>,
) -> Result<Json<DeviceListPull>, ApiError> {
    let (bearer, _) = authenticate(&state, &headers).await?;
    let account: SyncAccountId = account.parse().map_err(|_| invalid_request())?;
    may_look_up_devices(&state, &bearer, &account).await?;
    device_list_page(&state, &account, query).await.map(Json)
}

/// A device list's entries after a cursor, as a roster pull. An account with
/// no list answers as for a missing roster.
async fn device_list_page<S: Storage>(
    state: &AppState<S>,
    account: &SyncAccountId,
    query: Result<Query<RosterQuery>, QueryRejection>,
) -> Result<DeviceListPull, ApiError> {
    let Query(query) = query.map_err(|_| invalid_request())?;
    let after: Sequence = query
        .after
        .ok_or_else(invalid_request)?
        .parse()
        .map_err(|_| invalid_request())?;
    let limit = page_limit(query.limit)?;
    let page = state
        .storage
        .device_list_page(account, after, limit)
        .await?
        .ok_or_else(|| {
            crate::logging::record_reason("the account has no device list");
            not_found()
        })?;
    if after > page.head {
        return Err(invalid_cursor());
    }
    Ok(DeviceListPull {
        head: page.head,
        entries: page.entries,
    })
}

/// Appends to the bearer's own account's device list, for a device that the
/// list has not removed or retired: one that it does not hold may append its
/// own entry.
pub(crate) async fn device_list_push<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<DeviceListEntry>, Response> {
    let (account, _) = authenticate_for(&state, &headers, Serves::Unretired)
        .await
        .map_err(IntoResponse::into_response)?;
    limit_device_list_append(&state, &account)?;
    append_device_list_entry(&state, &account, body)
        .await
        .map(Json)
        .map_err(IntoResponse::into_response)
}

/// Appends to another account's device list, for a bearer that may look up
/// its devices: the entry proves itself, which lets a co-member return
/// entries that a restored relay lost.
pub(crate) async fn account_device_list_push<S: Storage>(
    State(state): State<AppState<S>>,
    headers: HeaderMap,
    Path(account): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<DeviceListEntry>, Response> {
    let (bearer, _) = authenticate(&state, &headers)
        .await
        .map_err(IntoResponse::into_response)?;
    limit_device_list_append(&state, &bearer)?;
    let refuse = IntoResponse::into_response;
    let account: SyncAccountId = account.parse().map_err(|_| refuse(invalid_request()))?;
    may_look_up_devices(&state, &bearer, &account)
        .await
        .map_err(refuse)?;
    append_device_list_entry(&state, &account, body)
        .await
        .map(Json)
        .map_err(refuse)
}

/// Counts a device list append for the bearer's account, before any other
/// check, so that a flood of invalid ones is limited too.
fn limit_device_list_append<S>(
    state: &AppState<S>,
    bearer: &SyncAccountId,
) -> Result<(), Response> {
    state
        .limiter
        .device_list_append(bearer.as_bytes(), state.config.sharing_limits)
        .map_err(|wait| {
            crate::logging::record_reason("device list appends over the account's rate");
            crate::limits::rate_limited(wait)
        })
}

/// The device list signer as the relay checks it: a strict Ed25519
/// signature under the key that the record's type names.
struct Ed25519Signers;

impl DeviceListSigners for Ed25519Signers {
    fn verifies(&self, key: &DeviceListKey, message: &[u8], sig: &DeviceListSignature) -> bool {
        VerifyingKey::from_bytes(key.as_bytes())
            .and_then(|key| key.verify_strict(message, &Signature::from_bytes(sig.as_bytes())))
            .is_ok()
    }
}

/// The answer to an entry that cannot follow the device list, with the
/// reason for the log.
fn invalid_device_list_entry(error: InvalidDeviceListEntry) -> ApiError {
    let reason = match error {
        InvalidDeviceListEntry::Version(_) => "device list entry of an unsupported version",
        InvalidDeviceListEntry::Record(InvalidDeviceListRecord::UnknownType(_)) => {
            "device list record of a type this relay does not know"
        }
        InvalidDeviceListEntry::OtherAccount => "device list entry names another account",
        InvalidDeviceListEntry::Index => "device list entry index is not the one after the head",
        InvalidDeviceListEntry::Prev => "device list entry prev is not the hash of the head entry",
        InvalidDeviceListEntry::Record(InvalidDeviceListRecord::Length) => {
            "device list record has the wrong length for its type"
        }
        InvalidDeviceListEntry::Record(InvalidDeviceListRecord::Position) => {
            "device list entry 1 does not add a device"
        }
        InvalidDeviceListEntry::Signature => {
            "device list entry signature does not verify under the key its type names"
        }
        InvalidDeviceListEntry::NotListed => "device list entry names a device the list lacks",
        InvalidDeviceListEntry::DeviceListed => {
            "device list entry adds a device ID the list already holds"
        }
        InvalidDeviceListEntry::KeyListed => {
            "device list entry adds a device key the list already holds"
        }
        InvalidDeviceListEntry::AlreadyRemoved => {
            "device list entry names a device the list removed"
        }
        InvalidDeviceListEntry::AlreadyRetired => {
            "device list entry retires a device that already retired"
        }
        InvalidDeviceListEntry::Generation => {
            "device list entry's generation is not the last one + 1"
        }
    };
    crate::logging::record_reason(reason);
    if error.is_unknown_type() || matches!(error, InvalidDeviceListEntry::Version(_)) {
        unsupported_version()
    } else {
        invalid_request()
    }
}

/// Appends the next entry of `account`'s device list, or creates the list
/// with entry 1 (docs/sync-wire-protocol.md, "Device list checks"). The
/// caller has checked that the bearer may append to it.
async fn append_device_list_entry<S: Storage>(
    state: &AppState<S>,
    account: &SyncAccountId,
    body: Result<Bytes, BytesRejection>,
) -> Result<DeviceListEntry, ApiError> {
    let DeviceListPush {
        entry,
        if_head,
        returned,
    } = parse(&bounded(body)?)?;
    // A record that does not decode keeps its own answer below.
    if returned
        && matches!(entry.record(), Ok(record) if !matches!(record, DeviceListRecord::Remove { .. }))
    {
        crate::logging::record_reason(
            "device list push is returned with a record that is not a removal",
        );
        return Err(invalid_request());
    }
    let check = if returned {
        RemovalCheck::Returned
    } else {
        RemovalCheck::EveryEnvelope
    };
    let storage = &state.storage;
    let stored = storage.account(account).await?.ok_or_else(not_found)?;
    if storage
        .device_list_entry(account, entry.index)
        .await?
        .is_some_and(|stored| stored == entry)
    {
        return Ok(entry);
    }
    if entry.account != *account {
        crate::logging::record_reason("device list entry names another account than the path");
        return Err(invalid_request());
    }
    let chain = storage
        .device_list(account)
        .await?
        .unwrap_or_else(|| DeviceListChain::new(stored.account_key));
    // Before the entry's own checks, so that the loser of a race is told to
    // refresh rather than that its index is wrong.
    if if_head != chain.head() {
        crate::logging::record_reason("device list head is not the one the append expected");
        return Err(ApiError(StatusCode::CONFLICT, ErrorCode::HeadChanged, None));
    }
    // This relay does not change the keys (no `rekey`), so it refuses a new
    // keyring generation as a record it does not know.
    if matches!(entry.record(), Ok(DeviceListRecord::Generation { .. })) {
        crate::logging::record_reason("device list keyring generation, which this relay lacks");
        return Err(unsupported_version());
    }
    let change = chain
        .verify_next(&entry, &Ed25519Signers)
        .map_err(invalid_device_list_entry)?;
    let head_changed = if matches!(change.record, DeviceListRecord::Remove { .. }) {
        "device list head changed, or the removed device's manifest is missing or differs"
    } else {
        "device list head is not the one the append expected"
    };
    storage
        .append_device_list(&entry, check, state.config.quota)
        .await
        .map_err(|error| {
            refused(
                error,
                &[
                    (StorageError::HeadChanged, head_changed),
                    (
                        StorageError::IdentityConflict,
                        "device ID has another key, or the key is enrolled under another account",
                    ),
                    (
                        StorageError::QuotaExceeded,
                        "account's stored bytes are used",
                    ),
                ],
            )
        })
}

#[cfg(test)]
mod tests {
    use tracker_proto::{DeviceState, ErrorCode};

    use super::{Serves, refusal};
    use crate::storage::ListStanding;

    /// Every standing on every kind of route; device_removal.rs checks the
    /// routes themselves as a removed device calls them.
    #[test]
    fn each_route_serves_the_devices_that_the_specification_names() {
        let live = ListStanding::Listed(DeviceState::Live);
        let retired = ListStanding::Listed(DeviceState::Retired);
        let removed = ListStanding::Listed(DeviceState::Removed);
        let unlisted = ListStanding::NotListed;
        let no_list = ListStanding::NoList;
        let code = |standing, serves| refusal(standing, serves).map(|(code, _)| code);
        for serves in [Serves::Live, Serves::Unretired, Serves::Enrolled] {
            assert_eq!(code(no_list, serves), None, "{serves:?}");
            assert_eq!(code(live, serves), None, "{serves:?}");
        }
        for standing in [live, retired, removed, unlisted] {
            assert_eq!(code(standing, Serves::Enrolled), None, "{standing:?}");
        }
        for serves in [Serves::Live, Serves::Unretired] {
            for standing in [retired, removed] {
                assert_eq!(
                    code(standing, serves),
                    Some(ErrorCode::DeviceRemoved),
                    "{standing:?} {serves:?}"
                );
            }
        }
        assert_eq!(code(unlisted, Serves::Unretired), None);
        assert_eq!(
            code(unlisted, Serves::Live),
            Some(ErrorCode::DeviceNotListed)
        );
    }
}
