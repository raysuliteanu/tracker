//! Each device records the signing device and digest of every envelope it
//! commits from a pull or pushes, and reads once from sequence 0 the streams
//! that an earlier version pulled (docs/sync-encryption.md, "The device
//! manifest").

#![allow(clippy::expect_used)]

mod support;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use support::{
    BACKEND, Failing, InProcess, add_project, add_task, origin, phrase, random, secrets, store,
};
use tracker_core::{ActorId, DeviceId, Hlc, Op, OpId, OpKind, ProjectId};
use tracker_crypto::{KeyEpoch, RecoveryPhrase};
use tracker_proto::{StreamId, SyncAccountId};
use tracker_store::Store;
use tracker_sync::{
    Enroll, PullReport, Request, Response, SyncEngine, SyncError, Transport, TransportError,
    create_account, join_account,
};

const INBOX: [u8; 16] = [1; 16];
const WORK: [u8; 16] = [2; 16];
const NOW: u64 = 1_800_000_000_000;

fn enroll<'a>(phrase: &'a RecoveryPhrase, file: &'a tracker_sync::FileSecretStore) -> Enroll<'a> {
    Enroll {
        relay: origin(),
        phrase,
        invite_code: None,
        secrets: file,
        backend: BACKEND,
    }
}

fn sync(home: &std::path::Path, store: &mut Store, relay: &impl Transport) -> PullReport {
    let mut engine = SyncEngine::open(store, relay, &secrets(home)).expect("engine");
    engine.sync_keyring(&mut random()).expect("keyring");
    engine.push(&mut random()).expect("push");
    engine.pull(NOW).expect("pull")
}

/// A device of a new account with an Inbox and a Work project, holding
/// `tasks` tasks in the Inbox, enrolled but not synced.
fn created(
    relay: &impl Transport,
    phrase: &RecoveryPhrase,
    tasks: usize,
) -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    add_project(&mut store, INBOX, "Inbox");
    add_project(&mut store, WORK, "Work");
    for n in 0..tasks {
        add_task(&mut store, INBOX, &format!("task {n}"));
    }
    let file = secrets(home.path());
    create_account(&mut store, relay, &mut random(), enroll(phrase, &file)).expect("create");
    (home, store)
}

fn joined(relay: &impl Transport, phrase: &RecoveryPhrase) -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let file = secrets(home.path());
    join_account(&mut store, relay, &mut random(), enroll(phrase, &file)).expect("join");
    (home, store)
}

fn account(store: &Store) -> SyncAccountId {
    SyncAccountId::from_bytes(
        store
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .account_id,
    )
}

fn device(store: &Store) -> DeviceId {
    store.local_identity().expect("read").expect("identity").1
}

fn keyring_stream(store: &Store) -> StreamId {
    StreamId::from_bytes(
        store
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .keyring_stream,
    )
}

fn project_stream(
    home: &std::path::Path,
    store: &mut Store,
    relay: &impl Transport,
    project: [u8; 16],
) -> StreamId {
    let engine = SyncEngine::open(store, relay, &secrets(home)).expect("engine");
    let (stream, _) = engine
        .project_key(&project, KeyEpoch::FIRST)
        .expect("mapped");
    StreamId::from_bytes(stream)
}

/// The digests of what the relay holds in a stream, by signing device, as
/// `tracker-proto` computes them from the relay's bytes.
fn relay_digests(
    relay: &InProcess,
    owner: SyncAccountId,
    stream: StreamId,
) -> BTreeMap<DeviceId, Vec<[u8; 32]>> {
    let mut digests: BTreeMap<DeviceId, BTreeSet<[u8; 32]>> = BTreeMap::new();
    for entry in relay.entries(*owner.as_bytes(), *stream.as_bytes()) {
        let digest = entry.envelope.digest(owner).expect("a supported envelope");
        digests
            .entry(DeviceId::from_bytes(*entry.envelope.device.as_bytes()))
            .or_default()
            .insert(*digest.as_bytes());
    }
    digests
        .into_iter()
        .map(|(device, digests)| (device, digests.into_iter().collect()))
        .collect()
}

/// The store's record of a stream equals what the relay holds, for every
/// device that signed in it, and holds nothing for another device.
fn assert_recorded(store: &Store, relay: &InProcess, owner: SyncAccountId, stream: StreamId) {
    let expected = relay_digests(relay, owner, stream);
    assert!(!expected.is_empty(), "the relay holds the stream");
    for (signer, digests) in &expected {
        assert_eq!(
            store
                .signed_digests(stream.as_bytes(), *signer)
                .expect("read"),
            *digests,
            "stream {stream}, device {signer:?}"
        );
    }
    assert!(
        store
            .signed_digests(stream.as_bytes(), DeviceId::from_bytes([0xee; 16]))
            .expect("read")
            .is_empty()
    );
}

#[test]
fn pushed_project_envelopes_are_recorded_with_the_relays_digest() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (home, mut first) = created(&relay, &phrase, 3);
    {
        let mut engine =
            SyncEngine::open(&mut first, &relay, &secrets(home.path())).expect("engine");
        engine.sync_keyring(&mut random()).expect("keyring");
        assert_eq!(engine.push(&mut random()).expect("push").pushed, 5);
        // No pull: what is recorded is what the push recorded.
    }
    let owner = account(&first);
    for project in [INBOX, WORK] {
        let stream = project_stream(home.path(), &mut first, &relay, project);
        assert_recorded(&first, &relay, owner, stream);
        assert_eq!(
            relay_digests(&relay, owner, stream)
                .keys()
                .copied()
                .collect::<Vec<_>>(),
            vec![device(&first)]
        );
    }
}

/// Fails every pull of the keyring once a keyring record was appended.
struct KeyringPullFails {
    inner: InProcess,
    keyring: String,
    appended: AtomicBool,
}

impl Transport for KeyringPullFails {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.path.starts_with(&format!("{}/ops", self.keyring)) {
            self.appended.store(true, Ordering::SeqCst);
        } else if request.path.starts_with(&format!("{}?", self.keyring))
            && self.appended.load(Ordering::SeqCst)
        {
            return Err(TransportError::Offline("connection dropped".to_owned()));
        }
        self.inner.send(request)
    }
}

#[test]
fn appended_keyring_records_are_recorded_before_any_pull() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (home, mut first) = created(&relay, &phrase, 0);
    let keyring = keyring_stream(&first);
    let failing = KeyringPullFails {
        inner: relay.clone(),
        keyring: format!("/v1/streams/{keyring}"),
        appended: AtomicBool::new(false),
    };

    let result = SyncEngine::open(&mut first, &failing, &secrets(home.path()))
        .expect("engine")
        .sync_keyring(&mut random());

    assert!(matches!(result, Err(SyncError::Offline(_))), "{result:?}");
    assert!(
        first
            .stream_cursor(keyring.as_bytes())
            .expect("read")
            .is_none(),
        "not pulled"
    );
    assert_recorded(&first, &relay, account(&first), keyring);
}

#[test]
fn pulled_envelopes_of_the_keyring_and_projects_are_recorded_under_their_signer() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (first_home, mut first) = created(&relay, &phrase, 4);
    sync(first_home.path(), &mut first, &relay);
    let (second_home, mut second) = joined(&relay, &phrase);
    sync(second_home.path(), &mut second, &relay);
    add_task(&mut second, WORK, "from the second device");
    sync(second_home.path(), &mut second, &relay);
    sync(first_home.path(), &mut first, &relay);

    let owner = account(&first);
    let streams = [
        keyring_stream(&first),
        project_stream(first_home.path(), &mut first, &relay, INBOX),
        project_stream(first_home.path(), &mut first, &relay, WORK),
    ];
    for stream in streams {
        assert_recorded(&first, &relay, owner, stream);
        assert_recorded(&second, &relay, owner, stream);
    }
    // Each device's record of Work holds both devices' envelopes.
    let work = relay_digests(&relay, owner, streams[2]);
    assert_eq!(
        work.keys().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([device(&first), device(&second)])
    );
    let engine = SyncEngine::open(&mut first, &relay, &secrets(first_home.path())).expect("engine");
    assert!(engine.envelope_signers_complete(&streams).expect("read"));
}

#[test]
fn an_envelope_seen_again_is_recorded_once() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (home, mut first) = created(&relay, &phrase, 2);
    // Pushed, then pulled back.
    sync(home.path(), &mut first, &relay);
    let inbox = project_stream(home.path(), &mut first, &relay, INBOX);
    // And pulled once more from the start.
    first.reset_stream_cursor(inbox.as_bytes()).expect("reset");
    sync(home.path(), &mut first, &relay);

    assert_recorded(&first, &relay, account(&first), inbox);
    assert_eq!(
        first
            .signed_digests(inbox.as_bytes(), device(&first))
            .expect("read")
            .len(),
        3,
        "the Inbox and two tasks"
    );
}

#[test]
fn a_rejected_record_is_recorded_as_the_stream_holds_it() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (home, mut first) = created(&relay, &phrase, 1);
    let own = device(&first);
    // A supported kind whose body does not decode: every device rejects it.
    let bad = Op {
        id: OpId::from_bytes([0xbb; 16]),
        device: own,
        actor: ActorId::from_bytes([3; 16]),
        hlc: Hlc::new(1_700_000_000_500, 0, own),
        project: ProjectId::from_bytes(INBOX),
        kind: OpKind::TaskSet,
        kind_ver: 1,
        body: vec![0xff, 0x00],
    };
    first.commit_local(&bad, 1).expect("the local log keeps it");
    sync(home.path(), &mut first, &relay);
    let (second_home, mut second) = joined(&relay, &phrase);

    let report = sync(second_home.path(), &mut second, &relay);

    assert_eq!(report.rejected, 1, "{report:?}");
    let inbox = project_stream(home.path(), &mut first, &relay, INBOX);
    assert_recorded(&second, &relay, account(&first), inbox);
    assert_eq!(
        second
            .signed_digests(inbox.as_bytes(), own)
            .expect("read")
            .len(),
        3,
        "the Inbox, the task and the rejected record"
    );
}

/// Makes `store` look as version 24 left it, then opens it again, which
/// upgrades it.
fn as_if_upgraded(store: Store) -> Store {
    let path = store.path().to_path_buf();
    drop(store);
    let connection = rusqlite::Connection::open(&path).expect("open");
    connection
        .execute_batch(
            "DROP TABLE sync_envelope_digests;
             DROP TABLE sync_envelope_digest_reads;
             DROP TABLE sync_own_envelopes;
             ALTER TABLE tasks DROP COLUMN creator;
             PRAGMA user_version = 24;",
        )
        .expect("store should look like version 24");
    drop(connection);
    Store::open(&path).expect("upgrade")
}

#[test]
fn an_upgraded_store_reads_older_streams_once_a_page_at_a_time_and_resumes() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    // More than one page of the Inbox: 300 tasks and the project.
    let (home, mut first) = created(&relay, &phrase, 300);
    sync(home.path(), &mut first, &relay);
    let owner = account(&first);
    let own = device(&first);
    let streams = [
        keyring_stream(&first),
        project_stream(home.path(), &mut first, &relay, INBOX),
        project_stream(home.path(), &mut first, &relay, WORK),
    ];
    let inbox = streams[1];
    let mut first = as_if_upgraded(first);

    assert!(
        first
            .signed_digests_in(&streams.map(|stream| *stream.as_bytes()), own)
            .expect("read")
            .is_empty()
    );
    {
        let engine = SyncEngine::open(&mut first, &relay, &secrets(home.path())).expect("engine");
        assert!(!engine.envelope_signers_complete(&streams).expect("read"));
    }

    // The sync reads one page of each: the keyring and Work are done.
    let report = sync(home.path(), &mut first, &relay);
    assert!(report.faults.is_empty(), "{:?}", report.faults);
    assert_eq!(report.applied, 0, "nothing is applied again");
    let reads = first.digest_reads().expect("reads");
    assert_eq!(reads.len(), 1, "{reads:?}");
    assert_eq!(
        (reads[0].stream, reads[0].seq, reads[0].until),
        (*inbox.as_bytes(), 256, 301)
    );
    {
        let engine = SyncEngine::open(&mut first, &relay, &secrets(home.path())).expect("engine");
        assert!(
            engine
                .envelope_signers_complete(&[streams[0], streams[2]])
                .expect("read")
        );
        assert!(!engine.envelope_signers_complete(&streams).expect("read"));
    }

    // The connection drops on the next page: the read stops where it was.
    let path = Box::leak(format!("/v1/streams/{inbox}?after=256").into_boxed_str());
    let failing = Failing {
        inner: relay.clone(),
        path,
        after_sending: false,
        failures: AtomicUsize::new(1),
    };
    let result = SyncEngine::open(&mut first, &failing, &secrets(home.path()))
        .expect("engine")
        .read_older_envelopes(1);
    assert!(matches!(result, Err(SyncError::Offline(_))), "{result:?}");
    assert_eq!(first.digest_reads().expect("reads")[0].seq, 256);

    // The next sync finishes it.
    let report = sync(home.path(), &mut first, &relay);
    assert!(report.faults.is_empty(), "{:?}", report.faults);
    assert!(first.digest_reads().expect("reads").is_empty());
    for stream in streams {
        assert_recorded(&first, &relay, owner, stream);
    }
    let engine = SyncEngine::open(&mut first, &relay, &secrets(home.path())).expect("engine");
    assert!(engine.envelope_signers_complete(&streams).expect("read"));
}

#[test]
fn the_read_of_an_upgraded_store_stops_at_its_cursor_then_and_pulls_record_the_rest() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (home, mut first) = created(&relay, &phrase, 1);
    sync(home.path(), &mut first, &relay);
    let inbox = project_stream(home.path(), &mut first, &relay, INBOX);
    let mut first = as_if_upgraded(first);
    // Another device writes after the upgrade, before the read.
    let (second_home, mut second) = joined(&relay, &phrase);
    sync(second_home.path(), &mut second, &relay);
    add_task(&mut second, INBOX, "later");
    sync(second_home.path(), &mut second, &relay);

    let mut engine = SyncEngine::open(&mut first, &relay, &secrets(home.path())).expect("engine");
    assert!(engine.read_older_envelopes(10).expect("read").is_empty());
    drop(engine);
    assert_eq!(
        first
            .signed_digests(inbox.as_bytes(), device(&second))
            .expect("read"),
        Vec::<[u8; 32]>::new(),
        "the read stops where the earlier version had pulled"
    );

    sync(home.path(), &mut first, &relay);
    assert_recorded(&first, &relay, account(&first), inbox);
}

/// Serves every envelope pulled from `stream` with one character of its
/// ciphertext changed and its header kept: forgeries that no device signed,
/// which a dishonest relay makes with no key.
struct ForgesStream<T> {
    inner: T,
    stream: StreamId,
}

impl<T: Transport> Transport for ForgesStream<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let pull = request.method == tracker_sync::Method::Get
            && request
                .path
                .contains(&format!("streams/{}?after=", self.stream));
        let mut response = self.inner.send(request)?;
        if pull && response.status == 200 {
            let mut body: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
            for entry in body["entries"].as_array_mut().expect("entries") {
                let envelope = &mut entry["envelope"];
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

/// The read reported `stream` alone as a relay fault and will read it again
/// from the start.
fn assert_forgery_refused(store: &Store, faults: &[(StreamId, SyncError)], stream: StreamId) {
    assert!(
        matches!(faults, [(faulty, SyncError::RelayFault(_))] if *faulty == stream),
        "{faults:?}"
    );
    let reads = store.digest_reads().expect("reads");
    assert!(
        reads
            .iter()
            .any(|read| read.stream == *stream.as_bytes() && read.seq == 0),
        "{reads:?}"
    );
}

#[test]
fn the_read_of_an_upgraded_store_records_nothing_from_a_forged_keyring_envelope() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (home, mut first) = created(&relay, &phrase, 1);
    sync(home.path(), &mut first, &relay);
    let keyring = keyring_stream(&first);
    let own = device(&first);
    let mut first = as_if_upgraded(first);
    let forging = ForgesStream {
        inner: relay.clone(),
        stream: keyring,
    };

    let faults = SyncEngine::open(&mut first, &forging, &secrets(home.path()))
        .expect("engine")
        .read_older_envelopes(10)
        .expect("read");

    assert_forgery_refused(&first, &faults, keyring);
    assert!(
        first
            .signed_digests(keyring.as_bytes(), own)
            .expect("read")
            .is_empty(),
        "nothing recorded under the device the forged header names"
    );
    let faults = SyncEngine::open(&mut first, &relay, &secrets(home.path()))
        .expect("engine")
        .read_older_envelopes(10)
        .expect("read");
    assert!(faults.is_empty(), "{faults:?}");
    assert_recorded(&first, &relay, account(&first), keyring);
}

#[test]
fn the_read_of_an_upgraded_store_records_nothing_from_a_forged_project_envelope() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (home, mut first) = created(&relay, &phrase, 2);
    sync(home.path(), &mut first, &relay);
    let inbox = project_stream(home.path(), &mut first, &relay, INBOX);
    let own = device(&first);
    let mut first = as_if_upgraded(first);
    let forging = ForgesStream {
        inner: relay.clone(),
        stream: inbox,
    };

    let faults = SyncEngine::open(&mut first, &forging, &secrets(home.path()))
        .expect("engine")
        .read_older_envelopes(10)
        .expect("read");

    assert_forgery_refused(&first, &faults, inbox);
    assert!(
        first
            .signed_digests(inbox.as_bytes(), own)
            .expect("read")
            .is_empty()
    );
    let report = sync(home.path(), &mut first, &relay);
    assert!(report.faults.is_empty(), "{:?}", report.faults);
    assert_recorded(&first, &relay, account(&first), inbox);
}

#[cfg(feature = "sharing")]
mod shared {
    use super::{ForgesStream, as_if_upgraded, assert_forgery_refused, assert_recorded, device};
    use crate::support::sharing::{PROJECT, account, invitee, sharing_relay};

    #[test]
    fn the_read_of_an_upgraded_members_store_records_nothing_from_a_forged_shared_envelope() {
        let relay = sharing_relay();
        let mut alice = account(&relay, 1);
        crate::support::add_task(&mut alice.store, PROJECT, "Write the script");
        alice.sync(&relay);
        let mut bob = invitee(&relay, 2);
        alice.invite(&relay, &bob.code()).expect("invite");
        bob.accept_from(&relay, &alice.code()).expect("accept");
        crate::support::add_task(&mut bob.store, PROJECT, "Record the voice-over");
        bob.sync(&relay);
        let stream = alice.stream(&relay);
        let owner = alice.account();
        let placeholder = tempfile::tempdir().expect("home");
        let upgraded = std::mem::replace(&mut bob.store, crate::support::store(placeholder.path()));
        bob.store = as_if_upgraded(upgraded);
        let forging = ForgesStream {
            inner: relay.clone(),
            stream,
        };

        let faults = bob.engine(&forging).read_older_envelopes(10).expect("read");

        assert_forgery_refused(&bob.store, &faults, stream);
        for signer in [device(&alice.store), device(&bob.store)] {
            assert!(
                bob.store
                    .signed_digests(stream.as_bytes(), signer)
                    .expect("read")
                    .is_empty()
            );
        }
        let faults = bob.engine(&relay).read_older_envelopes(10).expect("read");
        assert!(faults.is_empty(), "{faults:?}");
        assert_recorded(&bob.store, &relay, owner, stream);
    }

    #[test]
    fn envelopes_of_a_shared_stream_are_recorded_by_the_owner_and_the_member() {
        let relay = sharing_relay();
        let mut alice = account(&relay, 1);
        crate::support::add_task(&mut alice.store, PROJECT, "Write the script");
        alice.sync(&relay);
        let mut bob = invitee(&relay, 2);
        alice.invite(&relay, &bob.code()).expect("invite");
        bob.accept_from(&relay, &alice.code()).expect("accept");
        crate::support::add_task(&mut bob.store, PROJECT, "Record the voice-over");
        bob.sync(&relay);
        alice.sync(&relay);

        let stream = alice.stream(&relay);
        let owner = alice.account();
        let relayed = super::relay_digests(&relay, owner, stream);
        assert!(relayed.contains_key(&device(&bob.store)), "{relayed:?}");
        assert_recorded(&alice.store, &relay, owner, stream);
        assert_recorded(&bob.store, &relay, owner, stream);
    }
}
