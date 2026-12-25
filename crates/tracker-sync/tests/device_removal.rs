//! Removing a device with the recovery phrase and retiring a device
//! (docs/sync-encryption.md, "The removal command" steps 1 to 3, "Retiring a
//! device" and "Tests for device removal"), against the relay in process with
//! device lists turned on.

#![allow(clippy::expect_used)]

mod support;

use std::{
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use support::{BACKEND, InProcess, add_project, add_task, origin, phrase, random, secrets, store};
use tracker_crypto::{AccountSecrets, KeyEpoch, RecoveryPhrase};
use tracker_proto::{
    DeviceId, DeviceListEntry, DeviceListPush, DeviceListRecord, DeviceListSignature, DeviceState,
    Envelope, Push, StreamId, SyncAccountId, device_manifest_hash, from_json,
};
use tracker_store::{DeviceChange, EnrollmentState, Store};
use tracker_sync::{
    DeviceRemoval, Enroll, Method, Request, Response, Retirement, SecretStore, SyncEngine,
    SyncError, SyncOutcome, Transport, TransportError, create_account, join_account, sync_once,
};

const INBOX: [u8; 16] = [1; 16];
const OTHER: [u8; 16] = [2; 16];
const LATE: [u8; 16] = [3; 16];

fn relay() -> InProcess {
    InProcess::new().with_device_list()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64
}

fn enroll<'a>(phrase: &'a RecoveryPhrase, secrets: &'a dyn SecretStore) -> Enroll<'a> {
    Enroll {
        relay: origin(),
        phrase,
        invite_code: None,
        secrets,
        backend: BACKEND,
    }
}

fn account_of(phrase: &RecoveryPhrase) -> SyncAccountId {
    SyncAccountId::from_bytes(AccountSecrets::from_phrase(phrase).sync_account_id())
}

fn core_account(phrase: &RecoveryPhrase) -> tracker_core::SyncAccountId {
    tracker_core::SyncAccountId::from_bytes(*account_of(phrase).as_bytes())
}

fn core(device: DeviceId) -> tracker_core::DeviceId {
    tracker_core::DeviceId::from_bytes(*device.as_bytes())
}

struct Device {
    home: tempfile::TempDir,
}

impl Device {
    fn path(&self) -> &Path {
        self.home.path()
    }

    fn store(&self) -> Store {
        store(self.path())
    }

    fn sync(&self, relay: &impl Transport) -> Result<SyncOutcome, SyncError> {
        sync_once(
            &mut self.store(),
            relay,
            &secrets(self.path()),
            &mut random(),
            now(),
            None,
        )
    }

    fn synced(&self, relay: &impl Transport) -> SyncOutcome {
        let outcome = self.sync(relay).expect("sync");
        assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
        outcome
    }

    fn id(&self) -> DeviceId {
        let (_, device) = self
            .store()
            .local_identity()
            .expect("read")
            .expect("identity");
        DeviceId::from_bytes(*device.as_bytes())
    }

    fn titles(&self) -> Vec<String> {
        let mut titles: Vec<String> = self
            .store()
            .load_summary()
            .expect("view")
            .tasks
            .values()
            .map(|task| task.title.clone())
            .collect();
        titles.sort();
        titles
    }

    fn remove(
        &self,
        relay: &impl Transport,
        phrase: &RecoveryPhrase,
        device: DeviceId,
    ) -> Result<DeviceRemoval, SyncError> {
        let mut store = self.store();
        let mut engine = SyncEngine::open(&mut store, relay, &secrets(self.path()))?;
        engine.remove_device(core(device), phrase, &mut random(), now())
    }

    fn retire(&self, relay: &impl Transport) -> Result<Retirement, SyncError> {
        let mut store = self.store();
        let mut engine = SyncEngine::open(&mut store, relay, &secrets(self.path()))?;
        engine.retire_device(&mut random(), now())
    }

    fn maps(&self, project: [u8; 16]) -> bool {
        let relay = InProcess::new();
        let mut store = self.store();
        let engine = SyncEngine::open(&mut store, &relay, &secrets(self.path())).expect("engine");
        engine.project_key(&project, KeyEpoch::FIRST).is_some()
    }

    fn stream(&self, project: [u8; 16]) -> StreamId {
        let relay = InProcess::new();
        let mut store = self.store();
        let engine = SyncEngine::open(&mut store, &relay, &secrets(self.path())).expect("engine");
        let (stream, _) = engine
            .project_key(&project, KeyEpoch::FIRST)
            .expect("the project's stream");
        StreamId::from_bytes(stream)
    }

    fn intents(&self) -> Vec<(tracker_core::DeviceId, DeviceChange)> {
        self.store()
            .device_change_intents()
            .expect("intents")
            .into_iter()
            .map(|intent| (intent.device, intent.change))
            .collect()
    }

    fn enrollment_state(&self) -> EnrollmentState {
        self.store()
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .state
    }
}

/// The account's first device, with an Inbox.
fn create(relay: &impl Transport, phrase: &RecoveryPhrase) -> Device {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    add_project(&mut store, INBOX, "Inbox");
    let file = secrets(home.path());
    create_account(&mut store, relay, &mut random(), enroll(phrase, &file)).expect("create");
    Device { home }
}

fn join(relay: &impl Transport, phrase: &RecoveryPhrase) -> Device {
    let home = tempfile::tempdir().expect("home");
    let file = secrets(home.path());
    join_account(
        &mut store(home.path()),
        relay,
        &mut random(),
        enroll(phrase, &file),
    )
    .expect("join");
    Device { home }
}

/// Each device's state on the list the relay stores.
fn listed(relay: &InProcess, phrase: &RecoveryPhrase) -> Vec<(DeviceId, DeviceState)> {
    relay
        .device_list(account_of(phrase))
        .map(|chain| {
            chain
                .devices()
                .iter()
                .map(|device| (device.device_id, device.state()))
                .collect()
        })
        .unwrap_or_default()
}

fn state(relay: &InProcess, phrase: &RecoveryPhrase, device: DeviceId) -> Option<DeviceState> {
    relay
        .device_list(account_of(phrase))
        .and_then(|chain| chain.state(device))
}

fn head(relay: &InProcess, phrase: &RecoveryPhrase) -> u64 {
    relay
        .device_list(account_of(phrase))
        .map_or(0, |chain| chain.head().get())
}

fn keyring(phrase: &RecoveryPhrase) -> StreamId {
    StreamId::from_bytes(tracker_crypto::keyring_stream(
        account_of(phrase).as_bytes(),
    ))
}

/// Two synced devices of one account, the second with a task.
fn two_devices(relay: &InProcess, phrase: &RecoveryPhrase) -> (Device, Device) {
    let first = create(relay, phrase);
    let second = join(relay, phrase);
    first.synced(relay);
    second.synced(relay);
    add_task(&mut second.store(), INBOX, "from the second");
    second.synced(relay);
    first.synced(relay);
    (first, second)
}

/// Fails the first `failures` appends to the device list (`POST
/// /v1/device-list`), before or after the relay commits them.
struct DropAppend<T> {
    inner: T,
    after_sending: bool,
    failures: AtomicUsize,
}

impl<T> DropAppend<T> {
    fn new(inner: T, after_sending: bool) -> Self {
        Self {
            inner,
            after_sending,
            failures: AtomicUsize::new(1),
        }
    }
}

fn is_append(request: &Request<'_>) -> bool {
    request.method == Method::Post && request.path == "/v1/device-list"
}

impl<T: Transport> Transport for DropAppend<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if is_append(&request) && self.failures.load(Ordering::SeqCst) > 0 {
            self.failures.fetch_sub(1, Ordering::SeqCst);
            if self.after_sending {
                let _ = self.inner.send(request);
            }
            return Err(TransportError::Offline("connection dropped".to_owned()));
        }
        self.inner.send(request)
    }
}

/// Runs `hook` once, just before the first append to the device list.
struct BeforeAppend<T> {
    inner: T,
    hook: Mutex<Option<Box<dyn FnOnce()>>>,
    appends: AtomicUsize,
}

impl<T: Transport> Transport for BeforeAppend<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if is_append(&request) {
            self.appends.fetch_add(1, Ordering::SeqCst);
            let hook = self.hook.lock().expect("hook").take();
            if let Some(hook) = hook {
                hook();
            }
        }
        self.inner.send(request)
    }
}

/// Keeps the envelopes of every push and sends none of them, as a device
/// whose pushes a relay holds back to serve later.
struct Capture<T> {
    inner: T,
    pushed: Mutex<Vec<(String, Vec<Envelope>)>>,
}

impl<T: Transport> Transport for Capture<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == Method::Post && request.path.ends_with("/ops") {
            let push: Push = from_json(request.body.as_deref().expect("body")).expect("a push");
            self.pushed
                .lock()
                .expect("pushed")
                .push((request.path.clone(), push.envelopes));
            return Err(TransportError::Offline("held back".to_owned()));
        }
        self.inner.send(request)
    }
}

/// Replaces the body of the first append to the device list with `entry`.
struct Forge<T> {
    inner: T,
    entry: Mutex<Option<DeviceListEntry>>,
}

impl<T: Transport> Transport for Forge<T> {
    fn send(&self, mut request: Request<'_>) -> Result<Response, TransportError> {
        if is_append(&request)
            && let Some(entry) = self.entry.lock().expect("entry").take()
        {
            let push: DeviceListPush =
                from_json(request.body.as_deref().expect("body")).expect("a list push");
            let forged = DeviceListPush {
                entry,
                if_head: push.if_head,
            };
            request.body = Some(serde_json::to_vec(&forged).expect("JSON"));
        }
        self.inner.send(request)
    }
}

#[test]
fn a_removal_with_two_devices_stops_the_removed_device_and_keeps_its_changes() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);

    let outcome = first.remove(&relay, &phrase, second.id()).expect("remove");
    let DeviceRemoval::Removed { device, count } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(device, core(second.id()));
    assert!(count >= 2, "a keyring name and a task: {count}");
    assert_eq!(
        listed(&relay, &phrase),
        vec![
            (first.id(), DeviceState::Live),
            (second.id(), DeviceState::Removed)
        ]
    );
    let manifest = first
        .store()
        .device_manifest(core_account(&phrase), core(second.id()))
        .expect("read")
        .expect("the remover stores the manifest");
    assert_eq!(manifest.len() as u64, count);
    assert!(first.intents().is_empty());

    let removed = second.sync(&relay);
    assert!(
        matches!(removed, Err(SyncError::DeviceRemoved { .. })),
        "{removed:?}"
    );
    assert_eq!(second.enrollment_state(), EnrollmentState::Disabled);
    assert_eq!(
        second.titles(),
        vec!["from the second"],
        "its store is kept"
    );

    first.synced(&relay);
    assert_eq!(first.titles(), vec!["from the second"]);
    add_task(&mut first.store(), INBOX, "after");
    first.synced(&relay);
}

#[test]
fn after_a_removal_of_one_of_three_devices_the_others_accept_only_what_its_manifest_lists() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let removed = join(&relay, &phrase);
    let third = join(&relay, &phrase);
    for device in [&first, &removed, &third] {
        device.synced(&relay);
    }
    add_task(&mut removed.store(), INBOX, "listed");
    add_project(&mut removed.store(), OTHER, "Other");
    removed.synced(&relay);
    first.synced(&relay);
    // Written before the removal, and held back by a relay that serves them
    // after it.
    let capture = Capture {
        inner: relay.clone(),
        pushed: Mutex::new(Vec::new()),
    };
    add_task(&mut removed.store(), INBOX, "not listed");
    assert!(removed.sync(&capture).is_err());
    add_project(&mut removed.store(), LATE, "Late");
    assert!(removed.sync(&capture).is_err());
    let held = capture.pushed.into_inner().expect("pushed");
    let inbox = first.stream(INBOX);
    let inbox_push = format!("/v1/streams/{inbox}/ops");
    let keyring_push = format!("/v1/streams/{}/ops", keyring(&phrase));
    let task = held
        .iter()
        .find(|(path, _)| *path == inbox_push)
        .map(|(_, envelopes)| envelopes.clone())
        .expect("the task's push");
    let project = held
        .iter()
        .find(|(path, _)| *path == keyring_push)
        .map(|(_, envelopes)| envelopes.clone())
        .expect("the project's keyring push");

    let outcome = first.remove(&relay, &phrase, removed.id()).expect("remove");
    assert!(
        matches!(outcome, DeviceRemoval::Removed { .. }),
        "{outcome:?}"
    );
    let account = *account_of(&phrase).as_bytes();
    relay.inject(account, *inbox.as_bytes(), &task);
    relay.inject(account, *keyring(&phrase).as_bytes(), &project);

    for device in [&third, &first] {
        let outcome = device.synced(&relay);
        assert_eq!(device.titles(), vec!["listed"]);
        assert!(outcome.pull.rejected >= 1, "{:?}", outcome.pull);
        assert!(device.maps(OTHER), "a listed keyring record is applied");
        assert!(
            !device.maps(LATE),
            "an unlisted keyring record is kept and not applied"
        );
    }
}

#[test]
fn a_removal_stopped_before_its_manifest_is_put_waits_for_the_phrase() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    let failing = support::Failing {
        inner: relay.clone(),
        path: "/v1/device-list/manifests/",
        after_sending: false,
        failures: AtomicUsize::new(1),
    };

    let outcome = first
        .remove(&failing, &phrase, second.id())
        .expect("remove");
    assert_eq!(
        outcome,
        DeviceRemoval::Waiting {
            device: core(second.id()),
            signed: false
        }
    );
    assert_eq!(state(&relay, &phrase, second.id()), Some(DeviceState::Live));
    assert_eq!(
        first.intents(),
        vec![(core(second.id()), DeviceChange::Remove)]
    );

    let synced = first.synced(&relay);
    assert_eq!(synced.device_changes.waiting, vec![core(second.id())]);
    assert!(synced.device_changes.removed.is_empty());
    assert_eq!(
        state(&relay, &phrase, second.id()),
        Some(DeviceState::Live),
        "a sync has no phrase to sign the removal with"
    );
    second.synced(&relay);

    let outcome = first.remove(&relay, &phrase, second.id()).expect("remove");
    assert!(
        matches!(outcome, DeviceRemoval::Removed { .. }),
        "{outcome:?}"
    );
    assert!(first.intents().is_empty());
}

#[test]
fn a_removal_stopped_before_its_entry_is_sent_is_finished_by_a_sync() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);

    let outcome = first
        .remove(&DropAppend::new(relay.clone(), false), &phrase, second.id())
        .expect("remove");
    assert_eq!(
        outcome,
        DeviceRemoval::Waiting {
            device: core(second.id()),
            signed: true
        }
    );
    assert_eq!(state(&relay, &phrase, second.id()), Some(DeviceState::Live));

    let synced = first.synced(&relay);
    assert_eq!(synced.device_changes.removed, vec![core(second.id())]);
    assert_eq!(
        state(&relay, &phrase, second.id()),
        Some(DeviceState::Removed)
    );
    assert!(first.intents().is_empty());
    assert!(
        first
            .store()
            .device_manifest(core_account(&phrase), core(second.id()))
            .expect("read")
            .is_some()
    );
    assert!(matches!(
        second.sync(&relay),
        Err(SyncError::DeviceRemoved { .. })
    ));
}

#[test]
fn a_saved_removal_that_the_streams_outgrew_waits_for_the_phrase() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    first
        .remove(&DropAppend::new(relay.clone(), false), &phrase, second.id())
        .expect("remove");
    add_task(
        &mut second.store(),
        INBOX,
        "written after the entry was signed",
    );
    second.synced(&relay);

    let synced = first.synced(&relay);
    assert_eq!(synced.device_changes.waiting, vec![core(second.id())]);
    assert_eq!(state(&relay, &phrase, second.id()), Some(DeviceState::Live));

    let outcome = first.remove(&relay, &phrase, second.id()).expect("remove");
    assert!(
        matches!(outcome, DeviceRemoval::Removed { .. }),
        "{outcome:?}"
    );
    first.synced(&relay);
    assert_eq!(
        first.titles(),
        vec!["from the second", "written after the entry was signed"]
    );
}

#[test]
fn a_removal_whose_entry_was_stored_but_not_answered_is_found_done() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);

    let outcome = first
        .remove(&DropAppend::new(relay.clone(), true), &phrase, second.id())
        .expect("remove");
    assert!(
        matches!(outcome, DeviceRemoval::Waiting { signed: true, .. }),
        "{outcome:?}"
    );
    assert_eq!(
        state(&relay, &phrase, second.id()),
        Some(DeviceState::Removed)
    );

    let again = first.remove(&relay, &phrase, second.id()).expect("remove");
    assert!(
        matches!(again, DeviceRemoval::AlreadyRemoved { device, .. } if device == core(second.id())),
        "{again:?}"
    );
    assert!(first.intents().is_empty());
    first.synced(&relay);
}

#[test]
fn a_removal_stopped_on_one_device_is_finished_on_another() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    let third = join(&relay, &phrase);
    third.synced(&relay);
    first
        .remove(&DropAppend::new(relay.clone(), false), &phrase, second.id())
        .expect("remove");

    let outcome = third.remove(&relay, &phrase, second.id()).expect("remove");
    assert!(
        matches!(outcome, DeviceRemoval::Removed { .. }),
        "{outcome:?}"
    );

    let synced = first.synced(&relay);
    assert_eq!(synced.device_changes.removed, vec![core(second.id())]);
    assert!(first.intents().is_empty());
    assert_eq!(first.titles(), vec!["from the second"]);
}

#[test]
fn a_push_by_the_device_being_removed_makes_the_removal_build_again() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    let racer = second.path().to_owned();
    let racing_relay = relay.clone();
    let hooked = BeforeAppend {
        inner: relay.clone(),
        hook: Mutex::new(Some(Box::new(move || {
            add_task(&mut store(&racer), INBOX, "raced");
            sync_once(
                &mut store(&racer),
                &racing_relay,
                &secrets(&racer),
                &mut random(),
                now(),
                None,
            )
            .expect("the device being removed pushes");
        }))),
        appends: AtomicUsize::new(0),
    };

    let outcome = first.remove(&hooked, &phrase, second.id()).expect("remove");
    assert!(
        matches!(outcome, DeviceRemoval::Removed { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        hooked.appends.load(Ordering::SeqCst),
        2,
        "the relay refused the first removal, which lacked the new task"
    );
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["from the second", "raced"]);
}

#[test]
fn a_manifest_over_the_relays_limit_changes_nothing() {
    let relay = InProcess::new().with_max_cut_digests(1).with_device_list();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    let before = head(&relay, &phrase);

    let refused = first.remove(&relay, &phrase, second.id());
    assert!(
        matches!(
            refused,
            Err(SyncError::DeviceManifestTooLarge { count, limit: 1 }) if count >= 2
        ),
        "{refused:?}"
    );
    assert_eq!(head(&relay, &phrase), before);
    assert!(first.intents().is_empty());
    second.synced(&relay);
}

#[test]
fn a_retired_device_can_be_removed() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    let retired = second.retire(&relay).expect("retire");
    assert!(matches!(retired, Retirement::Retired { .. }), "{retired:?}");
    assert_eq!(
        state(&relay, &phrase, second.id()),
        Some(DeviceState::Retired)
    );

    let outcome = first.remove(&relay, &phrase, second.id()).expect("remove");
    assert!(
        matches!(outcome, DeviceRemoval::Removed { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        state(&relay, &phrase, second.id()),
        Some(DeviceState::Removed)
    );
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["from the second"]);
}

#[test]
fn removing_an_already_removed_device_changes_nothing() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    first.remove(&relay, &phrase, second.id()).expect("remove");
    let before = head(&relay, &phrase);

    let again = first.remove(&relay, &phrase, second.id()).expect("remove");
    assert!(
        matches!(again, DeviceRemoval::AlreadyRemoved { device, time } if device == core(second.id()) && time > 0),
        "{again:?}"
    );
    assert_eq!(head(&relay, &phrase), before);
    assert!(first.intents().is_empty());
}

#[test]
fn a_device_does_not_remove_itself_or_a_device_the_account_lacks() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, _second) = two_devices(&relay, &phrase);
    let before = head(&relay, &phrase);

    let itself = first.remove(&relay, &phrase, first.id());
    assert!(matches!(itself, Err(SyncError::RemoveSelf)), "{itself:?}");
    let unknown = DeviceId::from_bytes([9; 16]);
    let missing = first.remove(&relay, &phrase, unknown);
    assert!(
        matches!(missing, Err(SyncError::UnknownDevice { device }) if device == core(unknown)),
        "{missing:?}"
    );
    assert_eq!(head(&relay, &phrase), before);
    assert!(first.intents().is_empty());
}

#[test]
fn a_removal_creates_the_list_of_an_account_with_none() {
    let plain = InProcess::new();
    let phrase = phrase(1);
    let (first, second) = two_devices(&plain, &phrase);
    let relay = plain.clone().with_device_list();
    assert_eq!(head(&relay, &phrase), 0);

    let unknown = first.remove(&relay, &phrase, DeviceId::from_bytes([9; 16]));
    assert!(
        matches!(unknown, Err(SyncError::UnknownDevice { .. })),
        "{unknown:?}"
    );
    assert_eq!(head(&relay, &phrase), 0, "nothing is created for a typo");

    let outcome = first.remove(&relay, &phrase, second.id()).expect("remove");
    assert!(
        matches!(outcome, DeviceRemoval::Removed { .. }),
        "{outcome:?}"
    );
    let mut devices = listed(&relay, &phrase);
    devices.sort_by_key(|(device, _)| *device.as_bytes());
    let mut expected = vec![
        (first.id(), DeviceState::Live),
        (second.id(), DeviceState::Removed),
    ];
    expected.sort_by_key(|(device, _)| *device.as_bytes());
    assert_eq!(devices, expected);
    assert!(matches!(
        second.sync(&relay),
        Err(SyncError::DeviceRemoved { .. })
    ));
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["from the second"]);
}

#[test]
fn a_relay_without_device_lists_refuses_removal_and_retirement() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);

    let removal = first.remove(&relay, &phrase, second.id());
    assert!(
        matches!(removal, Err(SyncError::RelayWithoutDeviceList)),
        "{removal:?}"
    );
    let retirement = second.retire(&relay);
    assert!(
        matches!(retirement, Err(SyncError::RelayWithoutDeviceList)),
        "{retirement:?}"
    );
    assert!(first.intents().is_empty());
    assert!(second.intents().is_empty());
    second.synced(&relay);
}

#[test]
fn an_account_with_no_list_cannot_retire_a_device() {
    let plain = InProcess::new();
    let phrase = phrase(1);
    let (_first, second) = two_devices(&plain, &phrase);
    let relay = plain.clone().with_device_list();

    let refused = second.retire(&relay);
    assert!(
        matches!(refused, Err(SyncError::NoDeviceList)),
        "{refused:?}"
    );
    assert_eq!(head(&relay, &phrase), 0);
    assert!(second.intents().is_empty());
    second.synced(&relay);
}

#[test]
fn retiring_sends_what_the_device_had_not_sent_then_stops_it() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    add_task(&mut second.store(), INBOX, "not yet sent");

    let retired = second.retire(&relay).expect("retire");
    assert!(
        matches!(retired, Retirement::Retired { unsent: 0, time } if time > 0),
        "{retired:?}"
    );
    assert_eq!(
        state(&relay, &phrase, second.id()),
        Some(DeviceState::Retired)
    );
    assert_eq!(second.enrollment_state(), EnrollmentState::Disabled);
    assert!(second.intents().is_empty());
    assert!(matches!(second.sync(&relay), Err(SyncError::NotEnrolled)));
    assert_eq!(second.titles(), vec!["from the second", "not yet sent"]);

    first.synced(&relay);
    assert_eq!(first.titles(), vec!["from the second", "not yet sent"]);
}

#[test]
fn a_retirement_stopped_before_its_entry_is_finished_by_the_next_sync() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);

    let waiting = second
        .retire(&DropAppend::new(relay.clone(), false))
        .expect("retire");
    assert_eq!(waiting, Retirement::Waiting);
    assert_eq!(state(&relay, &phrase, second.id()), Some(DeviceState::Live));
    assert_eq!(
        second.intents(),
        vec![(core(second.id()), DeviceChange::Retire)]
    );
    add_task(&mut second.store(), INBOX, "written while retiring");

    let retired = second.sync(&relay);
    assert!(
        matches!(retired, Err(SyncError::DeviceRetired { .. })),
        "{retired:?}"
    );
    assert_eq!(
        state(&relay, &phrase, second.id()),
        Some(DeviceState::Retired)
    );
    assert_eq!(second.enrollment_state(), EnrollmentState::Disabled);
    first.synced(&relay);
    assert_eq!(
        first.titles(),
        vec!["from the second", "written while retiring"]
    );
}

#[test]
fn a_stolen_device_cannot_remove_another_device_and_can_only_retire_itself() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, stolen) = two_devices(&relay, &phrase);
    let before = head(&relay, &phrase);

    let guessed = stolen.remove(&relay, &support::phrase(2), first.id());
    assert!(
        matches!(guessed, Err(SyncError::IdentityMismatch)),
        "{guessed:?}"
    );

    let own = secrets(stolen.path()).load().expect("load").expect("keys");
    let chain = relay.device_list(account_of(&phrase)).expect("a list");
    let sign = |record: DeviceListRecord| {
        let mut entry = DeviceListEntry {
            v: tracker_proto::VERSION,
            account: chain.account(),
            index: chain.head().next().expect("index"),
            prev: chain.head_hash(),
            record: record.encode(),
            sig: DeviceListSignature::from_bytes([0; 64]),
        };
        entry.sig = DeviceListSignature::from_bytes(
            own.device.sign(&entry.signature_frame().expect("frame")),
        );
        entry
    };
    let forged = [
        sign(DeviceListRecord::Remove {
            device_id: first.id(),
            time: 1_800_000_000,
            count: 0,
            manifest_hash: device_manifest_hash(account_of(&phrase), first.id(), &[]),
        }),
        sign(DeviceListRecord::Retire {
            device_id: first.id(),
            time: 1_800_000_000,
        }),
    ];
    for entry in forged {
        let forging = Forge {
            inner: relay.clone(),
            entry: Mutex::new(Some(entry)),
        };
        let refused = stolen.retire(&forging);
        assert!(
            matches!(refused, Err(SyncError::Rejected { status: 400, .. })),
            "{refused:?}"
        );
        assert_eq!(head(&relay, &phrase), before);
        assert_eq!(state(&relay, &phrase, first.id()), Some(DeviceState::Live));
    }

    let retired = stolen.retire(&relay).expect("retire");
    assert!(matches!(retired, Retirement::Retired { .. }), "{retired:?}");
    assert_eq!(state(&relay, &phrase, first.id()), Some(DeviceState::Live));
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["from the second"]);
}
