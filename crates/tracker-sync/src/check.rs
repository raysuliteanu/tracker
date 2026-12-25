//! Read-only checks of a store's relay and sync session, for `tracker doctor`.
//! They take no sync lock and write nothing to the store.

use tracker_proto::{DeviceId, ErrorCode, Info, Origin, SyncAccountId};
use tracker_store::{EnrollmentState, Store};

use crate::{SecretStore, SyncError, Transport, engine::request_session, relay::Relay};

/// The protocol version this build speaks.
pub const PROTOCOL_VERSION: u32 = tracker_proto::VERSION;

/// What a relay says about itself (`GET /v1/info`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayInfo {
    /// The protocol versions it speaks.
    pub versions: Vec<u32>,
    pub invite_required: bool,
    /// Whether it serves the sharing routes.
    pub sharing: bool,
    /// Whether it keeps device lists, so that a device can be removed or
    /// retire.
    pub device_list: bool,
}

/// Asks the relay what it is. Needs no account.
pub fn relay_info<T: Transport + ?Sized>(transport: &T) -> Result<RelayInfo, SyncError> {
    let info: Info = Relay { transport }.get("/v1/info", None)?;
    Ok(RelayInfo {
        versions: info.versions,
        invite_required: info.invite_required,
        sharing: info.sharing,
        device_list: info.device_list,
    })
}

/// Signs in as this store's enrolled device, to learn whether the relay
/// accepts it, and drops the session. A refused proof is
/// `SyncError::SignInRefused`, as in a sync.
pub fn check_sign_in<T: Transport + ?Sized>(
    store: &Store,
    transport: &T,
    secrets: &dyn SecretStore,
) -> Result<(), SyncError> {
    let enrollment = store
        .enrollment()?
        .filter(|enrollment| enrollment.state == EnrollmentState::Enrolled)
        .ok_or(SyncError::NotEnrolled)?;
    let secrets = secrets.load()?.ok_or(SyncError::SecretsMissing)?;
    if secrets.device.public() != enrollment.device_key {
        return Err(SyncError::SecretsMissing);
    }
    let (_, device) = store.local_identity()?.ok_or(SyncError::NotEnrolled)?;
    let origin: Origin = enrollment.relay.parse().map_err(|_| {
        SyncError::InvalidResponse("the recorded relay origin is invalid".to_owned())
    })?;
    request_session(
        &Relay { transport },
        &origin,
        SyncAccountId::from_bytes(enrollment.account_id),
        DeviceId::from_bytes(*device.as_bytes()),
        &secrets,
    )
    .map(|_| ())
    .map_err(|error| match error {
        SyncError::Rejected {
            code: ErrorCode::InvalidProof | ErrorCode::NotFound,
            request_id,
            ..
        } => SyncError::SignInRefused {
            origin: origin.as_str().to_owned(),
            request_id,
        },
        error => error,
    })
}
