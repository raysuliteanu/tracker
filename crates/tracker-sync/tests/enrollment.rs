#![allow(clippy::expect_used)]

mod support;

use std::sync::atomic::{AtomicBool, AtomicUsize};

use support::{BACKEND, ExpiresOnce, Failing, InProcess, origin, phrase, random, secrets, store};
use tracker_store::EnrollmentState;
use tracker_sync::{Enroll, SecretStore, SyncEngine, SyncError, create_account, join_account};

fn enroll<'a>(
    phrase: &'a tracker_crypto::RecoveryPhrase,
    secrets: &'a dyn SecretStore,
) -> Enroll<'a> {
    Enroll {
        relay: origin(),
        phrase,
        invite_code: None,
        secrets,
        backend: BACKEND,
    }
}

#[test]
fn a_new_account_is_enrolled_and_its_device_can_sign_in() {
    let relay = InProcess::new();
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let phrase = phrase(1);

    create_account(
        &mut store,
        &relay,
        &mut random(),
        enroll(&phrase, &secrets(home.path())),
    )
    .expect("enroll");

    let enrollment = store.enrollment().expect("read").expect("enrolled");
    assert_eq!(enrollment.state, EnrollmentState::Enrolled);
    assert_eq!(enrollment.relay, support::ORIGIN);
    let engine = SyncEngine::open(&mut store, &relay, &secrets(home.path())).expect("engine");
    let devices = engine.devices().expect("devices");
    assert_eq!(devices.len(), 1);
    assert_eq!(*devices[0].device_key.as_bytes(), enrollment.device_key);
}

#[test]
fn another_device_joins_with_the_phrase() {
    let relay = InProcess::new();
    let (first, second) = (
        tempfile::tempdir().expect("home"),
        tempfile::tempdir().expect("home"),
    );
    let phrase = phrase(1);
    create_account(
        &mut store(first.path()),
        &relay,
        &mut random(),
        enroll(&phrase, &secrets(first.path())),
    )
    .expect("create");

    let mut joined = store(second.path());
    join_account(
        &mut joined,
        &relay,
        &mut random(),
        enroll(&phrase, &secrets(second.path())),
    )
    .expect("join");

    let engine = SyncEngine::open(&mut joined, &relay, &secrets(second.path())).expect("engine");
    assert_eq!(engine.devices().expect("devices").len(), 2);
    let first_account = store(first.path())
        .enrollment()
        .expect("read")
        .expect("enrolled")
        .account_id;
    assert_eq!(
        joined
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .account_id,
        first_account
    );
}

#[test]
fn an_interrupted_enrollment_resumes_with_the_same_device_key() {
    // The relay creates the account, but the response is lost.
    let relay = Failing {
        inner: InProcess::new(),
        path: "/v1/accounts",
        after_sending: true,
        failures: AtomicUsize::new(1),
    };
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let phrase = phrase(1);

    let lost = create_account(
        &mut store,
        &relay,
        &mut random(),
        enroll(&phrase, &secrets(home.path())),
    );
    assert!(matches!(lost, Err(SyncError::Offline(_))), "{lost:?}");
    let intent = store.enrollment().expect("read").expect("intent");
    assert_eq!(intent.state, EnrollmentState::Registering);

    create_account(
        &mut store,
        &relay,
        &mut random(),
        enroll(&phrase, &secrets(home.path())),
    )
    .expect("resume");

    let enrolled = store.enrollment().expect("read").expect("enrolled");
    assert_eq!(enrolled.device_key, intent.device_key);
    let engine = SyncEngine::open(&mut store, &relay, &secrets(home.path())).expect("engine");
    assert_eq!(engine.devices().expect("devices").len(), 1);
}

#[test]
fn a_store_enrolls_in_only_one_account() {
    let relay = InProcess::new();
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let first = phrase(1);
    create_account(
        &mut store,
        &relay,
        &mut random(),
        enroll(&first, &secrets(home.path())),
    )
    .expect("create");

    let other = phrase(2);
    let refused = create_account(
        &mut store,
        &relay,
        &mut random(),
        enroll(&other, &secrets(home.path())),
    );

    assert!(
        matches!(refused, Err(SyncError::AlreadyEnrolled)),
        "{refused:?}"
    );
}

#[test]
fn only_one_engine_runs_per_store() {
    let relay = InProcess::new();
    let home = tempfile::tempdir().expect("home");
    let mut first = store(home.path());
    let phrase = phrase(1);
    create_account(
        &mut first,
        &relay,
        &mut random(),
        enroll(&phrase, &secrets(home.path())),
    )
    .expect("create");
    let mut second = store(home.path());

    let engine = SyncEngine::open(&mut first, &relay, &secrets(home.path())).expect("engine");
    let busy = SyncEngine::open(&mut second, &relay, &secrets(home.path())).err();
    assert!(matches!(busy, Some(SyncError::Busy)), "{busy:?}");
    drop(engine);
    SyncEngine::open(&mut second, &relay, &secrets(home.path())).expect("free again");
}

#[test]
fn an_engine_needs_an_enrolled_store() {
    let relay = InProcess::new();
    let home = tempfile::tempdir().expect("home");

    let refused = SyncEngine::open(&mut store(home.path()), &relay, &secrets(home.path())).err();

    assert!(
        matches!(refused, Some(SyncError::NotEnrolled)),
        "{refused:?}"
    );
}

#[test]
fn an_expired_session_is_renewed_once() {
    let relay = ExpiresOnce {
        inner: InProcess::new(),
        expired: AtomicBool::new(false),
    };
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let phrase = phrase(1);
    create_account(
        &mut store,
        &relay,
        &mut random(),
        enroll(&phrase, &secrets(home.path())),
    )
    .expect("create");
    let engine = SyncEngine::open(&mut store, &relay, &secrets(home.path())).expect("engine");

    assert_eq!(engine.devices().expect("devices after renewal").len(), 1);
}

/// Changes one byte of each listed device's certificate.
struct ForgedCertificates<T>(T);

impl<T: tracker_sync::Transport> tracker_sync::Transport for ForgedCertificates<T> {
    fn send(
        &self,
        request: tracker_sync::Request<'_>,
    ) -> Result<tracker_sync::Response, tracker_sync::TransportError> {
        let listing = request.path.starts_with("/v1/devices");
        let mut response = self.0.send(request)?;
        if listing && response.status == 200 {
            let mut body: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
            for device in body["devices"].as_array_mut().expect("devices") {
                let certificate = device["certificate"].as_str().expect("certificate");
                let first = if certificate.starts_with('A') {
                    'B'
                } else {
                    'A'
                };
                device["certificate"] =
                    serde_json::Value::String(format!("{first}{}", &certificate[1..]));
            }
            response.body = serde_json::to_vec(&body).expect("JSON");
        }
        Ok(response)
    }
}

#[test]
fn a_listed_device_with_an_invalid_certificate_is_a_relay_fault() {
    let relay = InProcess::new();
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let file = secrets(home.path());
    create_account(
        &mut store,
        &relay,
        &mut random(),
        Enroll {
            relay: origin(),
            phrase: &phrase(1),
            invite_code: None,
            secrets: &file,
            backend: BACKEND,
        },
    )
    .expect("enroll");
    {
        let engine = SyncEngine::open(&mut store, &relay, &file).expect("engine");
        let devices = engine.devices().expect("devices");
        assert_eq!(
            devices[0].device_id,
            engine.device_id(),
            "the current device is known"
        );
    }

    let forged = ForgedCertificates(relay.clone());
    let engine = SyncEngine::open(&mut store, &forged, &file).expect("engine");
    let result = engine.devices();

    assert!(
        matches!(result, Err(tracker_sync::SyncError::RelayFault(_))),
        "{result:?}"
    );
}
