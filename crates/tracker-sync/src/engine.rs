use std::cell::RefCell;

use tracker_proto::{
    Action, AuthProof, ChallengeRequest, ChallengeResponse, Device, DeviceId, DeviceKey,
    DeviceList, ErrorCode, Origin, Proof, Session, SessionRequest, SessionToken, SyncAccountId,
};
use tracker_store::{Enrollment, EnrollmentState, Store};

use crate::{DeviceSecrets, SecretStore, SyncError, Transport, lock::SyncLock, relay::Relay};

/// Syncs one enrolled store. Only one engine runs per store at a time.
pub struct SyncEngine<'a, T: ?Sized> {
    #[expect(dead_code, reason = "push and pull (M2-D.2, M2-D.3) write through it")]
    store: &'a mut Store,
    relay: Relay<'a, T>,
    origin: Origin,
    enrollment: Enrollment,
    device_id: DeviceId,
    secrets: DeviceSecrets,
    session: RefCell<Option<SessionToken>>,
    _lock: SyncLock,
}

impl<'a, T: Transport + ?Sized> SyncEngine<'a, T> {
    pub fn open(
        store: &'a mut Store,
        transport: &'a T,
        secrets: &dyn SecretStore,
    ) -> Result<Self, SyncError> {
        let lock = SyncLock::acquire(store.path())?;
        let enrollment = store
            .enrollment()?
            .filter(|enrollment| enrollment.state == EnrollmentState::Enrolled)
            .ok_or(SyncError::NotEnrolled)?;
        let secrets = secrets.load()?.ok_or(SyncError::SecretsMissing)?;
        if secrets.device.public() != enrollment.device_key {
            return Err(SyncError::SecretsMissing);
        }
        let (_, device) = store.local_identity()?.ok_or(SyncError::NotEnrolled)?;
        let origin = enrollment.relay.parse().map_err(|_| {
            SyncError::InvalidResponse("the recorded relay origin is invalid".to_owned())
        })?;
        Ok(Self {
            store,
            relay: Relay { transport },
            origin,
            enrollment,
            device_id: DeviceId::from_bytes(*device.as_bytes()),
            secrets,
            session: RefCell::new(None),
            _lock: lock,
        })
    }

    /// The account's enrolled devices, as the relay lists them.
    pub fn devices(&self) -> Result<Vec<Device>, SyncError> {
        let mut devices = Vec::new();
        let mut after: Option<DeviceId> = None;
        loop {
            let path = match after {
                Some(after) => format!("/v1/devices?after={after}"),
                None => "/v1/devices".to_owned(),
            };
            let page: DeviceList = self.authorized(|token| self.relay.get(&path, Some(token)))?;
            devices.extend(page.devices);
            match page.next_after {
                Some(next) => after = Some(next),
                None => return Ok(devices),
            }
        }
    }

    /// Runs `call` with a session, signing in again once if the session expired.
    fn authorized<R>(
        &self,
        call: impl Fn(&SessionToken) -> Result<R, SyncError>,
    ) -> Result<R, SyncError> {
        let cached = *self.session.borrow();
        let token = match cached {
            Some(token) => token,
            None => self.sign_in()?,
        };
        match call(&token) {
            Err(SyncError::Rejected {
                code: ErrorCode::InvalidToken,
                ..
            }) => call(&self.sign_in()?),
            result => result,
        }
    }

    fn sign_in(&self) -> Result<SessionToken, SyncError> {
        let account_id = SyncAccountId::from_bytes(self.enrollment.account_id);
        let device_key = DeviceKey::from_bytes(self.enrollment.device_key);
        let challenge: ChallengeResponse = self.relay.post(
            "/v1/challenges",
            &ChallengeRequest {
                action: Action::Session,
                account_id,
                device_id: self.device_id,
                device_key,
            },
            None,
        )?;
        let proof = Proof::from_bytes(
            self.secrets.device.sign(
                &AuthProof {
                    action: Action::Session,
                    origin: &self.origin,
                    account: account_id,
                    device: self.device_id,
                    device_key,
                    challenge: challenge.challenge,
                }
                .frame(),
            ),
        );
        let session: Session = self.relay.post(
            "/v1/sessions",
            &SessionRequest {
                challenge: challenge.challenge,
                proof,
            },
            None,
        )?;
        *self.session.borrow_mut() = Some(session.token);
        Ok(session.token)
    }
}
