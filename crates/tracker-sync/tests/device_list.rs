//! The account's own device list (docs/sync-encryption.md, "Removing a
//! device", Stage 1): creating it, joining with it, verifying it at each
//! sync, the verdicts in the account's own streams, device names, and what a
//! removed or retired device does. The relay's device list routes are a
//! stand-in in front of the relay in process; see `support::device_list`.

#![allow(clippy::expect_used)]

mod support;

use std::{
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

use support::{
    BACKEND, InProcess, add_project, add_task,
    device_list::{DeviceLists, account_entry, account_of, add_record, device_entry},
    origin, phrase, random, secrets, store,
};
use tracker_crypto::{DeviceSigningKey, KeyEpoch, RecoveryPhrase};
use tracker_proto::{
    DeviceId, DeviceKey, DeviceListRecord, DeviceListRecordBytes, DeviceState, Envelope,
    EnvelopeDigest, StreamId, device_manifest_hash,
};
use tracker_store::{EnrollmentState, OwnDeviceState, Store};
use tracker_sync::{
    DeviceSecrets, Enroll, Request, Response, SecretStore, SyncEngine, SyncError, SyncOutcome,
    Transport, TransportError, create_account, join_account, sync_once,
};

const INBOX: [u8; 16] = [1; 16];
const OTHER: [u8; 16] = [2; 16];

type Relay = DeviceLists<InProcess>;

fn relay() -> Relay {
    DeviceLists::new(InProcess::new())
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

    fn join(&self, relay: &impl Transport, phrase: &RecoveryPhrase) -> Result<(), SyncError> {
        let file = secrets(self.path());
        join_account(
            &mut self.store(),
            relay,
            &mut random(),
            enroll(phrase, &file),
        )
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

    fn has_project(&self, project: [u8; 16]) -> bool {
        self.store()
            .load_summary()
            .expect("view")
            .projects
            .contains_key(&tracker_core::ProjectId::from_bytes(project))
    }

    fn engine<'a, T: Transport>(&self, store: &'a mut Store, relay: &'a T) -> SyncEngine<'a, T> {
        SyncEngine::open(store, relay, &secrets(self.path())).expect("engine")
    }

    fn maps(&self, relay: &impl Transport, project: [u8; 16]) -> bool {
        let mut store = self.store();
        self.engine(&mut store, relay)
            .latest_epoch(&project)
            .is_some()
    }

    /// The stream that the confirmed keyring maps for an own project.
    fn stream(&self, project: [u8; 16]) -> Option<[u8; 32]> {
        let relay = InProcess::new();
        let mut store = self.store();
        let engine = self.engine(&mut store, &relay);
        engine
            .project_key(&project, KeyEpoch::FIRST)
            .map(|(stream, _)| stream)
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
    let device = Device {
        home: tempfile::tempdir().expect("home"),
    };
    device.join(relay, phrase).expect("join");
    device
}

fn listed(relay: &Relay, phrase: &RecoveryPhrase) -> Vec<(DeviceId, DeviceState)> {
    relay
        .chain(account_of(phrase))
        .map(|chain| {
            chain
                .devices()
                .iter()
                .map(|device| (device.device_id, device.state()))
                .collect()
        })
        .unwrap_or_default()
}

fn inbox_stream(device: &Device, relay: &impl Transport) -> StreamId {
    let mut store = device.store();
    let engine = device.engine(&mut store, relay);
    let (stream, _) = engine.project_key(&INBOX, KeyEpoch::FIRST).expect("Inbox");
    StreamId::from_bytes(stream)
}

/// The envelopes that `device` signed in a stream of the account, as the
/// relay holds them.
fn signed_by(
    relay: &Relay,
    phrase: &RecoveryPhrase,
    stream: StreamId,
    device: DeviceId,
) -> Vec<Envelope> {
    relay
        .inner
        .entries(*account_of(phrase).as_bytes(), *stream.as_bytes())
        .into_iter()
        .map(|entry| entry.envelope)
        .filter(|envelope| envelope.device == device)
        .collect()
}

fn keyring(phrase: &RecoveryPhrase) -> StreamId {
    StreamId::from_bytes(tracker_crypto::keyring_stream(
        account_of(phrase).as_bytes(),
    ))
}

fn digests(phrase: &RecoveryPhrase, envelopes: &[Envelope]) -> Vec<EnvelopeDigest> {
    envelopes
        .iter()
        .map(|envelope| envelope.digest(account_of(phrase)).expect("digest"))
        .collect()
}

/// Removes `device` with a manifest of `digests`, as the removal command
/// will.
fn remove(
    relay: &Relay,
    phrase: &RecoveryPhrase,
    device: DeviceId,
    mut digests: Vec<EnvelopeDigest>,
) {
    let account = account_of(phrase);
    digests.sort();
    digests.dedup();
    relay.put_manifest(account, device, digests.clone());
    let chain = relay.chain(account).expect("a list");
    let record = DeviceListRecord::Remove {
        device_id: device,
        time: 1_800_000_000,
        count: digests.len() as u64,
        manifest_hash: device_manifest_hash(account, device, &digests),
    };
    relay
        .append(account_entry(phrase, &chain, record))
        .expect("the relay takes the removal");
}

#[test]
fn an_account_on_a_relay_without_device_lists_syncs_as_before() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let second = join(&relay, &phrase);
    first.synced(&relay);
    second.synced(&relay);
    add_task(&mut second.store(), INBOX, "from the second");
    second.synced(&relay);
    first.synced(&relay);

    assert_eq!(first.titles(), vec!["from the second"]);
    for device in [&first, &second] {
        let store = device.store();
        let account = tracker_core::SyncAccountId::from_bytes(*account_of(&phrase).as_bytes());
        assert_eq!(store.device_list_head(account).expect("head"), 0);
        assert_eq!(store.own_device_state().expect("state"), None);
        assert_eq!(
            store.sync_counts().expect("counts").2,
            0,
            "nothing rejected"
        );
        assert!(
            store.device_names().expect("names").is_empty(),
            "no list, no name"
        );
    }
}

#[test]
fn creating_an_account_appends_entry_1_and_a_join_its_own_entry() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    assert_eq!(
        listed(&relay, &phrase),
        vec![(first.id(), DeviceState::Live)]
    );

    let second = join(&relay, &phrase);
    assert_eq!(
        listed(&relay, &phrase),
        vec![
            (first.id(), DeviceState::Live),
            (second.id(), DeviceState::Live)
        ]
    );
    first.synced(&relay);
    second.synced(&relay);
    add_task(&mut second.store(), INBOX, "from the second");
    second.synced(&relay);
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["from the second"]);
    assert_eq!(
        first.store().own_device_state().expect("state"),
        Some(OwnDeviceState::Live)
    );
}

#[test]
fn each_device_names_itself_in_the_keyring_and_every_device_reads_the_names() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let second = join(&relay, &phrase);
    first.synced(&relay);
    second.synced(&relay);
    first.synced(&relay);

    for device in [&first, &second] {
        let names = device.store().device_names().expect("names");
        let ids: Vec<[u8; 16]> = names.keys().map(|id| *id.as_bytes()).collect();
        assert!(ids.contains(first.id().as_bytes()), "{names:?}");
        assert!(ids.contains(second.id().as_bytes()), "{names:?}");
    }
    let named = signed_by(&relay, &phrase, keyring(&phrase), second.id()).len();
    second.synced(&relay);
    assert_eq!(
        signed_by(&relay, &phrase, keyring(&phrase), second.id()).len(),
        named,
        "a device names itself once"
    );
}

#[test]
fn a_list_is_created_for_an_account_with_several_certified_devices() {
    let plain = InProcess::new();
    let phrase = phrase(1);
    let first = create(&plain, &phrase);
    let second = join(&plain, &phrase);
    first.synced(&plain);
    second.synced(&plain);

    let relay = DeviceLists::new(plain);
    relay.learn_account(&phrase);
    let third = join(&relay, &phrase);

    let mut expected = vec![first.id(), second.id(), third.id()];
    expected.sort_by_key(|device| *device.as_bytes());
    let devices: Vec<DeviceId> = listed(&relay, &phrase)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(
        devices, expected,
        "every certified device, in ascending order"
    );
    for device in [&first, &second, &third] {
        device.synced(&relay);
    }
}

/// An account from before device lists, when the relay is upgraded first and
/// then devices that do not hold the seed: neither writes a list, and both go
/// on syncing.
#[test]
fn an_account_from_before_device_lists_syncs_on_an_upgraded_relay_without_a_list() {
    let plain = InProcess::new();
    let phrase = phrase(1);
    let first = create(&plain, &phrase);
    let second = join(&plain, &phrase);
    first.synced(&plain);
    second.synced(&plain);

    let relay = DeviceLists::new(plain);
    relay.learn_account(&phrase);
    add_task(&mut first.store(), INBOX, "after the relay's upgrade");
    first.synced(&relay);
    second.synced(&relay);
    add_task(&mut second.store(), INBOX, "from the second");
    second.synced(&relay);
    first.synced(&relay);

    assert_eq!(
        first.titles(),
        vec!["after the relay's upgrade", "from the second"]
    );
    assert_eq!(second.titles(), first.titles());
    assert!(listed(&relay, &phrase).is_empty(), "no device wrote a list");
    for device in [&first, &second] {
        assert_eq!(device.store().own_device_state().expect("state"), None);
    }
}

/// Leaves one device out of the relay's table of enrolled devices.
struct OmitDevice<T> {
    inner: T,
    device: DeviceId,
}

impl<T: Transport> Transport for OmitDevice<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let devices = request.method == tracker_sync::Method::Get
            && request.path.starts_with("/v1/devices")
            && !request.path.starts_with("/v1/devices/");
        let mut response = self.inner.send(request)?;
        if devices && response.status == 200 {
            let mut page: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
            let omitted = self.device.to_base64url();
            page["devices"]
                .as_array_mut()
                .expect("devices")
                .retain(|device| device["device_id"] != omitted.as_str());
            response.body = serde_json::to_vec(&page).expect("JSON");
        }
        Ok(response)
    }
}

#[test]
fn a_device_the_relay_left_out_of_a_new_list_is_refused_and_joins_again() {
    let plain = InProcess::new();
    let phrase = phrase(1);
    let first = create(&plain, &phrase);
    let left_out = join(&plain, &phrase);
    first.synced(&plain);
    left_out.synced(&plain);

    let relay = DeviceLists::new(plain);
    relay.learn_account(&phrase);
    let omitting = OmitDevice {
        inner: relay.clone(),
        device: left_out.id(),
    };
    let third = join(&omitting, &phrase);
    let devices: Vec<DeviceId> = listed(&relay, &phrase)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert!(!devices.contains(&left_out.id()));
    assert!(devices.contains(&third.id()));

    let refused = left_out.sync(&relay);
    assert!(
        matches!(refused, Err(SyncError::DeviceNotListed)),
        "{refused:?}"
    );
    assert_eq!(
        left_out
            .store()
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .state,
        EnrollmentState::Enrolled,
        "a device that is not listed stays enrolled, so that joining again finishes it"
    );

    left_out.join(&relay, &phrase).expect("join again");
    assert!(listed(&relay, &phrase).contains(&(left_out.id(), DeviceState::Live)));
    left_out.synced(&relay);
}

#[test]
fn two_devices_joining_at_once_both_end_on_the_list() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let racer = tempfile::tempdir().expect("home");
    let racer_path = racer.path().to_owned();
    let racing_relay = relay.clone();
    *relay.before_append.lock().expect("hook") = Some(Box::new(move || {
        let file = secrets(&racer_path);
        join_account(
            &mut store(&racer_path),
            &racing_relay,
            &mut random(),
            enroll(&support::phrase(1), &file),
        )
        .expect("the racer joins");
    }));

    let second = join(&relay, &phrase);
    let racer = Device { home: racer };

    let devices: Vec<DeviceId> = listed(&relay, &phrase)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(devices, vec![first.id(), racer.id(), second.id()]);
    for device in [&first, &second, &racer] {
        device.synced(&relay);
    }
}

#[test]
fn a_join_stopped_before_its_entry_is_finished_by_joining_again() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    relay.drop_appends.store(1, Ordering::SeqCst);
    let second = Device {
        home: tempfile::tempdir().expect("home"),
    };

    let stopped = second.join(&relay, &phrase);
    assert!(matches!(stopped, Err(SyncError::Offline(_))), "{stopped:?}");
    assert_eq!(
        second
            .store()
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .state,
        EnrollmentState::Enrolled
    );
    let device = second.id();
    let refused = second.sync(&relay);
    assert!(
        matches!(refused, Err(SyncError::DeviceNotListed)),
        "{refused:?}"
    );

    second.join(&relay, &phrase).expect("join again");
    assert_eq!(second.id(), device, "the same device ID");
    assert_eq!(
        listed(&relay, &phrase),
        vec![(first.id(), DeviceState::Live), (device, DeviceState::Live)]
    );
    second.synced(&relay);
}

#[test]
fn a_removed_device_stops_syncing_keeps_its_store_and_leaves_the_warning_to_front_ends() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let second = join(&relay, &phrase);
    first.synced(&relay);
    second.synced(&relay);
    add_task(&mut second.store(), INBOX, "before the removal");
    second.synced(&relay);
    first.synced(&relay);

    let stream = inbox_stream(&first, &relay);
    let mut signed = signed_by(&relay, &phrase, stream, second.id());
    signed.extend(signed_by(&relay, &phrase, keyring(&phrase), second.id()));
    remove(&relay, &phrase, second.id(), digests(&phrase, &signed));

    let removed = second.sync(&relay);
    let Err(error @ SyncError::DeviceRemoved { .. }) = removed else {
        panic!("{removed:?}");
    };
    // Front ends word the date in the local time zone; this message, for
    // logs, carries none, so the two cannot disagree.
    assert_eq!(
        error.to_string(),
        "this device was removed from your account; its tasks stay here and no longer sync"
    );
    let store = second.store();
    assert_eq!(
        store.enrollment().expect("read").expect("enrolled").state,
        EnrollmentState::Disabled
    );
    // The front end that shows the warning marks it, whoever synced: a
    // daemon that finds the removal shows nothing.
    assert!(matches!(
        store.own_device_state().expect("state"),
        Some(OwnDeviceState::Removed {
            reported: false,
            ..
        })
    ));
    drop(store);
    assert!(matches!(second.sync(&relay), Err(SyncError::NotEnrolled)));
    let store = second.store();
    assert!(
        matches!(
            store.own_device_state().expect("state"),
            Some(OwnDeviceState::Removed {
                reported: false,
                ..
            })
        ),
        "a later sync does not mark it either"
    );
    drop(store);
    assert_eq!(
        second.titles(),
        vec!["before the removal"],
        "the store is kept"
    );
    assert!(matches!(second.sync(&relay), Err(SyncError::NotEnrolled)));

    first.synced(&relay);
    assert_eq!(
        first.titles(),
        vec!["before the removal"],
        "its manifest lists it"
    );
    assert_eq!(
        listed(&relay, &phrase)[1],
        (second.id(), DeviceState::Removed)
    );
}

#[test]
fn a_retired_device_stops_and_others_go_on_accepting_what_it_signed() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let second = join(&relay, &phrase);
    first.synced(&relay);
    second.synced(&relay);
    add_task(&mut second.store(), INBOX, "before retiring");
    second.synced(&relay);

    let account = account_of(&phrase);
    let chain = relay.chain(account).expect("a list");
    let own = secrets(second.path()).load().expect("load").expect("keys");
    let retire = DeviceListRecord::Retire {
        device_id: second.id(),
        time: 1_800_000_000,
    };
    relay
        .append(device_entry(&own.device, &chain, retire))
        .expect("the relay takes the retirement");

    let retired = second.sync(&relay);
    assert!(
        matches!(retired, Err(SyncError::DeviceRetired { .. })),
        "{retired:?}"
    );
    assert_eq!(
        second
            .store()
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .state,
        EnrollmentState::Disabled
    );
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["before retiring"]);
}

/// Answers every stream route with `403 device_removed`.
struct RefusesStreams<T> {
    inner: T,
}

impl<T: Transport> Transport for RefusesStreams<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.path.starts_with("/v1/streams/") {
            return Ok(Response {
                status: 403,
                body: br#"{"code":"device_removed"}"#.to_vec(),
                retry_after: None,
                request_id: None,
            });
        }
        self.inner.send(request)
    }
}

#[test]
fn a_refusal_is_never_acted_on_without_the_list() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    first.synced(&relay);

    let refused = first.sync(&RefusesStreams {
        inner: relay.clone(),
    });
    assert!(
        matches!(refused, Err(SyncError::RelayFault(_))),
        "{refused:?}"
    );
    assert_eq!(
        first
            .store()
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .state,
        EnrollmentState::Enrolled
    );
    first.synced(&relay);
}

#[test]
fn a_removed_devices_envelope_counts_only_if_its_manifest_lists_it() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let removed = join(&relay, &phrase);
    let late = join(&relay, &phrase);
    first.synced(&relay);
    removed.synced(&relay);
    add_task(&mut removed.store(), INBOX, "listed");
    removed.synced(&relay);
    let stream = inbox_stream(&first, &relay);
    let mut manifest = signed_by(&relay, &phrase, stream, removed.id());
    manifest.extend(signed_by(&relay, &phrase, keyring(&phrase), removed.id()));
    // Written after the manifest was made: the relay helps the removed device.
    add_task(&mut removed.store(), INBOX, "not listed");
    add_project(&mut removed.store(), OTHER, "Other");
    removed.synced(&relay);
    remove(&relay, &phrase, removed.id(), digests(&phrase, &manifest));

    let outcome = late.synced(&relay);
    assert_eq!(late.titles(), vec!["listed"]);
    assert!(outcome.pull.rejected >= 1, "{:?}", outcome.pull);
    assert!(
        !late.maps(&relay, OTHER),
        "the keyring record is kept and not applied"
    );
    add_task(&mut late.store(), INBOX, "after");
    late.synced(&relay);
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["after", "listed"]);
}

#[test]
fn a_keyring_record_applied_before_the_removal_is_judged_again() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let removed = join(&relay, &phrase);
    first.synced(&relay);
    removed.synced(&relay);
    let mut manifest = signed_by(&relay, &phrase, keyring(&phrase), removed.id());
    add_project(&mut removed.store(), OTHER, "Other");
    removed.synced(&relay);
    first.synced(&relay);
    assert!(first.stream(OTHER).is_some(), "applied before the removal");
    assert!(first.has_project(OTHER));

    manifest.extend(signed_by(
        &relay,
        &phrase,
        inbox_stream(&first, &relay),
        removed.id(),
    ));
    remove(&relay, &phrase, removed.id(), digests(&phrase, &manifest));
    let mut store = first.store();
    let mut engine = first.engine(&mut store, &relay);
    engine.sync_device_list().expect("the list");
    assert_eq!(
        engine.latest_epoch(&OTHER),
        None,
        "its manifest lacks the project's key"
    );
    drop(engine);
    drop(store);
    assert_eq!(
        first.stream(OTHER),
        None,
        "and it stays so when the engine opens"
    );

    assert!(
        !first.has_project(OTHER),
        "the ops that made the project are judged again too"
    );

    // So the device proposes no key of its own for it.
    first.synced(&relay);
    assert_eq!(first.stream(OTHER), None);
    assert!(!first.has_project(OTHER));
}

/// Makes the device's store look as version 25 left it, then opens it
/// again, which upgrades it.
fn as_if_upgraded_from_25(device: &Device) {
    let path = device.path().join("tracker.sqlite3");
    let connection = rusqlite::Connection::open(&path).expect("open");
    connection
        .execute_batch(
            "DROP TABLE sync_own_envelopes;
             ALTER TABLE tasks DROP COLUMN creator;
             PRAGMA user_version = 25;",
        )
        .expect("store should look like version 25");
    drop(connection);
    drop(device.store());
}

/// The account's first device, a device that is removed later, and one
/// that joins and syncs before the removal is made; the removed device
/// wrote "listed" before its manifest was made and "not listed" after it.
/// The first device applied both before the removal.
fn removed_after_writing(relay: &Relay, phrase: &RecoveryPhrase) -> (Device, Device, Device) {
    let first = create(relay, phrase);
    let removed = join(relay, phrase);
    let late = join(relay, phrase);
    first.synced(relay);
    removed.synced(relay);
    add_task(&mut removed.store(), INBOX, "listed");
    removed.synced(relay);
    let stream = inbox_stream(&first, relay);
    let mut manifest = signed_by(relay, phrase, stream, removed.id());
    manifest.extend(signed_by(relay, phrase, keyring(phrase), removed.id()));
    add_task(&mut removed.store(), INBOX, "not listed");
    removed.synced(relay);
    first.synced(relay);
    assert_eq!(first.titles(), vec!["listed", "not listed"]);
    remove(relay, phrase, removed.id(), digests(phrase, &manifest));
    (first, removed, late)
}

#[test]
fn an_op_applied_before_the_removal_and_missing_from_the_manifest_stops_counting() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, _removed, late) = removed_after_writing(&relay, &phrase);

    let outcome = first.synced(&relay);
    assert_eq!(first.titles(), vec!["listed"], "the listed op stays");
    assert_eq!(outcome.pull.rejected, 1, "{:?}", outcome.pull);
    assert_eq!(first.store().sync_counts().expect("counts").2, 1);

    // A device that learned of the removal before it pulled the op ends
    // alike.
    late.synced(&relay);
    assert_eq!(late.titles(), first.titles());
    assert_eq!(
        late.store().sync_counts().expect("counts").2,
        first.store().sync_counts().expect("counts").2
    );

    // Judged once: syncing again and reopening change nothing.
    let again = first.synced(&relay);
    assert_eq!(again.pull.rejected, 0, "{:?}", again.pull);
    let reopened = first.store();
    assert_eq!(reopened.sync_counts().expect("counts").2, 1);
    drop(reopened);
    assert_eq!(first.titles(), vec!["listed"]);

    add_task(&mut first.store(), INBOX, "after");
    first.synced(&relay);
    late.synced(&relay);
    assert_eq!(late.titles(), vec!["after", "listed"]);
}

#[test]
fn an_upgraded_store_judges_its_earlier_ops_once_it_has_read_their_streams() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, _removed, _late) = removed_after_writing(&relay, &phrase);
    as_if_upgraded_from_25(&first);

    let mut store = first.store();
    let mut engine = first.engine(&mut store, &relay);
    engine.sync_device_list().expect("the list");
    drop(engine);
    drop(store);
    assert_eq!(
        first.titles(),
        vec!["listed", "not listed"],
        "the verdict waits until the stream is read again"
    );

    first.synced(&relay);
    assert_eq!(first.titles(), vec!["listed"]);
    assert!(first.store().digest_reads().expect("reads").is_empty());
    assert_eq!(first.store().sync_counts().expect("counts").2, 1);
}

/// Serves, in place of the envelope with wire op ID `op` in `stream`, a
/// forgery with the same header and other ciphertext, which no device
/// signed: a dishonest relay needs no key for it.
struct ForgesEnvelope<T> {
    inner: T,
    stream: StreamId,
    op: serde_json::Value,
}

impl<T: Transport> Transport for ForgesEnvelope<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let pull = request.method == tracker_sync::Method::Get
            && request
                .path
                .starts_with(&format!("/v1/streams/{}?after=", self.stream));
        let mut response = self.inner.send(request)?;
        if pull && response.status == 200 {
            let mut body: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
            for entry in body["entries"].as_array_mut().expect("entries") {
                let envelope = &mut entry["envelope"];
                if envelope["op_id"] != self.op {
                    continue;
                }
                let ciphertext = envelope["ciphertext"].as_str().expect("ciphertext");
                let first = if ciphertext.starts_with('A') {
                    'B'
                } else {
                    'A'
                };
                envelope["ciphertext"] =
                    serde_json::Value::String(format!("{first}{}", &ciphertext[1..]));
            }
            response.body = serde_json::to_vec(&body).expect("JSON");
        }
        Ok(response)
    }
}

#[test]
fn the_read_of_an_upgraded_store_records_nothing_from_a_forged_envelope() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, removed, _late) = removed_after_writing(&relay, &phrase);
    let stream = inbox_stream(&first, &relay);
    // The removed device's first envelope there holds "listed", which its
    // manifest lists.
    let listed = signed_by(&relay, &phrase, stream, removed.id())
        .into_iter()
        .next()
        .expect("the removed device wrote in the Inbox");
    as_if_upgraded_from_25(&first);
    let forging = ForgesEnvelope {
        inner: relay.clone(),
        stream,
        op: serde_json::to_value(listed.op_id).expect("JSON"),
    };

    let outcome = first.sync(&forging).expect("sync");
    assert_eq!(
        first.titles(),
        vec!["listed", "not listed"],
        "nothing is judged on what the relay forged"
    );
    assert_eq!(outcome.pull.rejected, 0, "{:?}", outcome.pull);
    assert!(
        matches!(
            outcome.pull.faults.as_slice(),
            [(faulty, SyncError::RelayFault(_))] if *faulty == stream
        ),
        "{:?}",
        outcome.pull.faults
    );
    assert_eq!(first.store().digest_reads().expect("reads").len(), 1);

    // An honest relay: the read resumes and the listed op still counts.
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["listed"]);
    assert!(first.store().digest_reads().expect("reads").is_empty());
}

/// Serves, in place of each envelope whose wire op ID is a key of
/// `envelopes` in `stream`, the envelope it maps to.
struct ReplacesEnvelopes<T> {
    inner: T,
    stream: StreamId,
    envelopes: Vec<(serde_json::Value, serde_json::Value)>,
}

impl<T: Transport> Transport for ReplacesEnvelopes<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let pull = request.method == tracker_sync::Method::Get
            && request
                .path
                .starts_with(&format!("/v1/streams/{}?after=", self.stream));
        let mut response = self.inner.send(request)?;
        if pull && response.status == 200 {
            let mut body: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
            for entry in body["entries"].as_array_mut().expect("entries") {
                if let Some((_, replacement)) = self
                    .envelopes
                    .iter()
                    .find(|(op, _)| entry["envelope"]["op_id"] == *op)
                {
                    entry["envelope"] = replacement.clone();
                }
            }
            response.body = serde_json::to_vec(&body).expect("JSON");
        }
        Ok(response)
    }
}

/// Whoever holds a removed device's key also holds the account's content
/// and op ID keys, so with the relay they can serve, in place of a live
/// device's envelope, the same op sealed again and signed with the removed
/// device's key. Returns the first device, which applied the live device's
/// "by the live device" before the removal and is upgraded, the Inbox
/// stream, and a relay that serves those forgeries.
fn live_ops_sealed_again_by_the_removed_device(
    relay: &Relay,
    phrase: &RecoveryPhrase,
) -> (Device, StreamId, ReplacesEnvelopes<Relay>) {
    use tracker_proto::{Ciphertext, EnvelopeHeader, EnvelopeSignature, WireOpId};

    let first = create(relay, phrase);
    let removed = join(relay, phrase);
    let live = join(relay, phrase);
    first.synced(relay);
    removed.synced(relay);
    live.synced(relay);
    add_task(&mut live.store(), INBOX, "by the live device");
    live.synced(relay);
    first.synced(relay);
    removed.synced(relay);
    let stream = inbox_stream(&first, relay);
    let mut manifest = signed_by(relay, phrase, stream, removed.id());
    manifest.extend(signed_by(relay, phrase, keyring(phrase), removed.id()));
    remove(relay, phrase, removed.id(), digests(phrase, &manifest));

    // The live device's ops, sealed again by the removed device's holder.
    let keys = secrets(removed.path()).load().expect("load").expect("keys");
    let op_id_key = keys.op_id_key.for_stream(stream.as_bytes());
    let live_ops: Vec<tracker_core::Op> = first
        .store()
        .all_ops()
        .expect("ops")
        .into_iter()
        .filter(|op| *op.device.as_bytes() == *live.id().as_bytes())
        .collect();
    assert!(!live_ops.is_empty());
    let envelopes = {
        let mut store = removed.store();
        let engine = removed.engine(&mut store, relay);
        let (_, key) = engine.project_key(&INBOX, KeyEpoch::FIRST).expect("key");
        live_ops
            .iter()
            .map(|op| {
                let header = EnvelopeHeader {
                    account: account_of(phrase),
                    stream,
                    op_id: WireOpId::from_bytes(op_id_key.wire_op_id(op.id.as_bytes())),
                    key_epoch: 1,
                    device: removed.id(),
                };
                let ciphertext = Ciphertext::try_from(
                    key.seal(&header.aad(), &op.to_cbor().expect("cbor"), &mut random())
                        .expect("seal"),
                )
                .expect("ciphertext");
                let sig = EnvelopeSignature::from_bytes(
                    keys.device.sign(&header.signature_frame(&ciphertext)),
                );
                let forged = Envelope {
                    v: tracker_proto::VERSION,
                    stream,
                    op_id: header.op_id,
                    key_epoch: 1,
                    device: header.device,
                    ciphertext,
                    sig,
                };
                (
                    serde_json::to_value(header.op_id).expect("JSON"),
                    serde_json::to_value(&forged).expect("JSON"),
                )
            })
            .collect()
    };
    as_if_upgraded_from_25(&first);
    let forging = ReplacesEnvelopes {
        inner: relay.clone(),
        stream,
        envelopes,
    };
    (first, stream, forging)
}

/// The upgraded store's read must not take a forgery for the envelope the
/// op came in, or the op, missing from the removed device's manifest,
/// would stop counting.
#[test]
fn the_read_of_an_upgraded_store_does_not_take_a_live_devices_op_for_the_removed_devices() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, stream, forging) = live_ops_sealed_again_by_the_removed_device(&relay, &phrase);

    let outcome = first.sync(&forging).expect("sync");
    assert!(
        first.titles().contains(&"by the live device".to_owned()),
        "{:?}",
        first.titles()
    );
    assert_eq!(outcome.pull.rejected, 0, "{:?}", outcome.pull);
    assert!(
        matches!(
            outcome.pull.faults.as_slice(),
            [(faulty, SyncError::RelayFault(_))] if *faulty == stream
        ),
        "the relay changed the stream: {:?}",
        outcome.pull.faults
    );
    assert_eq!(first.store().digest_reads().expect("reads").len(), 1);

    // Judged again with an honest relay, the op still counts.
    let outcome = first.synced(&relay);
    assert_eq!(outcome.pull.rejected, 0, "{:?}", outcome.pull);
    assert!(first.titles().contains(&"by the live device".to_owned()));
    assert!(first.store().digest_reads().expect("reads").is_empty());
    assert_eq!(first.store().sync_counts().expect("counts").2, 0);
}

/// An op with no recorded signer, as one applied before signers were
/// recorded, is not tied to any envelope by the read, so it keeps counting.
#[test]
fn the_read_ties_no_envelope_to_an_op_with_no_recorded_signer() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, _stream, forging) = live_ops_sealed_again_by_the_removed_device(&relay, &phrase);
    rusqlite::Connection::open(first.path().join("tracker.sqlite3"))
        .expect("open")
        .execute_batch("DELETE FROM sync_signers;")
        .expect("as before signers were recorded");

    let outcome = first.sync(&forging).expect("sync");

    assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
    assert!(first.store().digest_reads().expect("reads").is_empty());
    assert_eq!(outcome.pull.rejected, 0, "{:?}", outcome.pull);
    assert!(first.titles().contains(&"by the live device".to_owned()));
    first.synced(&relay);
    assert!(first.titles().contains(&"by the live device".to_owned()));
    assert_eq!(first.store().sync_counts().expect("counts").2, 0);
}

#[test]
fn nothing_is_judged_again_without_a_removed_device() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let second = join(&relay, &phrase);
    first.synced(&relay);
    second.synced(&relay);
    add_task(&mut second.store(), INBOX, "kept");
    second.synced(&relay);
    first.synced(&relay);
    let retire = DeviceListRecord::Retire {
        device_id: second.id(),
        time: 1_800_000_000,
    };
    let own = secrets(second.path()).load().expect("load").expect("keys");
    let chain = relay.chain(account_of(&phrase)).expect("a list");
    relay
        .append(device_entry(&own.device, &chain, retire))
        .expect("the relay takes the retirement");

    let outcome = first.synced(&relay);
    assert_eq!(outcome.pull.rejected, 0, "{:?}", outcome.pull);
    assert_eq!(first.titles(), vec!["kept"]);
    assert_eq!(first.store().sync_counts().expect("counts").2, 0);
}

#[test]
fn a_removed_devices_envelope_waits_until_its_manifest_is_verified() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let removed = join(&relay, &phrase);
    first.synced(&relay);
    removed.synced(&relay);
    first.synced(&relay);
    add_task(&mut removed.store(), INBOX, "waits");
    removed.synced(&relay);
    let stream = inbox_stream(&first, &relay);
    let mut manifest = signed_by(&relay, &phrase, stream, removed.id());
    manifest.extend(signed_by(&relay, &phrase, keyring(&phrase), removed.id()));
    remove(&relay, &phrase, removed.id(), digests(&phrase, &manifest));
    relay.state.lock().expect("state").hide_manifests = true;

    let outcome = first.sync(&relay).expect("sync");
    assert!(
        matches!(
            outcome.pull.faults.as_slice(),
            [(waiting, SyncError::DeviceRemovalUnreadable)] if *waiting == stream
        ),
        "{:?}",
        outcome.pull.faults
    );
    assert!(first.titles().is_empty());

    relay.state.lock().expect("state").hide_manifests = false;
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["waits"]);
}

#[test]
fn an_envelope_of_a_device_the_list_does_not_hold_is_a_relay_fault() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    first.synced(&relay);
    // Enrolled behind the list's back, as a dishonest relay allows.
    let unlisted = join(&relay.inner, &phrase);
    unlisted.synced(&relay.inner);
    add_task(&mut unlisted.store(), INBOX, "unlisted");
    unlisted.synced(&relay.inner);

    let outcome = first.sync(&relay).expect("sync");
    assert!(
        matches!(
            outcome.pull.faults.as_slice(),
            [(_, SyncError::RelayFault(_))]
        ),
        "{:?}",
        outcome.pull.faults
    );
    assert!(first.titles().is_empty());
}

#[test]
fn a_device_manifest_that_does_not_match_its_removal_is_a_relay_fault() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let removed = join(&relay, &phrase);
    first.synced(&relay);
    removed.synced(&relay);
    remove(&relay, &phrase, removed.id(), Vec::new());
    relay.put_manifest(
        account_of(&phrase),
        removed.id(),
        vec![EnvelopeDigest::from_bytes([7; 32])],
    );

    let fault = first.sync(&relay);
    assert!(matches!(fault, Err(SyncError::RelayFault(_))), "{fault:?}");
}

#[test]
fn an_unknown_record_type_on_the_own_list_needs_an_upgrade() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let account = account_of(&phrase);
    let chain = relay.chain(account).expect("a list");
    let mut entry = account_entry(
        &phrase,
        &chain,
        add_record(
            DeviceId::from_bytes([5; 16]),
            DeviceKey::from_bytes([6; 32]),
        ),
    );
    entry.record = DeviceListRecordBytes::try_from(vec![0x07, 1, 2, 3]).expect("record");
    relay.inject(account, entry);

    let stopped = first.sync(&relay);
    assert!(
        matches!(stopped, Err(SyncError::UpgradeNeeded(_))),
        "{stopped:?}"
    );
    let head = first
        .store()
        .device_list_head(tracker_core::SyncAccountId::from_bytes(*account.as_bytes()))
        .expect("head");
    assert_eq!(head, 1, "the unknown entry is not stored");
}

#[test]
fn a_keyring_generation_is_verified_and_stored_then_needs_an_upgrade() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let account = account_of(&phrase);
    let chain = relay.chain(account).expect("a list");
    let generation = DeviceListRecord::Generation {
        generation: 1,
        key_check: tracker_proto::KeyCheck::from_bytes([3; 32]),
        time: 1_800_000_000,
    };
    relay.inject(account, account_entry(&phrase, &chain, generation));

    let stopped = first.sync(&relay);
    assert!(
        matches!(stopped, Err(SyncError::UpgradeNeeded(_))),
        "{stopped:?}"
    );
    let head = first
        .store()
        .device_list_head(tracker_core::SyncAccountId::from_bytes(*account.as_bytes()))
        .expect("head");
    assert_eq!(head, 2, "a generation is verified and read on");
    assert!(matches!(
        first.sync(&relay),
        Err(SyncError::UpgradeNeeded(_))
    ));
}

#[test]
fn an_entry_that_does_not_verify_stops_sync_as_a_relay_fault() {
    type Entry = Box<dyn Fn(&tracker_proto::DeviceListChain) -> tracker_proto::DeviceListEntry>;
    let phrase = phrase(1);
    let cases: Vec<(&str, Entry)> = vec![
        (
            "signed by another account",
            Box::new(|chain| {
                account_entry(
                    &support::phrase(2),
                    chain,
                    add_record(
                        DeviceId::from_bytes([5; 16]),
                        DeviceKey::from_bytes([6; 32]),
                    ),
                )
            }),
        ),
        (
            "a wrong index",
            Box::new(|chain| {
                let mut entry = account_entry(
                    &support::phrase(1),
                    chain,
                    add_record(
                        DeviceId::from_bytes([5; 16]),
                        DeviceKey::from_bytes([6; 32]),
                    ),
                );
                entry.index = tracker_proto::Sequence::new(3).expect("index");
                entry
            }),
        ),
        (
            "a wrong prev",
            Box::new(|chain| {
                let mut entry = account_entry(
                    &support::phrase(1),
                    chain,
                    add_record(
                        DeviceId::from_bytes([5; 16]),
                        DeviceKey::from_bytes([6; 32]),
                    ),
                );
                entry.prev = tracker_proto::DeviceListHash::from_bytes([9; 32]);
                entry
            }),
        ),
        (
            "another account's frame",
            Box::new(|chain| {
                let mut entry = account_entry(
                    &support::phrase(1),
                    chain,
                    add_record(
                        DeviceId::from_bytes([5; 16]),
                        DeviceKey::from_bytes([6; 32]),
                    ),
                );
                entry.account = account_of(&support::phrase(2));
                entry
            }),
        ),
        (
            "a device added twice",
            Box::new(|chain| {
                let listed = chain.devices()[0];
                account_entry(
                    &support::phrase(1),
                    chain,
                    add_record(listed.device_id, DeviceKey::from_bytes([6; 32])),
                )
            }),
        ),
        (
            "the removal of a device never added",
            Box::new(|chain| {
                account_entry(
                    &support::phrase(1),
                    chain,
                    DeviceListRecord::Remove {
                        device_id: DeviceId::from_bytes([5; 16]),
                        time: 1,
                        count: 0,
                        manifest_hash: device_manifest_hash(
                            chain.account(),
                            DeviceId::from_bytes([5; 16]),
                            &[],
                        ),
                    },
                )
            }),
        ),
    ];
    for (case, entry) in cases {
        let relay = relay();
        let first = create(&relay, &phrase);
        let account = account_of(&phrase);
        let chain = relay.chain(account).expect("a list");
        relay.inject(account, entry(&chain));
        let fault = first.sync(&relay);
        assert!(
            matches!(fault, Err(SyncError::RelayFault(_))),
            "{case}: {fault:?}"
        );
    }
}

/// Retires `device` with its own key, as the retirement command will.
fn retire(relay: &Relay, phrase: &RecoveryPhrase, device: &Device) {
    let chain = relay.chain(account_of(phrase)).expect("a list");
    let own = secrets(device.path()).load().expect("load").expect("keys");
    let record = DeviceListRecord::Retire {
        device_id: device.id(),
        time: 1_800_000_000,
    };
    relay
        .append(device_entry(&own.device, &chain, record))
        .expect("the relay takes the retirement");
}

/// The public key of the device key in `device`'s secret storage.
fn stored_key(device: &Device) -> [u8; 32] {
    secrets(device.path())
        .load()
        .expect("load")
        .expect("keys")
        .device
        .public()
}

fn enrollment_state(device: &Device) -> EnrollmentState {
    device
        .store()
        .enrollment()
        .expect("read")
        .expect("enrolled")
        .state
}

/// Two devices that have synced, the second with a task in the Inbox that
/// the relay holds.
fn two_devices(relay: &Relay, phrase: &RecoveryPhrase) -> (Device, Device) {
    let first = create(relay, phrase);
    let second = join(relay, phrase);
    first.synced(relay);
    second.synced(relay);
    add_task(&mut second.store(), INBOX, "before");
    second.synced(relay);
    first.synced(relay);
    (first, second)
}

/// Removes `device` with a manifest of every envelope it signed in the
/// Inbox and the keyring, as the relay holds them.
fn remove_signed(relay: &Relay, phrase: &RecoveryPhrase, first: &Device, device: &Device) {
    let stream = inbox_stream(first, relay);
    let mut signed = signed_by(relay, phrase, stream, device.id());
    signed.extend(signed_by(relay, phrase, keyring(phrase), device.id()));
    remove(relay, phrase, device.id(), digests(phrase, &signed));
}

#[test]
fn a_new_device_joins_an_account_that_removed_a_device() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    remove_signed(&relay, &phrase, &first, &second);

    // The relay serves manifests only to live devices, so a device that is
    // not on the list yet reads them once its entry is stored.
    let third = join(&relay, &phrase);
    third.synced(&relay);
    assert_eq!(third.titles(), vec!["before"]);
    assert!(listed(&relay, &phrase).contains(&(third.id(), DeviceState::Live)));
}

#[test]
fn a_removed_device_joins_again_as_a_new_device_and_keeps_its_data() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    remove_signed(&relay, &phrase, &first, &second);
    assert!(matches!(
        second.sync(&relay),
        Err(SyncError::DeviceRemoved { .. })
    ));
    let old = second.id();
    let old_key = stored_key(&second);

    second.join(&relay, &phrase).expect("join again");

    let new = second.id();
    assert_ne!(new, old, "a new device ID");
    assert_ne!(stored_key(&second), old_key, "a new device key");
    let enrollment = second
        .store()
        .enrollment()
        .expect("read")
        .expect("enrolled");
    assert_eq!(enrollment.state, EnrollmentState::Enrolled);
    assert_eq!(enrollment.device_key, stored_key(&second));
    assert_eq!(
        listed(&relay, &phrase),
        vec![
            (first.id(), DeviceState::Live),
            (old, DeviceState::Removed),
            (new, DeviceState::Live)
        ]
    );
    second.synced(&relay);
    assert_eq!(second.titles(), vec!["before"], "its data is kept");
    assert_eq!(
        second.store().own_device_state().expect("state"),
        Some(OwnDeviceState::Live)
    );
    let account = tracker_core::SyncAccountId::from_bytes(*account_of(&phrase).as_bytes());
    assert!(
        second
            .store()
            .device_manifest(account, tracker_core::DeviceId::from_bytes(*old.as_bytes()))
            .expect("read")
            .is_some(),
        "it reads its former ID's manifest as any device of the account does"
    );

    add_task(&mut second.store(), INBOX, "as a new device");
    second.synced(&relay);
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["as a new device", "before"]);
    add_task(&mut first.store(), INBOX, "from the first");
    first.synced(&relay);
    second.synced(&relay);
    assert_eq!(
        second.titles(),
        vec!["as a new device", "before", "from the first"]
    );
}

#[test]
fn a_retired_device_joins_again_as_a_new_device() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    retire(&relay, &phrase, &second);
    assert!(matches!(
        second.sync(&relay),
        Err(SyncError::DeviceRetired { .. })
    ));
    let old = second.id();
    let old_key = stored_key(&second);

    second.join(&relay, &phrase).expect("join again");

    let new = second.id();
    assert_ne!(new, old);
    assert_ne!(stored_key(&second), old_key);
    assert_eq!(
        listed(&relay, &phrase),
        vec![
            (first.id(), DeviceState::Live),
            (old, DeviceState::Retired),
            (new, DeviceState::Live)
        ]
    );
    second.synced(&relay);
    add_task(&mut second.store(), INBOX, "as a new device");
    second.synced(&relay);
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["as a new device", "before"]);
    assert_eq!(second.titles(), vec!["as a new device", "before"]);
}

/// A device that joins again already has the account's person ID, so none
/// of its ops is restamped, and none it pushed is rewritten.
#[test]
fn a_device_that_joins_again_rewrites_no_op() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    first.synced(&relay);
    let second = Device {
        home: tempfile::tempdir().expect("home"),
    };
    add_project(&mut second.store(), OTHER, "Work");
    add_task(&mut second.store(), OTHER, "made before joining");
    second.join(&relay, &phrase).expect("join");
    second.synced(&relay);
    let (person, _) = first
        .store()
        .local_identity()
        .expect("read")
        .expect("identity");
    let pushed = second.store().all_stored_ops().expect("ops");
    assert!(
        pushed
            .iter()
            .all(|stored| stored.op.actor.as_bytes() == person.as_bytes()),
        "the first join restamped them"
    );
    assert!(second.store().outbox().expect("outbox").is_empty());
    retire(&relay, &phrase, &second);
    assert!(second.sync(&relay).is_err());

    second.join(&relay, &phrase).expect("join again");
    second.synced(&relay);

    let after = second.store().all_stored_ops().expect("ops");
    assert!(
        pushed.iter().all(|stored| after.contains(stored)),
        "every pushed op is as it was"
    );
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["made before joining"]);
}

#[test]
fn the_former_id_stays_refused_after_the_device_joins_again() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    remove_signed(&relay, &phrase, &first, &second);
    assert!(second.sync(&relay).is_err());
    // A copy of the removed device, as a backup or a stolen disk would hold.
    let copy = Device {
        home: tempfile::tempdir().expect("home"),
    };
    copy_dir(second.path(), copy.path());

    second.join(&relay, &phrase).expect("join again");
    second.synced(&relay);

    copy.store()
        .set_enrollment_state(EnrollmentState::Enrolled)
        .expect("enable the copy");
    let refused = copy.sync(&relay);
    assert!(
        matches!(refused, Err(SyncError::DeviceRemoved { .. })),
        "{refused:?}"
    );
    assert_ne!(copy.id(), second.id());
    first.synced(&relay);
    assert!(
        listed(&relay, &phrase).contains(&(second.id(), DeviceState::Live)),
        "the other devices see the new device"
    );
}

fn copy_dir(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).expect("read") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            std::fs::create_dir(&target).expect("create");
            std::fs::set_permissions(&target, entry.metadata().expect("metadata").permissions())
                .expect("permissions");
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy");
        }
    }
}

/// Fails every push of envelopes after sealing them, as a connection lost
/// before the request reached the relay.
struct DropsPushes<T> {
    inner: T,
}

impl<T: Transport> Transport for DropsPushes<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == tracker_sync::Method::Post && request.path.ends_with("/ops") {
            return Err(TransportError::Offline("connection dropped".to_owned()));
        }
        self.inner.send(request)
    }
}

#[test]
fn unsent_changes_of_the_former_device_stay_here_and_are_never_sent() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    add_task(&mut second.store(), INBOX, "sealed, not sent");
    assert!(
        second
            .sync(&DropsPushes {
                inner: relay.clone()
            })
            .is_err()
    );
    add_task(&mut second.store(), INBOX, "not sealed");
    let unsent: Vec<tracker_core::OpId> = second
        .store()
        .outbox()
        .expect("outbox")
        .into_iter()
        .map(|entry| entry.op.id)
        .collect();
    assert_eq!(unsent.len(), 2);
    assert!(
        second.store().outbox().expect("outbox")[0]
            .envelope
            .is_some(),
        "one is sealed with the former key"
    );
    remove_signed(&relay, &phrase, &first, &second);
    assert!(second.sync(&relay).is_err());
    let old = second.id();
    let stream = inbox_stream(&first, &relay);
    let held = relay
        .inner
        .entries(*account_of(&phrase).as_bytes(), *stream.as_bytes())
        .len();

    second.join(&relay, &phrase).expect("join again");
    let outcome = second.synced(&relay);
    first.synced(&relay);

    assert_eq!(
        relay
            .inner
            .entries(*account_of(&phrase).as_bytes(), *stream.as_bytes())
            .len(),
        held,
        "nothing of the former device is sent, under either key: {:?}",
        outcome.push
    );
    assert_eq!(first.titles(), vec!["before"]);
    assert_eq!(signed_by(&relay, &phrase, stream, old).len(), 1);
    let store = second.store();
    let logged: Vec<tracker_core::OpId> = store
        .all_ops()
        .expect("ops")
        .iter()
        .map(|op| op.id)
        .collect();
    for op in &unsent {
        assert!(logged.contains(op), "kept in the log");
    }
    assert!(store.outbox().expect("outbox").is_empty(), "and never sent");
    assert_eq!(store.sync_counts().expect("counts").0, 0);
    drop(store);
    // The open question of what this device shows: as for a removed
    // member's unsent changes, they stay in its view.
    assert_eq!(
        second.titles(),
        vec!["before", "not sealed", "sealed, not sent"]
    );

    add_task(&mut second.store(), INBOX, "as a new device");
    second.synced(&relay);
    first.synced(&relay);
    assert_eq!(first.titles(), vec!["as a new device", "before"]);
}

#[test]
fn a_join_again_stopped_before_registering_resumes_with_the_same_new_identity() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    remove_signed(&relay, &phrase, &first, &second);
    assert!(second.sync(&relay).is_err());
    let old = second.id();

    let stopped = second.join(
        &support::Failing {
            inner: relay.clone(),
            path: "/v1/challenges",
            after_sending: false,
            failures: AtomicUsize::new(1),
        },
        &phrase,
    );
    assert!(matches!(stopped, Err(SyncError::Offline(_))), "{stopped:?}");
    let chosen = second.id();
    let chosen_key = stored_key(&second);
    assert_ne!(chosen, old);
    assert_eq!(enrollment_state(&second), EnrollmentState::Registering);

    second.join(&relay, &phrase).expect("join again");
    assert_eq!(second.id(), chosen, "the same new device ID");
    assert_eq!(stored_key(&second), chosen_key, "the same new device key");
    assert!(listed(&relay, &phrase).contains(&(chosen, DeviceState::Live)));
    second.synced(&relay);
}

#[test]
fn a_join_again_whose_registration_answer_was_lost_resumes() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    remove_signed(&relay, &phrase, &first, &second);
    assert!(second.sync(&relay).is_err());

    let stopped = second.join(
        &support::Failing {
            inner: relay.clone(),
            path: "/v1/devices",
            after_sending: true,
            failures: AtomicUsize::new(1),
        },
        &phrase,
    );
    assert!(matches!(stopped, Err(SyncError::Offline(_))), "{stopped:?}");
    let chosen = second.id();

    second.join(&relay, &phrase).expect("join again");
    assert_eq!(second.id(), chosen);
    assert!(listed(&relay, &phrase).contains(&(chosen, DeviceState::Live)));
    second.synced(&relay);
}

#[test]
fn a_join_again_stopped_after_its_new_key_was_stored_resumes_with_that_key() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    remove_signed(&relay, &phrase, &first, &second);
    assert!(second.sync(&relay).is_err());
    let old = second.id();
    // The state a join leaves when it stops right after replacing the key:
    // the new key is stored, and the store still holds the former identity.
    let file = secrets(second.path());
    let saved = file.load().expect("load").expect("keys");
    let planted = DeviceSigningKey::generate(&mut random()).expect("key");
    file.delete().expect("delete");
    file.save(&DeviceSecrets {
        device: DeviceSigningKey::from_seed(*planted.seed()),
        keyring_key: tracker_crypto::KeyringKey::from_bytes(*saved.keyring_key.expose()),
        op_id_key: tracker_crypto::OpIdKey::from_bytes(*saved.op_id_key.expose()),
    })
    .expect("save");

    second.join(&relay, &phrase).expect("join again");

    assert_ne!(second.id(), old);
    assert_eq!(stored_key(&second), planted.public(), "the stored new key");
    assert_eq!(
        second
            .store()
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .device_key,
        planted.public()
    );
    assert!(listed(&relay, &phrase).contains(&(second.id(), DeviceState::Live)));
    second.synced(&relay);
}

#[test]
fn a_join_again_stopped_before_its_entry_is_finished_under_the_new_id() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    retire(&relay, &phrase, &second);
    assert!(second.sync(&relay).is_err());
    let old = second.id();
    relay.drop_appends.store(1, Ordering::SeqCst);

    let stopped = second.join(&relay, &phrase);
    assert!(matches!(stopped, Err(SyncError::Offline(_))), "{stopped:?}");
    let chosen = second.id();
    assert_ne!(chosen, old);
    assert_eq!(enrollment_state(&second), EnrollmentState::Enrolled);
    assert!(matches!(
        second.sync(&relay),
        Err(SyncError::DeviceNotListed)
    ));

    second.join(&relay, &phrase).expect("join again");
    assert_eq!(second.id(), chosen);
    assert_eq!(
        listed(&relay, &phrase),
        vec![
            (first.id(), DeviceState::Live),
            (old, DeviceState::Retired),
            (chosen, DeviceState::Live)
        ]
    );
    second.synced(&relay);
}

#[test]
fn disabling_and_enabling_again_keeps_the_device_id_and_key() {
    let relay = relay();
    let phrase = phrase(1);
    let (first, second) = two_devices(&relay, &phrase);
    let id = second.id();
    let key = stored_key(&second);

    // As `tracker sync disable` and `tracker sync enable` do.
    second
        .store()
        .set_enrollment_state(EnrollmentState::Disabled)
        .expect("disable");
    add_task(&mut second.store(), INBOX, "while disabled");
    assert!(
        second.join(&relay, &phrase).is_err(),
        "joining a store that is only disabled is refused, as before"
    );
    assert_eq!(second.id(), id);
    assert_eq!(stored_key(&second), key);
    second
        .store()
        .set_enrollment_state(EnrollmentState::Enrolled)
        .expect("enable");
    second.synced(&relay);
    first.synced(&relay);

    assert_eq!(second.id(), id);
    assert_eq!(stored_key(&second), key);
    assert_eq!(first.titles(), vec!["before", "while disabled"]);
    assert_eq!(
        listed(&relay, &phrase),
        vec![(first.id(), DeviceState::Live), (id, DeviceState::Live)]
    );
}

#[test]
fn a_list_behind_the_verified_head_or_reported_missing_is_a_relay_fault() {
    let relay = relay();
    let phrase = phrase(1);
    let first = create(&relay, &phrase);
    let _second = join(&relay, &phrase);
    first.synced(&relay);

    relay.state.lock().expect("state").serve_at_most = Some(1);
    let behind = first.sync(&relay);
    assert!(
        matches!(behind, Err(SyncError::RelayFault(_))),
        "{behind:?}"
    );

    let mut state = relay.state.lock().expect("state");
    state.serve_at_most = None;
    state.hide_list = true;
    drop(state);
    let missing = first.sync(&relay);
    assert!(
        matches!(missing, Err(SyncError::RelayFault(_))),
        "{missing:?}"
    );
}
