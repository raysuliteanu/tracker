//! Creating a sync account, or joining one, with a recovery phrase
//! (docs/sync-encryption.md, "Local secret handling and recovery").

use tracker_core::{AccountId, DeviceId};
use tracker_crypto::{
    AccountSecrets, DeviceSigningKey, RecoveryPhrase, SecureRandom, random_bytes,
};
use tracker_proto::{
    Account, AccountKey, Action, AuthProof, Certificate, ChallengeRequest, ChallengeResponse,
    CreateAccount, DeviceKey, Info, InviteCode, JoinDevice, Origin, Proof, StreamId, SyncAccountId,
    device_certificate_frame,
};
use tracker_store::{Enrollment, EnrollmentState, OwnDeviceState, Store};

use crate::{
    DeviceSecrets, SecretBackend, SecretStore, SyncEngine, SyncError, Transport, relay::Relay,
};

/// What an enrollment needs. The phrase is held only for the call.
pub struct Enroll<'a> {
    pub relay: Origin,
    pub phrase: &'a RecoveryPhrase,
    pub invite_code: Option<InviteCode>,
    pub secrets: &'a dyn SecretStore,
    pub backend: SecretBackend,
}

/// Creates a sync account for the phrase, with this store as its first device.
pub fn create_account(
    store: &mut Store,
    transport: &impl Transport,
    random: &mut impl SecureRandom,
    request: Enroll<'_>,
) -> Result<(), SyncError> {
    enroll(store, transport, random, request, Action::Create)
}

/// Adds this store as a device of the phrase's existing account.
pub fn join_account(
    store: &mut Store,
    transport: &impl Transport,
    random: &mut impl SecureRandom,
    request: Enroll<'_>,
) -> Result<(), SyncError> {
    enroll(store, transport, random, request, Action::Join)
}

fn enroll(
    store: &mut Store,
    transport: &impl Transport,
    random: &mut impl SecureRandom,
    request: Enroll<'_>,
    action: Action,
) -> Result<(), SyncError> {
    let account = AccountSecrets::from_phrase(request.phrase);
    let account_id = SyncAccountId::from_bytes(account.sync_account_id());
    let keyring_stream = StreamId::from_bytes(account.keyring_stream());
    let account_key = account.account_public();
    let relay_origin = request.relay.as_str().to_owned();

    match store.enrollment()? {
        Some(existing)
            if existing.account_id != *account_id.as_bytes() || existing.relay != relay_origin =>
        {
            return Err(SyncError::AlreadyEnrolled);
        }
        // Joining again finishes a join that stopped before this device's
        // device list entry, under the same device ID.
        Some(existing) if existing.state == EnrollmentState::Enrolled => {
            return finish_device_list(store, transport, request.secrets, &account);
        }
        Some(existing)
            if action == Action::Join
                && existing.state == EnrollmentState::Disabled
                && left_the_list(store)? =>
        {
            become_new_device(store, random, &request, &account, &existing)?;
        }
        _ => {}
    }

    // A new device resumes here, as a store that registers for the first
    // time does.
    let device_id = local_device(store, random)?;
    let stored_keys = AccountSecrets::from_phrase(request.phrase).into_stored_keys();
    // Reuse saved keys, so a retried or resumed enrollment registers the same
    // device key instead of a new one.
    let device = match request.secrets.load()? {
        Some(saved) if saved.keyring_key.expose() == stored_keys.keyring_key.expose() => {
            saved.device
        }
        Some(_) => return Err(SyncError::AlreadyEnrolled),
        None => {
            let device = DeviceSigningKey::generate(random)?;
            request.secrets.save(&DeviceSecrets {
                device: DeviceSigningKey::from_seed(*device.seed()),
                keyring_key: stored_keys.keyring_key,
                op_id_key: stored_keys.op_id_key,
            })?;
            device
        }
    };
    let device_key = DeviceKey::from_bytes(device.public());
    let certificate = Certificate::from_bytes(
        account
            .sign_device_certificate(&device_certificate_frame(account_id, device_id, device_key)),
    );

    store.begin_enrollment(&Enrollment {
        relay: relay_origin,
        account_id: *account_id.as_bytes(),
        account_key,
        keyring_stream: *keyring_stream.as_bytes(),
        device_key: device.public(),
        certificate: *certificate.as_bytes(),
        secret_backend: request.backend.as_str().to_owned(),
        state: EnrollmentState::Registering,
    })?;

    let relay = Relay { transport };
    let challenge: ChallengeResponse = relay.post(
        "/v1/challenges",
        &ChallengeRequest {
            action,
            account_id,
            device_id,
            device_key,
        },
        None,
    )?;
    let proof = Proof::from_bytes(
        device.sign(
            &AuthProof {
                action,
                origin: &request.relay,
                account: account_id,
                device: device_id,
                device_key,
                challenge: challenge.challenge,
            }
            .frame(),
        ),
    );
    let registered: Account = match action {
        Action::Create => relay.post(
            "/v1/accounts",
            &CreateAccount {
                challenge: challenge.challenge,
                proof,
                account_key: AccountKey::from_bytes(account_key),
                certificate,
                invite_code: request.invite_code,
            },
            None,
        )?,
        Action::Join | Action::Session => relay.post(
            "/v1/devices",
            &JoinDevice {
                challenge: challenge.challenge,
                proof,
                certificate,
            },
            None,
        )?,
    };
    if registered.account_id != account_id || registered.keyring_stream != keyring_stream {
        return Err(SyncError::IdentityMismatch);
    }
    store.complete_enrollment()?;
    finish_device_list(store, transport, request.secrets, &account)
    // The account seed is wiped as `account` drops; the device keeps only
    // its stored keys.
}

/// Adds the enrolled device to the account's device list while the account
/// seed is in memory, on a relay that keeps device lists. If this stops
/// before the entry is stored, the device is enrolled and not on the list,
/// and joining again finishes it.
fn finish_device_list(
    store: &mut Store,
    transport: &impl Transport,
    secrets: &dyn SecretStore,
    account: &AccountSecrets,
) -> Result<(), SyncError> {
    let info: Info = Relay { transport }.get("/v1/info", None)?;
    if !info.device_list {
        return Ok(());
    }
    let mut engine = SyncEngine::open(store, transport, secrets)?;
    engine.join_device_list(account, now_secs())
}

/// Whether the verified device list removed or retired this store's device.
fn left_the_list(store: &Store) -> Result<bool, SyncError> {
    Ok(matches!(
        store.own_device_state()?,
        Some(OwnDeviceState::Removed { .. } | OwnDeviceState::Retired { .. })
    ))
}

/// Gives a store whose device the list removed or retired a new device ID
/// and device key, and records the new device's registration as not yet
/// sent ("The removed device"): a list never adds an ID or a key again. The
/// former key is replaced only by a stored new one, in one step, so a join
/// that stops after that finds the new key and goes on with it.
fn become_new_device(
    store: &mut Store,
    random: &mut impl SecureRandom,
    request: &Enroll<'_>,
    account: &AccountSecrets,
    existing: &Enrollment,
) -> Result<(), SyncError> {
    if existing.secret_backend != request.backend.as_str() {
        return Err(SyncError::AlreadyEnrolled);
    }
    let stored_keys = AccountSecrets::from_phrase(request.phrase).into_stored_keys();
    let device = match request.secrets.load()? {
        Some(saved) if saved.keyring_key.expose() != stored_keys.keyring_key.expose() => {
            return Err(SyncError::AlreadyEnrolled);
        }
        Some(saved) if saved.device.public() != existing.device_key => saved.device,
        saved => {
            let device = DeviceSigningKey::generate(random)?;
            let new = DeviceSecrets {
                device: DeviceSigningKey::from_seed(*device.seed()),
                keyring_key: stored_keys.keyring_key,
                op_id_key: stored_keys.op_id_key,
            };
            match saved {
                Some(saved) => request.secrets.replace(&saved, &new)?,
                None => request.secrets.save(&new)?,
            }
            device
        }
    };
    let device_id =
        DeviceId::from(uuid::Builder::from_random_bytes(random_bytes(random)?).into_uuid());
    let account_id = SyncAccountId::from_bytes(existing.account_id);
    let device_key = DeviceKey::from_bytes(device.public());
    let certificate = account.sign_device_certificate(&device_certificate_frame(
        account_id,
        tracker_proto::DeviceId::from_bytes(*device_id.as_bytes()),
        device_key,
    ));
    store.begin_enrollment_as_new_device(
        device_id,
        &Enrollment {
            device_key: device.public(),
            certificate,
            state: EnrollmentState::Registering,
            ..existing.clone()
        },
    )?;
    Ok(())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// The store's device ID, which the device signs as. A store that has never
/// been written gets its identity now, but no Inbox: a joining store adopts
/// the account's.
fn local_device(
    store: &mut Store,
    random: &mut impl SecureRandom,
) -> Result<tracker_proto::DeviceId, SyncError> {
    let device = match store.local_identity()? {
        Some((_, device)) => device,
        None => {
            let account = AccountId::from(
                uuid::Builder::from_random_bytes(random_bytes(random)?).into_uuid(),
            );
            let device =
                DeviceId::from(uuid::Builder::from_random_bytes(random_bytes(random)?).into_uuid());
            let write = store.begin_write()?;
            let (_, device) = write.ensure_identity(account, device)?;
            write.commit()?;
            device
        }
    };
    Ok(tracker_proto::DeviceId::from_bytes(*device.as_bytes()))
}
